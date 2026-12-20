//! The grid's state on the thread that handles input (the main thread in the
//! app): the items, the layout, the scroll position, the selection. No GPU.
//!
//! Every change is cheap (the layout is O(sections), a scroll is a number).
//! [`GridModel::publish`] hands an immutable [`View`] to the renderer, which
//! may run on the window's render thread; the hand-over is one `Arc` behind a
//! mutex held for nanoseconds.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::item::{Item, Run, SortOrder, day_runs};
use crate::layout::{Hit, Layout, LayoutOptions, Mode, Params, Placed, Rect};
use crate::motion::{Tween, ZOOM_SECS};
use crate::nav::{self, Nav};
use crate::selection::{Modifiers, Selection, nearest_surviving_index};

/// Position of an item within a connected Virtual-Copy family rail (matching
/// Swift `AssetCell.swift` `CopyGroupPosition`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CopyGroupRole {
    /// Not part of a multi-version virtual-copy family.
    #[default]
    Solo,
    /// First tile (original) of a connected copy family; connects right.
    Leading,
    /// Interior virtual copy; connects left and right.
    Middle,
    /// Last virtual copy in the family; connects left.
    Trailing,
}

/// Which item stays put through a relayout, and where on screen (matching
/// macOS Swift `AssetGridController.PlaceAnchor`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PlaceAnchor {
    /// Resting at the very top: stays at `scroll == 0.0` across reflows and
    /// streaming deliveries.
    Top,
    /// Resting at the very bottom: stays pinned at `max_scroll()`.
    Bottom,
    /// Keeps `id`'s center at `fraction` of the visible viewport band.
    Item { id: i64, fraction: f32 },
    /// Places `id`'s leading edge flush with the top of the visible band.
    ItemAtTop { id: i64 },
}

impl PlaceAnchor {
    /// Returns the anchored item id if this anchor names a specific item.
    pub fn id(self) -> Option<i64> {
        match self {
            Self::Top | Self::Bottom => None,
            Self::Item { id, .. } | Self::ItemAtTop { id } => Some(id),
        }
    }
}

/// Backwards-compatible alias for [`PlaceAnchor`].
pub type Anchor = PlaceAnchor;

/// What the renderer draws: an immutable snapshot of the model.
#[derive(Clone, Debug)]
pub struct View {
    pub items: Arc<Vec<Item>>,
    pub layout: Arc<Layout>,
    /// Scroll position along the layout's axis, in points.
    pub scroll: f64,
    /// Pixels per point.
    pub scale: f64,
    pub selection: Arc<Selection>,
    /// Optional Virtual-Copy connected rail roles keyed by item id.
    pub copy_rails: Arc<HashMap<i64, CopyGroupRole>>,
    /// Optional set of paired RAW+JPG item ids.
    pub paired_items: Arc<HashSet<i64>>,
    /// When `true` (`\` key held), the grid renders untouched original thumbnails
    /// instead of edited thumbnails.
    pub show_original: bool,
    /// Bumped on every publish.
    pub serial: u64,
}

/// Where the model leaves its latest [`View`] for the renderer.
#[derive(Clone, Default)]
pub struct ViewSlot(Arc<SlotInner>);

#[derive(Default)]
struct SlotInner {
    view: Mutex<Option<Arc<View>>>,
    serial: AtomicU64,
}

impl ViewSlot {
    pub fn latest(&self) -> Option<Arc<View>> {
        self.0.view.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The serial of the latest view; cheap, for "did anything change".
    pub fn serial(&self) -> u64 {
        self.0.serial.load(Ordering::Acquire)
    }

    /// Publishes an externally built [`View`] into this slot.
    pub fn publish(&self, view: Arc<View>) {
        self.put(view);
    }

    fn put(&self, view: Arc<View>) {
        let serial = view.serial;
        *self.0.view.lock().unwrap_or_else(|e| e.into_inner()) = Some(view);
        self.0.serial.store(serial, Ordering::Release);
    }
}

/// Distance kept between a revealed item and the viewport edge, in points.
const REVEAL_PAD: f64 = 8.0;

/// Duration of an eased grid scroll jump (e.g. Page Up/Down, Home/End, reveal,
/// date scrubber jump), in seconds (~140 ms).
pub const SCROLL_ANIM_SECS: f64 = 0.14;

/// Minimum scroll delta (points) that triggers an eased scroll animation;
/// smaller sub-pixel deltas snap immediately to avoid spinning frames.
const SCROLL_ANIM_MIN_DELTA: f64 = 0.5;

pub struct GridModel {
    items: Arc<Vec<Item>>,
    /// Exact `item.id -> index` lookup so anchoring never depends on `(key, id)`
    /// sort monotonicity (Filename / Size / Rating sorts, duplicate timestamps,
    /// negative virtual-copy ids).
    id_to_index: HashMap<i64, usize>,
    order: SortOrder,
    runs: Vec<Run>,
    layout: Arc<Layout>,
    scale: f64,
    scroll: f64,
    top_inset: f64,
    group_by_day: bool,
    /// Kept through relayouts until the user scrolls or changes selection, so a
    /// series of relayouts (a resize, a zoom drag, scan ticks) never walks the
    /// place away (the Swift grid's `placeAnchor` rule).
    sticky: Option<PlaceAnchor>,
    /// A running tile-size zoom (see [`GridModel::zoom_to`]).
    tile_anim: Option<Tween>,
    /// A running ~140 ms eased scroll jump (see [`GridModel::scroll_to_eased`]).
    scroll_anim: Option<Tween>,
    selection: Arc<Selection>,
    copy_rails: Arc<HashMap<i64, CopyGroupRole>>,
    paired_items: Arc<HashSet<i64>>,
    show_original: bool,
    serial: u64,
    dirty: bool,
    slot: ViewSlot,
}

impl GridModel {
    /// `params` gives the viewport in points, the tile size and the mode.
    pub fn new(items: Vec<Item>, order: SortOrder, params: Params, scale: f64) -> GridModel {
        let mut id_to_index = HashMap::with_capacity(items.len());
        for (i, it) in items.iter().enumerate() {
            id_to_index.entry(it.id).or_insert(i);
        }
        let runs = day_runs(&items);
        let layout = Arc::new(Layout::new(&runs, items.len() as u32, params));
        let selection = Arc::new(Selection::new(items.len() as u32));
        GridModel {
            items: Arc::new(items),
            id_to_index,
            order,
            runs,
            layout,
            scale,
            scroll: 0.0,
            top_inset: 0.0,
            group_by_day: true,
            sticky: None,
            tile_anim: None,
            scroll_anim: None,
            selection,
            copy_rails: Arc::new(HashMap::new()),
            paired_items: Arc::new(HashSet::new()),
            show_original: false,
            serial: 0,
            dirty: true,
            slot: ViewSlot::default(),
        }
    }

    // ---- reading ------------------------------------------------------------

    pub fn items(&self) -> &Arc<Vec<Item>> {
        &self.items
    }
    pub fn order(&self) -> SortOrder {
        self.order
    }
    pub fn runs(&self) -> &[Run] {
        &self.runs
    }
    pub fn layout(&self) -> &Layout {
        &self.layout
    }
    pub fn params(&self) -> Params {
        self.layout.params
    }
    pub fn mode(&self) -> Mode {
        self.layout.params.mode
    }
    pub fn scale(&self) -> f64 {
        self.scale
    }
    pub fn scroll(&self) -> f64 {
        self.scroll
    }
    pub fn top_inset(&self) -> f64 {
        self.top_inset
    }
    pub fn group_by_day(&self) -> bool {
        self.group_by_day
    }
    pub fn max_scroll(&self) -> f64 {
        self.layout.max_scroll()
    }
    pub fn selection(&self) -> &Selection {
        &self.selection
    }
    /// The ids of the selected items, in display order.
    pub fn selected_ids(&self) -> Vec<i64> {
        self.selection.iter().filter_map(|i| self.items.get(i as usize).map(|it| it.id)).collect()
    }
    pub fn focus(&self) -> Option<u32> {
        self.selection.focus()
    }
    /// The renderer's end of the hand-over.
    pub fn view_slot(&self) -> ViewSlot {
        self.slot.clone()
    }

    /// Sets the Virtual-Copy connected rail roles keyed by item id.
    pub fn set_copy_rail_roles(&mut self, roles: HashMap<i64, CopyGroupRole>) {
        if *self.copy_rails != roles {
            self.copy_rails = Arc::new(roles);
            self.dirty = true;
        }
    }

    /// Installs a pre-shared `Arc` of Virtual-Copy rail roles in O(1) using pointer identity.
    pub fn set_copy_rail_roles_arc(&mut self, roles: Arc<HashMap<i64, CopyGroupRole>>) {
        if !Arc::ptr_eq(&self.copy_rails, &roles) {
            self.copy_rails = roles;
            self.dirty = true;
        }
    }

    /// Returns the Virtual-Copy rail role for `id` (`Solo` when absent).
    pub fn copy_rail_role(&self, id: i64) -> CopyGroupRole {
        self.copy_rails.get(&id).copied().unwrap_or(CopyGroupRole::Solo)
    }

    /// Sets the set of paired RAW+JPG item ids.
    pub fn set_paired_items(&mut self, paired: HashSet<i64>) {
        if *self.paired_items != paired {
            self.paired_items = Arc::new(paired);
            self.dirty = true;
        }
    }

    /// Installs a pre-shared `Arc` of paired RAW+JPG item ids in O(1) using pointer identity.
    pub fn set_paired_items_arc(&mut self, paired: Arc<HashSet<i64>>) {
        if !Arc::ptr_eq(&self.paired_items, &paired) {
            self.paired_items = paired;
            self.dirty = true;
        }
    }

    /// True if `id` is a paired RAW+JPG item.
    pub fn is_paired(&self, id: i64) -> bool {
        self.paired_items.contains(&id)
    }

