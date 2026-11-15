//! The plain canvas handle on a hardware GPU: tiled uploads and damage rects, the guards on bad
//! uploads, what its paint callback shows, and a lost device. Fails without a hardware GPU.

use eframe::wgpu;
use std::sync::atomic::Ordering;

use li_canvas::{Canvas, MaskUpload, ViewParams};
use li_gpu::health::Fault;

const TILE: u32 = 64;

fn hardware_canvas(rs: &eframe::egui_wgpu::RenderState) -> Canvas {
    let info = rs.adapter.get_info();
    assert_ne!(info.device_type, wgpu::DeviceType::Cpu, "physical GPU required: {info:?}");
    Canvas::with_tile(rs, TILE)
}

fn as_f32(rgba: &[u8]) -> Vec<[f32; 4]> {
    rgba.as_chunks::<4>().0.iter().map(|p| p.map(|c| f32::from(c) / 255.0)).collect()
}

#[test]
fn uploads_round_trip_across_tiles_and_bad_uploads_are_refused() {
    let _gpu = li_testkit::gpu::lock();
    let rs = egui_kittest::wgpu::create_render_state(li_canvas::wgpu_setup(), Default::default());
    let canvas = hardware_canvas(&rs);
    let size = [150, 100];
    let mut image: Vec<u8> = (0..size[1]).flat_map(|y| (0..size[0]).flat_map(move |x| [x as u8, y as u8, (x ^ y) as u8, 255])).collect();
    canvas.upload_full(1, size, &image);
    assert!(canvas.has(1, size));
    let (origin, rect) = ([50, 40], [90, 30]);
    assert!(canvas.upload_rect(1, origin, rect, &vec![200; (rect[0] * rect[1] * 4) as usize]));
    for y in origin[1]..origin[1] + rect[1] {
        let row = ((y * size[0] + origin[0]) * 4) as usize;
        image[row..row + rect[0] as usize * 4].fill(200);
    }
    let (format, read_size, texels) = canvas.read_texels(1).expect("read back");
    assert_eq!((format, read_size), (wgpu::TextureFormat::Rgba8Unorm, size));
    assert_eq!(texels, as_f32(&image));

    assert!(!canvas.upload_rect(1, [100, 90], [51, 10], &vec![0; 51 * 10 * 4]), "past the right edge");
    assert!(!canvas.upload_rect(1, [0, 0], [2, 2], &[0; 12]), "short buffer");
    assert!(!canvas.upload_rect(2, [0, 0], [1, 1], &[0; 4]), "document never uploaded");
    canvas.upload_full(3, [4, 4], &[0; 60]);
    assert!(!canvas.has(3, [4, 4]), "a wrong-sized full upload is ignored");
    canvas.retain(&[]);
    assert!(!canvas.has(1, size), "retain frees documents that are not live");

    canvas.upload_full(1, size, &image);
    canvas.health().mark(Fault::Lost("test".into()));
    assert!(canvas.fault().is_some());
    assert!(!canvas.upload_rect(1, [0, 0], [1, 1], &[0; 4]), "a lost device takes no uploads");
    assert!(canvas.read_texels(1).is_none());
    li_gpu::device::release_window();
}

struct Window {
    canvas: Canvas,
    params: ViewParams,
    size: egui::Vec2,
}

impl eframe::App for Window {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        Canvas::paint(ui.painter(), egui::Rect::from_min_size(egui::Pos2::ZERO, self.size), self.params);
    }
}

#[test]
fn paint_shows_the_mip_chain_at_half_zoom_and_follows_damage_rects() {
    let _gpu = li_testkit::gpu::lock();
    let (screen, doc) = ([256_u32, 128_u32], [512_u32, 256_u32]);
    // One-pixel black and white columns: level 1 of the mip chain is mid grey.
    let stripes: Vec<u8> = (0..doc[1]).flat_map(|_| (0..doc[0]).flat_map(|x| if x % 2 == 0 { [0, 0, 0, 255] } else { [255; 4] })).collect();
    let size = egui::vec2(screen[0] as f32, screen[1] as f32);
    let mut h = egui_kittest::Harness::builder().with_size(size).with_pixels_per_point(1.0).wgpu_setup(li_canvas::wgpu_setup()).build_eframe(|cc| {
        let canvas = hardware_canvas(cc.wgpu_render_state.as_ref().expect("real GPU required"));
        canvas.upload_full(1, doc, &stripes);
        let params = ViewParams {
            doc: 1,
            doc_size: doc,
            zoom: 0.5,
            center: [doc[0] as f32 / 2.0, doc[1] as f32 / 2.0],
            shadow: false,
            pixel_grid: false,
            view_key: 1,
            display: 0,
            output: 0,
            hdr: None,
            flip: false,
            rotation: 0.0,
        };
        Window { canvas, params, size }
    });
    let grey = |p: &image::Rgba<u8>| p.0[..3].iter().all(|&c| (127..=128).contains(&c));
    h.run_steps(2);
    assert!(h.render().unwrap().pixels().all(grey), "half zoom samples the box-filtered level");

    assert!(h.state().canvas.upload_rect(1, [64, 32], [128, 64], &vec![255; 128 * 64 * 4]));
    h.run_steps(2);
    for (x, y, p) in h.render().unwrap().enumerate_pixels() {
        if (32..96).contains(&x) && (16..48).contains(&y) {
            assert_eq!(p.0[..3], [255; 3], "damaged screen pixel ({x}, {y})");
        } else {
            assert!(grey(p), "undamaged screen pixel ({x}, {y}): {p:?}");
        }
    }
    drop(h);
    li_gpu::device::release_window();
}

