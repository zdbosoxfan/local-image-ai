//! The plain RGBA path of the GPU canvas through its public API: whole and damage-rect uploads
//! into a tiled texture, the guards on bad uploads, and what the paint callback shows at 1:1
//! (across tile seams) and at 50% (from the mip chain, rebuilt after a damage rect). Fails
//! without a hardware GPU.

use eframe::wgpu;
use photocraft_ui_egui::gpu_canvas::{self, GpuCanvas, ViewParams};

use crate::gpu_lock;

const TILE: u32 = 64;

fn hardware_canvas(rs: &eframe::egui_wgpu::RenderState) -> GpuCanvas {
    let info = rs.adapter.get_info();
    assert_ne!(info.device_type, wgpu::DeviceType::Cpu, "physical GPU required: {info:?}");
    GpuCanvas::with_tile(rs, Some(TILE))
}

/// Opaque premultiplied RGBA8 with a different value in every texel of a tile row.
fn pattern(size: [u32; 2]) -> Vec<u8> {
    (0..size[1]).flat_map(|y| (0..size[0]).flat_map(move |x| [(x * 7 + y) as u8, (y * 5 + x / 3) as u8, (x ^ y) as u8, 255])).collect()
}

fn as_f32(rgba: &[u8]) -> Vec<[f32; 4]> {
    rgba.as_chunks::<4>().0.iter().map(|p| p.map(|c| f32::from(c) / 255.0)).collect()
}

#[test]
fn uploads_land_in_every_tile_and_bad_uploads_are_refused() {
    let _gpu = gpu_lock();
    let rs = egui_kittest::wgpu::create_render_state(gpu_canvas::wgpu_setup(), Default::default());
    let gpu = hardware_canvas(&rs);
    let size = [150, 100];
    let mut image = pattern(size);
    gpu.upload_full(1, size, &image);
    assert!(gpu.has(1, size));
    let (format, read_size, texels) = gpu.read_texels(1).expect("read back");
    assert_eq!((format, read_size), (wgpu::TextureFormat::Rgba8Unorm, size));
    assert_eq!(texels, as_f32(&image));
    assert_eq!(gpu.texture_info(1), Some((wgpu::TextureFormat::Rgba8Unorm, gpu_canvas::canvas_texture_bytes(size, TILE, 4))));

    // A damage rect crossing both tile seams (x = 64, 128; y = 64).
    let (origin, rect) = ([50, 40], [90, 30]);
    let patch: Vec<u8> = (0..rect[0] * rect[1]).flat_map(|i| [255, (i % 251) as u8, 0, 255]).collect();
    assert!(gpu.upload_rect(1, origin, rect, &patch));
    for y in 0..rect[1] {
        for x in 0..rect[0] {
            let (src, dst) = (((y * rect[0] + x) * 4) as usize, (((origin[1] + y) * size[0] + origin[0] + x) * 4) as usize);
            image[dst..dst + 4].copy_from_slice(&patch[src..src + 4]);
        }
    }
    assert_eq!(gpu.read_texels(1).expect("read back").2, as_f32(&image));

    assert!(!gpu.upload_rect(1, [100, 90], [51, 10], &vec![0; 51 * 10 * 4]), "past the right edge");
    assert!(!gpu.upload_rect(1, [0, 0], [2, 2], &[0; 12]), "short buffer");
    assert!(!gpu.upload_rect(2, [0, 0], [1, 1], &[0; 4]), "document never uploaded");
    assert!(gpu.upload_rect(1, [10, 10], [0, 5], &[]), "an empty rect is a no-op");
    gpu.upload_full(3, [4, 4], &[0; 60]);
    assert!(!gpu.has(3, [4, 4]), "a wrong-sized full upload is ignored");
    assert_eq!(gpu.read_texels(1).expect("read back").2, as_f32(&image), "refused uploads leave the texture alone");
    gpu.retain(&[3]);
    assert!(!gpu.has(1, size), "retain frees documents that are not live");
    li_gpu::device::release_window();
}

struct View {
    gpu: GpuCanvas,
    params: ViewParams,
    size: egui::Vec2,
}

impl eframe::App for View {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        GpuCanvas::paint(ui.painter(), egui::Rect::from_min_size(egui::Pos2::ZERO, self.size), self.params);
    }
}

type Harness = egui_kittest::Harness<'static, View>;

/// A `screen`-sized window showing document 1 (`doc_size`) at `zoom`, centred.
fn view(screen: [u32; 2], doc_size: [u32; 2], zoom: f32, image: &[u8]) -> Harness {
    let size = egui::vec2(screen[0] as f32, screen[1] as f32);
    let image = image.to_vec();
    egui_kittest::Harness::builder().with_size(size).with_pixels_per_point(1.0).wgpu_setup(gpu_canvas::wgpu_setup()).build_eframe(move |cc| {
        let rs = cc.wgpu_render_state.as_ref().expect("real GPU required: no wgpu render state");
        let gpu = hardware_canvas(rs);
        gpu.upload_full(1, doc_size, &image);
        let params = ViewParams {
            doc: 1,
            doc_size,
            zoom,
            center: [doc_size[0] as f32 / 2.0, doc_size[1] as f32 / 2.0],
            shadow: false,
            pixel_grid: false,
            view_key: 1,
            display: 0,
            output: 0,
            hdr: None,
            flip: false,
            rotation: 0.0,
        };
        View { gpu, params, size }
    })
}

fn screen_rgb(h: &mut Harness) -> image::RgbaImage {
    h.run_steps(2);
    h.render().expect("render")
}

#[test]
fn paint_shows_texels_one_to_one_across_tile_seams() {
    let _gpu = gpu_lock();
    let size = [256, 128];
    let image = pattern(size);
    let mut h = view(size, size, 1.0, &image);
    let shown = screen_rgb(&mut h);
    for y in 0..size[1] {
        for x in 0..size[0] {
            let i = ((y * size[0] + x) * 4) as usize;
            assert_eq!(shown.get_pixel(x, y).0[..3], image[i..i + 3], "screen pixel ({x}, {y})");
        }
    }
    drop(h);
    li_gpu::device::release_window();
}

#[test]
fn half_zoom_shows_the_mip_chain_and_follows_damage_rects() {
    let _gpu = gpu_lock();
    let (screen, doc) = ([256, 128], [512, 256]);
    // One-pixel black and white columns: level 1 of the mip chain is mid grey.
    let stripes: Vec<u8> = (0..doc[1]).flat_map(|_| (0..doc[0]).flat_map(|x| if x % 2 == 0 { [0, 0, 0, 255] } else { [255; 4] })).collect();
    let mut h = view(screen, doc, 0.5, &stripes);
    let grey = |p: &image::Rgba<u8>| p.0[..3].iter().all(|&c| (127..=128).contains(&c));
    let shown = screen_rgb(&mut h);
    assert!(shown.pixels().all(grey), "half zoom samples the box-filtered level");

    // White over doc (64..192, 32..96): four tiles' level 0, then their mips.
    assert!(h.state().gpu.upload_rect(1, [64, 32], [128, 64], &vec![255; 128 * 64 * 4]));
    let shown = screen_rgb(&mut h);
    for (x, y, p) in shown.enumerate_pixels() {
        if (32..96).contains(&x) && (16..48).contains(&y) {
            assert_eq!(p.0[..3], [255; 3], "damaged screen pixel ({x}, {y})");
        } else {
            assert!(grey(p), "undamaged screen pixel ({x}, {y}): {p:?}");
        }
    }
    drop(h);
    li_gpu::device::release_window();
}