    /// Toggles showing untouched original embedded thumbnails (`\` key).
    pub fn set_show_original(&mut self, show_original: bool) {
        if self.show_original != show_original {
            self.show_original = show_original;
            self.dirty = true;
        }
    }

    /// True when showing untouched original thumbnails (`\` key).
    pub fn show_original(&self) -> bool {
        self.show_original
    }

    /// The anchor the next relayout keeps in place: the sticky one, or a fresh
    /// capture if the user scrolled or changed selection since the last relayout.
    pub fn place_anchor(&self) -> Option<PlaceAnchor> {
        self.sticky.or_else(|| self.capture_anchor())
    }

    /// Sets the sticky anchor (e.g. for per-tab/scope persistence) and applies
    /// it immediately if items are loaded.
    pub fn set_place_anchor(&mut self, anchor: Option<PlaceAnchor>) {
        self.sticky = anchor;
        self.scroll_anim = None;
        if self.items.is_empty() {
            return;
        }
        if let Some(a) = anchor {
            let before = self.scroll;
            if !self.apply_anchor(a) {
                self.sticky = None;
            }
            self.scroll = self.scroll.clamp(0.0, self.layout.max_scroll());
            if self.scroll != before {
                self.dirty = true;
            }
        }
    }

    /// Clears any sticky anchor (e.g. when switching tabs or scopes).
    pub fn clear_sticky(&mut self) {
        self.sticky = None;
    }

    /// Captures the current viewport anchor using macOS Swift `captureAnchor()`
    /// rules: `Top` when at top (`scroll <= 1.0`), `Bottom` when at bottom
    /// (`max_scroll > 1.0 && scroll >= max_scroll - 1.0`), otherwise the visible
    /// selected item closest to viewport center, or the nearest visible item.
    pub fn capture_anchor(&self) -> Option<PlaceAnchor> {
        if self.items.is_empty() {
            return None;
        }
        if self.scroll <= 1.0 {
            return Some(PlaceAnchor::Top);
        }
        let max_scroll = self.layout.max_scroll();
        if max_scroll > 1.0 && self.scroll >= max_scroll - 1.0 {
            return Some(PlaceAnchor::Bottom);
        }
        let (band_start, band_len) = self.layout.visible_band(self.scroll);
        let (cx, cy) = match self.mode() {
            Mode::Grid => (self.layout.params.viewport_w / 2.0, band_start + band_len / 2.0),
            Mode::Strip => (band_start + band_len / 2.0, self.layout.params.viewport_h / 2.0),
        };
        let mut best_selected: Option<(f64, u32, Rect)> = None;
        let mut best_any: Option<(f64, u32, Rect)> = None;
        self.layout.visit(band_start, band_start + band_len, |p| {
            if let Placed::Tile { index, rect } = p {
                let (start, len) = self.layout.main_axis(&rect);
                if start + len <= band_start || start >= band_start + band_len {
                    return;
                }
                let d = (rect.x + rect.w / 2.0 - cx).hypot(rect.y + rect.h / 2.0 - cy);
                if self.selection.contains(index) && best_selected.is_none_or(|(b, _, _)| d < b) {
                    best_selected = Some((d, index, rect));
                }
                if best_any.is_none_or(|(b, _, _)| d < b) {
                    best_any = Some((d, index, rect));
                }
            }
        });
        let (index, rect) = match best_selected.or(best_any) {
            Some((_, idx, rect)) => (idx, rect),
            None => {
                let idx = self.layout.nearest(cx, cy)?;
                (idx, self.layout.item_rect(idx))
            }
        };
        let (start, len) = self.layout.main_axis(&rect);
        let fraction = ((start + len / 2.0 - band_start) / band_len).clamp(0.0, 1.0) as f32;
        let it = self.items.get(index as usize)?;
        Some(PlaceAnchor::Item { id: it.id, fraction })
    }

    /// Backwards-compatible alias for [`Self::capture_anchor`].
    pub fn anchor(&self) -> Option<PlaceAnchor> {
        self.capture_anchor()
    }

    /// How far, in points, `anchor`'s target moved on screen since it was taken.
    pub fn drift(&self, anchor: &PlaceAnchor) -> Option<f64> {
        match *anchor {
            PlaceAnchor::Top => (!self.items.is_empty()).then_some(self.scroll.abs()),
            PlaceAnchor::Bottom => (!self.items.is_empty()).then_some((self.scroll - self.layout.max_scroll()).abs()),
            PlaceAnchor::Item { id, fraction } => {
                let index = *self.id_to_index.get(&id)? as u32;
                let r = self.layout.item_rect(index);
                let (start, len) = self.layout.main_axis(&r);
                let (band_start, band_len) = self.layout.visible_band(self.scroll);
                let now = (start + len / 2.0 - band_start) / band_len;
                Some((now - f64::from(fraction)).abs() * band_len)
            }
            PlaceAnchor::ItemAtTop { id } => {
                let index = *self.id_to_index.get(&id)? as u32;
                let r = self.layout.item_rect(index);
                let (start, _) = self.layout.main_axis(&r);
                let (band_start, _) = self.layout.visible_band(self.scroll);
                Some((start - band_start).abs())
            }
        }
    }

    /// Converts a point in the viewport (points, origin top left) to document coordinates.
    pub fn to_document(&self, x: f64, y: f64) -> (f64, f64) {
        match self.mode() {
            Mode::Grid => (x, y + self.scroll),
            Mode::Strip => (x + self.scroll, y),
        }
    }

    /// What is under a viewport point.
    pub fn hit(&self, x: f64, y: f64) -> Option<Hit> {
        let (dx, dy) = self.to_document(x, y);
        self.layout.hit(dx, dy)
    }

    /// The headers on screen, with their day and rectangle in viewport
    /// points, for the UI to draw the date labels over the grid.
    pub fn visible_headers(&self, mut f: impl FnMut(i32, Rect)) {
        self.visible_headers_with_counts(|day, _count, rect| f(day, rect));
    }

    /// Like [`Self::visible_headers`], also passing the number of items in each day section.
    pub fn visible_headers_with_counts(&self, mut f: impl FnMut(i32, usize, Rect)) {
        if self.mode() != Mode::Grid {
            return;
        }
        let view = self.layout.viewport_len();
        self.layout.visit(self.scroll, self.scroll + view, |p| {
            if let Placed::Header { section, rect } = p {
                let sec = &self.layout.sections()[section as usize];
                f(sec.day, sec.count as usize, Rect { y: rect.y - self.scroll, ..rect });
            }
        });
    }

    /// Returns `(day, item_count)` for every day section in current layout order,
    /// used by the left-edge Date Timeline Scrubber to draw proportional density bands.
    pub fn day_counts(&self) -> Vec<(i32, usize)> {
        if !self.group_by_day {
            return Vec::new();
        }
        self.layout.sections().iter().map(|s| (s.day, s.count as usize)).collect()
    }

    /// Returns `(day, start_frac, end_frac)` (`0.0..=1.0`) for every laid-out day
    /// section in [`Mode::Grid`], computed from actual section Y positions
    /// (`top / extent .. (top + header + rows * pitch) / extent`).
    /// Returns an empty vector when `!group_by_day` or in [`Mode::Strip`].
    pub fn day_spans(&self) -> Vec<(i32, f32, f32)> {
        if self.mode() != Mode::Grid || !self.group_by_day || self.layout.extent <= 0.0 {
            return Vec::new();
        }
        let extent = self.layout.extent;
        let header = self.layout.header_height();
        let cols = self.layout.cols.max(1);
        let pitch = self.layout.pitch;
        self.layout
            .sections()
            .iter()
            .filter(|s| s.count > 0)
            .map(|s| {
                let rows = f64::from(s.count.div_ceil(cols));
                let start = (s.top / extent).clamp(0.0, 1.0) as f32;
                let end = ((s.top + header + rows * pitch) / extent).clamp(0.0, 1.0) as f32;
                (s.day, start, end.max(start))
            })
            .collect()
    }

    /// Fraction of the total document currently visible in the viewport (`0.0..=1.0`).
    pub fn visible_fraction(&self) -> f64 {
        let total = self.layout.extent;
        let view = self.layout.viewport_len();
        if total <= 0.0 || view <= 0.0 {
            1.0
        } else {
            (view / total).clamp(0.0, 1.0)
        }
    }

    /// The tiles on screen, with their item index and rectangle in viewport
    /// points (adjusted by the scroll offset along the active scroll axis).
    pub fn visible_tiles(&self, mut f: impl FnMut(u32, Rect)) {
        let view = self.layout.viewport_len();
        let mode = self.mode();
        let scroll = self.scroll;
        self.layout.visit(scroll, scroll + view, |p| {
            if let Placed::Tile { index, rect } = p {
                let adjusted = match mode {
                    Mode::Grid => Rect { y: rect.y - scroll, ..rect },
                    Mode::Strip => Rect { x: rect.x - scroll, ..rect },
                };
                f(index, adjusted);
            }
        });
    }

    // ---- scrolling (by the user: drops the sticky anchor) ---------------------

    /// Immediate scroll to `scroll` (clamped to `0.0..=max_scroll`).
    /// Cancels any running eased scroll jump and drops the sticky anchor.
    pub fn set_scroll(&mut self, scroll: f64) {
        self.scroll_anim = None;
        let s = if scroll.is_finite() { scroll.clamp(0.0, self.layout.max_scroll()) } else { self.scroll };
        if s != self.scroll {
            self.scroll = s;
            self.dirty = true;
        }
        self.sticky = None;
    }

    /// Where the scroll position is heading: the destination of a running eased
    /// scroll jump, else the current scroll offset.
    pub fn scroll_target(&self) -> f64 {
        self.scroll_anim.map_or(self.scroll, |a| a.to).clamp(0.0, self.layout.max_scroll())
    }

