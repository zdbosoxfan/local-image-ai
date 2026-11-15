//! GPU state of the canvas, kept in the renderer's callback resources: pipelines, per-view
//! uniforms, document textures (tiles and mips) and display LUTs.
use std::collections::HashMap;
use std::num::NonZeroU64;

use eframe::egui_wgpu::ScreenDescriptor;
use li_gpu::health::DeviceHealth;

use crate::shaders::{CANVAS_WGSL, MIP_WGSL};
use crate::texels::texel_bytes;
use crate::view::{View, filter_mode};
use crate::{CanvasStyle, DEFAULT_TILE, FORMAT, FORMAT_HIGH, MASK_FORMAT, MaskUpload, TILE_UNIFORM_SIZE, VIEW_FLOATS, VIEW_UNIFORM_SIZE, wgpu};

const TINT_UNIFORM_SIZE: u64 = 16;

/// Premultiplied "over", with egui's alpha rule (keeps a transparent window's alpha sane).
pub const PREMULTIPLIED_OVER: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add },
    alpha: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::OneMinusDstAlpha, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add },
};

/// Everything one renderer needs to draw document textures. [`crate::Canvas`] keeps it as its
/// own callback resource; an app with more GPU state (a layer compositor) embeds it in its own.
pub struct Core {
    /// Documents drawn with nearest sampling at every zoom.
    pub pixel_previews: std::collections::HashSet<u64>,
    pub view_bgl: wgpu::BindGroupLayout,
    pub tile_bgl: wgpu::BindGroupLayout,
    pub lut_bgl: wgpu::BindGroupLayout,
    /// [`CANVAS_WGSL`] and its view/tile/LUT layout, for pipelines drawn with other targets.
    pub canvas_module: wgpu::ShaderModule,
    pub canvas_layout: wgpu::PipelineLayout,
    pub shadow_pipeline: wgpu::RenderPipeline,
    pub tile_pipeline: wgpu::RenderPipeline,
    pub sampler: wgpu::Sampler,
    pub mip_bgl: wgpu::BindGroupLayout,
    pub mip_pipeline: wgpu::RenderPipeline,
    /// `mip_pipeline` for `Rgba16Float` tiles (when the adapter supports them).
    pub mip_pipeline_high: Option<wgpu::RenderPipeline>,
    pub mip_sampler: wgpu::Sampler,
    pub docs: HashMap<u64, DocTextures>,
    pub views: HashMap<u64, ViewGpu>,
    pub out_linear: bool,
    pub depth_levels: f32,
    /// The device's health: the paint callback issues no GPU work once it's lost.
    pub health: DeviceHealth,
    /// Display LUTs per (document, display) (monitor profile, Proof Colors / Gamut Warning);
    /// `identity_lut` otherwise.
    pub luts: HashMap<(u64, u32), wgpu::BindGroup>,
    pub identity_lut: wgpu::BindGroup,
    /// Transparency checkerboard and gamut warning colours.
    pub style: CanvasStyle,
    /// Selection masks per view key ([`crate::Canvas::paint_mask`]).
    pub masks: HashMap<u64, MaskTextures>,
    pub mask_pipeline: wgpu::RenderPipeline,
    pub mask_mip_pipeline: wgpu::RenderPipeline,
    pub tint_bgl: wgpu::BindGroupLayout,
}

