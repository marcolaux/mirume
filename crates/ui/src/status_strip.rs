//! Two-Home Viewer Status Strip (`StatusStrip.swift` parity) with macOS-grade
//! 120 Hz celebration animations for star ratings and `JPG | RAW` / `LOG | 709`
//! rendition switchers.
//!
//! One component, two homes:
//! - [`StatusStripHome::TitleBand`]: floating Liquid Glass capsule centered at
//!   the top of the Viewer photo when the right Inspector sidebar is collapsed
//!   (or in an unfocused secondary Viewer pane in Split View).
//! - [`StatusStripHome::Panel`]: bare toolbar controls on the opaque right
//!   Inspector header when the Inspector is open in full view.
//!
//! Changing a rating, rejection, RAW/JPG side, or LOG/Rec.709 state on the
//! *same* item triggers:
//! - Stars (`RatingPill` + `Glitter` parity): warm glow flare, `-18°` diagonal
//!   sunshine sweep clipped inside the row, spring pop, and a procedural
//!   multi-spread sparkle burst emitted from the exact star that changed.
//! - Switchers (`JPG | RAW` and `LOG | 709`): smooth sliding accent capsule,
//!   mode-tinted glow flare, directional diagonal shimmer sweep, snappy spring
//!   pop, and a refined mini-sparkle burst emitted from the newly active side.
//!
//! All motion respects macOS *Reduce Motion* (`st.extra.reduce_motion`): under
//! Reduce Motion, only the gentle glow flare confirms the change with no
//! scaling, sliding, or flying particles. Zero idle CPU once animations finish.

use std::f32::consts::{PI, TAU};

use egui::epaint::{Mesh, Vertex};
use egui::{
    Align, Color32, CornerRadius, FontId, Id, LayerId, Layout, Order, Painter, Pos2, Rect, Sense, Shape, Ui,
    UiBuilder, Vec2,
};
use mirume_core::MediaKind;
use mirume_session::Item as SessionItem;

use crate::icons::{self, Icon};
use crate::state::{Action, Frame, Output, PaneContentKind, WindowUi, WorkspaceNodeUi};
use crate::theme::{Palette, semibold};

/// Where the status strip is currently mounted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StatusStripHome {
    /// Floating Liquid Glass capsule centered over the top of the photo.
    TitleBand,
    /// Bare controls inside the top 34 pt header of the right Inspector panel.
    Panel,
}

/// Snapshot of the viewer's status strip state for change detection on a single item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusObservation {
    pub item_key: i64,
    pub rating: u8,
    pub is_rejected: bool,
    pub is_pair: bool,
    pub showing_jpeg: bool,
    pub is_video: bool,
    pub log_label: Option<String>,
}

/// Which facets changed on the *same* item since the previous observation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StatusChangeFlags {
    pub rating_changed: bool,
    pub pair_changed: bool,
    pub log_changed: bool,
}

impl StatusChangeFlags {
    #[inline]
    pub const fn any(self) -> bool {
        self.rating_changed || self.pair_changed || self.log_changed
    }
}

/// Returns `true` when the currently focused workspace pane is a Viewer (single
/// full view, Focus Mode viewer, or Split View with a Viewer pane focused).
pub fn focused_pane_is_viewer(st: &WindowUi, f: &Frame<'_>) -> bool {
    if st.force_viewer {
        return true;
    }
    if st.focus_mode {
        return f.viewing && f.selected_item.is_some();
    }
    let tree = &st.extra.workspace_tree;
    if let WorkspaceNodeUi::Leaf { tabs, active_tab_id, .. } = &tree.root
        && tabs.len() == 1
        && tabs[0].id == *active_tab_id
        && tabs[0].kind == PaneContentKind::Grid
        && !f.split_active
        && f.tabs.len() <= 1
        && f.viewing
        && f.selected_item.is_some()
    {
        return true;
    }
    tree.focused_pane_kind().map_or(f.viewing, |k| k == PaneContentKind::Viewer)
}

/// Returns `true` when the right Inspector sidebar should host the single-item
/// viewer status strip in its top header (matching Swift's two-home rule).
pub fn inspector_hosts_viewer_status_strip(st: &WindowUi, f: &Frame<'_>) -> bool {
    let panel_open = st.inspector || (st.focus_mode && st.inspector_peeked);
    panel_open
        && !st.force_viewer
        && focused_pane_is_viewer(st, f)
        && f.selected_item.is_some()
        && f.selected_count <= 1
        && st.extra.focused_multi_viewer_items.len() < 2
}

/// Returns `true` when the Viewer pane currently being rendered hands its
/// status strip to the open right Inspector sidebar so the controls are never
/// duplicated over the photo.
pub fn viewer_pane_hands_strip_to_panel(st: &WindowUi, f: &Frame<'_>, is_multi_view: bool) -> bool {
    let panel_open = st.inspector || (st.focus_mode && st.inspector_peeked);
    panel_open
        && !st.force_viewer
        && st.rendering_pane_focused
        && !is_multi_view
        && f.selected_item.is_some()
        && f.selected_count <= 1
}

/// Builds a [`StatusObservation`] from the current frame and item.
pub fn observation_for(item: &SessionItem, st: &WindowUi, f: &Frame<'_>) -> StatusObservation {
    StatusObservation {
        item_key: item.key,
        rating: item.rating.unwrap_or(0).min(5),
        is_rejected: item.is_rejected,
        is_pair: st.extra.raw_jpg_paired_keys.contains(&item.key),
        showing_jpeg: st.extra.showing_jpeg_companion,
        is_video: f.video_playing.is_some(),
        log_label: f.log_label.map(str::to_owned),
    }
}