    /// Whether a ~140 ms eased scroll jump is currently running.
    pub fn is_scroll_animating(&self) -> bool {
        self.scroll_anim.is_some()
    }

    /// Immediately cancels any running eased scroll jump at the current scroll position.
    pub fn stop_scroll_anim(&mut self) {
        self.scroll_anim = None;
    }

    /// Smoothly eases the scroll offset to `target` over [`SCROLL_ANIM_SECS`]
    /// (~140 ms) using cubic ease-out, or snaps immediately when `reduce_motion`
    /// is `true`. Drops the sticky anchor and settles cleanly to exact `target`.
    pub fn scroll_to_eased(&mut self, target: f64, reduce_motion: bool, now: Instant) {
        let max_scroll = self.layout.max_scroll();
        let clamped = if target.is_finite() {
            target.clamp(0.0, max_scroll)
        } else {
            self.scroll.clamp(0.0, max_scroll)
        };
        if reduce_motion {
            self.set_scroll(clamped);
            return;
        }
        self.sticky = None;
        if let Some(tw) = self.scroll_anim {
            if (tw.to - clamped).abs() < 1e-6 {
                return;
            }
            // Sample the in-flight position at `now` so retargeting has zero jump.
            let mid = tw.at(now).0.clamp(0.0, max_scroll);
            if mid != self.scroll {
                self.scroll = mid;
                self.dirty = true;
            }
        }
        if (clamped - self.scroll).abs() < SCROLL_ANIM_MIN_DELTA {
            self.scroll_anim = None;
            if clamped != self.scroll {
                self.scroll = clamped;
                self.dirty = true;
            }
            return;
        }
        self.scroll_anim = Some(Tween::new(self.scroll, clamped, now, SCROLL_ANIM_SECS));
    }

    /// Smoothly eases scroll by `delta` accumulated from [`Self::scroll_target`],
    /// or snaps immediately when `reduce_motion` is `true`.
    pub fn scroll_by_eased(&mut self, delta: f64, reduce_motion: bool, now: Instant) {
        if !delta.is_finite() {
            return;
        }
        let target = self.scroll_target() + delta;
        self.scroll_to_eased(target, reduce_motion, now);
    }

    pub fn scroll_fraction(&self) -> f64 {
        let max = self.layout.max_scroll();
        if max <= 0.0 { 0.0 } else { (self.scroll / max).clamp(0.0, 1.0) }
    }

    pub fn set_scroll_fraction(&mut self, frac: f64) {
        let f = if frac.is_finite() { frac.clamp(0.0, 1.0) } else { 0.0 };
        self.set_scroll(f * self.layout.max_scroll());
    }

    /// Smoothly eases scroll to document fraction `frac` (`0.0..=1.0`), or
    /// snaps immediately when `reduce_motion` is `true`.
    pub fn set_scroll_fraction_eased(&mut self, frac: f64, reduce_motion: bool, now: Instant) {
        let f = if frac.is_finite() { frac.clamp(0.0, 1.0) } else { 0.0 };
        self.scroll_to_eased(f * self.layout.max_scroll(), reduce_motion, now);
    }

    /// Immediate manual scroll (wheel / trackpad). Cancels any running eased
    /// scroll jump so direct scrolling stays 1:1 instant with zero lag.
    pub fn scroll_by(&mut self, delta: f64) {
        self.set_scroll(self.scroll + delta);
    }

    /// Scrolls so `index` sits in the middle of the viewport.
    pub fn center_on(&mut self, index: u32) {
        let s = self.layout.scroll_to_place(index, 0.5);
        self.set_scroll(s);
    }

    /// Smoothly eases scroll so `index` sits in the middle of the viewport, or
    /// snaps immediately when `reduce_motion` is `true`.
    pub fn center_on_eased(&mut self, index: u32, reduce_motion: bool, now: Instant) {
        let s = self.layout.scroll_to_place(index, 0.5);
        self.scroll_to_eased(s, reduce_motion, now);
    }

    /// Scrolls the least so `index` is fully visible.
    pub fn reveal(&mut self, index: u32) {
        let s = self.layout.reveal(index, self.scroll, REVEAL_PAD);
        self.set_scroll(s);
    }

    /// Smoothly eases the minimum scroll so `index` is fully visible, or snaps
    /// immediately when `reduce_motion` is `true`.
    pub fn reveal_eased(&mut self, index: u32, reduce_motion: bool, now: Instant) {
        if reduce_motion {
            self.reveal(index);
            return;
        }
        let base = self.scroll_target();
        let s = self.layout.reveal(index, base, REVEAL_PAD);
        if (s - base).abs() > 1e-6 {
            self.scroll_to_eased(s, false, now);
        } else {
            self.sticky = None;
        }
    }

    // ---- relayouts (keep the place) ------------------------------------------

    fn layout_options(&self) -> LayoutOptions {
        LayoutOptions { top_inset: self.top_inset, group_by_day: self.group_by_day }
    }

    fn apply_anchor(&mut self, anchor: PlaceAnchor) -> bool {
        match anchor {
            PlaceAnchor::Top => {
                self.scroll = 0.0;
                true
            }
            PlaceAnchor::Bottom => {
                self.scroll = self.layout.max_scroll();
                true
            }
            PlaceAnchor::Item { id, fraction } => {
                if let Some(&idx) = self.id_to_index.get(&id) {
                    self.scroll = self.layout.scroll_to_place(idx as u32, f64::from(fraction));
                    true
                } else {
                    false
                }
            }
            PlaceAnchor::ItemAtTop { id } => {
                if let Some(&idx) = self.id_to_index.get(&id) {
                    self.scroll = self.layout.scroll_to_place_at_top(idx as u32);
                    true
                } else {
                    false
                }
            }
        }
    }

    fn relayout(&mut self, params: Params, items: Option<(Vec<Item>, SortOrder)>) {
        if let Some(tw) = self.scroll_anim.take() {
            self.scroll = tw.to.clamp(0.0, self.layout.max_scroll());
        }
        let anchor = self.sticky.or_else(|| self.capture_anchor());
        self.sticky = anchor;
        let mut removed_fallback: Option<u32> = None;
        if let Some((new_items, order)) = items {
            let mut new_id_to_index = HashMap::with_capacity(new_items.len());
            for (i, it) in new_items.iter().enumerate() {
                new_id_to_index.entry(it.id).or_insert(i);
            }
            if let Some(PlaceAnchor::Item { id, .. } | PlaceAnchor::ItemAtTop { id }) = anchor
                && !new_id_to_index.contains_key(&id)
                && !new_items.is_empty()
                && let Some(&old_idx) = self.id_to_index.get(&id)
            {
                removed_fallback = nearest_surviving_index(&self.items, old_idx, &new_id_to_index);
            }
            let selection = self.selection.remap_with_index(&self.items, &new_id_to_index, new_items.len());
            self.runs = day_runs(&new_items);
            self.items = Arc::new(new_items);
            self.id_to_index = new_id_to_index;
            self.order = order;
            self.selection = Arc::new(selection);
        }
        let opts = self.layout_options();
        self.layout = Arc::new(Layout::new_with_options(&self.runs, self.items.len() as u32, params, opts));
        if !self.items.is_empty()
            && let Some(a) = anchor
            && !self.apply_anchor(a)
        {
            match (a, removed_fallback) {
                (PlaceAnchor::Item { fraction, .. }, Some(idx)) => {
                    self.scroll = self.layout.scroll_to_place(idx, f64::from(fraction));
                }
                (PlaceAnchor::ItemAtTop { .. }, Some(idx)) => {
                    self.scroll = self.layout.scroll_to_place_at_top(idx);
                }
                _ => {
                    self.scroll = self.scroll.clamp(0.0, self.layout.max_scroll());
                }
            }
            self.sticky = self.capture_anchor();
        }
        self.scroll = self.scroll.clamp(0.0, self.layout.max_scroll());
        self.dirty = true;
    }

    /// Sets the additional top inset in points before the first section in
    /// [`Mode::Grid`] (e.g. overlaid floating top chrome), triggering a relayout
    /// only when changed by `> 0.5` pt.
    pub fn set_top_inset(&mut self, top_inset: f64) {
        let next = if top_inset.is_finite() { top_inset.max(0.0) } else { 0.0 };
        if (next - self.top_inset).abs() <= 0.5 && !(next == 0.0 && self.top_inset != 0.0) {
            return;
        }
        let at_top = self.scroll_target() <= 1.0 && matches!(self.sticky, None | Some(PlaceAnchor::Top));
        self.top_inset = next;
        if at_top {
            self.scroll_anim = None;
            self.layout = Arc::new(Layout::new_with_options(
                &self.runs,
                self.items.len() as u32,
                self.layout.params,
                self.layout_options(),
            ));
            self.scroll = 0.0;
            self.dirty = true;
        } else {
            self.relayout(self.layout.params, None);
        }
    }

    /// Enables or disables day-section grouping and day headers in [`Mode::Grid`].
    pub fn set_group_by_day(&mut self, group_by_day: bool) {
        if self.group_by_day != group_by_day {
            self.group_by_day = group_by_day;
            self.relayout(self.layout.params, None);
        }
    }

    /// A new viewport (points) or display scale.
    ///
    /// When only `height` changes (`width` unchanged), scroll stays fixed
    /// (clamped to the new `max_scroll`) and any sticky anchor is re-captured
    /// in the new viewport height (Swift `adjustWithoutReflow`).
    pub fn set_viewport(&mut self, width: f64, height: f64, scale: f64) {
        let mut p = self.layout.params;
        let width_changed = p.viewport_w != width;
        let height_changed = p.viewport_h != height;
        p.viewport_w = width;
        p.viewport_h = height;
        let scale_changed = self.scale != scale;
        self.scale = scale;
        if !width_changed && height_changed {
            self.layout = Arc::new(Layout::new_with_options(
                &self.runs,
                self.items.len() as u32,
                p,
                self.layout_options(),
            ));
            let max_scroll = self.layout.max_scroll();
            self.scroll = self.scroll.clamp(0.0, max_scroll);
            if let Some(tw) = self.scroll_anim.as_mut() {
                tw.to = tw.to.clamp(0.0, max_scroll);
                if (tw.to - self.scroll).abs() < SCROLL_ANIM_MIN_DELTA {
                    self.scroll = tw.to;
                    self.scroll_anim = None;
                }
            }
            if self.sticky.is_some() && !self.items.is_empty() {
                self.sticky = self.capture_anchor();
            }
            self.dirty = true;
        } else if p != self.layout.params {
            self.relayout(p, None);
        } else if scale_changed {
            self.dirty = true;
        }
    }