impl Core {
    /// Pipelines for drawing into `target`; `high` adds the `Rgba16Float` mip pipeline.
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, target: wgpu::TextureFormat, high: bool, health: DeviceHealth) -> Self {
        let canvas_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pc_canvas"),
            source: wgpu::ShaderSource::Wgsl(li_gpu::wgsl::source(CANVAS_WGSL).into()),
        });
        let vis = wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT;
        let view_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pc_canvas_view"),
            entries: &[uniform_entry(0, VIEW_UNIFORM_SIZE, vis), sampler_entry(1)],
        });
        let tile_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pc_canvas_tile"),
            entries: &[texture_entry(0), uniform_entry(1, TILE_UNIFORM_SIZE, vis)],
        });
        let lut_entry = wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                multisampled: false,
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D3,
            },
            count: None,
        };
        let lut_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("pc_display_lut"), entries: &[lut_entry] });
        let canvas_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pc_canvas"),
            bind_group_layouts: &[Some(&view_bgl), Some(&tile_bgl), Some(&lut_bgl)],
            immediate_size: 0,
        });
        let shadow_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pc_canvas_shadow"),
            bind_group_layouts: &[Some(&view_bgl)],
            immediate_size: 0,
        });
        let shadow_pipeline =
            pipeline(device, "pc_canvas_shadow", &shadow_layout, &canvas_module, ("vs_shadow", "fs_shadow"), target, Some(PREMULTIPLIED_OVER));
        // The final shader composites its checker/background and returns alpha=1. Opaque
        // stores are equivalent to "over" and avoid an extra fixed-function precision step.
        let tile_pipeline = pipeline(device, "pc_canvas_tile", &canvas_layout, &canvas_module, ("vs_tile", "fs_tile"), target, None);
        let tint_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pc_mask_tint"),
            entries: &[uniform_entry(1, TINT_UNIFORM_SIZE, wgpu::ShaderStages::FRAGMENT)],
        });
        let mask_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pc_mask"),
            bind_group_layouts: &[Some(&view_bgl), Some(&tile_bgl), Some(&tint_bgl)],
            immediate_size: 0,
        });
        let mask_pipeline = pipeline(device, "pc_mask", &mask_layout, &canvas_module, ("vs_tile", "fs_mask"), target, Some(PREMULTIPLIED_OVER));
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("pc_canvas_trilinear"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });

        let mip_module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("pc_mip"), source: wgpu::ShaderSource::Wgsl(MIP_WGSL.into()) });
        let mip_bgl =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("pc_mip"), entries: &[texture_entry(0), sampler_entry(1)] });
        let mip_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("pc_mip"), bind_group_layouts: &[Some(&mip_bgl)], immediate_size: 0 });
        let mip_pipeline = pipeline(device, "pc_mip", &mip_layout, &mip_module, ("vs", "fs"), FORMAT, None);
        let mip_pipeline_high = high.then(|| pipeline(device, "pc_mip_16f", &mip_layout, &mip_module, ("vs", "fs"), FORMAT_HIGH, None));
        let mask_mip_pipeline = pipeline(device, "pc_mip_mask", &mip_layout, &mip_module, ("vs", "fs"), MASK_FORMAT, None);
        let mip_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("pc_mip"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let identity_lut = lut_bind_group(device, queue, &lut_bgl, 2, &identity_lut_bytes(), FORMAT);
        Self {
            pixel_previews: Default::default(),
            view_bgl,
            tile_bgl,
            lut_bgl,
            canvas_module,
            canvas_layout,
            shadow_pipeline,
            tile_pipeline,
            sampler,
            mip_bgl,
            mip_pipeline,
            mip_pipeline_high,
            mip_sampler,
            docs: HashMap::new(),
            views: HashMap::new(),
            out_linear: target.is_srgb(),
            depth_levels: if target == wgpu::TextureFormat::Rgb10a2Unorm { 1023.0 } else { 255.0 },
            health,
            luts: HashMap::new(),
            identity_lut,
            style: CanvasStyle::default(),
            masks: HashMap::new(),
            mask_pipeline,
            mask_mip_pipeline,
            tint_bgl,
        }
    }

    /// The mip-chain pipeline for `format` tiles.
    pub fn mip_pipeline(&self, format: wgpu::TextureFormat) -> Option<&wgpu::RenderPipeline> {
        match format {
            FORMAT_HIGH => self.mip_pipeline_high.as_ref(),
            MASK_FORMAT => Some(&self.mask_mip_pipeline),
            _ => Some(&self.mip_pipeline),
        }
    }

    /// Whether document `doc` has been uploaded with this size.
    pub fn has(&self, doc: u64, size: [u32; 2]) -> bool {
        self.docs.get(&doc).is_some_and(|d| d.size == size)
    }

    /// Replace the whole of document `doc` with `size` premultiplied `texels` of `format`, in
    /// `tile`-sided textures. Wrong-sized buffers are ignored; a document that doesn't `fit`
    /// the caller's budget loses its textures instead.
    #[expect(clippy::too_many_arguments, reason = "device, queue and the upload's own parameters")]
    pub fn upload_full(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        doc: u64,
        size: [u32; 2],
        tile: u32,
        format: wgpu::TextureFormat,
        texels: &[u8],
        fits: bool,
    ) {
        if size[0] == 0
            || size[1] == 0
            || texels.len() as u64 != u64::from(size[0]).saturating_mul(u64::from(size[1])).saturating_mul(texel_bytes(format))
            || !self.health.can_present()
        {
            return;
        }
        if !fits {
            self.docs.remove(&doc);
            return;
        }
        if self.docs.get(&doc).is_none_or(|d| d.size != size || d.format != format) {
            let tex = DocTextures::new(device, self, size, tile, format);
            self.docs.insert(doc, tex);
        }
        let Some(d) = self.docs.get(&doc) else { return };
        d.write(queue, [0, 0], size, size[0], texels);
        d.regenerate_mips(device, queue, self, [0, 0, size[0], size[1]]);
    }

    /// Replace a rectangle `origin..origin+size` of an uploaded document with premultiplied texels
    /// in its texture format (`size[0] * size[1]` texels: RGBA8 or RGBA16F). Returns false if the
    /// document isn't uploaded, the rectangle doesn't fit or the buffer has the wrong size.
    pub fn upload_rect(&self, device: &wgpu::Device, queue: &wgpu::Queue, doc: u64, origin: [u32; 2], size: [u32; 2], texels: &[u8]) -> bool {
        if !self.health.can_present() {
            return false;
        }
        let Some(d) = self.docs.get(&doc) else { return false };
        if texels.len() as u64 != size[0] as u64 * size[1] as u64 * texel_bytes(d.format)
            || origin[0].saturating_add(size[0]) > d.size[0]
            || origin[1].saturating_add(size[1]) > d.size[1]
        {
            return false;
        }
        if size[0] == 0 || size[1] == 0 {
            return true;
        }
        d.write(queue, origin, size, size[0], texels);
        d.regenerate_mips(device, queue, self, [origin[0], origin[1], origin[0] + size[0], origin[1] + size[1]]);
        true
    }

    /// Format and GPU bytes (all tiles, all mip levels) of document `doc`'s canvas texture.
    pub fn texture_info(&self, doc: u64) -> Option<(wgpu::TextureFormat, u64)> {
        let d = self.docs.get(&doc)?;
        let bpp = texel_bytes(d.format);
        let bytes = d
            .tiles
            .iter()
            .map(|t| (0..t.levels.len() as u32).map(|l| ((t.rect[2] >> l).max(1) as u64) * ((t.rect[3] >> l).max(1) as u64) * bpp).sum::<u64>())
            .sum();
        Some((d.format, bytes))
    }

    /// Read back level 0 of document `doc`'s canvas texture: its format, size and the stored
    /// (premultiplied) texels as `f32` RGBA, row-major. Waits for the GPU; for tests, benchmarks
    /// and debugging.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn read_texels(&self, device: &wgpu::Device, queue: &wgpu::Queue, doc: u64) -> Option<(wgpu::TextureFormat, [u32; 2], Vec<[f32; 4]>)> {
        if !self.health.can_present() {
            return None;
        }
        let d = self.docs.get(&doc)?;
        let bpp = texel_bytes(d.format);
        let (w, h) = (d.size[0] as usize, d.size[1] as usize);
        let mut out = vec![[0.0f32; 4]; w.checked_mul(h)?];
        for t in &d.tiles {
            let [tx, ty, tw, th] = t.rect;
            let row = (tw as u64 * bpp).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as u64);
            let buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("pc_canvas_readback"),
                size: row * th as u64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("pc_canvas_readback") });
            enc.copy_texture_to_buffer(
                t.texture.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &buf,
                    layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row as u32), rows_per_image: Some(th) },
                },
                wgpu::Extent3d { width: tw, height: th, depth_or_array_layers: 1 },
            );
            queue.submit([enc.finish()]);
            let slice = buf.slice(..);
            slice.map_async(wgpu::MapMode::Read, |_| {});
            if !self.health.wait_present(device, None) {
                return None;
            }
            let data = slice.get_mapped_range().ok()?;
            for y in 0..th as usize {
                let src = data.get(y * row as usize..)?;
                for x in 0..tw as usize {
                    let o = out.get_mut((ty as usize + y) * w + tx as usize + x)?;
                    *o = crate::texels::texel_to_f32(d.format, src.get(x * bpp as usize..(x + 1) * bpp as usize)?);
                }
            }
        }
        Some((d.format, d.size, out))
    }

    /// Write `view`'s uniforms for this frame. `raster_scale` is how many texels per document
    /// pixel the textures drawn for it hold (1 for the document's own textures).
    pub fn prepare_view(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, screen: &ScreenDescriptor, view: &View, raster_scale: f64) {
        if !self.health.can_present() {
            return;
        }
        let mut data = view.uniforms(screen.size_in_pixels, screen.pixels_per_point, self.out_linear, &self.style);
        data[29] = raster_scale as f32;
        let high = self.docs.get(&view.params.doc).is_some_and(|d| d.format == FORMAT_HIGH);
        data[32] = if high || view.params.display > 0 || view.params.hdr.is_some() { self.depth_levels } else { 0.0 };
        let (mode, lod) = filter_mode(data[2] / data[29]);
        // Buckets oversample by at most a quarter octave. Sample level zero with its
        // shared gutter instead of mixing independently generated per-tile mip edges.
        data[8] = if self.pixel_previews.contains(&view.params.doc) {
            3.0
        } else if raster_scale > 1.0 && mode == 0.0 {
            1.0
        } else {
            mode
        };
        data[9] = if raster_scale > 1.0 { 0.0 } else { lod };
        let (bgl, sampler) = (&self.view_bgl, &self.sampler);
        let v = self.views.entry(view.params.view_key).or_insert_with(|| {
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("pc_canvas_view"),
                size: VIEW_UNIFORM_SIZE,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("pc_canvas_view"),
                layout: bgl,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: buffer.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
                ],
            });
            ViewGpu { buffer, bind_group, frame_data: [f32::NAN; VIEW_FLOATS] }
        });
        if v.frame_data != data {
            queue.write_buffer(&v.buffer, 0, &f32_bytes(&data));
            v.frame_data = data;
        }
    }

    /// Draw `view` (prepared this frame): its shadow, then the tiles of `scaled` when the view
    /// was prepared with a raster scale above 1, else the document's own textures.
    pub fn paint_view(&self, info: &egui::PaintCallbackInfo, pass: &mut wgpu::RenderPass<'static>, view: &View, scaled: Option<&DocTextures>) {
        if !self.health.can_present() {
            return;
        }
        let Some(gpu) = self.views.get(&view.params.view_key) else { return };
        let Some(clip) = begin_view(info, pass, gpu) else { return };
        if view.params.shadow {
            pass.set_pipeline(&self.shadow_pipeline);
            pass.draw(0..6, 0..1);
        }
        let scaled = scaled.filter(|_| gpu.frame_data[29] > 1.0);
        let Some(doc) = scaled.or_else(|| self.docs.get(&view.params.doc)) else { return };
        if scaled.is_none() && doc.size != view.params.doc_size {
            return;
        }
        pass.set_pipeline(&self.tile_pipeline);
        pass.set_bind_group(2, self.luts.get(&(view.params.doc, view.params.output)).unwrap_or(&self.identity_lut), &[]);
        draw_tiles(pass, view.camera(info.pixels_per_point), clip, &doc.tiles, gpu.frame_data[29]);
    }

    /// Replace a rectangle of view `view_key`'s selection mask (see [`MaskUpload`]); the mask
    /// covers a `doc_size` document.
    pub fn upload_mask(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, view_key: u64, doc_size: [u32; 2], upload: &MaskUpload) {
        let MaskUpload { origin, size, coverage, written } = upload;
        if !self.health.can_present()
            || size[0] == 0
            || size[1] == 0
            || coverage.len() as u64 != u64::from(size[0]) * u64::from(size[1])
            || origin[0].saturating_add(size[0]) > doc_size[0]
            || origin[1].saturating_add(size[1]) > doc_size[1]
        {
            return;
        }
        if *origin == [0, 0] && *size == doc_size && self.masks.get(&view_key).is_none_or(|m| m.textures.size != doc_size) {
            let tile = DEFAULT_TILE.min(device.limits().max_texture_dimension_2d);
            let textures = DocTextures::new(device, self, doc_size, tile, MASK_FORMAT);
            let tint = init_buffer(device, "pc_mask_tint", &[0; TINT_UNIFORM_SIZE as usize], wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST);
            let tint_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("pc_mask_tint"),
                layout: &self.tint_bgl,
                entries: &[wgpu::BindGroupEntry { binding: 1, resource: tint.as_entire_binding() }],
            });
            self.masks.insert(view_key, MaskTextures { textures, tint, tint_group });
        }
        let Some(mask) = self.masks.get(&view_key).filter(|m| m.textures.size == doc_size) else { return };
        mask.textures.write(queue, *origin, *size, size[0], coverage);
        mask.textures.regenerate_mips(device, queue, self, [origin[0], origin[1], origin[0] + size[0], origin[1] + size[1]]);
        written.store(true, std::sync::atomic::Ordering::Release);
    }

    /// Set view `view_key`'s mask tint: straight-alpha, sRGB-encoded RGBA.
    pub fn write_tint(&self, queue: &wgpu::Queue, view_key: u64, tint: [f32; 4]) {
        if let Some(mask) = self.masks.get(&view_key)
            && self.health.can_present()
        {
            queue.write_buffer(&mask.tint, 0, &f32_bytes(&tint));
        }
    }

    /// Draw the selection mask of `view` (prepared this frame) over what is already painted.
    pub fn paint_mask(&self, info: &egui::PaintCallbackInfo, pass: &mut wgpu::RenderPass<'static>, view: &View) {
        if !self.health.can_present() {
            return;
        }
        let key = view.params.view_key;
        let (Some(gpu), Some(mask)) = (self.views.get(&key), self.masks.get(&key)) else { return };
        if mask.textures.size != view.params.doc_size {
            return;
        }
        let Some(clip) = begin_view(info, pass, gpu) else { return };
        pass.set_pipeline(&self.mask_pipeline);
        pass.set_bind_group(2, &mask.tint_group, &[]);
        draw_tiles(pass, view.camera(info.pixels_per_point), clip, &mask.textures.tiles, 1.0);
    }
}