// ============================================================================
// Animation State & Procedural Glitter Engine
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SparkGlyph {
    Sparkle4,
    Star5,
    Dot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SwitchPalette {
    Pair { is_raw: bool },
    Log { is_709: bool },
}

impl SwitchPalette {
    fn glow_color(self) -> Color32 {
        match self {
            Self::Pair { is_raw: true } => Color32::from_rgb(0x4a, 0xa8, 0xff),
            Self::Pair { is_raw: false } => Color32::from_rgb(0xff, 0xb8, 0x42),
            Self::Log { is_709: true } => Color32::from_rgb(0x40, 0xd4, 0xc4),
            Self::Log { is_709: false } => Color32::from_rgb(0xc6, 0xcc, 0xe8),
        }
    }

    fn spark_colors(self) -> [Color32; 3] {
        match self {
            Self::Pair { is_raw: true } => [
                Color32::from_rgb(0x5a, 0xaf, 0xff),
                Color32::from_rgb(0xb0, 0xdc, 0xff),
                Color32::WHITE,
            ],
            Self::Pair { is_raw: false } => [
                Color32::from_rgb(0xff, 0xb9, 0x46),
                Color32::from_rgb(0xff, 0xe0, 0x8c),
                Color32::WHITE,
            ],
            Self::Log { is_709: true } => [
                Color32::from_rgb(0x40, 0xd2, 0xc3),
                Color32::from_rgb(0xa0, 0xf0, 0xe6),
                Color32::WHITE,
            ],
            Self::Log { is_709: false } => [
                Color32::from_rgb(0xc3, 0xc8, 0xe1),
                Color32::from_rgb(0xe1, 0xe6, 0xf5),
                Color32::WHITE,
            ],
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct RatingCelebration {
    start_time: f64,
    is_reject: bool,
    reduce_motion: bool,
}

impl RatingCelebration {
    fn lifetime(self) -> f64 {
        if self.reduce_motion { 0.96 } else { 1.04 }
    }
}

#[derive(Clone, Copy, Debug)]
struct SwitchCelebration {
    start_time: f64,
    to_right: bool,
    palette: SwitchPalette,
    reduce_motion: bool,
}

impl SwitchCelebration {
    fn lifetime(self) -> f64 {
        if self.reduce_motion { 0.72 } else { 0.80 }
    }
}

#[derive(Clone, Copy, Debug)]
struct PendingRatingBurst {
    is_reject: bool,
}

#[derive(Clone, Copy, Debug)]
struct PendingSwitchBurst {
    to_right: bool,
    palette: SwitchPalette,
}

#[derive(Clone, Debug)]
struct GlitterSpark {
    angle: f32,
    distance: f32,
    size: f32,
    glyph: SparkGlyph,
    color: Color32,
    spin_rad: f32,
    delay: f64,
    duration: f64,
    lift: f32,
}

#[derive(Clone, Debug)]
struct GlitterBurst {
    origin: Pos2,
    born_at: f64,
    sparks: Vec<GlitterSpark>,
    lifetime: f64,
}

#[derive(Clone, Debug, Default)]
struct StatusAnimState {
    last_seen: Option<StatusObservation>,
    /// Incremented whenever the active item changes so switcher slides snap
    /// instead of animating across navigation.
    item_epoch: u64,
    burst_seq: u64,
    rating_celebration: Option<RatingCelebration>,
    pair_celebration: Option<SwitchCelebration>,
    log_celebration: Option<SwitchCelebration>,
    pending_rating_burst: Option<PendingRatingBurst>,
    pending_pair_burst: Option<PendingSwitchBurst>,
    pending_log_burst: Option<PendingSwitchBurst>,
    bursts: Vec<GlitterBurst>,
}

fn anim_state_id(pane_id: u64) -> Id {
    Id::unique(("mirume-status-strip-anim", pane_id))
}

/// Simple deterministic xorshift64 PRNG for varied sparkle bursts without extra crates.
struct SmallRng(u64);

impl SmallRng {
    fn new(seed: u64) -> Self {
        Self(if seed == 0 { 0x9e37_79b9_7f4a_7c15 } else { seed })
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn next_f32(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32) / ((1u32 << 24) as f32)
    }

    fn range_f32(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.next_f32()
    }

    fn range_f64(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * f64::from(self.next_f32())
    }

    fn range_usize(&mut self, lo: usize, hi_inclusive: usize) -> usize {
        if hi_inclusive <= lo {
            return lo;
        }
        lo + (self.next_u64() as usize) % (hi_inclusive - lo + 1)
    }
}

fn spawn_rating_burst(
    origin: Pos2,
    now: f64,
    is_reject: bool,
    seed: u64,
    compact: bool,
) -> GlitterBurst {
    let mut rng = SmallRng::new(seed);
    let spread = rng.range_usize(0, 2); // 0 = ring, 1 = fountain, 2 = spray
    let palette: [Color32; 3] = if is_reject {
        [
            Color32::from_rgb(0xff, 0x59, 0x4d),
            Color32::from_rgb(0xff, 0x99, 0x80),
            Color32::WHITE,
        ]
    } else {
        match rng.range_usize(0, 2) {
            0 => [
                Color32::from_rgb(0xff, 0xd1, 0x33),
                Color32::from_rgb(0xff, 0xed, 0x8c),
                Color32::WHITE,
            ],
            1 => [
                Color32::from_rgb(0xff, 0xbf, 0x4d),
                Color32::from_rgb(0xff, 0x99, 0x8c),
                Color32::from_rgb(0xff, 0xf2, 0xbf),
            ],
            _ => [
                Color32::WHITE,
                Color32::from_rgb(0xf2, 0xe6, 0xff),
                Color32::from_rgb(0xff, 0xd9, 0x66),
            ],
        }
    };
    let glyphs: &[SparkGlyph] = match rng.range_usize(0, 2) {
        0 => &[SparkGlyph::Sparkle4, SparkGlyph::Sparkle4, SparkGlyph::Star5],
        1 => &[SparkGlyph::Sparkle4, SparkGlyph::Star5, SparkGlyph::Dot],
        _ => &[SparkGlyph::Star5, SparkGlyph::Star5, SparkGlyph::Sparkle4],
    };
    let count = if is_reject {
        rng.range_usize(5, 8)
    } else {
        rng.range_usize(9, 16)
    };
    let dist_scale = if compact { 0.80 } else { 1.0 };
    let size_scale = if compact { 0.86 } else { 1.0 };

    let mut sparks = Vec::with_capacity(count);
    let mut max_end = 0.0f64;
    for index in 0..count {
        let angle = match spread {
            0 => (index as f32) / (count as f32) * TAU + rng.range_f32(-0.25, 0.25),
            1 => -PI * 0.5 + rng.range_f32(-1.0, 1.0),
            _ => rng.range_f32(0.0, TAU),
        };
        let delay = rng.range_f64(0.0, 0.12);
        let duration = rng.range_f64(0.55, 0.95);
        max_end = max_end.max(delay + duration);
        let lift = if spread == 1 {
            rng.range_f32(0.0, 10.0)
        } else {
            rng.range_f32(0.0, 22.0)
        } * dist_scale;
        sparks.push(GlitterSpark {
            angle,
            distance: rng.range_f32(28.0, 74.0) * dist_scale,
            size: rng.range_f32(7.0, 14.0) * size_scale,
            glyph: glyphs[rng.range_usize(0, glyphs.len() - 1)],
            color: palette[rng.range_usize(0, palette.len() - 1)],
            spin_rad: rng.range_f32(-200.0, 200.0).to_radians(),
            delay,
            duration,
            lift,
        });
    }

    GlitterBurst { origin, born_at: now, sparks, lifetime: max_end + 0.08 }
}

fn spawn_switch_burst(
    origin: Pos2,
    now: f64,
    to_right: bool,
    palette_kind: SwitchPalette,
    seed: u64,
    compact: bool,
) -> GlitterBurst {
    let mut rng = SmallRng::new(seed);
    let palette = palette_kind.spark_colors();
    let glyphs = [SparkGlyph::Sparkle4, SparkGlyph::Sparkle4, SparkGlyph::Dot];
    let count = rng.range_usize(6, 9);
    let dist_scale = if compact { 0.80 } else { 1.0 };
    let size_scale = if compact { 0.86 } else { 1.0 };

    // Bias angles subtly toward the direction of the switch for tactile momentum.
    let dir_bias = if to_right { 0.0 } else { PI };
    let mut sparks = Vec::with_capacity(count);
    let mut max_end = 0.0f64;
    for index in 0..count {
        let base_angle = if index % 2 == 0 {
            dir_bias + rng.range_f32(-1.15, 1.15)
        } else {
            (index as f32) / (count as f32) * TAU + rng.range_f32(-0.3, 0.3)
        };
        let delay = rng.range_f64(0.0, 0.08);
        let duration = rng.range_f64(0.42, 0.68);
        max_end = max_end.max(delay + duration);
        sparks.push(GlitterSpark {
            angle: base_angle,
            distance: rng.range_f32(18.0, 44.0) * dist_scale,
            size: rng.range_f32(5.5, 10.0) * size_scale,
            glyph: glyphs[rng.range_usize(0, glyphs.len() - 1)],
            color: palette[rng.range_usize(0, palette.len() - 1)],
            spin_rad: rng.range_f32(-160.0, 160.0).to_radians(),
            delay,
            duration,
            lift: rng.range_f32(2.0, 12.0) * dist_scale,
        });
    }

    GlitterBurst { origin, born_at: now, sparks, lifetime: max_end + 0.06 }
}

/// Observes the current item's status facts for `pane_id` and records any
/// same-item rating / rejection / RAW-JPG / LOG-709 transitions.
///
/// Idempotent within a frame: calling it from both the Inspector and Viewer
/// never double-triggers a celebration. Navigating to a different `item_key`
/// updates the baseline silently without celebrating.
pub fn observe_status_changes(
    ctx: &egui::Context,
    pane_id: u64,
    obs: StatusObservation,
    reduce_motion: bool,
) -> StatusChangeFlags {
    let id = anim_state_id(pane_id);
    let now = ctx.input(|i| i.time);
    let mut state = ctx.data(|d| d.get_temp::<StatusAnimState>(id)).unwrap_or_default();
    let mut flags = StatusChangeFlags::default();

    match state.last_seen.as_ref() {
        None => {
            state.last_seen = Some(obs);
        }
        Some(prev) if prev.item_key != obs.item_key => {
            // Navigation to another item: reset baseline & snap switchers without celebrating.
            state.item_epoch = state.item_epoch.wrapping_add(1);
            state.pending_rating_burst = None;
            state.pending_pair_burst = None;
            state.pending_log_burst = None;
            state.last_seen = Some(obs);
        }
        Some(prev) => {
            if prev.rating != obs.rating || prev.is_rejected != obs.is_rejected {
                flags.rating_changed = true;
                if obs.is_rejected || obs.rating > 0 {
                    state.rating_celebration = Some(RatingCelebration {
                        start_time: now,
                        is_reject: obs.is_rejected,
                        reduce_motion,
                    });
                    if !reduce_motion {
                        state.pending_rating_burst = Some(PendingRatingBurst {
                            is_reject: obs.is_rejected,
                        });
                    }
                }
            }
            if prev.is_pair && obs.is_pair && prev.showing_jpeg != obs.showing_jpeg {
                flags.pair_changed = true;
                let is_raw = !obs.showing_jpeg;
                let palette = SwitchPalette::Pair { is_raw };
                state.pair_celebration = Some(SwitchCelebration {
                    start_time: now,
                    to_right: is_raw,
                    palette,
                    reduce_motion,
                });
                if !reduce_motion {
                    state.pending_pair_burst = Some(PendingSwitchBurst { to_right: is_raw, palette });
                }
            }
            if prev.is_video && obs.is_video && prev.log_label != obs.log_label {
                flags.log_changed = true;
                let is_709 = obs.log_label.is_some();
                let palette = SwitchPalette::Log { is_709 };
                state.log_celebration = Some(SwitchCelebration {
                    start_time: now,
                    to_right: is_709,
                    palette,
                    reduce_motion,
                });
                if !reduce_motion {
                    state.pending_log_burst = Some(PendingSwitchBurst { to_right: is_709, palette });
                }
            }
            if flags.any() {
                state.last_seen = Some(obs);
            } else if prev != &obs {
                // Non-celebrated capability change (e.g. pair detection finished loading).
                state.last_seen = Some(obs);
            }
        }
    }

    if flags.any() {
        ctx.request_repaint();
    }
    ctx.data_mut(|d| d.insert_temp(id, state));
    flags
}

/// Returns `true` if `pane_id` currently has any active star or switcher
/// animation or flying glitter burst (used by tests and repaint scheduling).
pub fn has_active_animation(ctx: &egui::Context, pane_id: u64) -> bool {
    let now = ctx.input(|i| i.time);
    ctx.data(|d| d.get_temp::<StatusAnimState>(anim_state_id(pane_id)))
        .is_some_and(|st| {
            st.rating_celebration.is_some_and(|c| now - c.start_time < c.lifetime())
                || st.pair_celebration.is_some_and(|c| now - c.start_time < c.lifetime())
                || st.log_celebration.is_some_and(|c| now - c.start_time < c.lifetime())
                || st.pending_rating_burst.is_some()
                || st.pending_pair_burst.is_some()
                || st.pending_log_burst.is_some()
                || st.bursts.iter().any(|b| now - b.born_at < b.lifetime)
        })
}

// ============================================================================
// Width Measurement & Painting
// ============================================================================

/// Measures the exact width required for the segmented switcher (`JPG | RAW` or `LOG | 709`).
pub fn measure_segmented_choice_width(
    ui: &Ui,
    left_label: &str,
    right_label: &str,
    home: StatusStripHome,
) -> f32 {
    let font = FontId::new(10.5, semibold());
    let seg_pad = match home {
        StatusStripHome::TitleBand => 8.0,
        StatusStripHome::Panel => 6.0,
    };
    let track_pad = match home {
        StatusStripHome::TitleBand => 0.0,
        StatusStripHome::Panel => 2.0,
    };
    let left_w = ui.painter().layout_no_wrap(left_label.to_owned(), font.clone(), Color32::WHITE).size().x + seg_pad * 2.0;
    let right_w = ui.painter().layout_no_wrap(right_label.to_owned(), font, Color32::WHITE).size().x + seg_pad * 2.0;
    left_w + right_w + 2.0 + track_pad * 2.0
}

/// Measures the exact width required for the rating bar (5 stars or Rejected badge).
pub fn measure_rating_pill_width(ui: &Ui, is_rejected: bool, home: StatusStripHome) -> f32 {
    if is_rejected {
        let font = FontId::new(if home == StatusStripHome::Panel { 10.5 } else { 11.0 }, semibold());
        let txt_w = ui.painter().layout_no_wrap("Rejected".to_owned(), font, Color32::WHITE).size().x;
        let icon_w = if home == StatusStripHome::Panel { 11.0 } else { 12.0 };
        let pad = if home == StatusStripHome::Panel { 4.0 } else { 8.0 };
        icon_w + 4.0 + txt_w + pad * 2.0
    } else {
        let star_size = match home {
            StatusStripHome::TitleBand => 12.5,
            StatusStripHome::Panel => 11.5,
        };
        let gap = match home {
            StatusStripHome::TitleBand => 2.5,
            StatusStripHome::Panel => 1.8,
        };
        let horiz_pad = match home {
            StatusStripHome::TitleBand => 4.0,
            StatusStripHome::Panel => 2.0,
        };
        star_size * 5.0 + gap * 4.0 + horiz_pad * 2.0
    }
}

/// Returns the concise format label for an unpaired still photo (`"RAW"`, `"JPG"`,
/// `"HEIC"`, `"PNG"`, `"TIF"`, etc.), matching `grid_ui::format_badge_label`.
pub fn single_format_label(item: &SessionItem) -> Option<String> {
    match item.kind {
        MediaKind::Raw => Some("RAW".to_owned()),
        MediaKind::Image => {
            let ext = item
                .path
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_uppercase())
                .unwrap_or_default();
            let norm = match ext.as_str() {
                "JPEG" | "JPE" => "JPG",
                "TIFF" => "TIF",
                "HEIF" => "HEIC",
                "" => "IMG",
                other => other,
            };
            Some(norm.to_owned())
        }
        MediaKind::Video | MediaKind::Sidecar => None,
    }
}

/// Measures the width of a single read-only format badge (`RAW`, `JPG`, `HEIC`, etc.).
fn measure_format_badge_width(ui: &Ui, label: &str, home: StatusStripHome) -> f32 {
    let font = FontId::new(10.5, semibold());
    let pad = match home {
        StatusStripHome::TitleBand => 7.0,
        StatusStripHome::Panel => 6.0,
    };
    ui.painter().layout_no_wrap(label.to_owned(), font, Color32::WHITE).size().x + pad * 2.0
}

/// Measures the total width of the controls block (`JPG|RAW` or lone format badge
/// + `LOG|709` + optional profile chip + `RatingPill`) for layout in either home.
pub fn measure_controls_width(
    ui: &Ui,
    item: &SessionItem,
    st: &WindowUi,
    f: &Frame<'_>,
    home: StatusStripHome,
    include_log_profile_chip: bool,
) -> f32 {
    let is_pair = st.extra.raw_jpg_paired_keys.contains(&item.key);
    let is_video = f.video_playing.is_some();
    let gap = match home {
        StatusStripHome::TitleBand => 6.0,
        StatusStripHome::Panel => 7.0,
    };

    let mut total = 0.0f32;
    let mut add = |w: f32| {
        if w > 0.0 {
            if total > 0.0 {
                total += gap;
            }
            total += w;
        }
    };

    if is_pair {
        add(measure_segmented_choice_width(ui, "JPG", "RAW", home));
    } else if !is_video && let Some(fmt_lbl) = single_format_label(item) {
        add(measure_format_badge_width(ui, &fmt_lbl, home));
    }
    if is_video {
        add(measure_segmented_choice_width(ui, "LOG", "709", home));
        if include_log_profile_chip && let Some(lbl) = f.log_label {
            let chip_w = ui
                .painter()
                .layout_no_wrap(lbl.to_owned(), FontId::new(10.0, semibold()), Color32::WHITE)
                .size()
                .x
                + 10.0;
            add(chip_w);
        }
    }
    add(measure_rating_pill_width(ui, item.is_rejected, home));
    total
}

/// Paints the shared interactive StatusStrip controls (`JPG | RAW`, `LOG | 709`,
/// optional LOG profile chip in `TitleBand`, and animated 5-star / Rejected
/// `RatingPill`) plus any active foreground glitter bursts.
///
/// Returns the bounding `Rect` occupied by the painted controls (for hit/drag
/// exclusion in the Inspector header).
#[allow(clippy::too_many_arguments)]
pub fn paint_status_controls(
    ui: &mut Ui,
    p: &Palette,
    pane_id: u64,
    item: &SessionItem,
    st: &WindowUi,
    f: &Frame<'_>,
    home: StatusStripHome,
    alpha: f32,
    include_log_profile_chip: bool,
    out: &mut Output,
) -> Rect {
    let obs = observation_for(item, st, f);
    let _ = observe_status_changes(ui.ctx(), pane_id, obs.clone(), st.extra.reduce_motion);

    let state_id = anim_state_id(pane_id);
    let now = ui.ctx().input(|i| i.time);
    let mut anim = ui.ctx().data(|d| d.get_temp::<StatusAnimState>(state_id)).unwrap_or_default();
    let reduce_motion = st.extra.reduce_motion;
    let compact = home == StatusStripHome::Panel;

    // Prune expired celebrations & bursts.
    if anim.rating_celebration.is_some_and(|c| now - c.start_time >= c.lifetime()) {
        anim.rating_celebration = None;
    }
    if anim.pair_celebration.is_some_and(|c| now - c.start_time >= c.lifetime()) {
        anim.pair_celebration = None;
    }
    if anim.log_celebration.is_some_and(|c| now - c.start_time >= c.lifetime()) {
        anim.log_celebration = None;
    }
    anim.bursts.retain(|b| now - b.born_at < b.lifetime);

    let gap = match home {
        StatusStripHome::TitleBand => 6.0,
        StatusStripHome::Panel => 7.0,
    };
    let mut bounds = Rect::NOTHING;

    ui.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = gap;

        // 1. JPG | RAW segmented switcher (paired stills only)
        if obs.is_pair {
            let is_raw = !obs.showing_jpeg;
            let (rect, seg_centers, clicked_idx) = paint_segmented_choice(
                ui,
                p,
                Id::unique(("status-pair-seg", home, pane_id, anim.item_epoch)),
                "JPG",
                "RAW",
                usize::from(is_raw),
                home,
                alpha,
                reduce_motion,
                anim.pair_celebration,
                now,
                "Show the JPEG the camera wrote — ↓",
                "Show the RAW file — ↓",
            );
            bounds = bounds.union(rect);

            if let Some(pending) = anim.pending_pair_burst.take() {
                anim.burst_seq = anim.burst_seq.wrapping_add(1);
                let origin = seg_centers[usize::from(pending.to_right)];
                let seed = now.to_bits() ^ anim.burst_seq.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ pane_id.rotate_left(9);
                anim.bursts.push(spawn_switch_burst(origin, now, pending.to_right, pending.palette, seed, compact));
            }

            if let Some(idx) = clicked_idx {
                let want_jpeg = idx == 0;
                if want_jpeg != obs.showing_jpeg {
                    out.actions.push(Action::ToggleRawJpegCompanion);
                }
            }
        } else if !obs.is_video && let Some(fmt_lbl) = single_format_label(item) {
            let ext_upper = item
                .path
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_uppercase())
                .filter(|e| !e.is_empty());
            let tip = match (item.kind, ext_upper.as_deref()) {
                (MediaKind::Raw, Some(ext)) if ext != "RAW" => format!("RAW ({ext})"),
                _ => fmt_lbl.clone(),
            };
            let badge_rect = paint_format_badge(ui, p, &fmt_lbl, &tip, home, alpha);
            bounds = bounds.union(badge_rect);
        }

        // 2. LOG | 709 segmented switcher (videos only)
        if obs.is_video {
            let is_709 = obs.log_label.is_some();
            let rec_tip = match obs.log_label.as_deref() {
                Some(lbl) => format!("Corrected for display (Rec.709 · {lbl}) — ↓"),
                None => "Corrected for display (Rec.709) — ↓".to_owned(),
            };
            let (rect, seg_centers, clicked_idx) = paint_segmented_choice(
                ui,
                p,
                Id::unique(("status-log-seg", home, pane_id, anim.item_epoch)),
                "LOG",
                "709",
                usize::from(is_709),
                home,
                alpha,
                reduce_motion,
                anim.log_celebration,
                now,
                "As shot — the log signal, uncorrected — ↓",
                &rec_tip,
            );
            bounds = bounds.union(rect);

            if let Some(pending) = anim.pending_log_burst.take() {
                anim.burst_seq = anim.burst_seq.wrapping_add(1);
                let origin = seg_centers[usize::from(pending.to_right)];
                let seed = now.to_bits() ^ anim.burst_seq.wrapping_mul(0xbf58_476d_1ce4_e5b9) ^ pane_id.rotate_left(13);
                anim.bursts.push(spawn_switch_burst(origin, now, pending.to_right, pending.palette, seed, compact));
            }

            if let Some(idx) = clicked_idx {
                let want_709 = idx == 1;
                if want_709 != is_709 {
                    out.actions.push(Action::SetLogCorrection(want_709));
                } else if want_709 {
                    // Clicking active `709` cycles through available LOG profiles.
                    out.actions.push(Action::CycleLogProfile);
                }
            }

            // Optional compact profile label chip in the generous TitleBand home.
            if include_log_profile_chip && let Some(lbl) = f.log_label {
                let chip_resp = paint_log_profile_chip(ui, p, lbl, alpha)
                    .on_hover_text(f.tr.t("cmd-view-cycle-log"));
                bounds = bounds.union(chip_resp.rect);
                if chip_resp.clicked() {
                    out.actions.push(Action::CycleLogProfile);
                }
            }
        }

        // 3. Animated 5-star / Rejected RatingPill
        let (rating_rect, burst_origin, rating_action) = paint_rating_pill(
            ui,
            p,
            Id::unique(("status-rating-pill", home, pane_id)),
            obs.rating,
            obs.is_rejected,
            home,
            alpha,
            reduce_motion,
            anim.rating_celebration,
            now,
        );
        bounds = bounds.union(rating_rect);

        if let Some(pending) = anim.pending_rating_burst.take() {
            anim.burst_seq = anim.burst_seq.wrapping_add(1);
            let seed = now.to_bits() ^ anim.burst_seq.wrapping_mul(0x94d0_49bb_1331_11eb) ^ pane_id.rotate_left(17);
            anim.bursts.push(spawn_rating_burst(burst_origin, now, pending.is_reject, seed, compact));
        }

        if let Some(act) = rating_action {
            out.actions.push(act);
        }
    });

    // Paint all active unclipped glitter bursts onto the Foreground layer so
    // sparks erupt freely beyond the 26 pt pill / 34 pt panel header!
    if !anim.bursts.is_empty() && alpha > 0.02 {
        let fg_painter = ui.ctx().layer_painter(LayerId::new(Order::Foreground, Id::unique("mirume-status-glitter")));
        let clipped = fg_painter.with_clip_rect(ui.ctx().content_rect());
        for burst in &anim.bursts {
            paint_glitter_burst(&clipped, burst, now, alpha);
        }
    }

    let still_animating = anim.rating_celebration.is_some()
        || anim.pair_celebration.is_some()
        || anim.log_celebration.is_some()
        || !anim.bursts.is_empty();
    if still_animating {
        ui.ctx().request_repaint();
    }

    ui.ctx().data_mut(|d| d.insert_temp(state_id, anim));
    bounds
}