fn upload(origin: [u32; 2], size: [u32; 2], coverage: Vec<u8>) -> MaskUpload {
    MaskUpload { origin, size, coverage, written: Default::default() }
}

struct MaskWindow {
    image: ViewParams,
    mask: ViewParams,
    upload: Option<MaskUpload>,
    size: egui::Vec2,
}

impl eframe::App for MaskWindow {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, self.size);
        Canvas::paint(ui.painter(), rect, self.image);
        Canvas::paint_mask(ui.painter(), rect, self.mask, egui::Color32::from_rgba_unmultiplied(255, 0, 0, 128), self.upload.clone());
    }
}

#[test]
fn the_mask_tints_only_covered_pixels_and_follows_its_uploads() {
    let _gpu = li_testkit::gpu::lock();
    // A 16 x 8 white document at 8 screen pixels per document pixel.
    let (screen, doc) = ([128_u32, 64_u32], [16_u32, 8_u32]);
    let size = egui::vec2(screen[0] as f32, screen[1] as f32);
    let image = ViewParams {
        doc: 1,
        doc_size: doc,
        zoom: 8.0,
        center: [8.0, 4.0],
        shadow: false,
        pixel_grid: false,
        view_key: 1,
        display: 0,
        output: 0,
        hdr: None,
        flip: false,
        rotation: 0.0,
    };
    let mask = ViewParams { view_key: 2, ..image };
    let mut h = egui_kittest::Harness::builder().with_size(size).with_pixels_per_point(1.0).wgpu_setup(li_canvas::wgpu_setup()).build_eframe(|cc| {
        let canvas = hardware_canvas(cc.wgpu_render_state.as_ref().expect("real GPU required"));
        canvas.upload_full(1, doc, &[255; 16 * 8 * 4]);
        // Before the mask exists, a partial upload has nothing to update.
        MaskWindow { image, mask, upload: Some(upload([0, 0], [4, 4], vec![255; 16])), size }
    });
    let white = |p: &image::Rgba<u8>| p.0[..3] == [255; 3];
    let written = |h: &egui_kittest::Harness<'_, MaskWindow>| h.state().upload.as_ref().is_some_and(|u| u.written.load(Ordering::Acquire));
    h.run();
    assert!(h.render().unwrap().pixels().all(white), "no mask texture yet, nothing is tinted");
    assert!(!written(&h), "the dropped upload says so");

    // The left half covered.
    let coverage = (0..doc[1]).flat_map(|_| (0..doc[0]).map(|x| if x < 8 { 255 } else { 0 })).collect();
    h.state_mut().upload = Some(upload([0, 0], doc, coverage));
    h.run();
    assert!(!written(&h), "nothing is written until the frame is drawn");
    let shot = h.render().unwrap();
    assert!(written(&h));
    let tinted = *shot.get_pixel(4, 4);
    assert!(tinted.0[0] == 255 && (50..250).contains(&tinted.0[1]) && tinted.0[1] == tinted.0[2], "half-alpha red over white: {tinted:?}");
    for (x, y, p) in shot.enumerate_pixels() {
        if x < 64 {
            assert_eq!(*p, tinted, "covered screen pixel ({x}, {y})");
        } else {
            assert!(white(p), "uncovered screen pixel ({x}, {y}): {p:?}");
        }
    }

    // Clearing the top-left 4 x 4 document pixels untints only that 32 x 32 screen square.
    h.state_mut().upload = Some(upload([0, 0], [4, 4], vec![0; 16]));
    h.run();
    for (x, y, p) in h.render().unwrap().enumerate_pixels() {
        if x < 32 && y < 32 || x >= 64 {
            assert!(white(p), "uncovered screen pixel ({x}, {y}): {p:?}");
        } else {
            assert_eq!(*p, tinted, "covered screen pixel ({x}, {y})");
        }
    }
    drop(h);
    li_gpu::device::release_window();
}