/// Sets the whole-screen viewport (the scissor does the clipping) and `gpu`'s view uniforms.
/// Returns the clip rect in device pixels, or `None` when nothing of it is on screen.
fn begin_view(info: &egui::PaintCallbackInfo, pass: &mut wgpu::RenderPass<'static>, gpu: &ViewGpu) -> Option<egui::Rect> {
    let [sw, sh] = info.screen_size_px;
    let clip = info.clip_rect_in_pixels();
    if clip.width_px <= 0 || clip.height_px <= 0 || sw == 0 || sh == 0 {
        return None;
    }
    pass.set_viewport(0.0, 0.0, sw as f32, sh as f32, 0.0, 1.0);
    pass.set_scissor_rect(clip.left_px.max(0) as u32, clip.top_px.max(0) as u32, clip.width_px as u32, clip.height_px as u32);
    pass.set_bind_group(0, &gpu.bind_group, &[]);
    let (x, y) = (clip.left_px as f32, clip.top_px as f32);
    Some(egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(clip.width_px as f32, clip.height_px as f32)))
}

/// Draws each tile whose screen bounds meet `clip` with the pipeline already set.
fn draw_tiles(pass: &mut wgpu::RenderPass<'static>, camera: crate::camera::Camera, clip: egui::Rect, tiles: &[Tile], raster_scale: f32) {
    for t in tiles {
        let [tx, ty, tw, th] = t.rect.map(|v| v as f32 / raster_scale);
        let bounds = camera.screen_bounds(egui::Rect::from_min_size(egui::pos2(tx, ty), egui::vec2(tw, th)));
        if bounds.right() < clip.left() || bounds.bottom() < clip.top() || bounds.left() > clip.right() || bounds.top() > clip.bottom() {
            continue;
        }
        pass.set_bind_group(1, &t.bind_group, &[]);
        pass.draw(0..6, 0..1);
    }
}

