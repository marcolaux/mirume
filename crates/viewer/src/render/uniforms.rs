//! GPU uniform structs, pane slot types, shader/pipeline creation, and buffer/texture helpers.

use bytemuck::{Pod, Zeroable};

use crate::model::{CompareMode, ViewerDiagnostics};

use super::WGSL;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(super) struct Uniforms {
    pub(super) rect: [f32; 4],
    pub(super) viewport_mode: [f32; 4],
    pub(super) background: [f32; 4],
    pub(super) placeholder: [f32; 4],
    /// `[zoom_scale, focus_peaking_strength, pixel_grid_enabled (0/1), backdrop_alpha (0..=1)]`
    pub(super) diag_params: [f32; 4],
    /// `[flags (bit 0 = focus peaking, bit 1 = clipping), active_zones_mask, loupe_mode (0..=3), 0]`
    pub(super) diag_flags: [u32; 4],
    /// `[mag_center_x, mag_center_y, mag_radius_px, mag_block_px]`
    pub(super) mag_circle: [f32; 4],
    /// `[mag_norm_u, mag_norm_v, mag_uv_step_x, mag_uv_step_y]`
    pub(super) mag_sample: [f32; 4],
    /// Interactive crop / straighten silhouette preview:
    /// `[cos(-angle), sin(-angle), active (0/1), outside_crop_dim]`.
    pub(super) crop_rot: [f32; 4],
    /// Effective crop bounds `[x0, y0, x1, y1]` in unrotated image UV space.
    pub(super) crop_rect_uv: [f32; 4],
}

impl Uniforms {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn from_diag(
        rect: [f32; 4],
        vp_w: f32,
        vp_h: f32,
        mode: f32,
        orient: u16,
        background: [f32; 4],
        placeholder: [f32; 4],
        zoom_scale: f32,
        diag: ViewerDiagnostics,
    ) -> Self {
        let flags = u32::from(diag.focus_peaking) | (u32::from(diag.clipping_warning) << 1);
        Self {
            rect,
            viewport_mode: [vp_w, vp_h, mode, f32::from(orient)],
            background,
            placeholder,
            diag_params: [
                zoom_scale.max(1e-4),
                diag.focus_peaking_strength.clamp(0.0, 1.0),
                if diag.pixel_grid { 1.0 } else { 0.0 },
                1.0,
            ],
            diag_flags: [flags, u32::from(diag.active_zones_mask & 0x07FF), 0, 0],
            mag_circle: [0.0; 4],
            mag_sample: [0.0; 4],
            crop_rot: [1.0, 0.0, 0.0, 1.0],
            crop_rect_uv: [0.0, 0.0, 1.0, 1.0],
        }
    }

    pub(super) fn with_loupe_border(mut self) -> Self {
        self.diag_flags[2] = 1;
        self
    }

    pub(super) fn with_magnifier_circle(
        mut self,
        mode: u32,
        mag_circle: [f32; 4],
        mag_sample: [f32; 4],
    ) -> Self {
        self.diag_flags[2] = mode;
        self.mag_circle = mag_circle;
        self.mag_sample = mag_sample;
        self
    }

    pub(super) fn with_backdrop_alpha(mut self, alpha: f32) -> Self {
        self.diag_params[3] = if alpha.is_finite() { alpha.clamp(0.0, 1.0) } else { 1.0 };
        self
    }

    pub(super) fn with_crop_preview(mut self, preview: Option<([f32; 4], [f32; 4])>) -> Self {
        if let Some((rot, rect_uv)) = preview {
            self.crop_rot = rot;
            self.crop_rect_uv = rect_uv;
        }
        self
    }
}

/// Per-pane uniform buffers and prepared draw commands so concurrent panes
/// (e.g. Fit + 200% Detail) never overwrite each other's GPU state.
pub(super) struct PaneSlot {
    pub(super) primary_uniforms: wgpu::Buffer,
    pub(super) after_uniforms: wgpu::Buffer,
    pub(super) loupe_uniforms: wgpu::Buffer,
    pub(super) bg_uniforms: wgpu::Buffer,
    pub(super) bg_bind: wgpu::BindGroup,
    pub(super) multi_uniforms: Vec<wgpu::Buffer>,
    pub(super) prepared: Option<PreparedPane>,
}