/// Paints a two-choice animated segmented control (`JPG | RAW` or `LOG | 709`).
#[allow(clippy::too_many_arguments)]
fn paint_segmented_choice(
    ui: &mut Ui,
    p: &Palette,
    id: Id,
    left_label: &str,
    right_label: &str,
    selected_idx: usize,
    home: StatusStripHome,
    alpha: f32,
    reduce_motion: bool,
    celebration: Option<SwitchCelebration>,
    now: f64,
    left_tip: &str,
    right_tip: &str,
) -> (Rect, [Pos2; 2], Option<usize>) {
    let is_panel = home == StatusStripHome::Panel;
    let seg_pad = if is_panel { 6.0 } else { 8.0 };
    let track_pad = if is_panel { 2.0 } else { 0.0 };
    let height = 20.0;
    let inner_h = height - track_pad * 2.0;
    let seg_gap = 2.0;

    let font = FontId::new(10.5, semibold());
    let left_galley_w = ui.painter().layout_no_wrap(left_label.to_owned(), font.clone(), Color32::WHITE).size().x;
    let right_galley_w = ui.painter().layout_no_wrap(right_label.to_owned(), font.clone(), Color32::WHITE).size().x;
    let left_w = left_galley_w + seg_pad * 2.0;
    let right_w = right_galley_w + seg_pad * 2.0;
    let total_w = left_w + right_w + seg_gap + track_pad * 2.0;

    let (outer_rect, _) = ui.allocate_exact_size(Vec2::new(total_w, height), Sense::hover());

    let left_rect = Rect::from_min_size(
        Pos2::new(outer_rect.left() + track_pad, outer_rect.top() + track_pad),
        Vec2::new(left_w, inner_h),
    );
    let right_rect = Rect::from_min_size(
        Pos2::new(left_rect.right() + seg_gap, outer_rect.top() + track_pad),
        Vec2::new(right_w, inner_h),
    );
    let seg_rects = [left_rect, right_rect];
    let seg_centers = [left_rect.center(), right_rect.center()];

    let interactive = alpha > 0.35;
    let sense = if interactive { Sense::click() } else { Sense::hover() };
    let mut left_resp = ui.interact(left_rect, id.with("seg0"), sense);
    let mut right_resp = ui.interact(right_rect, id.with("seg1"), sense);
    if interactive {
        left_resp = left_resp.on_hover_text(left_tip);
        right_resp = right_resp.on_hover_text(right_tip);
    }

    let mut clicked = None;
    if interactive {
        if left_resp.clicked() {
            clicked = Some(0);
        } else if right_resp.clicked() {
            clicked = Some(1);
        }
    }

    // Compute deterministic slide position directly from `SwitchCelebration` so the
    // active capsule ALWAYS slides smoothly from old side -> new side even when the
    // floating top pill was hidden before the switch, and snaps cleanly on navigation.
    let slide_t = if reduce_motion {
        selected_idx as f32
    } else if let Some(cel) = celebration {
        let elapsed = (now - cel.start_time).max(0.0) as f32;
        if elapsed < 0.20 {
            let u = ease_out_cubic(elapsed / 0.20);
            if cel.to_right { u } else { 1.0 - u }
        } else {
            selected_idx as f32
        }
    } else {
        selected_idx as f32
    };

    // Compute celebration curves (glow, directional shimmer sweep, snappy spring pop).
    let (glow, shimmer_norm, shimmer_alpha, pop_scale, glow_color) = if let Some(cel) = celebration {
        let elapsed = (now - cel.start_time).max(0.0) as f32;
        let g = switch_glow_curve(elapsed, cel.reduce_motion);
        if cel.reduce_motion {
            (g, 0.0, 0.0, 1.0, cel.palette.glow_color())
        } else {
            let (sn, sa) = if elapsed < 0.55 {
                let u = smoothstep(elapsed / 0.55);
                let pos = if cel.to_right { -1.0 + 2.0 * u } else { 1.0 - 2.0 * u };
                let env = (u * PI).sin().powf(0.45);
                (pos, env)
            } else {
                (0.0, 0.0)
            };
            let pop = spring_pop_curve(elapsed, 0.09, 0.11, 0.30);
            (g, sn, sa, pop, cel.palette.glow_color())
        }
    } else {
        (0.0, 0.0, 0.0, 1.0, p.accent)
    };

    if ui.is_rect_visible(outer_rect) {
        let painter = ui.painter();
        let draw_outer = scale_rect_about_center(outer_rect, pop_scale);
        let outer_radius = CornerRadius::same((draw_outer.height() * 0.5).round() as u8);

        // Soft outer glow halo during switch celebration.
        if glow > 0.01 {
            paint_soft_capsule_glow(painter, draw_outer, glow_color, glow * alpha, 7.0);
        }

        // Faint track capsule behind both options on the flat panel surface
        // (and very subtle framing in titleBand).
        if is_panel {
            let track_fill = if p.dark {
                Color32::from_white_alpha(18)
            } else {
                Color32::from_black_alpha(16)
            };
            painter.rect_filled(draw_outer, outer_radius, track_fill.gamma_multiply(alpha));
        }

        // Hover tint on unselected segment.
        for (idx, (&sr, hovered)) in seg_rects
            .iter()
            .zip([left_resp.hovered(), right_resp.hovered()])
            .enumerate()
        {
            if interactive && hovered && idx != selected_idx {
                let draw_sr = scale_rect_about_center(sr, pop_scale);
                let sr_radius = CornerRadius::same((draw_sr.height() * 0.5).round() as u8);
                painter.rect_filled(draw_sr, sr_radius, p.hover.gamma_multiply(alpha * 0.85));
            }
        }

        // Sliding tinted active capsule interpolated between left_rect and right_rect.
        let active_min_x = left_rect.min.x + (right_rect.min.x - left_rect.min.x) * slide_t;
        let active_w = left_rect.width() + (right_rect.width() - left_rect.width()) * slide_t;
        let active_rect = Rect::from_min_size(Pos2::new(active_min_x, left_rect.min.y), Vec2::new(active_w, inner_h));
        let draw_active = scale_rect_about_center(active_rect, pop_scale);
        let active_radius = CornerRadius::same((draw_active.height() * 0.5).round() as u8);

        // Blend accent slightly brighter during celebration flare.
        let pill_fill = lerp_color(p.accent, glow_color, (glow * 0.35).clamp(0.0, 0.35));
        painter.rect_filled(draw_active, active_radius, pill_fill.gamma_multiply(alpha));

        // Inner warm/mode tint pulse inside the switcher.
        if glow > 0.01 {
            painter.rect_filled(
                draw_outer,
                outer_radius,
                glow_color.gamma_multiply(0.16 * glow * alpha),
            );
        }

        // Labels painted crisply over the sliding active capsule.
        let labels = [left_label, right_label];
        let hovered_flags = [left_resp.hovered(), right_resp.hovered()];
        for idx in 0..2 {
            let weight = (1.0 - (slide_t - idx as f32).abs()).clamp(0.0, 1.0);
            let idle_fg = if interactive && hovered_flags[idx] { p.text } else { p.secondary };
            let fg = lerp_color(idle_fg, Color32::WHITE, weight).gamma_multiply(alpha);
            let galley = painter.layout_no_wrap(labels[idx].to_owned(), font.clone(), fg);
            let draw_sr = scale_rect_about_center(seg_rects[idx], pop_scale);
            let pos = Pos2::new(draw_sr.center().x - galley.size().x * 0.5, draw_sr.center().y - galley.size().y * 0.5);
            painter.galley(pos, galley, fg);
        }

        // Directional diagonal shimmer sweep clipped cleanly inside the switcher capsule.
        if shimmer_alpha > 0.01 {
            paint_capsule_shimmer(painter, draw_outer, shimmer_norm, shimmer_alpha * alpha * 0.85);
        }
    }

    (outer_rect, seg_centers, clicked)
}