    /// Sets the target tile size at once (cancels a running zoom).
    pub fn set_tile(&mut self, tile: f64) {
        self.tile_anim = None;
        self.apply_tile(tile);
    }

    fn apply_tile(&mut self, tile: f64) {
        let mut p = self.layout.params;
        p.tile = tile.max(8.0);
        if p != self.layout.params {
            self.relayout(p, None);
        }
    }

    /// Where the tile size is heading: the end of a running zoom, else the
    /// current size. Chrome (the slider) and accumulating gestures read this.
    pub fn tile_target(&self) -> f64 {
        self.tile_anim.map_or(self.layout.params.tile, |a| a.to)
    }

    /// Whether a tile-size zoom or eased scroll jump is still running
    /// (the caller keeps repainting until `false`).
    pub fn is_animating(&self) -> bool {
        self.tile_anim.is_some() || self.scroll_anim.is_some()
    }

    /// Eases the tile size to `target` over ~180 ms, keeping the place: the
    /// item under `anchor` (a viewport point, points) stays at the same height
    /// on screen; without one, the selected/centre item does (the sticky
    /// anchor rule). `animate = false` jumps (reduced motion, tests).
    pub fn zoom_to(&mut self, target: f64, anchor: Option<(f64, f64)>, animate: bool, now: Instant) {
        let target = if target.is_finite() { target.max(8.0) } else { return };
        let current = self.layout.params.tile;
        if !animate || self.items.is_empty() || self.mode() != Mode::Grid {
            self.set_tile(target);
            return;
        }
        if (target - self.tile_target()).abs() < 1e-6 && self.tile_anim.is_some() {
            return;
        }
        if let Some((x, y)) = anchor
            && self.scroll > 1.0
            && !(self.layout.max_scroll() > 1.0 && self.scroll >= self.layout.max_scroll() - 1.0)
            && let Some(a) = self.anchor_at(x, y)
        {
            self.sticky = Some(a);
        }
        if (target - current).abs() < 1e-6 {
            self.tile_anim = None;
        } else {
            self.scroll_anim = None;
            self.tile_anim = Some(Tween::new(current, target, now, ZOOM_SECS));
        }
    }

    /// The place anchor for the item under (or nearest) a viewport point.
    fn anchor_at(&self, x: f64, y: f64) -> Option<PlaceAnchor> {
        let (dx, dy) = self.to_document(x, y);
        let index = match self.layout.hit(dx, dy) {
            Some(Hit::Tile(i)) => i,
            _ => self.layout.nearest(dx, dy)?,
        };
        let rect = self.layout.item_rect(index);
        let (start, len) = self.layout.main_axis(&rect);
        let (band_start, band_len) = self.layout.visible_band(self.scroll);
        let fraction = ((start + len / 2.0 - band_start) / band_len).clamp(0.0, 1.0) as f32;
        Some(PlaceAnchor::Item { id: self.items.get(index as usize)?.id, fraction })
    }

    /// Advances any running tile-size zoom and/or eased scroll jump to `now`.
    /// Returns `true` while any animation needs more frames.
    pub fn tick(&mut self, now: Instant) -> bool {
        let mut moving = false;
        if let Some(tw) = self.tile_anim {
            let (v, done) = tw.at(now);
            if done {
                self.tile_anim = None;
            }
            self.apply_tile(v);
            moving |= !done;
        }
        if let Some(tw) = self.scroll_anim {
            let (v, done) = tw.at(now);
            let clamped = v.clamp(0.0, self.layout.max_scroll());
            if done {
                self.scroll_anim = None;
            }
            if clamped != self.scroll {
                self.scroll = clamped;
                self.dirty = true;
            }
            moving |= !done;
        }
        moving
    }

    /// Switches between grid and filmstrip. The focused item, if any, is
    /// centred in the new mode; otherwise the middle item keeps its place.
    pub fn set_mode(&mut self, mode: Mode) {
        let mut p = self.layout.params;
        if p.mode == mode {
            return;
        }
        p.mode = mode;
        self.relayout(p, None);
        if let Some(f) = self.selection.focus() {
            self.center_on(f);
        }
    }

    /// A new item list (a scan tick, a filter). Keeps the item in the middle
    /// where it is and the selection on the same items.
    pub fn set_items(&mut self, items: Vec<Item>, order: SortOrder) {
        self.relayout(self.layout.params, Some((items, order)));
    }

    // ---- selection and keys ----------------------------------------------------

    /// A click at a viewport point. A tile selects (with `mods`); a header
    /// selects its day; empty space clears the selection unless a modifier
    /// is held.
    pub fn click(&mut self, x: f64, y: f64, mods: Modifiers) -> Option<Hit> {
        let hit = self.hit(x, y);
        let sel = Arc::make_mut(&mut self.selection);
        let prev_empty = sel.is_empty();
        match hit {
            Some(Hit::Tile(i)) => sel.apply(i, mods),
            Some(Hit::Header(n)) => {
                let s = self.layout.sections()[n as usize];
                if s.count > 0 {
                    if !(mods.toggle || mods.extend) {
                        sel.clear();
                    }
                    sel.add_range(s.first, s.first + s.count - 1);
                }
            }
            None if !(mods.toggle || mods.extend) => sel.clear(),
            None => {}
        }
        if hit.is_some() || !prev_empty {
            self.sticky = None;
        }
        self.dirty = true;
        hit
    }

    /// A navigation key. Without a focus, the first press focuses the item in
    /// the middle. Shift extends the selection; ⌘/Ctrl moves only the focus.
    /// The focus is then revealed; Page Up / Down also scroll by the distance
    /// moved, so the focus keeps its place on screen.
    pub fn navigate(&mut self, key: Nav, mods: Modifiers) -> Option<u32> {
        if self.items.is_empty() {
            return None;
        }
        let (target, from) = match self.selection.focus() {
            Some(from) => (nav::target(&self.layout, from, key), Some(from)),
            None => match key {
                Nav::Home | Nav::End => (nav::target(&self.layout, 0, key), None),
                _ => (self.layout.middle(self.scroll).map(|(i, _)| i).unwrap_or(0), None),
            },
        };
        if let (Some(from), Nav::PageUp | Nav::PageDown) = (from, key) {
            let (a, _) = self.layout.main_axis(&self.layout.item_rect(from));
            let (b, _) = self.layout.main_axis(&self.layout.item_rect(target));
            self.set_scroll(self.scroll + (b - a));
        }
        let sel = Arc::make_mut(&mut self.selection);
        if mods.toggle && !mods.extend {
            sel.set_focus(Some(target));
        } else {
            sel.apply(target, Modifiers { toggle: false, ..mods });
        }
        self.reveal(target);
        self.dirty = true;
        Some(target)
    }

    /// Like [`Self::navigate`], but eases scroll jumps (Page Up/Down, Home/End,
    /// off-screen reveals) over [`SCROLL_ANIM_SECS`] (~140 ms) when
    /// `!reduce_motion`, or snaps immediately when `reduce_motion` is `true`.
    pub fn navigate_eased(
        &mut self,
        key: Nav,
        mods: Modifiers,
        reduce_motion: bool,
        now: Instant,
    ) -> Option<u32> {
        if reduce_motion {
            return self.navigate(key, mods);
        }
        if self.items.is_empty() {
            return None;
        }
        let base_scroll = self.scroll_target();
        let (target, from) = match self.selection.focus() {
            Some(from) => (nav::target(&self.layout, from, key), Some(from)),
            None => match key {
                Nav::Home | Nav::End => (nav::target(&self.layout, 0, key), None),
                _ => (self.layout.middle(base_scroll).map(|(i, _)| i).unwrap_or(0), None),
            },
        };
        let sel = Arc::make_mut(&mut self.selection);
        if mods.toggle && !mods.extend {
            sel.set_focus(Some(target));
        } else {
            sel.apply(target, Modifiers { toggle: false, ..mods });
        }
        if let (Some(from), Nav::PageUp | Nav::PageDown) = (from, key) {
            let (a, _) = self.layout.main_axis(&self.layout.item_rect(from));
            let (b, _) = self.layout.main_axis(&self.layout.item_rect(target));
            let desired = (base_scroll + (b - a)).clamp(0.0, self.layout.max_scroll());
            let final_scroll = self.layout.reveal(target, desired, REVEAL_PAD);
            self.scroll_to_eased(final_scroll, false, now);
        } else {
            self.reveal_eased(target, false, now);
        }
        self.dirty = true;
        Some(target)
    }

    pub fn select_all(&mut self) {
        Arc::make_mut(&mut self.selection).select_all();
        self.sticky = None;
        self.dirty = true;
    }

    /// Selects a single item by index (or clears selection) and reveals it.
    pub fn select_single(&mut self, index: Option<u32>) {
        let sel = Arc::make_mut(&mut self.selection);
        match index.filter(|&i| (i as usize) < self.items.len()) {
            Some(i) => {
                sel.apply(i, Modifiers::NONE);
                self.reveal(i);
            }
            None => {
                sel.clear();
                self.sticky = None;
            }
        }
        self.dirty = true;
    }

    pub fn clear_selection(&mut self) {
        Arc::make_mut(&mut self.selection).clear();
        self.sticky = None;
        self.dirty = true;
    }