pub(super) struct PreparedLoupe {
    pub(super) sub_rect: [f32; 4],
    pub(super) bind: wgpu::BindGroup,
}

pub(super) struct PreparedMultiTile {
    pub(super) sub_rect: [f32; 4],
    pub(super) bind: wgpu::BindGroup,
}

pub(super) struct PreparedPane {
    pub(super) viewport_rect: [f32; 4],
    pub(super) compare: CompareMode,
    /// Image-space split divider X coordinate (relative to viewport_rect[0]) for
    /// `CompareMode::Split`, keeping the wipe glued to the image during pan/zoom.
    pub(super) split_x_local_px: Option<f32>,
    pub(super) primary_bind: wgpu::BindGroup,
    pub(super) after_bind: Option<wgpu::BindGroup>,
    pub(super) video_bind: Option<wgpu::BindGroup>,
    pub(super) side_by_side_rects: Option<([f32; 4], [f32; 4])>,
    pub(super) loupe: Option<PreparedLoupe>,
    pub(super) multi_tiles: Vec<PreparedMultiTile>,
}

pub(super) fn create_viewer_pipeline(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("viewer"),
        source: wgpu::ShaderSource::Wgsl(WGSL.into()),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("viewer"),
        layout: None,
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs"),
            buffers: &[],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs"),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

pub(super) fn create_viewer_sampler(device: &wgpu::Device) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("viewer preview"),
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        ..Default::default()
    })
}

pub(super) fn viewport_scissor(vp: [f32; 4]) -> (u32, u32, u32, u32) {
    let x = if vp[0].is_finite() { vp[0].max(0.0) as u32 } else { 0 };
    let y = if vp[1].is_finite() { vp[1].max(0.0) as u32 } else { 0 };
    let w = if vp[2].is_finite() { vp[2].max(0.0) as u32 } else { 0 };
    let h = if vp[3].is_finite() { vp[3].max(0.0) as u32 } else { 0 };
    (x, y, w, h)
}

pub(super) fn make_uniform_buffer(device: &wgpu::Device, label: &str) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: std::mem::size_of::<Uniforms>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

pub(super) fn make_pane_slot(
    device: &wgpu::Device,
    pipeline: &wgpu::RenderPipeline,
    sampler: &wgpu::Sampler,
    fallback_tex: &wgpu::Texture,
) -> PaneSlot {
    let primary_uniforms = make_uniform_buffer(device, "viewer pane primary uniforms");
    let after_uniforms = make_uniform_buffer(device, "viewer pane after uniforms");
    let loupe_uniforms = make_uniform_buffer(device, "viewer pane loupe uniforms");
    let bg_uniforms = make_uniform_buffer(device, "viewer pane bg uniforms");
    let bg_bind = make_bind_group(device, pipeline, &bg_uniforms, sampler, fallback_tex);
    PaneSlot {
        primary_uniforms,
        after_uniforms,
        loupe_uniforms,
        bg_uniforms,
        bg_bind,
        multi_uniforms: Vec::new(),
        prepared: None,
    }
}

pub(super) fn upload_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> wgpu::Texture {
    let size = wgpu::Extent3d { width, height, depth_or_array_layers: 1 };
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("viewer preview"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 4),
            rows_per_image: Some(height),
        },
        size,
    );
    tex
}

pub(super) fn make_bind_group(
    device: &wgpu::Device,
    pipeline: &wgpu::RenderPipeline,
    uniforms: &wgpu::Buffer,
    sampler: &wgpu::Sampler,
    texture: &wgpu::Texture,
) -> wgpu::BindGroup {
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("viewer"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: uniforms.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
        ],
    })
}

pub(super) fn srgb_u8_to_linear(v: u8) -> f32 {
    let c = f32::from(v) / 255.0;
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

pub(super) fn orient_uv_cpu(uv: [f32; 2], orient: u16) -> [f32; 2] {
    let [u, v] = [uv[0].clamp(0.0, 1.0), uv[1].clamp(0.0, 1.0)];
    match orient {
        2 => [1.0 - u, v],
        3 => [1.0 - u, 1.0 - v],
        4 => [u, 1.0 - v],
        5 => [v, u],
        6 => [v, 1.0 - u],
        7 => [1.0 - v, 1.0 - u],
        8 => [1.0 - v, u],
        _ => [u, v],
    }
}