fn paint_format_badge(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    tooltip: &str,
    home: StatusStripHome,
    alpha: f32,
) -> Rect {
    let pad = match home {
        StatusStripHome::TitleBand => 7.0,
        StatusStripHome::Panel => 6.0,
    };
    let font = FontId::new(10.5, semibold());
    let fg = p.secondary.gamma_multiply(alpha);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, fg);
    let size = Vec2::new(galley.size().x + pad * 2.0, 20.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::hover());
    if alpha > 0.35 && !tooltip.is_empty() {
        resp = resp.on_hover_text(tooltip);
    }
    if ui.is_rect_visible(rect) {
        let fill = if p.dark {
            Color32::from_white_alpha(18)
        } else {
            Color32::from_black_alpha(15)
        };
        let radius = CornerRadius::same((rect.height() * 0.5).round() as u8);
        ui.painter().rect_filled(rect, radius, fill.gamma_multiply(alpha));
        let pos = Pos2::new(rect.center().x - galley.size().x * 0.5, rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(pos, galley, fg);
    }
    let _ = resp;
    rect
}

fn paint_log_profile_chip(ui: &mut Ui, p: &Palette, label: &str, alpha: f32) -> egui::Response {
    let font = FontId::new(10.0, semibold());
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, p.secondary);
    let size = Vec2::new(galley.size().x + 10.0, 18.0);
    let sense = if alpha > 0.35 { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    if ui.is_rect_visible(rect) {
        let hover_t = ui.ctx().animate_bool_with_time(resp.id.with("logchip-hov"), resp.hovered(), 0.11);
        let fill = if p.dark {
            Color32::from_white_alpha((14.0 + 16.0 * hover_t).round() as u8)
        } else {
            Color32::from_black_alpha((12.0 + 14.0 * hover_t).round() as u8)
        };
        ui.painter().rect_filled(rect, CornerRadius::same(9), fill.gamma_multiply(alpha));
        let fg = lerp_color(p.secondary, p.text, hover_t).gamma_multiply(alpha);
        let pos = Pos2::new(rect.center().x - galley.size().x * 0.5, rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(pos, galley, fg);
    }
    resp
}

/// Paints the macOS-faithful animated 5-star / Rejected `RatingPill`.
///
/// Returns `(outer_rect, burst_origin, optional_action)`.
#[allow(clippy::too_many_arguments)]
fn paint_rating_pill(
    ui: &mut Ui,
    p: &Palette,
    id: Id,
    rating: u8,
    is_rejected: bool,
    home: StatusStripHome,
    alpha: f32,
    reduce_motion: bool,
    celebration: Option<RatingCelebration>,
    now: f64,
) -> (Rect, Pos2, Option<Action>) {
    let is_panel = home == StatusStripHome::Panel;
    let width = measure_rating_pill_width(ui, is_rejected, home);
    let height = 22.0;
    let (outer_rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());

    // Celebration curves matching Swift `RatingPill.celebrate()`.
    let (glow, shine_norm, shine_alpha, pop_scale, cel_is_reject) = if let Some(cel) = celebration {
        let elapsed = (now - cel.start_time).max(0.0) as f32;
        let g = rating_glow_curve(elapsed, cel.reduce_motion);
        if cel.reduce_motion {
            (g, 0.0, 0.0, 1.0, cel.is_reject)
        } else {
            let (sn, sa) = if elapsed < 0.75 {
                let u = smoothstep(elapsed / 0.75);
                let env = (u * PI).sin().powf(0.45);
                (-1.0 + 2.0 * u, env)
            } else {
                (0.0, 0.0)
            };
            let pop = spring_pop_curve(elapsed, 0.14, 0.14, 0.38);
            (g, sn, sa, pop, cel.is_reject)
        }
    } else {
        (0.0, 0.0, 0.0, 1.0, is_rejected)
    };

    let glow_color = if cel_is_reject {
        Color32::from_rgb(0xff, 0x59, 0x4d)
    } else {
        Color32::from_rgb(0xff, 0xd9, 0x66)
    };

    let interactive = alpha > 0.35;
    let sense = if interactive { Sense::click() } else { Sense::hover() };

    if is_rejected {
        let mut resp = ui.interact(outer_rect, id.with("reject-clear"), sense);
        if interactive {
            resp = resp.on_hover_text("Rejected — click to clear, 0–5 rates");
        }
        let action = if interactive && resp.clicked() {
            Some(Action::ToggleReject)
        } else {
            None
        };

        if ui.is_rect_visible(outer_rect) {
            let painter = ui.painter();
            let draw_rect = scale_rect_about_center(outer_rect, pop_scale);
            let radius = CornerRadius::same((draw_rect.height() * 0.5).round() as u8);

            if glow > 0.01 {
                paint_soft_capsule_glow(painter, draw_rect, glow_color, glow * alpha, 10.0);
                painter.rect_filled(draw_rect, radius, glow_color.gamma_multiply(0.24 * glow * alpha));
            }

            if interactive && resp.hovered() {
                painter.rect_filled(draw_rect, radius, p.danger.gamma_multiply(0.16 * alpha));
            }

            let icon_s = if is_panel { 11.0 } else { 12.0 } * pop_scale;
            let font = FontId::new(if is_panel { 10.5 } else { 11.0 }, semibold());
            let fg = p.danger.gamma_multiply(alpha);
            let galley = painter.layout_no_wrap("Rejected".to_owned(), font, fg);
            let content_w = icon_s + 4.0 + galley.size().x;
            let start_x = draw_rect.center().x - content_w * 0.5;
            let icon_rect = Rect::from_center_size(
                Pos2::new(start_x + icon_s * 0.5, draw_rect.center().y),
                Vec2::splat(icon_s),
            );
            icons::paint(painter, icon_rect, Icon::Reject, fg);
            painter.galley(
                Pos2::new(start_x + icon_s + 4.0, draw_rect.center().y - galley.size().y * 0.5),
                galley,
                fg,
            );

            if shine_alpha > 0.01 {
                paint_capsule_shimmer(painter, draw_rect, shine_norm, shine_alpha * alpha);
            }
        }

        return (outer_rect, outer_rect.center(), action);
    }

    // 5 interactive stars with macOS hover preview (hovering active star previews clearing to 0).
    let star_size = if is_panel { 11.5 } else { 12.5 };
    let gap = if is_panel { 1.8 } else { 2.5 };
    let horiz_pad = if is_panel { 2.0 } else { 4.0 };

    let mut star_rects = [Rect::NOTHING; 5];
    let mut hovered_star: Option<u8> = None;
    let mut clicked_star: Option<u8> = None;

    for (i, slot) in star_rects.iter_mut().enumerate() {
        let star_num = (i + 1) as u8;
        let x = outer_rect.left() + horiz_pad + (i as f32) * (star_size + gap);
        let r = Rect::from_center_size(
            Pos2::new(x + star_size * 0.5, outer_rect.center().y),
            Vec2::splat(star_size),
        );
        *slot = r;
        // Touching hit targets horizontally so clicking between two stars always lands on one.
        let hit_r = Rect::from_min_max(
            Pos2::new(r.min.x - gap * 0.5, outer_rect.min.y),
            Pos2::new(r.max.x + gap * 0.5, outer_rect.max.y),
        );
        let resp = ui.interact(hit_r, id.with(("star", i)), sense);
        if interactive && resp.hovered() {
            hovered_star = Some(star_num);
        }
        if interactive && resp.clicked() {
            clicked_star = Some(star_num);
        }
    }

    // Burst originates from the exact star that just lit (matching Swift `RatingPill.burstOrigin`).
    let burst_origin = if rating >= 1 && (rating as usize) <= 5 {
        star_rects[(rating as usize) - 1].center()
    } else {
        outer_rect.center()
    };

    if ui.is_rect_visible(outer_rect) {
        let painter = ui.painter();
        let draw_outer = scale_rect_about_center(outer_rect, pop_scale);
        let radius = CornerRadius::same((draw_outer.height() * 0.5).round() as u8);

        // Warm golden halo + inner tint flare (Swift `RatingPill` shadow & sunshine capsule).
        if glow > 0.01 {
            paint_soft_capsule_glow(painter, draw_outer, glow_color, glow * alpha, 11.0);
            painter.rect_filled(
                draw_outer,
                radius,
                Color32::from_rgb(0xff, 0xcc, 0x59).gamma_multiply(0.28 * glow * alpha),
            );
        }

        // Hover preview: hovering the already-given star previews 0 (undo), otherwise previews `h`.
        let preview_count = hovered_star.map_or(rating, |h| if h == rating { 0 } else { h });
        // Swift `RatingGlyphs.starColour`: deeper amber on light panel material so gold stays vivid.
        let star_color = if is_panel && !p.dark {
            Color32::from_rgb(0xe8, 0x9c, 0x00)
        } else {
            p.star_gold
        };

        let cel_elapsed = celebration
            .filter(|c| !c.reduce_motion && !c.is_reject)
            .map(|c| (now - c.start_time).max(0.0) as f32);

        let center = outer_rect.center();
        for (i, &r) in star_rects.iter().enumerate() {
            let star_num = (i + 1) as u8;
            let is_lit = star_num <= preview_count;
            let lit_t = if reduce_motion {
                if is_lit { 1.0 } else { 0.0 }
            } else {
                ui.ctx().animate_bool_with_time(id.with(("star-lit", i)), is_lit, 0.14)
            };

            // Cascading left-to-right ripple pop across newly lit stars during celebration
            // (fires reliably even when the floating top pill just woke from hidden!).
            let ripple_bump = if is_lit
                && let Some(el) = cel_elapsed
            {
                let local_t = el - (i as f32) * 0.025;
                if local_t > 0.0 && local_t < 0.24 {
                    let u = local_t / 0.24;
                    0.20 * (u * PI).sin()
                } else {
                    0.0
                }
            } else {
                0.0
            };

            // Scale star position around row center by `pop_scale`, plus per-star pop.
            let rel = r.center() - center;
            let draw_center = center + rel * pop_scale;
            let trans_bump = 1.0 + 0.12 * (lit_t * PI).sin() + ripple_bump;
            let draw_size = star_size * pop_scale * trans_bump;
            let draw_r = Rect::from_center_size(draw_center, Vec2::splat(draw_size));

            if lit_t > 0.45 {
                let fg = lerp_color(p.secondary, star_color, lit_t).gamma_multiply(alpha);
                icons::paint(painter, draw_r, Icon::StarFilled, fg);
            } else {
                let fg = p.secondary.gamma_multiply((0.72 + 0.28 * lit_t) * alpha);
                icons::paint(painter, draw_r, Icon::StarOutline, fg);
            }
        }

        // Diagonal light sweep clipped to the rating capsule (`RatingPill.sunshine`).
        if shine_alpha > 0.01 {
            paint_capsule_shimmer(painter, draw_outer, shine_norm, shine_alpha * alpha);
        }
    }

    let action = clicked_star.map(|k| Action::SetRating(if k == rating { 0 } else { k }));
    (outer_rect, burst_origin, action)
}

// ============================================================================
// Easing, Shimmer, Glow, and Procedural Glitter Painting
// ============================================================================

#[inline]
fn smoothstep(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

#[inline]
fn ease_out_cubic(t: f32) -> f32 {
    let x = 1.0 - t.clamp(0.0, 1.0);
    1.0 - x * x * x
}

#[inline]
fn ease_in_quad(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    x * x
}

fn rating_glow_curve(elapsed: f32, reduce_motion: bool) -> f32 {
    let (rise, fall) = if reduce_motion { (0.15, 0.80) } else { (0.12, 0.90) };
    if elapsed <= 0.0 {
        0.0
    } else if elapsed < rise {
        ease_out_cubic(elapsed / rise)
    } else if elapsed < rise + fall {
        1.0 - ease_in_quad((elapsed - rise) / fall)
    } else {
        0.0
    }
}

fn switch_glow_curve(elapsed: f32, reduce_motion: bool) -> f32 {
    let (rise, fall) = if reduce_motion { (0.12, 0.58) } else { (0.10, 0.68) };
    if elapsed <= 0.0 {
        0.0
    } else if elapsed < rise {
        ease_out_cubic(elapsed / rise)
    } else if elapsed < rise + fall {
        1.0 - ease_in_quad((elapsed - rise) / fall)
    } else {
        0.0
    }
}

fn spring_pop_curve(elapsed: f32, peak_delta: f32, rise: f32, settle: f32) -> f32 {
    if elapsed <= 0.0 || elapsed >= rise + settle {
        1.0
    } else if elapsed < rise {
        let u = ease_out_cubic(elapsed / rise);
        1.0 + peak_delta * u
    } else {
        let u = ((elapsed - rise) / settle).clamp(0.0, 1.0);
        // Damped spring settling smoothly to 1.0 with one tiny playful bounce.
        let env = (-5.5 * u).exp() * (1.0 - u);
        let osc = (u * PI * 1.65).cos();
        1.0 + peak_delta * env * osc
    }
}

fn scale_rect_about_center(rect: Rect, scale: f32) -> Rect {
    if (scale - 1.0).abs() < 1e-4 {
        rect
    } else {
        Rect::from_center_size(rect.center(), rect.size() * scale)
    }
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |u: u8, v: u8| -> u8 {
        (f32::from(u) + (f32::from(v) - f32::from(u)) * t).round().clamp(0.0, 255.0) as u8
    };
    Color32::from_rgba_unmultiplied(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()), mix(a.a(), b.a()))
}

fn paint_soft_capsule_glow(painter: &Painter, rect: Rect, color: Color32, intensity: f32, max_spread: f32) {
    let intensity = intensity.clamp(0.0, 1.0);
    if intensity <= 0.01 {
        return;
    }
    let layers = [(1.0, 0.08), (0.62, 0.14), (0.30, 0.22)];
    for (frac, base_a) in layers {
        let spread = max_spread * frac * intensity;
        let expanded = rect.expand(spread);
        let r = CornerRadius::same((expanded.height() * 0.5).round().clamp(1.0, 255.0) as u8);
        painter.rect_filled(expanded, r, color.gamma_multiply(base_a * intensity));
    }
}

/// Paints a `-18°` tilted soft white light band sweeping across `rect` (`shine_norm` in `-1.0..=1.0`),
/// clipped strictly inside `rect` to match Swift `RatingPill.sunshine`.
fn paint_capsule_shimmer(painter: &Painter, rect: Rect, shine_norm: f32, alpha: f32) {
    let alpha = alpha.clamp(0.0, 1.0);
    if alpha <= 0.01 || rect.width() < 4.0 || rect.height() < 4.0 {
        return;
    }
    let clipped = painter.with_clip_rect(rect.intersect(painter.clip_rect()));
    let w = rect.width();
    let h = rect.height();
    let band_w = (w * 0.55).max(16.0);
    let half_w = band_w * 0.5;
    let half_h = h * 1.15;
    let cx = rect.center().x + shine_norm * w * 0.90;
    let cy = rect.center().y;

    let angle = (-18.0f32).to_radians();
    let (sin_a, cos_a) = angle.sin_cos();
    let xform = |lx: f32, ly: f32| -> Pos2 { Pos2::new(cx + lx * cos_a - ly * sin_a, cy + lx * sin_a + ly * cos_a) };

    // 5-stop smooth horizontal brightness profile: clear -> 0.10 -> 0.72 -> 0.10 -> clear.
    let stops: [(f32, f32); 5] = [
        (-half_w, 0.0),
        (-half_w * 0.45, 0.12),
        (0.0, 0.72),
        (half_w * 0.45, 0.12),
        (half_w, 0.0),
    ];

    let mut mesh = Mesh::default();
    let uv = egui::epaint::WHITE_UV;
    for (lx, stop_a) in stops {
        let a = (255.0 * stop_a * alpha).round().clamp(0.0, 255.0) as u8;
        let col = Color32::from_rgba_unmultiplied(255, 255, 255, a);
        mesh.vertices.push(Vertex { pos: xform(lx, -half_h), uv, color: col });
        mesh.vertices.push(Vertex { pos: xform(lx, half_h), uv, color: col });
    }
    for seg in 0..(stops.len() - 1) {
        let i = (seg * 2) as u32;
        mesh.indices.extend_from_slice(&[i, i + 1, i + 2, i + 1, i + 3, i + 2]);
    }
    clipped.add(Shape::mesh(mesh));
}

fn paint_glitter_burst(painter: &Painter, burst: &GlitterBurst, now: f64, global_alpha: f32) {
    let elapsed_burst = now - burst.born_at;
    if elapsed_burst < 0.0 || elapsed_burst >= burst.lifetime {
        return;
    }
    for spark in &burst.sparks {
        let t_s = elapsed_burst - spark.delay;
        if t_s < 0.0 || t_s >= spark.duration {
            continue;
        }
        let raw_t = (t_s / spark.duration) as f32;
        let eased = ease_out_cubic(raw_t);
        let x = burst.origin.x + spark.angle.cos() * spark.distance * eased;
        let y = burst.origin.y + spark.angle.sin() * spark.distance * eased - spark.lift * (eased * PI).sin();
        let scale = if eased < 0.2 {
            0.3 + eased * 3.5
        } else {
            (1.0 - (eased - 0.2) * 0.6).max(0.1)
        };
        let opacity = if eased < 0.6 {
            1.0
        } else {
            (1.0 - (eased - 0.6) / 0.4).clamp(0.0, 1.0)
        } * global_alpha;
        if opacity <= 0.01 {
            continue;
        }

        let pos = Pos2::new(x, y);
        let radius = (spark.size * 0.5 * scale).max(1.0);
        let rot = spark.spin_rad * eased;
        let col = spark.color.gamma_multiply(opacity);

        // Soft sparkle bloom halo (matches Swift `.shadow(color: spark.color.opacity(0.9), radius: 3)`).
        painter.circle_filled(pos, radius * 1.45, spark.color.gamma_multiply(opacity * 0.22));
        painter.circle_filled(pos, radius * 0.95, spark.color.gamma_multiply(opacity * 0.32));

        match spark.glyph {
            SparkGlyph::Sparkle4 => paint_sparkle_4pt(painter, pos, radius, rot, col),
            SparkGlyph::Star5 => paint_sparkle_5pt(painter, pos, radius, rot, col),
            SparkGlyph::Dot => {
                painter.circle_filled(pos, radius * 0.55, col);
            }
        }
    }
}

fn paint_sparkle_4pt(painter: &Painter, center: Pos2, radius: f32, rot: f32, color: Color32) {
    let inner = radius * 0.24;
    let mut mesh = Mesh::default();
    let uv = egui::epaint::WHITE_UV;
    mesh.vertices.push(Vertex { pos: center, uv, color });
    for i in 0..8 {
        let a = rot + (i as f32) * (PI * 0.25);
        let r = if i % 2 == 0 { radius } else { inner };
        let pos = Pos2::new(center.x + a.cos() * r, center.y + a.sin() * r);
        mesh.vertices.push(Vertex { pos, uv, color });
    }
    for i in 0..8u32 {
        let next = (i + 1) % 8;
        mesh.indices.extend_from_slice(&[0, 1 + i, 1 + next]);
    }
    painter.add(Shape::mesh(mesh));
}

fn paint_sparkle_5pt(painter: &Painter, center: Pos2, radius: f32, rot: f32, color: Color32) {
    let inner = radius * 0.44;
    let mut pts = Vec::with_capacity(10);
    for i in 0..10 {
        let a = rot - PI * 0.5 + (i as f32) * (PI * 0.2);
        let r = if i % 2 == 0 { radius } else { inner };
        pts.push(Pos2::new(center.x + a.cos() * r, center.y + a.sin() * r));
    }
    // Star polygon split into 5 triangles from center so concave vertices render cleanly in egui.
    let mut mesh = Mesh::default();
    let uv = egui::epaint::WHITE_UV;
    mesh.vertices.push(Vertex { pos: center, uv, color });
    for &p in &pts {
        mesh.vertices.push(Vertex { pos: p, uv, color });
    }
    for i in 0..10u32 {
        let next = (i + 1) % 10;
        mesh.indices.extend_from_slice(&[0, 1 + i, 1 + next]);
    }
    painter.add(Shape::mesh(mesh));
}

/// Helper to paint a centered `StatusStrip` panel header row in the Inspector.
#[allow(clippy::too_many_arguments)]
pub fn paint_panel_header_strip(
    ui: &mut Ui,
    available_rect: Rect,
    p: &Palette,
    pane_id: u64,
    item: &SessionItem,
    st: &WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) -> Rect {
    if available_rect.width() < 48.0 || available_rect.height() < 16.0 {
        return Rect::NOTHING;
    }
    let mut painted = Rect::NOTHING;
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(available_rect)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            painted = paint_status_controls(
                ui,
                p,
                pane_id,
                item,
                st,
                f,
                StatusStripHome::Panel,
                1.0,
                false,
                out,
            );
        },
    );
    painted
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obs(item_key: i64, rating: u8, is_rejected: bool, showing_jpeg: bool, log_label: Option<&str>) -> StatusObservation {
        StatusObservation {
            item_key,
            rating,
            is_rejected,
            is_pair: true,
            showing_jpeg,
            is_video: true,
            log_label: log_label.map(str::to_owned),
        }
    }

    #[test]
    fn observation_detects_same_item_changes_and_ignores_navigation() {
        let ctx = egui::Context::default();
        // Initial observation never triggers celebration.
        let f0 = observe_status_changes(&ctx, 1, obs(10, 0, false, false, None), false);
        assert!(!f0.any());
        assert!(!has_active_animation(&ctx, 1));

        // Rating change on same item triggers rating celebration.
        let f1 = observe_status_changes(&ctx, 1, obs(10, 4, false, false, None), false);
        assert!(f1.rating_changed);
        assert!(!f1.pair_changed);
        assert!(!f1.log_changed);
        assert!(has_active_animation(&ctx, 1));

        // Idempotent second call in same frame does not re-trigger.
        let f1_dup = observe_status_changes(&ctx, 1, obs(10, 4, false, false, None), false);
        assert!(!f1_dup.any());

        // Switching RAW -> JPG on same item triggers pair celebration.
        let f2 = observe_status_changes(&ctx, 1, obs(10, 4, false, true, None), false);
        assert!(f2.pair_changed);
        assert!(!f2.rating_changed);

        // Switching LOG -> 709 on same item triggers log celebration.
        let f3 = observe_status_changes(&ctx, 1, obs(10, 4, false, true, Some("V-Log")), false);
        assert!(f3.log_changed);

        // Navigating to a different item with different rating/format does NOT trigger celebration.
        let f_nav = observe_status_changes(&ctx, 1, obs(20, 5, false, false, None), false);
        assert!(!f_nav.any());
    }

    #[test]
    fn reduce_motion_suppresses_pending_glitter_bursts_but_keeps_glow() {
        let ctx = egui::Context::default();
        let _ = observe_status_changes(&ctx, 7, obs(1, 0, false, false, None), true);
        let f = observe_status_changes(&ctx, 7, obs(1, 5, false, false, None), true);
        assert!(f.rating_changed);
        let st = ctx.data(|d| d.get_temp::<StatusAnimState>(anim_state_id(7))).unwrap();
        assert!(st.rating_celebration.is_some());
        assert!(st.pending_rating_burst.is_none());
        assert!(st.bursts.is_empty());
    }

    #[test]
    fn single_format_label_normalizes_unpaired_stills_and_skips_video() {
        let make = |name: &str, kind: MediaKind| SessionItem {
            key: 1,
            root_key: 1,
            path: std::path::PathBuf::from(format!("/photos/{name}")),
            rel_path: name.to_owned(),
            kind,
            size: 1024,
            modified: Some(std::time::UNIX_EPOCH),
            modified_secs: None,
            pixel_size: None,
            orientation: Some(1),
            camera_make: None,
            camera_model: None,
            rating: None,
            is_rejected: false,
            is_binned: false,
            label: None,
            has_note: false,
            has_edit: false,
            duration_seconds: None,
        };
        assert_eq!(single_format_label(&make("DSCF0001.RAF", MediaKind::Raw)).as_deref(), Some("RAW"));
        assert_eq!(single_format_label(&make("IMG_0001.jpeg", MediaKind::Image)).as_deref(), Some("JPG"));
        assert_eq!(single_format_label(&make("IMG_0002.HEIF", MediaKind::Image)).as_deref(), Some("HEIC"));
        assert_eq!(single_format_label(&make("shot.png", MediaKind::Image)).as_deref(), Some("PNG"));
        assert_eq!(single_format_label(&make("scan.tiff", MediaKind::Image)).as_deref(), Some("TIF"));
        assert_eq!(single_format_label(&make("clip.mov", MediaKind::Video)), None);
    }
}