    /// Selects the item with `id`, if present, and reveals it.
    pub fn select_id(&mut self, id: i64) -> Option<u32> {
        let index = *self.id_to_index.get(&id)? as u32;
        Arc::make_mut(&mut self.selection).select_only(index);
        self.reveal(index);
        self.dirty = true;
        Some(index)
    }

    /// Deterministically updates selection for a document-space rubber-band
    /// marquee rectangle `[x0..=x1, y0..=y1]`.
    ///
    /// Finds all overlapping tiles via [`Layout::tiles_in_rect`] (including
    /// offscreen rows swept during edge-autoscroll) and applies them relative to
    /// `base_selection` (`None` for plain marquee, `Some` for Shift/⌘ marquee)
    /// without 120 Hz toggle-strobing.
    pub fn select_marquee_doc_rect(
        &mut self,
        x0: f64,
        y0: f64,
        x1: f64,
        y1: f64,
        base_selection: Option<&Selection>,
        toggle: bool,
    ) {
        let len = self.items.len() as u32;
        let mut next = match base_selection {
            Some(base) if base.len() == len => base.clone(),
            Some(base) => {
                let mut s = Selection::new(len);
                for idx in base.iter() {
                    if idx < len {
                        s.set_selected(idx, true);
                    }
                }
                s.set_anchor(base.anchor());
                s.set_focus(base.focus());
                s
            }
            None => Selection::new(len),
        };

        let mut first_hit = None;
        let mut last_hit = None;
        self.layout.tiles_in_rect(x0, y0, x1, y1, |index, _rect| {
            let on = if toggle {
                let in_base = base_selection.is_some_and(|b| b.contains(index));
                !in_base
            } else {
                true
            };
            next.set_selected(index, on);
            if first_hit.is_none() {
                first_hit = Some(index);
            }
            last_hit = Some(index);
        });

        if let Some(last) = last_hit {
            if next.anchor().is_none() {
                next.set_anchor(first_hit);
            }
            next.set_focus(Some(last));
        } else if base_selection.is_none() {
            next.set_focus(None);
        }

        if *self.selection != next {
            self.selection = Arc::new(next);
            self.sticky = None;
            self.dirty = true;
        }
    }

    // ---- hand-over ----------------------------------------------------------------

    /// Builds a new [`View`] if anything changed since the last publish/stage,
    /// clearing `dirty` and advancing `serial` without publishing to [`ViewSlot`].
    pub fn stage_view(&mut self) -> Option<Arc<View>> {
        if !self.dirty {
            return None;
        }
        self.dirty = false;
        self.serial += 1;
        Some(Arc::new(self.view()))
    }

    /// Publishes a new [`View`] if anything changed since the last call.
    /// Returns whether it did, so the caller can ask for a frame.
    pub fn publish(&mut self) -> bool {
        let Some(view) = self.stage_view() else {
            return false;
        };
        self.slot.put(view);
        true
    }

    /// The current state as a [`View`], without publishing it.
    pub fn view(&self) -> View {
        View {
            items: self.items.clone(),
            layout: self.layout.clone(),
            scroll: self.scroll,
            scale: self.scale,
            selection: self.selection.clone(),
            copy_rails: self.copy_rails.clone(),
            paired_items: self.paired_items.clone(),
            show_original: self.show_original,
            serial: self.serial,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item::tests::items;
    use crate::item::MediaKind;

    fn params() -> Params {
        Params { viewport_w: 1000.0, viewport_h: 600.0, tile: 150.0, gap: 10.0, header: 30.0, margin: 20.0, mode: Mode::Grid }
    }

    fn model(days: &[u32]) -> GridModel {
        GridModel::new(items(days), SortOrder::NewestFirst, params(), 2.0)
    }

    #[test]
    fn anchor_survives_zoom_resize_and_mode_until_the_user_scrolls() {
        let mut m = model(&[50, 120, 7, 300, 33, 80, 500]);
        m.set_scroll(9000.0);
        let a = m.anchor().unwrap();
        for tile in [96.0, 128.0, 220.0, 320.0, 150.0, 61.3, 150.0] {
            m.set_tile(tile);
            assert!(m.drift(&a).unwrap() < 1e-6, "tile {tile}");
        }
        for w in [900.0, 610.0, 455.5, 1200.0, 1000.0] {
            m.set_viewport(w, 600.0, 2.0);
            assert!(m.drift(&a).unwrap() < 1e-6, "width {w}");
        }
        // The same anchor holds across the whole series, not a fresh one each time.
        assert_eq!(m.anchor().and_then(|b| b.id()), a.id());
        m.scroll_by(10.0);
        assert!(m.drift(&a).unwrap() > 9.0);
    }

    #[test]
    fn animated_zoom_keeps_the_anchor_item_fixed_and_settles() {
        use std::time::Duration;
        let mut m = model(&[400]);
        m.set_scroll(4000.0);
        let (idx, _) = m.layout().middle(m.scroll()).unwrap();
        let r = m.layout().item_rect(idx);
        let (ax, ay) = (r.x + 5.0, r.y + 5.0 - m.scroll());
        let centre = |m: &GridModel| {
            let r = m.layout().item_rect(idx);
            r.y + r.h / 2.0 - m.scroll()
        };
        let before = centre(&m);
        let t0 = Instant::now();
        m.zoom_to(260.0, Some((ax, ay)), true, t0);
        assert!(m.is_animating());
        assert_eq!(m.tile_target(), 260.0);
        assert_eq!(m.params().tile, 150.0, "nothing moves until the first tick");
        let mut last = 150.0;
        for ms in [20u64, 60, 100, 140] {
            assert!(m.tick(t0 + Duration::from_millis(ms)));
            let tile = m.params().tile;
            assert!(tile > last && tile < 260.0);
            last = tile;
            // The anchor item keeps its height on screen throughout (f32 fraction slack).
            assert!((centre(&m) - before).abs() < 1.0, "drift at {ms} ms");
        }
        assert!(!m.tick(t0 + Duration::from_millis(400)));
        assert!(!m.is_animating());
        assert_eq!(m.params().tile, 260.0);
        // A direct set cancels a running zoom.
        m.zoom_to(100.0, None, true, t0);
        m.set_tile(120.0);
        assert!(!m.is_animating());
        assert_eq!(m.tile_target(), 120.0);
        // Without animation it jumps.
        m.zoom_to(200.0, None, false, t0);
        assert_eq!((m.params().tile, m.is_animating()), (200.0, false));
    }

    #[test]
    fn anchor_survives_redelivery() {
        let mut m = model(&[50, 120, 7, 300]);
        m.set_scroll(5000.0);
        let a = m.anchor().unwrap();
        // The same items again, then 1,000 new ones at the top in a new day.
        m.set_items(m.items().to_vec(), SortOrder::NewestFirst);
        assert!(m.drift(&a).unwrap() < 1e-6);
        let first = m.items()[0];
        let mut fresh: Vec<Item> = (1..=1000i64)
            .rev()
            .map(|n| Item { id: 50_000_000 + n, key: first.key + 86_400 + n, day: first.day + 1, aspect: 0.66, kind: MediaKind::Video })
            .collect();
        fresh.extend_from_slice(m.items());
        m.set_items(fresh, SortOrder::NewestFirst);
        assert!(m.drift(&a).unwrap() < 1e-6);
        assert_eq!(m.layout().section_count(), 5);
    }

    #[test]
    fn removed_anchor_keeps_its_neighbours_place() {
        let mut m = model(&[400]);
        m.set_scroll(3000.0);
        let a = m.anchor().unwrap();
        let anchor_id = a.id().unwrap();
        let before = m.scroll();
        let kept: Vec<Item> = m.items().iter().copied().filter(|it| it.id != anchor_id).collect();
        m.set_items(kept, SortOrder::NewestFirst);
        assert!((m.scroll() - before).abs() < 200.0);
    }

    #[test]
    fn redelivery_keeps_selection_on_the_same_items() {
        let mut m = model(&[10, 10]);
        m.click_index(3, Modifiers::NONE);
        m.click_index(5, Modifiers::EXTEND);
        let ids = m.selected_ids();
        let first = m.items()[0];
        let mut fresh = vec![Item { id: 99_999_999, key: first.key + 1, ..first }];
        fresh.extend_from_slice(m.items());
        m.set_items(fresh, SortOrder::NewestFirst);
        assert_eq!(m.selected_ids(), ids);
        assert_eq!(m.focus(), Some(6));
        // The order may flip too.
        let mut reversed = m.items().to_vec();
        reversed.reverse();
        m.set_items(reversed, SortOrder::OldestFirst);
        let mut expect = ids.clone();
        expect.reverse();
        assert_eq!(m.selected_ids(), expect);
    }

    #[test]
    fn clicks() {
        let mut m = model(&[3, 17]);
        let r = m.layout().item_rect(5);
        assert_eq!(m.click(r.x + 2.0, r.y + 2.0, Modifiers::NONE), Some(Hit::Tile(5)));
        assert_eq!(m.selected_ids().len(), 1);
        // Header of day 1 selects that day, keeping nothing else.
        let s1 = m.layout().sections()[1];
        assert_eq!(m.click(m.layout().cross_origin + 1.0, s1.top + 1.0, Modifiers::NONE), Some(Hit::Header(1)));
        assert_eq!(m.selection().iter().collect::<Vec<_>>(), (3..20).collect::<Vec<_>>());
        // ⌘-click on a header adds its day.
        let s0 = m.layout().sections()[0];
        m.click(m.layout().cross_origin + 1.0, s0.top + 1.0, Modifiers::TOGGLE);
        assert_eq!(m.selection().count(), 20);
        // Empty space clears; with a modifier it does not.
        m.click(1.0, 1.0, Modifiers::TOGGLE);
        assert_eq!(m.selection().count(), 20);
        m.click(1.0, 1.0, Modifiers::NONE);
        assert!(m.selection().is_empty());
        // Clicks follow the scroll position.
        m.set_scroll(100.0);
        let r = m.layout().item_rect(10);
        assert_eq!(m.click(r.x + 2.0, r.y - 100.0 + 2.0, Modifiers::NONE), Some(Hit::Tile(10)));
    }

    #[test]
    fn keys_move_select_and_reveal() {
        let mut m = model(&[3, 300]);
        // No focus: the first press picks the middle item.
        let first = m.navigate(Nav::Right, Modifiers::NONE).unwrap();
        assert_eq!(m.focus(), Some(first));
        m.navigate(Nav::Home, Modifiers::NONE);
        assert_eq!((m.focus(), m.scroll()), (Some(0), 0.0));
        m.navigate(Nav::Down, Modifiers::NONE);
        assert_eq!(m.focus(), Some(3));
        m.navigate(Nav::Right, Modifiers::EXTEND);
        m.navigate(Nav::Right, Modifiers::EXTEND);
        assert_eq!(m.selection().iter().collect::<Vec<_>>(), [3, 4, 5]);
        // ⌘ moves only the focus.
        m.navigate(Nav::Right, Modifiers::TOGGLE);
        assert_eq!((m.focus(), m.selection().count()), (Some(6), 3));
        // End reveals the last item at the bottom.
        m.navigate(Nav::End, Modifiers::NONE);
        assert_eq!(m.focus(), Some(302));
        assert_eq!(m.scroll(), m.max_scroll());
        // Page Up keeps the focus where it was on screen.
        let r = m.layout().item_rect(302);
        let on_screen = r.y - m.scroll();
        let to = m.navigate(Nav::PageUp, Modifiers::NONE).unwrap();
        let r = m.layout().item_rect(to);
        assert!((r.y - m.scroll() - on_screen).abs() < 1e-6);
        assert_eq!((to - 3) % 6, (302 - 3) % 6);
    }

    #[test]
    fn mode_switch_centres_the_focus() {
        let mut m = model(&[3, 300]);
        m.click_index(150, Modifiers::NONE);
        m.set_mode(Mode::Strip);
        let r = m.layout().item_rect(150);
        assert!((r.x + r.w / 2.0 - m.scroll() - 500.0).abs() < 1e-6);
        m.set_mode(Mode::Grid);
        let r = m.layout().item_rect(150);
        assert!((r.y + r.h / 2.0 - m.scroll() - 300.0).abs() < 1e-6);
    }

    #[test]
    fn publish_only_when_changed() {
        let mut m = model(&[10]);
        let slot = m.view_slot();
        assert!(m.publish());
        assert!(!m.publish());
        let s = slot.serial();
        m.set_scroll(m.scroll()); // no change
        assert!(!m.publish());
        m.select_all();
        assert!(m.publish());
        assert_eq!(slot.serial(), s + 1);
        assert_eq!(slot.latest().unwrap().selection.count(), 10);
    }

    #[test]
    fn headers_for_labels() {
        let mut m = model(&[3, 17, 8]);
        m.set_scroll(150.0);
        let mut seen = Vec::new();
        m.visible_headers(|day, r| seen.push((day, r.y)));
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].0, 20_000 - 1);
        assert_eq!(seen[0].1, m.layout().sections()[1].top - 150.0);
    }

