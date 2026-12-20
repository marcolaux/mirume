//! Pure-WGSL compute + CPU `BrushRaster` (`256²` CoW `TileMask`, `StrokeTail`
//! incremental dirty-rect updates, `BrushPressure` size/flow curves, eraser mode).

use bytemuck::{Pod, Zeroable};
use mirume_gpu::wgpu;

use crate::recipe::{BrushPressure, BrushStroke, BrushStrokes};
use crate::tiles::TileMask;

pub(crate) const BRUSH_WGSL: &str = include_str!("shaders/brush.wgsl");

/// Maximum long-edge rasterization resolution matching Swift `BrushRaster.maxLongEdge`.
pub const MAX_BRUSH_LONG_EDGE: u32 = 2048;

/// Exclusive pixel dirty rectangle `[x0, y0, x1, y1)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirtyRect {
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
}

impl DirtyRect {
    pub fn width(self) -> u32 {
        self.x1.saturating_sub(self.x0)
    }

    pub fn height(self) -> u32 {
        self.y1.saturating_sub(self.y0)
    }

    pub fn is_empty(self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }

    pub fn union(self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        Self {
            x0: self.x0.min(other.x0),
            y0: self.y0.min(other.y0),
            x1: self.x1.max(other.x1),
            y1: self.y1.max(other.y1),
        }
    }
}

/// One interpolated brush position along a stroke path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BrushDab {
    pub x: f64,
    pub y: f64,
    pub pressure: f64,
}

/// Continuation cursor for incremental 120 Hz stroke painting.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StrokeTail {
    pub last_point: BrushDab,
    /// Remaining path distance (pixels) before the next dab lands.
    pub due: f64,
    /// Number of stroke vertices already consumed.
    pub point_count: usize,
}

/// Packed GPU dab descriptor shared identically between CPU and WGSL (`brush.wgsl`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct GpuBrushDab {
    /// `[cx_px, cy_px, radius_px, inner_px]`
    pub geom: [f32; 4],
    /// `[flow (0..1), erase (0 or 1), inv_span, 0.0]`
    pub style: [f32; 4],
}

impl GpuBrushDab {
    pub fn new(cx: f32, cy: f32, radius: f32, hardness: f32, flow: f32, erase: bool) -> Self {
        let r = radius.max(0.75);
        let h = hardness.clamp(0.0, 0.98);
        let inner = r * h;
        let inv_span = 1.0 / (r - inner).max(1e-6);
        Self {
            geom: [cx, cy, r, inner],
            style: [flow.clamp(0.0, 1.0), if erase { 1.0 } else { 0.0 }, inv_span, 0.0],
        }
    }