/// A `size`³ RGBA8 3D texture bound for the canvas shader.
pub fn lut_bind_group(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    bgl: &wgpu::BindGroupLayout,
    size: u32,
    bytes: &[u8],
    format: wgpu::TextureFormat,
) -> wgpu::BindGroup {
    let extent = wgpu::Extent3d { width: size, height: size, depth_or_array_layers: size };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("pc_display_lut"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D3,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo { texture: &texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        bytes,
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(size * texel_bytes(format) as u32), rows_per_image: Some(size) },
        extent,
    );
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("pc_display_lut"),
        layout: bgl,
        entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) }],
    })
}

/// The 2³ identity LUT (unused unless a document has none and `display` is set).
fn identity_lut_bytes() -> Vec<u8> {
    (0..8).flat_map(|i| [if i & 1 != 0 { 255 } else { 0 }, if i & 2 != 0 { 255 } else { 0 }, if i & 4 != 0 { 255 } else { 0 }, 0]).collect()
}

/// A view's selection mask: R8 coverage tiles and the tint they are drawn with.
pub struct MaskTextures {
    pub textures: DocTextures,
    pub tint: wgpu::Buffer,
    pub tint_group: wgpu::BindGroup,
}

pub struct ViewGpu {
    pub buffer: wgpu::Buffer,
    pub bind_group: wgpu::BindGroup,
    pub frame_data: [f32; VIEW_FLOATS],
}