    #[test]
    fn visible_tiles_and_scroll_fraction() {
        let mut m = model(&[40]);
        assert_eq!(m.scroll_fraction(), 0.0);
        m.set_scroll_fraction(0.5);
        assert!((m.scroll_fraction() - 0.5).abs() < 1e-9);
        assert!((m.scroll() - 0.5 * m.max_scroll()).abs() < 1e-9);

        let mut grid_tiles = Vec::new();
        m.visible_tiles(|index, rect| grid_tiles.push((index, rect)));
        assert!(!grid_tiles.is_empty());
        for &(index, rect) in &grid_tiles {
            let doc = m.layout().item_rect(index);
            assert!((rect.x - doc.x).abs() < 1e-9);
            assert!((rect.y - (doc.y - m.scroll())).abs() < 1e-9);
        }

        // Clamping beyond 0..1 and Strip mode horizontal offset.
        m.set_scroll_fraction(2.0);
        assert_eq!(m.scroll(), m.max_scroll());
        assert_eq!(m.scroll_fraction(), 1.0);
        m.set_scroll_fraction(-0.5);
        assert_eq!(m.scroll(), 0.0);

        m.set_mode(Mode::Strip);
        m.set_scroll_fraction(0.25);
        let mut strip_tiles = Vec::new();
        m.visible_tiles(|index, rect| strip_tiles.push((index, rect)));
        assert!(!strip_tiles.is_empty());
        for &(index, rect) in &strip_tiles {
            let doc = m.layout().item_rect(index);
            assert!((rect.x - (doc.x - m.scroll())).abs() < 1e-9);
            assert!((rect.y - doc.y).abs() < 1e-9);
        }
    }

    #[test]
    fn day_spans_reflect_laid_out_section_geometry_and_top_inset() {
        // Day 0 has 1 item (still 1 full header + 1 row = 190 pt), Day 1 has 13 items (1 header + 3 rows = 510 pt).
        let mut m = model(&[1, 13]);
        m.set_top_inset(60.0);
        assert_eq!(m.top_inset(), 60.0);
        assert!(m.publish());
        // Sub-0.5 pt jitter does not trigger redundant relayout.
        m.set_top_inset(60.3);
        assert!(!m.publish());

        let spans = m.day_spans();
        assert_eq!(spans.len(), 2);
        let extent = m.layout().extent;
        let s0 = m.layout().sections()[0];
        let s1 = m.layout().sections()[1];
        let exp0_start = (s0.top / extent) as f32;
        let pitch = m.layout().pitch;
        let exp0_end = ((s0.top + 30.0 + pitch) / extent) as f32;
        let exp1_start = (s1.top / extent) as f32;
        let exp1_end = ((s1.top + 30.0 + 3.0 * pitch) / extent) as f32;

        assert!((spans[0].1 - exp0_start).abs() < 1e-6);
        assert!((spans[0].2 - exp0_end).abs() < 1e-6);
        assert!((spans[1].1 - exp1_start).abs() < 1e-6);
        assert!((spans[1].2 - exp1_end).abs() < 1e-6);
        // 1-item day takes > 20% of actual height (header + partial row), vs 1/14 (7.1%) by raw item count.
        assert!(spans[0].2 - spans[0].1 > 0.20);

        // Disabling day grouping suppresses headers, day_counts, and day_spans.
        m.set_group_by_day(false);
        assert!(!m.group_by_day());
        assert!(m.day_spans().is_empty());
        assert!(m.day_counts().is_empty());
        let mut headers = 0usize;
        m.visible_headers(|_, _| headers += 1);
        assert_eq!(headers, 0);
    }

    #[test]
    fn marquee_doc_rect_selects_offscreen_rows_without_toggle_strobing() {
        let mut m = model(&[60]); // 10 rows of 6 columns (extent > 1600 pt > 600 pt viewport)
        m.set_scroll(640.0); // Scroll row 0..3 completely offscreen above viewport

        let r0 = m.layout().item_rect(0);
        let r1 = m.layout().item_rect(1);
        let r_row6 = m.layout().item_rect(6 * 6 + 1);
        // Document-space marquee spanning columns 0..=1 from offscreen row 0 down to onscreen row 6.
        let (x0, y0) = (r0.x + 4.0, r0.y + 4.0);
        let (x1, y1) = (r1.x + r1.w - 4.0, r_row6.y + r_row6.h - 4.0);

        m.select_marquee_doc_rect(x0, y0, x1, y1, None, false);
        let expected_plain: Vec<u32> = (0..=6).flat_map(|row| [row * 6, row * 6 + 1]).collect();
        assert_eq!(m.selection().iter().collect::<Vec<_>>(), expected_plain);

        // Simulate ⌘-drag toggle marquee over 120 Hz frames from a snapshot base selection `{0, 5, 12}`.
        m.clear_selection();
        m.click_index(0, Modifiers::TOGGLE);
        m.click_index(5, Modifiers::TOGGLE);
        m.click_index(12, Modifiers::TOGGLE);
        let base = m.selection().clone();

        for _frame in 0..8 {
            m.select_marquee_doc_rect(x0, y0, x1, y1, Some(&base), true);
        }
        let toggled: Vec<u32> = m.selection().iter().collect();
        // `0` and `12` were in `base` and inside marquee -> toggled OFF; `5` was outside marquee -> stays ON;
        // all other columns 0..=1 in rows 0..=6 -> toggled ON deterministically with zero strobing!
        assert!(!toggled.contains(&0));
        assert!(!toggled.contains(&12));
        assert!(toggled.contains(&5));
        assert!(toggled.contains(&1));
        assert!(toggled.contains(&(6 * 6 + 1)));
    }

