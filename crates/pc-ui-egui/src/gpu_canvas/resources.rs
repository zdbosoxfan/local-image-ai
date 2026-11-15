//! GPU resources kept in the renderer's callback resources: the plain canvas, the compositor's
//! encode pipelines, scaled-view frames and Move planes.
use super::*;

pub(super) type EncodePool = Vec<(wgpu::Buffer, Option<(wgpu::TextureView, wgpu::BindGroup)>)>;

pub(super) struct ScaledSource {
    pub(super) doc: photocraft_doc::Document,
    pub(super) encode_srgb: bool,
    pub(super) generation: u64,
    pub(super) dependencies: HashMap<photocraft_doc::LayerId, u64>,
}

pub(super) struct ScaledFrame {
    pub(super) source: u64,
    pub(super) previous: photocraft_doc::Document,
    pub(super) dependencies: HashMap<photocraft_doc::LayerId, u64>,
    pub(super) generation: u64,
    pub(super) scale: f64,
    pub(super) rect: photocraft_geom::Rect,
    pub(super) textures: DocTextures,
    pub(super) projection: scaled_view::cpu::ProjectionCache,
    /// The exact generation/scale/region stored here could not be projected; show 1x.
    pub(super) projection_failed: bool,
    // Base and scaled surfaces share layer IDs but have different pixels. Each
    // view must retain its own upload cache instead of evicting the 1x pages.
    pub(super) compositor: Option<photocraft_gpu::Compositor>,
    pub(super) uploads: u64,
    pub(super) rebuilds: u64,
}

/// The plain canvas ([`Core`]) plus the wgpu layer compositor that renders into its textures,
/// the scaled vector views and the Move tool's planes.
pub(super) struct Resources {
    pub(super) core: Core,
    pub(super) scaled_sources: HashMap<u64, ScaledSource>,
    pub(super) scaled_frames: HashMap<u64, ScaledFrame>,
    /// Pipeline construction is device-wide; a document refusal must not poison it.
    pub(super) scaled_compositor_failed: Option<photocraft_gpu::Unsupported>,
    #[cfg(test)]
    pub(super) scaled_compositor_creations: u64,
    #[cfg(test)]
    pub(super) scaled_projection_attempts: u64,
    pub(super) encode_pool: EncodePool,
    pub(super) retry_cpu: bool,
    pub(super) move_plane_pipeline: wgpu::RenderPipeline,
    pub(super) move_final_pipeline: wgpu::RenderPipeline,
    pub(super) move_format: wgpu::TextureFormat,
    pub(super) move_frames: HashMap<u64, MoveFrame>,
    /// `encode_pipeline` for `Rgba16Float` tiles (when the adapter supports them).
    pub(super) encode_pipeline_high: Option<wgpu::RenderPipeline>,
    /// The wgpu layer compositor (created on first use).
    pub(super) compositor: Option<photocraft_gpu::Compositor>,
    /// Why the wgpu compositor couldn't be created (then the CPU compositor is used).
    pub(super) compositor_failed: Option<photocraft_gpu::Unsupported>,
    /// GPU memory the compositor may hold (`None`: its default), and the document area the
    /// view shows; applied before every composite.
    pub(super) compositor_budget: Option<u64>,
    pub(super) compositor_focus: Option<photocraft_geom::Rect>,
    pub(super) encode_bgl: wgpu::BindGroupLayout,
    pub(super) encode_pipeline: wgpu::RenderPipeline,
    /// Signatures belong to their renderer resources, including identity transforms (mode 0).
    pub(super) display_lut_signatures: HashMap<(u64, u32), (u64, u8)>,
}

/// Closed views must stop taking a share of the live compositors' cache budget.
pub(super) fn rebalance_view_budgets(res: &mut Resources) {
    let Some(budget) = res.compositor_budget else { return };
    let share = budget / (res.scaled_frames.len() as u64 + 1);
    if let Some(compositor) = &mut res.compositor {
        compositor.set_memory_budget(share);
    }
    for frame in res.scaled_frames.values_mut() {
        if let Some(compositor) = &mut frame.compositor {
            compositor.set_memory_budget(share);
        }
    }
}

pub(super) fn clear_move_resources(res: &mut Resources) {
    for (key, frame) in res.move_frames.drain() {
        for view in frame.view_keys {
            res.core.views.remove(&view);
        }
        res.core.views.remove(&key);
    }
}

pub(super) struct MoveFrame {
    pub(super) size: [u32; 2],
    pub(super) view: wgpu::TextureView,
    pub(super) bind_group: wgpu::BindGroup,
    pub(super) sources: Vec<u64>,
    pub(super) view_keys: Vec<u64>,
}

impl Resources {
    pub(super) fn new(device: &wgpu::Device, queue: &wgpu::Queue, target: wgpu::TextureFormat, high: bool, health: DeviceHealth) -> Self {
        let core = Core::new(device, queue, target, high, health);
        let move_format = if high { FORMAT_HIGH } else { FORMAT };
        let (layout, module) = (&core.canvas_layout, &core.canvas_module);
        let move_plane_pipeline = pipeline(device, "pc_move_plane", layout, module, ("vs_tile", "fs_plane"), move_format, Some(PREMULTIPLIED_OVER));
        let move_final_pipeline = pipeline(device, "pc_move_final", layout, module, ("vs_move", "fs_move"), target, None);
        // Compositor output (straight RGBA32F chunk) -> premultiplied RGBA8 display tile.
        let encode_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pc_encode"),
            source: wgpu::ShaderSource::Wgsl(li_gpu::wgsl::source(ENCODE_WGSL).into()),
        });
        let unfilterable = wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                multisampled: false,
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
            },
            count: None,
        };
        let encode_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pc_encode"),
            entries: &[unfilterable, uniform_entry(1, 16, wgpu::ShaderStages::FRAGMENT)],
        });
        let encode_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pc_encode"),
            bind_group_layouts: &[Some(&encode_bgl)],
            immediate_size: 0,
        });
        let encode_pipeline = pipeline(device, "pc_encode", &encode_layout, &encode_module, ("vs", "fs"), FORMAT, None);
        let encode_pipeline_high = high.then(|| pipeline(device, "pc_encode_16f", &encode_layout, &encode_module, ("vs", "fs"), FORMAT_HIGH, None));
        Self {
            core,
            scaled_sources: HashMap::new(),
            scaled_frames: HashMap::new(),
            scaled_compositor_failed: None,
            #[cfg(test)]
            scaled_compositor_creations: 0,
            #[cfg(test)]
            scaled_projection_attempts: 0,
            encode_pool: Vec::new(),
            retry_cpu: false,
            move_plane_pipeline,
            move_final_pipeline,
            move_format,
            move_frames: HashMap::new(),
            encode_pipeline_high,
            compositor: None,
            compositor_failed: None,
            compositor_budget: None,
            compositor_focus: None,
            encode_bgl,
            encode_pipeline,
            display_lut_signatures: HashMap::new(),
        }
    }

    /// The pipeline encoding compositor output into a `format` tile.
    pub(super) fn encode_pipeline(&self, format: wgpu::TextureFormat) -> Option<&wgpu::RenderPipeline> {
        if format == FORMAT_HIGH { self.encode_pipeline_high.as_ref() } else { Some(&self.encode_pipeline) }
    }
}