#[derive(Clone)]
pub struct DocTextures {
    pub size: [u32; 2],
    pub format: wgpu::TextureFormat,
    pub tiles: Vec<Tile>,
}

#[derive(Clone)]
pub struct Tile {
    /// Document-pixel rect: x, y, w, h.
    pub rect: [u32; 4],
    pub texture: wgpu::Texture,
    pub levels: Vec<wgpu::TextureView>,
    pub mip_groups: Vec<wgpu::BindGroup>,
    pub bind_group: wgpu::BindGroup,
    pub _uniform: wgpu::Buffer,
}

pub fn uniform_entry(binding: u32, size: u64, vis: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: vis,
        ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: NonZeroU64::new(size) },
        count: None,
    }
}
fn texture_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            multisampled: false,
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
        },
        count: None,
    }
}
fn sampler_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }
}

pub fn f32_bytes(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|f| f.to_ne_bytes()).collect()
}

pub fn pipeline(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::PipelineLayout,
    module: &wgpu::ShaderModule,
    (vs, fs): (&str, &str),
    format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState { module, entry_point: Some(vs), buffers: &[], compilation_options: Default::default() },
        primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleList, ..Default::default() },
        depth_stencil: None,
        multisample: wgpu::MultisampleState { count: 1, mask: !0, alpha_to_coverage_enabled: false },
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(fs),
            targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })],
            compilation_options: Default::default(),
        }),
        multiview_mask: None,
        cache: None,
    })
}