    #[test]
    fn non_monotonic_sorts_duplicate_keys_undated_and_negative_vc_ids_never_teleport() {
        // Simulates Filename / Size / Rating sorts, duplicate sub-second bursts,
        // undated files (key = 0), and negative virtual-copy IDs.
        let mut mixed: Vec<Item> = (0..240)
            .map(|i| {
                let id = if i % 7 == 0 { -(i as i64 + 1) } else { (i as i64 * 37) % 1000 + 1000 };
                let key = match i % 5 {
                    0 => 0,                  // undated
                    1 | 2 => 1_700_000_000,  // burst duplicate key
                    3 => 1_700_000_500 - i as i64,
                    _ => 1_699_000_000 + (i as i64 * 13),
                };
                Item { id, key, day: 20_000, aspect: 1.5, kind: MediaKind::Image }
            })
            .collect();
        // Ensure unique IDs across the slice.
        for (idx, it) in mixed.iter_mut().enumerate() {
            it.id = if idx % 7 == 0 { -(idx as i64 + 1) } else { 10_000 + ((idx as i64 * 97) % 5000) + idx as i64 * 10_000 };
        }
        let mut m = GridModel::new(mixed.clone(), SortOrder::NewestFirst, params(), 2.0);
        m.set_group_by_day(false);
        m.set_scroll(m.max_scroll() * 0.45);
        let a = m.place_anchor().expect("anchor");
        let anchor_id = a.id().expect("item anchor");

        for w in [750.0, 520.0, 1240.0, 1000.0] {
            m.set_viewport(w, 600.0, 2.0);
            assert!(m.drift(&a).expect("anchor exists") < 1e-6, "width {w} drifted");
            assert_eq!(m.place_anchor().and_then(|p| p.id()), Some(anchor_id));
        }
        for tile in [90.0, 210.0, 150.0] {
            m.set_tile(tile);
            assert!(m.drift(&a).expect("anchor exists") < 1e-6, "tile {tile} drifted");
            assert_eq!(m.place_anchor().and_then(|p| p.id()), Some(anchor_id));
        }

        // Prepending items + re-delivering in Filename/Rating-like order keeps the exact item anchored.
        let mut prepended: Vec<Item> = (1..=30)
            .map(|k| Item { id: -900_000 - k, key: 0, day: 20_000, aspect: 1.5, kind: MediaKind::Image })
            .collect();
        prepended.extend_from_slice(&mixed);
        m.set_items(prepended, SortOrder::NewestFirst);
        assert!(m.drift(&a).expect("anchor exists after redelivery") < 1e-6);
    }

    #[test]
    fn place_anchor_top_and_bottom_pin_edges_across_reflow_and_redelivery() {
        let mut m = model(&[10, 40, 200]);
        // At top (within <= 1.0 pt): PlaceAnchor::Top keeps scroll = 0.0 across reflow and new items.
        m.set_scroll(0.5);
        assert_eq!(m.capture_anchor(), Some(PlaceAnchor::Top));
        m.set_viewport(640.0, 600.0, 2.0);
        assert_eq!(m.scroll(), 0.0);
        let first = m.items()[0];
        let mut fresh = vec![Item { id: 99_999_001, key: first.key + 86_400, day: first.day + 1, ..first }];
        fresh.extend_from_slice(m.items());
        m.set_items(fresh, SortOrder::NewestFirst);
        assert_eq!(m.scroll(), 0.0);

        // At bottom (within 1.0 pt of max_scroll): PlaceAnchor::Bottom stays pinned to new max_scroll.
        let end = m.max_scroll();
        m.set_scroll(end - 0.5);
        assert_eq!(m.capture_anchor(), Some(PlaceAnchor::Bottom));
        m.set_viewport(520.0, 600.0, 2.0);
        assert!((m.scroll() - m.max_scroll()).abs() < 1e-9);
        m.set_tile(210.0);
        assert!((m.scroll() - m.max_scroll()).abs() < 1e-9);
    }

    #[test]
    fn capture_anchor_prioritizes_visible_selected_item_over_center() {
        let mut m = model(&[400]);
        m.set_scroll(2000.0);
        // Find a visible tile near the top-left of the viewport (not the center tile) and select it.
        let mut visible = Vec::new();
        m.visible_tiles(|idx, rect| {
            if rect.y >= 10.0 && rect.y + rect.h <= 590.0 {
                visible.push((idx, rect));
            }
        });
        assert!(visible.len() >= 12);
        let top_idx = visible[0].0;
        let top_id = m.items()[top_idx as usize].id;
        let center_unselected = m.capture_anchor().and_then(|a| a.id()).expect("center item");
        assert_ne!(center_unselected, top_id);

        // Clicking `top_idx` clears any old sticky anchor and makes `top_id` the anchor!
        m.click_index(top_idx, Modifiers::NONE);
        let selected_anchor = m.place_anchor().expect("selected anchor");
        assert_eq!(selected_anchor.id(), Some(top_id));

        // Width resize keeps the selected top item at its exact viewport fraction.
        m.set_viewport(650.0, 600.0, 2.0);
        assert!(m.drift(&selected_anchor).expect("drift") < 1e-6);
        assert_eq!(m.place_anchor().and_then(|a| a.id()), Some(top_id));

        // Selecting a second visible item closer to center chooses the selected item closest to center.
        let mut visible_now = Vec::new();
        m.visible_tiles(|idx, rect| {
            if rect.y >= 10.0 && rect.y + rect.h <= 590.0 {
                visible_now.push((idx, rect));
            }
        });
        let center_visible = m.capture_anchor().and_then(|a| a.id()); // currently top_id since only top_id is selected
        assert_eq!(center_visible, Some(top_id));
        let mid_idx = visible_now
            .iter()
            .min_by(|(_, a), (_, b)| {
                let da = (a.x + a.w / 2.0 - 325.0).hypot(a.y + a.h / 2.0 - 300.0);
                let db = (b.x + b.w / 2.0 - 325.0).hypot(b.y + b.h / 2.0 - 300.0);
                da.total_cmp(&db)
            })
            .expect("visible item near center")
            .0;
        let mid_id = m.items()[mid_idx as usize].id;
        assert_ne!(mid_id, top_id);
        m.click_index(mid_idx, Modifiers::TOGGLE);
        assert_eq!(m.place_anchor().and_then(|a| a.id()), Some(mid_id));

        // Scrolling away so selected items are offscreen falls back to unselected center item.
        m.set_scroll(m.max_scroll() * 0.85);
        let after_scroll = m.capture_anchor().and_then(|a| a.id()).expect("fallback center");
        assert_ne!(after_scroll, top_id);
        assert_ne!(after_scroll, mid_id);
    }

    #[test]
    fn height_only_resize_keeps_scroll_fixed_and_updates_sticky_fraction() {
        let mut m = model(&[500]);
        m.set_scroll(3200.0);
        // 1) Unselected case: trigger width resize so `sticky` is populated at viewport_h = 600.
        m.set_viewport(800.0, 600.0, 2.0);
        assert!(matches!(m.place_anchor(), Some(PlaceAnchor::Item { .. })));
        let scroll_before = m.scroll();

        // Height-only resize: `viewport_w` unchanged, `viewport_h` grows from 600 -> 900.
        // Scroll MUST NOT move, and `sticky` re-measures in the new 900 pt viewport.
        m.set_viewport(800.0, 900.0, 2.0);
        assert_eq!(m.scroll(), scroll_before);
        let updated = match m.place_anchor().expect("updated sticky") {
            PlaceAnchor::Item { id, fraction } => (id, fraction),
            other => panic!("expected Item anchor, got {other:?}"),
        };
        let upd_idx = m.items().iter().position(|it| it.id == updated.0).expect("idx") as u32;
        let centre_y = |m: &GridModel| {
            let r = m.layout().item_rect(upd_idx);
            r.y + r.h / 2.0 - m.scroll()
        };
        let y_before_width_resize = centre_y(&m);

        // Subsequent width resize preserves the updated anchor's screen Y (no jump from old 600 pt fraction).
        m.set_viewport(600.0, 900.0, 2.0);
        let y_after_width_resize = centre_y(&m);
        // The stored fraction is f32, so allow sub-point rounding.
        assert!((y_after_width_resize - y_before_width_resize).abs() < 0.5);

        // 2) Selected visible item case: keeps the exact same selected item across height resize
        //    and rescales its fraction proportionally `(600 / 900)`.
        m.set_viewport(800.0, 600.0, 2.0);
        m.set_scroll(3200.0);
        let sel_anchor = m.capture_anchor().expect("center item");
        let sel_id = sel_anchor.id().expect("id");
        let sel_idx = m.items().iter().position(|it| it.id == sel_id).expect("idx") as u32;
        m.click_index(sel_idx, Modifiers::NONE);
        m.set_viewport(780.0, 600.0, 2.0); // populate sticky
        let init_sel = match m.place_anchor().expect("sticky sel") {
            PlaceAnchor::Item { id, fraction } => (id, fraction),
            other => panic!("expected Item, got {other:?}"),
        };
        assert_eq!(init_sel.0, sel_id);
        let sel_scroll_before = m.scroll();
        let sel_centre = |m: &GridModel| {
            let r = m.layout().item_rect(sel_idx);
            r.y + r.h / 2.0 - m.scroll()
        };
        let sel_y_before = sel_centre(&m);

        m.set_viewport(780.0, 900.0, 2.0);
        assert_eq!(m.scroll(), sel_scroll_before);
        let upd_sel = match m.place_anchor().expect("updated sel sticky") {
            PlaceAnchor::Item { id, fraction } => (id, fraction),
            other => panic!("expected Item, got {other:?}"),
        };
        assert_eq!(upd_sel.0, sel_id);
        assert!((upd_sel.1 - init_sel.1 * (600.0 / 900.0)).abs() < 1e-4);

        m.set_viewport(600.0, 900.0, 2.0);
        let sel_y_after = sel_centre(&m);
        assert!((sel_y_after - sel_y_before).abs() < 0.5);
    }