    /// Bounding dirty rectangle clamped to `[0..width) × [0..height)`.
    pub fn bounds(&self, width: u32, height: u32) -> Option<DirtyRect> {
        if width == 0 || height == 0 {
            return None;
        }
        let r = f64::from(self.geom[2]);
        let cx = f64::from(self.geom[0]);
        let cy = f64::from(self.geom[1]);
        let x0 = (cx - r).floor().max(0.0) as i64;
        let y0 = (cy - r).floor().max(0.0) as i64;
        let x1 = ((cx + r).ceil() + 1.0).min(f64::from(width)) as i64;
        let y1 = ((cy + r).ceil() + 1.0).min(f64::from(height)) as i64;
        if x0 >= x1 || y0 >= y1 || x0 >= i64::from(width) || y0 >= i64::from(height) {
            return None;
        }
        Some(DirtyRect {
            x0: x0.max(0) as u32,
            y0: y0.max(0) as u32,
            x1: x1.clamp(0, i64::from(width)) as u32,
            y1: y1.clamp(0, i64::from(height)) as u32,
        })
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub(crate) struct BrushUniforms {
    dirty_rect: [u32; 4],
    size_count: [u32; 4],
}

/// Computes segment-walk dab spacing in pixels: `max(radius_px * 0.2, 1.0)`.
#[inline]
pub fn dab_spacing_px(radius_px: f64) -> f64 {
    (radius_px * 0.2).max(1.0)
}

/// Generates GPU/CPU-shared dab stamps for a stroke (or its newly appended tail),
/// returning `(dabs, new_tail, union_dirty_rect)`.
pub fn generate_stroke_dabs(
    stroke: &BrushStroke,
    width: u32,
    height: u32,
    continuing: Option<StrokeTail>,
) -> (Vec<GpuBrushDab>, Option<StrokeTail>, Option<DirtyRect>) {
    let count = stroke.points.len();
    if count == 0 || width == 0 || height == 0 {
        return (Vec::new(), continuing, None);
    }

    let w_f = f64::from(width);
    let h_f = f64::from(height);
    let long = w_f.max(h_f);
    let hard = (stroke.hardness / 100.0).clamp(0.0, 0.98) as f32;

    let radius_for = |pressure: f64| -> f64 {
        let r = if stroke.pressure_sizes {
            stroke.radius * BrushPressure::size(pressure)
        } else {
            stroke.radius
        };
        (r * long).max(0.75)
    };

    let flow_for = |pressure: f64| -> f32 {
        let f = if stroke.pressure_flows {
            stroke.flow * BrushPressure::flow(pressure)
        } else {
            stroke.flow
        };
        (f / 100.0).clamp(0.0, 1.0) as f32
    };

    let point_at = |i: usize| -> BrushDab {
        let p = stroke.points[i];
        BrushDab {
            x: p.x * w_f,
            y: p.y * h_f,
            pressure: stroke.pressure_at(i),
        }
    };

    let mut dabs = Vec::new();
    let mut dirty: Option<DirtyRect> = None;
    let mut push_dab = |dab: BrushDab| {
        let r = radius_for(dab.pressure) as f32;
        let flow = flow_for(dab.pressure);
        let gpu_dab = GpuBrushDab::new(dab.x as f32, dab.y as f32, r, hard, flow, stroke.is_eraser);
        if let Some(b) = gpu_dab.bounds(width, height) {
            dirty = Some(match dirty {
                Some(prev) => prev.union(b),
                None => b,
            });
        }
        dabs.push(gpu_dab);
    };

    let (mut last, mut due, start_index) = match continuing {
        Some(tail) if tail.point_count > 0 && tail.point_count <= count => {
            (tail.last_point, tail.due, tail.point_count)
        }
        _ => {
            let first = point_at(0);
            push_dab(first);
            let due0 = dab_spacing_px(radius_for(first.pressure));
            (first, due0, 1usize)
        }
    };

    for i in start_index..count {
        let next = point_at(i);
        let dx = next.x - last.x;
        let dy = next.y - last.y;
        let dp = next.pressure - last.pressure;
        let length = (dx * dx + dy * dy).hypot(0.0);
        let mut t = due;
        if length > 1e-9 {
            while t <= length {
                let f = t / length;
                let dab = BrushDab {
                    x: last.x + dx * f,
                    y: last.y + dy * f,
                    pressure: (last.pressure + dp * f).clamp(0.0, 1.0),
                };
                push_dab(dab);
                t += dab_spacing_px(radius_for(dab.pressure));
            }
            due = t - length;
        }
        last = next;
    }

    let next_tail = StrokeTail {
        last_point: last,
        due,
        point_count: count,
    };
    (dabs, Some(next_tail), dirty)
}

/// Stamps a slice of [`GpuBrushDab`] directly into a `256²` CoW [`TileMask`]
/// strictly inside `dirty`, leaving untouched `256²` tiles `Arc`-shared.
pub fn stamp_dabs_into_tile_mask(mask: &mut TileMask, dabs: &[GpuBrushDab], dirty: DirtyRect) {
    if dabs.is_empty() || dirty.is_empty() {
        return;
    }
    let w = mask.width();
    let h = mask.height();
    let x0 = dirty.x0.min(w);
    let y0 = dirty.y0.min(h);
    let x1 = dirty.x1.min(w);
    let y1 = dirty.y1.min(h);

    for py in y0..y1 {
        let fy = py as f32 + 0.5;
        for px in x0..x1 {
            let fx = px as f32 + 0.5;
            let mut cov = mask.get(px, py);
            let mut touched = false;
            for dab in dabs {
                let dx = fx - dab.geom[0];
                let dy = fy - dab.geom[1];
                let r = dab.geom[2];
                let d2 = dx * dx + dy * dy;
                if d2 >= r * r {
                    continue;
                }
                touched = true;
                let inner = dab.geom[3];
                let a = if d2 <= inner * inner {
                    1.0f32
                } else {
                    let d = d2.sqrt();
                    let t = (1.0 - (d - inner) * dab.style[2]).clamp(0.0, 1.0);
                    t * t * (3.0 - 2.0 * t)
                };
                let amount = a * dab.style[0];
                if dab.style[1] > 0.5 {
                    cov *= 1.0 - amount;
                } else {
                    cov += (1.0 - cov) * amount;
                }
            }
            if touched {
                mask.set(px, py, cov.clamp(0.0, 1.0));
            }
        }
    }
}

/// Rasterizes all `BrushStrokes` on CPU into a `256²` CoW [`TileMask`].
pub fn rasterize_strokes_cpu(strokes: &BrushStrokes, width: u32, height: u32) -> TileMask {
    let mut mask = TileMask::filled(width, height, 0.0);
    for stroke in &strokes.strokes {
        let _ = rasterize_stroke_tail_cpu(stroke, &mut mask, None);
    }
    mask
}

/// Incrementally rasterizes a stroke (or its newly appended tail) into an existing
/// `256²` CoW [`TileMask`], modifying ONLY touched tiles inside the dirty rectangle.
pub fn rasterize_stroke_tail_cpu(
    stroke: &BrushStroke,
    mask: &mut TileMask,
    tail: Option<StrokeTail>,
) -> (Option<StrokeTail>, Option<DirtyRect>) {
    let (dabs, next_tail, dirty) = generate_stroke_dabs(stroke, mask.width(), mask.height(), tail);
    if let Some(rect) = dirty {
        stamp_dabs_into_tile_mask(mask, &dabs, rect);
    }
    (next_tail, dirty)
}

/// Unpacks a [`TileMask`] into a flat row-major `Vec<f32>` (`width * height`).
pub fn tile_mask_to_vec(mask: &TileMask) -> Vec<f32> {
    let w = mask.width();
    let h = mask.height();
    let mut out = vec![0.0f32; w as usize * h as usize];
    for y in 0..h {
        let row = y as usize * w as usize;
        for x in 0..w {
            out[row + x as usize] = mask.get(x, y);
        }
    }
    out
}

/// Pure-WGSL compute brush rasterizer maintaining a persistent GPU `R32Float`
/// coverage texture with scissored dirty-rect incremental `append_tail` updates.
pub struct BrushGpuRasterizer {
    stamp_pipe: wgpu::ComputePipeline,
    clear_pipe: wgpu::ComputePipeline,
    uniform_buf: wgpu::Buffer,
    dab_buf: wgpu::Buffer,
    dab_capacity: usize,
    coverage_tex: wgpu::Texture,
    scratch_tex: wgpu::Texture,
    width: u32,
    height: u32,
}

impl BrushGpuRasterizer {
    pub fn new(device: &wgpu::Device, width: u32, height: u32) -> Self {
        let w = width.max(1);
        let h = height.max(1);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("brush.wgsl"),
            source: wgpu::ShaderSource::Wgsl(BRUSH_WGSL.into()),
        });
        let stamp_pipe = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("brush stamp_dabs"),
            layout: None,
            module: &module,
            entry_point: Some("stamp_dabs"),
            compilation_options: Default::default(),
            cache: None,
        });
        let clear_pipe = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("brush clear_mask"),
            layout: None,
            module: &module,
            entry_point: Some("clear_mask"),
            compilation_options: Default::default(),
            cache: None,
        });
        let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("brush uniforms"),
            size: std::mem::size_of::<BrushUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let dab_capacity = 256usize;
        let dab_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("brush dabs"),
            size: (dab_capacity * std::mem::size_of::<GpuBrushDab>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let coverage_tex = make_r32f_tex(device, "brush coverage", w, h);
        let scratch_tex = make_r32f_tex(device, "brush scratch", w, h);

        Self {
            stamp_pipe,
            clear_pipe,
            uniform_buf,
            dab_buf,
            dab_capacity,
            coverage_tex,
            scratch_tex,
            width: w,
            height: h,
        }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn texture(&self) -> &wgpu::Texture {
        &self.coverage_tex
    }

    pub fn texture_view(&self) -> wgpu::TextureView {
        self.coverage_tex.create_view(&wgpu::TextureViewDescriptor::default())
    }

    pub fn resize(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        let w = width.max(1);
        let h = height.max(1);
        if self.width == w && self.height == h {
            return;
        }
        self.width = w;
        self.height = h;
        self.coverage_tex = make_r32f_tex(device, "brush coverage", w, h);
        self.scratch_tex = make_r32f_tex(device, "brush scratch", w, h);
    }

    /// Clears the GPU brush coverage texture to `0.0`.
    pub fn clear(&self, device: &wgpu::Device, queue: &wgpu::Queue) {
        let uniforms = BrushUniforms {
            dirty_rect: [0, 0, self.width, self.height],
            size_count: [self.width, self.height, 0, 0],
        };
        queue.write_buffer(&self.uniform_buf, 0, bytemuck::bytes_of(&uniforms));
        let cov_view = self.coverage_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("brush clear bg"),
            layout: &self.clear_pipe.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.uniform_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&cov_view) },
            ],
        });
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("brush clear") });
        {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("brush clear"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.clear_pipe);
            pass.set_bind_group(0, &bg, &[]);
            pass.dispatch_workgroups(self.width.div_ceil(16), self.height.div_ceil(16), 1);
        }
        queue.submit([enc.finish()]);
    }

    /// Clears and rasterizes a full [`BrushStrokes`] list on the GPU.
    pub fn rasterize_strokes(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        strokes: &BrushStrokes,
    ) {
        self.clear(device, queue);
        let mut all_dabs = Vec::new();
        let mut dirty: Option<DirtyRect> = None;
        for stroke in &strokes.strokes {
            let (dabs, _, rect) = generate_stroke_dabs(stroke, self.width, self.height, None);
            all_dabs.extend(dabs);
            if let Some(r) = rect {
                dirty = Some(match dirty {
                    Some(prev) => prev.union(r),
                    None => r,
                });
            }
        }
        if let Some(rect) = dirty {
            self.dispatch_dabs(device, queue, &all_dabs, rect);
        }
    }

    /// Incrementally stamps newly appended points of `stroke` into the persistent
    /// GPU coverage texture, dispatching ONLY workgroups covering the dirty rect.
    pub fn append_tail(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        stroke: &BrushStroke,
        tail: Option<StrokeTail>,
    ) -> (Option<StrokeTail>, Option<DirtyRect>) {
        let (dabs, next_tail, dirty) = generate_stroke_dabs(stroke, self.width, self.height, tail);
        if let Some(rect) = dirty {
            self.dispatch_dabs(device, queue, &dabs, rect);
        }
        (next_tail, dirty)
    }

    fn dispatch_dabs(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        dabs: &[GpuBrushDab],
        dirty: DirtyRect,
    ) {
        if dabs.is_empty() || dirty.is_empty() {
            return;
        }
        if dabs.len() > self.dab_capacity {
            self.dab_capacity = dabs.len().next_power_of_two();
            self.dab_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("brush dabs"),
                size: (self.dab_capacity * std::mem::size_of::<GpuBrushDab>()) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        let uniforms = BrushUniforms {
            dirty_rect: [dirty.x0, dirty.y0, dirty.x1, dirty.y1],
            size_count: [self.width, self.height, dabs.len() as u32, 0],
        };
        queue.write_buffer(&self.uniform_buf, 0, bytemuck::bytes_of(&uniforms));
        queue.write_buffer(&self.dab_buf, 0, bytemuck::cast_slice(dabs));

        let in_view = self.coverage_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let out_view = self.scratch_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("brush stamp bg"),
            layout: &self.stamp_pipe.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.uniform_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: self.dab_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&in_view) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&out_view) },
            ],
        });

        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("brush stamp") });
        {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("brush stamp"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.stamp_pipe);
            pass.set_bind_group(0, &bg, &[]);
            pass.dispatch_workgroups(dirty.width().div_ceil(16), dirty.height().div_ceil(16), 1);
        }
        // Copy only the scissored dirty rect back into `coverage_tex` so untouched
        // regions remain preserved for subsequent incremental `append_tail` calls.
        enc.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.scratch_tex,
                mip_level: 0,
                origin: wgpu::Origin3d { x: dirty.x0, y: dirty.y0, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyTextureInfo {
                texture: &self.coverage_tex,
                mip_level: 0,
                origin: wgpu::Origin3d { x: dirty.x0, y: dirty.y0, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::Extent3d {
                width: dirty.width(),
                height: dirty.height(),
                depth_or_array_layers: 1,
            },
        );
        queue.submit([enc.finish()]);
    }

    /// Reads back the current GPU coverage mask into a flat row-major `Vec<f32>`.
    pub fn readback(&self, device: &wgpu::Device, queue: &wgpu::Queue) -> Vec<f32> {
        readback_r32f_texture(device, queue, &self.coverage_tex, self.width, self.height)
    }
}