pub(crate) fn mip_count(w: u32, h: u32) -> u32 {
    32 - w.max(h).max(1).leading_zeros()
}

/// Mip levels no larger than this on either side are redrawn whole on every edit rather than just
/// their damage (see [`mip_damage`]). Every corrupted level measured was at most 64 px; this
/// leaves a factor of two.
const WHOLE_MIP_SIDE: u32 = 128;

/// The rect (x0, y0, x1, y1) of a `lw`×`lh` mip level to redraw when the given rect changed in the level
/// above: that damage halved and padded by one texel for odd-size rounding, or the whole level
/// when it is at most [`WHOLE_MIP_SIDE`] on either side. On AMD's Vulkan driver a pass that draws
/// only part of a level of 64 px or less corrupts texels outside its scissor, at the level's
/// top-left (RX 6900 XT, driver 26.8.1; DX12 on the same card is fine). Such a level costs next
/// to nothing to redraw, so this holds for every adapter; the levels after it are smaller still,
/// so the rest of the chain is redrawn whole too.
pub(crate) fn mip_damage([x0, y0, x1, y1]: [u32; 4], lw: u32, lh: u32) -> [u32; 4] {
    if lw.max(lh) <= WHOLE_MIP_SIDE {
        return [0, 0, lw, lh];
    }
    [(x0 / 2).saturating_sub(1), (y0 / 2).saturating_sub(1), (x1.div_ceil(2) + 1).min(lw), (y1.div_ceil(2) + 1).min(lh)]
}