    #[test]
    fn set_place_anchor_item_at_top_clear_sticky_and_top_inset() {
        let mut m = model(&[300]);
        m.set_top_inset(72.0);
        let target_id = m.items()[120].id;
        m.set_place_anchor(Some(PlaceAnchor::ItemAtTop { id: target_id }));
        let r = m.layout().item_rect(120);
        assert!(((r.y - m.scroll()) - 72.0).abs() < 1e-6);
        assert_eq!(m.place_anchor(), Some(PlaceAnchor::ItemAtTop { id: target_id }));

        // Resizing width keeps target_id flush below the 72 pt top inset.
        m.set_viewport(680.0, 600.0, 2.0);
        let r_after = m.layout().item_rect(120);
        assert!(((r_after.y - m.scroll()) - 72.0).abs() < 1e-6);

        // clear_sticky lets subsequent place_anchor() re-capture freshly.
        m.clear_sticky();
        assert!(matches!(m.place_anchor(), Some(PlaceAnchor::Item { .. })));

        // Seeding an anchor on an empty model applies automatically once items arrive.
        let saved_items = m.items().to_vec();
        let mut empty = GridModel::new(Vec::new(), SortOrder::NewestFirst, params(), 2.0);
        empty.set_top_inset(72.0);
        empty.set_place_anchor(Some(PlaceAnchor::ItemAtTop { id: target_id }));
        assert_eq!(empty.place_anchor(), Some(PlaceAnchor::ItemAtTop { id: target_id }));
        empty.set_items(saved_items, SortOrder::NewestFirst);
        let r_seeded = empty.layout().item_rect(120);
        assert!(((r_seeded.y - empty.scroll()) - 72.0).abs() < 1e-6);
    }

    #[test]
    fn eased_scroll_reaches_target_in_140ms_and_settles_to_idle() {
        use std::time::Duration;
        let mut m = model(&[400]);
        assert!(m.publish());
        assert!(!m.publish());

        let t0 = Instant::now();
        let target = 2400.0;
        m.scroll_to_eased(target, false, t0);
        assert!(m.is_scroll_animating());
        assert!(m.is_animating());
        assert_eq!(m.scroll_target(), target);
        assert_eq!(m.scroll(), 0.0, "nothing moves until the first tick");

        // Step at 120 Hz (~8 ms) through the 140 ms ease-out curve.
        let mut prev = 0.0;
        let mut prev_step = f64::INFINITY;
        for ms in (8u64..140).step_by(8) {
            assert!(m.tick(t0 + Duration::from_millis(ms)), "should still animate at {ms} ms");
            let cur = m.scroll();
            assert!(cur > prev && cur < target, "monotonic ease at {ms} ms: {cur}");
            let step = cur - prev;
            assert!(step <= prev_step + 1e-6, "cubic ease-out decelerates at {ms} ms: {step} > {prev_step}");
            prev_step = step;
            prev = cur;
        }
        // At half duration (70 ms), cubic ease-out is well past halfway (87.5%).
        let mut m_mid = model(&[400]);
        m_mid.scroll_to_eased(target, false, t0);
        assert!(m_mid.tick(t0 + Duration::from_millis(70)));
        assert!((m_mid.scroll() - target * 0.875).abs() < 1e-3);

        // At 140 ms, lands on exact target and settles to idle.
        assert!(!m.tick(t0 + Duration::from_millis(140)));
        assert!(!m.is_scroll_animating());
        assert!(!m.is_animating());
        assert_eq!(m.scroll(), target);
        assert_eq!(m.scroll_target(), target);

        // Zero-idle GPU rendering: final landing frame publishes once, then clean.
        assert!(m.publish());
        assert!(!m.tick(t0 + Duration::from_millis(200)));
        assert!(!m.publish());
    }

    #[test]
    fn eased_scroll_snaps_immediately_when_reduce_motion_is_true() {
        let mut m = model(&[400]);
        let t0 = Instant::now();

        m.scroll_to_eased(1800.0, true, t0);
        assert_eq!(m.scroll(), 1800.0);
        assert!(!m.is_scroll_animating());
        assert!(!m.is_animating());

        m.scroll_by_eased(400.0, true, t0);
        assert_eq!(m.scroll(), 2200.0);
        assert!(!m.is_animating());

        m.set_scroll_fraction_eased(0.5, true, t0);
        assert!((m.scroll() - m.max_scroll() * 0.5).abs() < 1e-9);
        assert!(!m.is_animating());

        m.center_on_eased(10, true, t0);
        assert!(!m.is_animating());
        let expected_center = m.layout().scroll_to_place(10, 0.5);
        assert!((m.scroll() - expected_center).abs() < 1e-9);

        m.reveal_eased(390, true, t0);
        assert!(!m.is_animating());
        let r = m.layout().item_rect(390);
        assert!(r.y + r.h <= m.scroll() + m.params().viewport_h + 1e-6);

        m.navigate_eased(Nav::Home, Modifiers::NONE, true, t0);
        assert_eq!(m.scroll(), 0.0);
        assert!(!m.is_animating());
    }

    #[test]
    fn manual_scroll_by_cancels_eased_scroll_immediately() {
        use std::time::Duration;
        let mut m = model(&[400]);
        let t0 = Instant::now();

        m.scroll_to_eased(3000.0, false, t0);
        assert!(m.tick(t0 + Duration::from_millis(40)));
        assert!(m.is_scroll_animating());
        let mid = m.scroll();
        assert!(mid > 100.0 && mid < 3000.0);

        // Manual wheel/trackpad scroll cancels the eased jump immediately with 1:1 delta.
        m.scroll_by(-24.0);
        assert!(!m.is_scroll_animating());
        assert!(!m.is_animating());
        assert!((m.scroll() - (mid - 24.0)).abs() < 1e-9);
        assert_eq!(m.scroll_target(), m.scroll());

        // Subsequent ticks do not resume the cancelled jump.
        assert!(!m.tick(t0 + Duration::from_millis(140)));
        assert!((m.scroll() - (mid - 24.0)).abs() < 1e-9);
    }

    #[test]
    fn eased_scroll_accumulates_and_navigate_eased_smoothly_reaches_target() {
        use std::time::Duration;
        let mut m = model(&[400]);
        let t0 = Instant::now();

        // Repeated scroll_by_eased accumulates from scroll_target() with zero retarget jump.
        m.scroll_by_eased(500.0, false, t0);
        assert!(m.tick(t0 + Duration::from_millis(40)));
        let mid = m.scroll();
        m.scroll_by_eased(500.0, false, t0 + Duration::from_millis(40));
        assert_eq!(m.scroll(), mid, "retargeting preserves current on-screen position");
        assert_eq!(m.scroll_target(), 1000.0);
        assert!(!m.tick(t0 + Duration::from_millis(40 + 140)));
        assert_eq!(m.scroll(), 1000.0);
        assert!(!m.is_animating());

        // navigate_eased(Nav::End) eases smoothly to max_scroll.
        let t1 = t0 + Duration::from_secs(1);
        assert_eq!(m.navigate_eased(Nav::End, Modifiers::NONE, false, t1), Some(399));
        assert!(m.is_scroll_animating());
        assert_eq!(m.scroll_target(), m.max_scroll());
        assert!(m.tick(t1 + Duration::from_millis(50)));
        assert!(m.scroll() > 1000.0 && m.scroll() < m.max_scroll());
        assert!(!m.tick(t1 + Duration::from_millis(150)));
        assert_eq!(m.scroll(), m.max_scroll());
        assert!(!m.is_animating());

        // navigate_eased(Nav::PageUp) keeps focus on screen at the settled scroll position.
        let r_before = m.layout().item_rect(399);
        let on_screen = r_before.y - m.scroll();
        let t2 = t1 + Duration::from_secs(1);
        let to = m.navigate_eased(Nav::PageUp, Modifiers::NONE, false, t2).unwrap();
        assert!(m.is_scroll_animating());
        assert!(!m.tick(t2 + Duration::from_millis(150)));
        let r_after = m.layout().item_rect(to);
        assert!((r_after.y - m.scroll() - on_screen).abs() < 1e-6);

        // Starting a tile zoom cancels any in-flight eased scroll cleanly.
        let t3 = t2 + Duration::from_secs(1);
        m.scroll_to_eased(0.0, false, t3);
        assert!(m.is_scroll_animating());
        m.zoom_to(220.0, None, true, t3 + Duration::from_millis(16));
        assert!(!m.is_scroll_animating());
        assert!(m.is_animating());
        assert!(!m.tick(t3 + Duration::from_millis(300)));
        assert!(!m.is_animating());
        assert_eq!(m.params().tile, 220.0);
    }

    #[test]
    fn relayout_mid_eased_scroll_snaps_to_target_before_anchoring() {
        use std::time::Duration;
        let mut m = model(&[400]);
        let t0 = Instant::now();

        // Jump smoothly to item 350 (far off-screen from top).
        let target_idx = 350u32;
        let target_id = m.items()[target_idx as usize].id;
        m.center_on_eased(target_idx, false, t0);
        assert!(m.is_scroll_animating());
        let expected_target = m.scroll_target();
        assert!(expected_target > 1000.0);

        // Advance only 16 ms so scroll is still near the top, far from item 350.
        assert!(m.tick(t0 + Duration::from_millis(16)));
        assert!(m.scroll() < expected_target * 0.6);

        // Trigger a relayout (snapshot refresh with the same items) mid-jump.
        let refreshed = (**m.items()).clone();
        m.set_items(refreshed, SortOrder::NewestFirst);
        assert!(!m.is_scroll_animating());

        // The target item MUST remain cleanly visible on screen (not stranded off-screen).
        let mut target_visible = false;
        m.visible_tiles(|idx, _| {
            if m.items()[idx as usize].id == target_id {
                target_visible = true;
            }
        });
        assert!(
            target_visible,
            "relayout mid-scroll_anim must snap to tw.to before anchoring so target item stays visible (scroll={:.1}, expected={:.1})",
            m.scroll(),
            expected_target,
        );
    }

    impl GridModel {
        fn click_index(&mut self, index: u32, mods: Modifiers) {
            let r = self.layout().item_rect(index);
            let (x, y) = match self.mode() {
                Mode::Grid => (r.x + 1.0, r.y - self.scroll() + 1.0),
                Mode::Strip => (r.x - self.scroll() + 1.0, r.y + 1.0),
            };
            if r.y - self.scroll() < 0.0 || r.y - self.scroll() > self.params().viewport_h - 2.0 {
                self.reveal(index);
                return self.click_index(index, mods);
            }
            assert_eq!(self.click(x, y, mods), Some(Hit::Tile(index)));
        }
    }
}
