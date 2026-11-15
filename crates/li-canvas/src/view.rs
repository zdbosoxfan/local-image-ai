//! One document view: its camera, shader uniforms and the paint callback of [`crate::Canvas`].
use eframe::egui_wgpu::{CallbackResources, CallbackTrait, ScreenDescriptor};

use crate::camera::Camera;
use crate::gpu::Core;
use crate::{CanvasStyle, MaskUpload, VIEW_FLOATS, ViewParams, wgpu};

/// A view drawn into `rect` (egui points).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub rect: egui::Rect,
    pub params: ViewParams,
}

/// Sampling mode: 0 trilinear, 1 bilinear, 2 anti-aliased nearest.
pub fn filter_mode(scale: f32) -> (f32, f32) {
    if scale < 0.999 {
        (0.0, (-scale.log2()).max(0.0))
    } else if (scale - scale.round()).abs() < 1e-3 || scale >= 2.0 {
        (2.0, 0.0)
    } else {
        (1.0, 0.0)
    }
}

impl View {
    pub fn camera(&self, ppp: f32) -> Camera {
        let p = &self.params;
        Camera::new(self.rect, p.zoom, p.center, p.flip, p.rotation).device_pixels(ppp)
    }

    /// Shared device mapping, including legacy pixel-aligned upright placement.
    pub fn placement(&self, ppp: f32) -> ([f32; 2], f32) {
        let camera = self.camera(ppp);
        let origin = camera.origin();
        ([origin.x, origin.y], camera.scale())
    }

    pub fn uniforms(&self, screen: [u32; 2], ppp: f32, out_linear: bool, style: &CanvasStyle) -> [f32; VIEW_FLOATS] {
        let p = &self.params;
        let (origin, scale) = self.placement(ppp);
        let [sin, cos] = self.camera(ppp).sin_cos();
        let (mode, lod) = filter_mode(scale);
        let grid = if p.pixel_grid && p.zoom >= 8.0 { 0.16 } else { 0.0 };
        let square = if style.checker_square > 0.0 { (style.checker_square * ppp).round().max(1.0) } else { 0.0 };
        let (l, d, g) = (style.checker_light, style.checker_dark, style.gamut_color);
        // 32-bit preview: linear-light gain 2^exposure (0 = off) and 1 / gamma.
        let (gain, inv_gamma) = match p.hdr {
            Some([e, gm]) if e.is_finite() && gm.is_finite() && gm > 0.0 => (2f32.powf(e.clamp(-20.0, 20.0)), 1.0 / gm.max(0.01)),
            _ => (0.0, 1.0),
        };
        [
            screen[0] as f32,
            screen[1] as f32,
            scale,
            ppp,
            origin[0],
            origin[1],
            p.doc_size[0] as f32,
            p.doc_size[1] as f32,
            mode,
            lod,
            grid,
            square,
            (self.rect.min.x * ppp).round(),
            (self.rect.min.y * ppp).round(),
            p.display as f32,
            if out_linear { 1.0 } else { 0.0 },
            l[0],
            l[1],
            l[2],
            style.gamut_opacity,
            d[0],
            d[1],
            d[2],
            gain,
            g[0],
            g[1],
            g[2],
            inv_gamma,
            if p.flip { -1.0 } else { 1.0 },
            1.0,
            sin,
            cos,
            0.0,
            0.0,
            0.0,
            0.0,
        ]
    }
}

/// Draws a [`View`] of a [`crate::Canvas`] document.
pub(crate) struct ViewCallback(pub(crate) View);

impl CallbackTrait for ViewCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        screen: &ScreenDescriptor,
        _encoder: &mut wgpu::CommandEncoder,
        resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        if let Some(core) = resources.get_mut::<Core>() {
            core.prepare_view(device, queue, screen, &self.0, 1.0);
        }
        Vec::new()
    }

    fn paint(&self, info: egui::PaintCallbackInfo, pass: &mut wgpu::RenderPass<'static>, resources: &CallbackResources) {
        if let Some(core) = resources.get::<Core>() {
            core.paint_view(&info, pass, &self.0, None);
        }
    }
}

/// Draws the selection mask of a view, uploading its new coverage first.
pub(crate) struct MaskCallback {
    pub(crate) view: View,
    pub(crate) tint: [f32; 4],
    pub(crate) upload: Option<MaskUpload>,
}

impl CallbackTrait for MaskCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        screen: &ScreenDescriptor,
        _encoder: &mut wgpu::CommandEncoder,
        resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        if let Some(core) = resources.get_mut::<Core>() {
            core.prepare_view(device, queue, screen, &self.view, 1.0);
            if let Some(upload) = &self.upload {
                core.upload_mask(device, queue, self.view.params.view_key, self.view.params.doc_size, upload);
            }
            core.write_tint(queue, self.view.params.view_key, self.tint);
        }
        Vec::new()
    }

    fn paint(&self, info: egui::PaintCallbackInfo, pass: &mut wgpu::RenderPass<'static>, resources: &CallbackResources) {
        if let Some(core) = resources.get::<Core>() {
            core.paint_mask(&info, pass, &self.view);
        }
    }
}