/// A buffer holding `contents`, like `DeviceExt::create_buffer_init` but without its panic when
/// the device was lost (an invalid buffer has no mapped range): the buffer is then just invalid.
pub fn init_buffer(device: &wgpu::Device, label: &str, contents: &[u8], usage: wgpu::BufferUsages) -> wgpu::Buffer {
    let size = (contents.len() as u64).next_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT).max(wgpu::COPY_BUFFER_ALIGNMENT);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size, usage, mapped_at_creation: true });
    if let Ok(mut view) = buffer.slice(..).get_mapped_range_mut()
        && view.len() >= contents.len()
    {
        view.slice(..contents.len()).copy_from_slice(contents);
    }
    buffer.unmap();
    buffer
}

impl DocTextures {
    pub fn new(device: &wgpu::Device, core: &Core, size: [u32; 2], tile: u32, format: wgpu::TextureFormat) -> Self {
        Self::region(device, core, size, tile, format, [0, 0, size[0], size[1]], 0)
    }

    pub fn region(device: &wgpu::Device, core: &Core, size: [u32; 2], tile: u32, format: wgpu::TextureFormat, region: [u32; 4], gutter: u32) -> Self {
        let mut tiles = Vec::new();
        for ty in (region[1]..region[3]).step_by(tile as usize) {
            for tx in (region[0]..region[2]).step_by(tile as usize) {
                let (cw, ch) = (tile.min(region[2] - tx), tile.min(region[3] - ty));
                let (sx, sy) = (tx.saturating_sub(gutter), ty.saturating_sub(gutter));
                let (w, h) = ((tx + cw + gutter).min(size[0]) - sx, (ty + ch + gutter).min(size[1]) - sy);
                let levels_n = mip_count(w, h);
                let texture = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("pc_canvas_tile"),
                    size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                    mip_level_count: levels_n,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING
                        | wgpu::TextureUsages::COPY_DST
                        | wgpu::TextureUsages::COPY_SRC
                        | wgpu::TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                });
                let levels: Vec<_> = (0..levels_n)
                    .map(|l| texture.create_view(&wgpu::TextureViewDescriptor { base_mip_level: l, mip_level_count: Some(1), ..Default::default() }))
                    .collect();
                let mip_groups = levels
                    .iter()
                    .take(levels.len().saturating_sub(1))
                    .map(|view| {
                        device.create_bind_group(&wgpu::BindGroupDescriptor {
                            label: Some("pc_mip"),
                            layout: &core.mip_bgl,
                            entries: &[
                                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(view) },
                                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&core.mip_sampler) },
                            ],
                        })
                    })
                    .collect();
                let full = texture.create_view(&wgpu::TextureViewDescriptor::default());
                let uniform = init_buffer(
                    device,
                    "pc_canvas_tile",
                    &f32_bytes(&[tx as f32, ty as f32, cw as f32, ch as f32, sx as f32, sy as f32, w as f32, h as f32]),
                    wgpu::BufferUsages::UNIFORM,
                );
                let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("pc_canvas_tile"),
                    layout: &core.tile_bgl,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&full) },
                        wgpu::BindGroupEntry { binding: 1, resource: uniform.as_entire_binding() },
                    ],
                });
                tiles.push(Tile { rect: [sx, sy, w, h], texture, levels, mip_groups, bind_group, _uniform: uniform });
            }
        }
        Self { size, format, tiles }
    }

    /// Write `size` pixels at document `origin` from `texels` (in the texture format, row stride
    /// `stride` pixels) into every overlapping tile's level 0.
    pub fn write(&self, queue: &wgpu::Queue, origin: [u32; 2], size: [u32; 2], stride: u32, texels: &[u8]) {
        let bpp = texel_bytes(self.format);
        let (x0, y0, x1, y1) = (origin[0], origin[1], origin[0] + size[0], origin[1] + size[1]);
        for t in &self.tiles {
            let [tx, ty, tw, th] = t.rect;
            let (ix0, iy0, ix1, iy1) = (x0.max(tx), y0.max(ty), x1.min(tx + tw), y1.min(ty + th));
            if ix0 >= ix1 || iy0 >= iy1 {
                continue;
            }
            let offset = ((iy0 - y0) as u64 * stride as u64 + (ix0 - x0) as u64) * bpp;
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &t.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x: ix0 - tx, y: iy0 - ty, z: 0 },
                    aspect: wgpu::TextureAspect::All,
                },
                texels,
                wgpu::TexelCopyBufferLayout { offset, bytes_per_row: Some(stride * bpp as u32), rows_per_image: Some(iy1 - iy0) },
                wgpu::Extent3d { width: ix1 - ix0, height: iy1 - iy0, depth_or_array_layers: 1 },
            );
        }
    }

    /// Rebuild the mip chain inside document rect `r` (x0, y0, x1, y1) with 2×2 box filtering.
    pub fn regenerate_mips(&self, device: &wgpu::Device, queue: &wgpu::Queue, core: &Core, r: [u32; 4]) {
        let Some(mip_pipeline) = core.mip_pipeline(self.format) else { return };
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("pc_mips") });
        self.encode_mips(&mut encoder, mip_pipeline, r);
        queue.submit([encoder.finish()]);
    }

    pub fn encode_mips(&self, encoder: &mut wgpu::CommandEncoder, mip_pipeline: &wgpu::RenderPipeline, r: [u32; 4]) {
        for t in &self.tiles {
            let [tx, ty, tw, th] = t.rect;
            let (mut x0, mut y0, mut x1, mut y1) = (r[0].max(tx), r[1].max(ty), r[2].min(tx + tw), r[3].min(ty + th));
            if x0 >= x1 || y0 >= y1 {
                continue;
            }
            (x0, y0, x1, y1) = (x0 - tx, y0 - ty, x1 - tx, y1 - ty);
            for level in 1..t.levels.len() {
                let (lw, lh) = ((tw >> level).max(1), (th >> level).max(1));
                [x0, y0, x1, y1] = mip_damage([x0, y0, x1, y1], lw, lh);
                let bg = &t.mip_groups[level - 1];
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("pc_mip"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &t.levels[level],
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(mip_pipeline);
                pass.set_bind_group(0, bg, &[]);
                pass.set_scissor_rect(x0, y0, x1 - x0, y1 - y0);
                pass.draw(0..3, 0..1);
            }
        }
    }
}