pub(crate) fn make_r32f_tex(device: &wgpu::Device, label: &str, w: u32, h: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R32Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::STORAGE_BINDING
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

pub(crate) fn readback_r32f_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    tex: &wgpu::Texture,
    width: u32,
    height: u32,
) -> Vec<f32> {
    let unpadded_row = width * 4;
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let padded_row = unpadded_row.div_ceil(align) * align;
    let buf_size = u64::from(padded_row) * u64::from(height);

    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("r32f readback"),
        size: buf_size,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });

    let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("r32f readback") });
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_row),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
    );
    queue.submit([enc.finish()]);

    let slice = staging.slice(..);
    slice.map_async(wgpu::MapMode::Read, |_| {});
    let _ = device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None });
    let mapped = match slice.get_mapped_range() {
        Ok(m) => m,
        Err(_) => return vec![0.0; width as usize * height as usize],
    };

    let mut out = vec![0.0f32; width as usize * height as usize];
    for y in 0..height as usize {
        let src_off = y * padded_row as usize;
        let row_bytes = &mapped[src_off..src_off + (width as usize * 4)];
        let row_f32: &[f32] = bytemuck::cast_slice(row_bytes);
        out[y * width as usize..(y + 1) * width as usize].copy_from_slice(row_f32);
    }
    drop(mapped);
    staging.unmap();
    out
}
