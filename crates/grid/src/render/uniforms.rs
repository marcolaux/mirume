//! GPU uniform structs, tile instance packing, and vertex buffer helpers.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use bytemuck::{Pod, Zeroable};

use crate::cache::{Class, PAGE};
use crate::layout::{Mode, Placed};
use crate::loader::Loader;
use crate::model::{CopyGroupRole, View};

use super::draw::RingFade;
use super::{Colors, FrameStats};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(super) struct Instance {
    pub(super) rect: [f32; 4],
    pub(super) uv: [f32; 4],
    pub(super) color: [f32; 4],
    pub(super) layer: u32,
    pub(super) kind: u32,
    pub(super) radius: f32,
    pub(super) param: f32,
}

pub(super) const IMAGE: u32 = 0;
pub(super) const SOLID: u32 = 1;
pub(super) const RING: u32 = 2;
pub(super) const SOLID_MASKED: u32 = 3;

pub(super) const CORNER_TL: u32 = 1;
pub(super) const CORNER_TR: u32 = 2;
pub(super) const CORNER_BR: u32 = 4;
pub(super) const CORNER_BL: u32 = 8;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(super) struct Uniforms {
    pub(super) size: [f32; 2],
    pub(super) _pad: [f32; 2],
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_view_instances(
    scope: u64,
    rings: &mut RingFade,
    view: &View,
    viewport_px: (f32, f32),
    visible: &[Placed],
    class: Class,
    base: u64,
    colors: Colors,
    pool: &mut crate::cache::Pool,
    loader: &Loader,
    last_aspect: &mut HashMap<(i64, bool), f32>,
    instances: &mut Vec<Instance>,
    stats: &mut FrameStats,
) {
    let layout = &*view.layout;
    let items = &*view.items;
    let scale = view.scale as f32;
    let (ox, oy) = match layout.params.mode {
        Mode::Grid => (0.0, view.scroll),
        Mode::Strip => (view.scroll, 0.0),
    };
    instances.push(solid([0.0, 0.0, viewport_px.0, viewport_px.1], colors.background, 0.0));
    let page = PAGE as f32;
    let focus = view.selection.focus();
    let show_original = view.show_original;
    let gutter = (layout.params.gap as f32) * 0.5;
    let sel_changed = rings.begin_scope(scope, Arc::as_ptr(&view.selection) as usize);

    for p in visible {
        match *p {
            Placed::Header { .. } => {
                // Swift-parity day headers render cleanly as crisp typography directly
                // on the canvas in `grid_ui`, without a heavy dark pill background.
            }
            Placed::Tile { index, rect } => {
                stats.visible += 1;
                let Some(item) = items.get(index as usize) else { continue };
                let tile = rect.w as f32;
                let role = view.copy_rails.get(&item.id).copied().unwrap_or(CopyGroupRole::Solo);

                // Connected Virtual-Copy backdrop extending half a gutter toward
                // connected neighbors (matching Swift `AssetCell.swift`).
                let group_rect_pt = if role != CopyGroupRole::Solo {
                    let extend_left = match role {
                        CopyGroupRole::Middle | CopyGroupRole::Trailing => gutter,
                        CopyGroupRole::Leading => 2.0,
                        CopyGroupRole::Solo => 0.0,
                    };
                    let extend_right = match role {
                        CopyGroupRole::Leading | CopyGroupRole::Middle => gutter,
                        CopyGroupRole::Trailing => 2.0,
                        CopyGroupRole::Solo => 0.0,
                    };
                    let gr = [
                        (rect.x - ox) as f32 - extend_left,
                        (rect.y - oy) as f32 - 2.0,
                        tile + extend_left + extend_right,
                        tile + 3.0,
                    ];
                    let backdrop_mask = match role {
                        CopyGroupRole::Leading => CORNER_TL | CORNER_BL,
                        CopyGroupRole::Middle => 0,
                        CopyGroupRole::Trailing => CORNER_TR | CORNER_BR,
                        CopyGroupRole::Solo => 0,
                    };
                    instances.push(solid_masked(
                        [gr[0] * scale, gr[1] * scale, gr[2] * scale, gr[3] * scale],
                        premul_alpha(colors.accent, 0.08),
                        6.0 * scale,
                        backdrop_mask,
                    ));
                    Some(gr)
                } else {
                    None
                };

                let best = pool.best_variant(item.id, class, show_original);
                if let Some((_, c, false)) = best {
                    // Keep a stand-in alive while drawn, but let anything
                    // on screen or ahead take its cell.
                    pool.touch_variant(item.id, c, show_original, base + 1);
                }
                let aspect = match best {
                    Some((r, _, _)) if r.w > 0 && r.h > 0 => {
                        let a = r.w as f32 / r.h as f32;
                        if last_aspect.len() > 8192 {
                            last_aspect.clear();
                        }
                        last_aspect.insert((item.id, show_original), a);
                        a
                    }
                    Some(_) => last_aspect
                        .get(&(item.id, show_original))
                        .copied()
                        .unwrap_or_else(|| item.aspect()),
                    None => {
                        if loader.is_failed(item.id, show_original) {
                            last_aspect.remove(&(item.id, show_original));
                            item.aspect()
                        } else {
                            last_aspect
                                .get(&(item.id, show_original))
                                .copied()
                                .unwrap_or_else(|| item.aspect())
                        }
                    }
                };
                // Reserve a clean 22 pt caption strip below each tile (matching Swift
                // `AssetCell`) when tiles are large enough for filenames, so captions
                // never cover the photograph on either landscape or portrait frames.
                let caption_h = crate::layout::caption_height(f64::from(tile)) as f32;
                let img_h_box = (tile - caption_h).max(16.0);
                let (w, h) = if tile / img_h_box <= aspect {
                    (tile, tile / aspect)
                } else {
                    (img_h_box * aspect, img_h_box)
                };
                let x = (rect.x - ox) as f32 + (tile - w) / 2.0;
                let y = (rect.y - oy) as f32 + (img_h_box - h) / 2.0;
                let px = [x * scale, y * scale, w * scale, h * scale];
                match best {
                    Some((r, c, exact)) => {
                        if !exact || r.stale {
                            stats.stale += 1;
                        }
                        let (cx, cy) = r.origin(c);
                        let (cx, cy) = (cx as f32, cy as f32);
                        instances.push(Instance {
                            rect: px,
                            uv: [
                                (cx + 0.5) / page,
                                (cy + 0.5) / page,
                                (cx + r.w as f32 - 0.5) / page,
                                (cy + r.h as f32 - 0.5) / page,
                            ],
                            color: [0.0; 4],
                            layer: r.page(),
                            kind: IMAGE,
                            radius: 3.0 * scale,
                            param: 0.0,
                        });
                    }
                    None => {
                        // A hole with no thumbnail is final, not missing.
                        if !loader.is_failed(item.id, show_original) {
                            stats.missing += 1;
                        }
                        instances.push(solid(px, colors.placeholder, 3.0 * scale));
                    }
                }

                // Connected Virtual-Copy top accent rail (2.5 pt tall, 0.65 alpha, 1.5 pt radius).
                if let Some(gr) = group_rect_pt {
                    let rail_mask = match role {
                        CopyGroupRole::Leading => CORNER_TL,
                        CopyGroupRole::Middle => 0,
                        CopyGroupRole::Trailing => CORNER_TR,
                        CopyGroupRole::Solo => 0,
                    };
                    instances.push(solid_masked(
                        [gr[0] * scale, gr[1] * scale, gr[2] * scale, 2.5 * scale],
                        premul_alpha(colors.accent, 0.65),
                        1.5 * scale,
                        rail_mask,
                    ));
                }

                let selected = view.selection.contains(index);
                let focused = focus == Some(index);
                let level = rings.level(scope, index, selected || focused, sel_changed);
                if level > 0.0 {
                    // Fades in settling from slightly outside (≈120 ms), fades out the same way.
                    let grow = (3.0 + 1.5 * (1.0 - level)) * scale;
                    let ring = [px[0] - grow, px[1] - grow, px[2] + 2.0 * grow, px[3] + 2.0 * grow];
                    let (color, width) = match (selected, focused) {
                        (true, true) => (colors.accent, 3.5 * scale),
                        (true, false) => (colors.accent, 2.5 * scale),
                        _ => (colors.focus, 1.5 * scale),
                    };
                    instances.push(Instance {
                        rect: ring,
                        uv: [0.0; 4],
                        color: premul_alpha(color, level),
                        layer: 0,
                        kind: RING,
                        radius: 6.0 * scale,
                        param: width,
                    });
                }
            }
        }
    }
}

pub(super) fn premul_alpha(color: [f32; 4], alpha: f32) -> [f32; 4] {
    let a = alpha.clamp(0.0, 1.0);
    let src_a = color[3].max(1e-5);
    [color[0] / src_a * a, color[1] / src_a * a, color[2] / src_a * a, a]
}

pub(super) fn solid_masked(rect: [f32; 4], color: [f32; 4], radius: f32, corner_mask: u32) -> Instance {
    Instance { rect, uv: [0.0; 4], color, layer: corner_mask, kind: SOLID_MASKED, radius, param: 0.0 }
}

pub(super) fn ms(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.0
}

pub(super) fn solid(rect: [f32; 4], color: [f32; 4], radius: f32) -> Instance {
    Instance { rect, uv: [0.0; 4], color, layer: 0, kind: SOLID, radius, param: 0.0 }
}

pub(super) fn make_instance_buffer(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("grid instances"),
        size: (capacity * std::mem::size_of::<Instance>()) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}
