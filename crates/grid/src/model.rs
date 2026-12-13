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

use crate::item::{Item, Run, SortOrder, day_runs, find, locate};
use crate::layout::{Hit, Layout, Mode, Params, Placed, Rect};
use crate::nav::{self, Nav};
use crate::selection::{Modifiers, Selection};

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

/// Which item stays put through a relayout, and where on screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anchor {
    pub key: i64,
    pub id: i64,
    /// The item's centre along the scroll axis, as a fraction of the viewport.
    pub fraction: f64,
}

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

    fn put(&self, view: Arc<View>) {
        let serial = view.serial;
        *self.0.view.lock().unwrap_or_else(|e| e.into_inner()) = Some(view);
        self.0.serial.store(serial, Ordering::Release);
    }
}

/// Distance kept between a revealed item and the viewport edge, in points.
const REVEAL_PAD: f64 = 8.0;

pub struct GridModel {
    items: Arc<Vec<Item>>,
    order: SortOrder,
    runs: Vec<Run>,
    layout: Arc<Layout>,
    scale: f64,
    scroll: f64,
    /// Kept through relayouts until the user scrolls, so a series of
    /// relayouts (a resize, a zoom drag, scan ticks) never walks the place
    /// away (the Swift grid's `placeAnchor` rule).
    sticky: Option<Anchor>,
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
        let runs = day_runs(&items);
        let layout = Arc::new(Layout::new(&runs, items.len() as u32, params));
        let selection = Arc::new(Selection::new(items.len() as u32));
        GridModel {
            items: Arc::new(items),
            order,
            runs,
            layout,
            scale,
            scroll: 0.0,
            sticky: None,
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

    /// The anchor the next relayout keeps in place: the sticky one, or the
    /// middle item if the user scrolled since the last relayout.
    pub fn place_anchor(&self) -> Option<Anchor> {
        self.sticky.or_else(|| self.anchor())
    }

    /// The item nearest the middle of the viewport, and where it sits.
    pub fn anchor(&self) -> Option<Anchor> {
        let (index, fraction) = self.layout.middle(self.scroll)?;
        let it = self.items.get(index as usize)?;
        Some(Anchor { key: it.key, id: it.id, fraction })
    }

    /// How far, in points, `anchor`'s item moved on screen since it was taken.
    pub fn drift(&self, anchor: &Anchor) -> Option<f64> {
        let index = find(&self.items, self.order, anchor.key, anchor.id)?;
        let r = self.layout.item_rect(index);
        let (start, len) = self.layout.main_axis(&r);
        let view = self.layout.viewport_len();
        let now = (start + len / 2.0 - self.scroll) / view;
        Some((now - anchor.fraction).abs() * view)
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
        self.layout.sections().iter().map(|s| (s.day, s.count as usize)).collect()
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

    pub fn set_scroll(&mut self, scroll: f64) {
        let s = scroll.clamp(0.0, self.layout.max_scroll());
        if s != self.scroll {
            self.scroll = s;
            self.dirty = true;
        }
        self.sticky = None;
    }

    pub fn scroll_fraction(&self) -> f64 {
        let max = self.layout.max_scroll();
        if max <= 0.0 { 0.0 } else { (self.scroll / max).clamp(0.0, 1.0) }
    }

    pub fn set_scroll_fraction(&mut self, frac: f64) {
        let f = if frac.is_finite() { frac.clamp(0.0, 1.0) } else { 0.0 };
        self.set_scroll(f * self.layout.max_scroll());
    }

    pub fn scroll_by(&mut self, delta: f64) {
        self.set_scroll(self.scroll + delta);
    }

    /// Scrolls so `index` sits in the middle of the viewport.
    pub fn center_on(&mut self, index: u32) {
        let s = self.layout.scroll_to_place(index, 0.5);
        self.set_scroll(s);
    }

    /// Scrolls the least so `index` is fully visible.
    pub fn reveal(&mut self, index: u32) {
        let s = self.layout.reveal(index, self.scroll, REVEAL_PAD);
        self.set_scroll(s);
    }

    // ---- relayouts (keep the place) ------------------------------------------

    fn relayout(&mut self, params: Params, items: Option<(Vec<Item>, SortOrder)>) {
        let anchor = self.sticky.or_else(|| self.anchor());
        self.sticky = anchor;
        if let Some((items, order)) = items {
            let selection = self.selection.remap(&self.items, &items, order);
            self.runs = day_runs(&items);
            self.items = Arc::new(items);
            self.order = order;
            self.selection = Arc::new(selection);
        }
        self.layout = Arc::new(Layout::new(&self.runs, self.items.len() as u32, params));
        if let Some(a) = anchor {
            // A removed anchor item keeps the place of its neighbour.
            let index = match locate(&self.items, self.order, a.key, a.id) {
                Ok(i) => Some(i),
                Err(i) if !self.items.is_empty() => Some(i.min(self.items.len() as u32 - 1)),
                Err(_) => None,
            };
            if let Some(index) = index {
                self.scroll = self.layout.scroll_to_place(index, a.fraction);
            }
        }
        self.scroll = self.scroll.clamp(0.0, self.layout.max_scroll());
        self.dirty = true;
    }

    /// A new viewport (points) or display scale.
    pub fn set_viewport(&mut self, width: f64, height: f64, scale: f64) {
        let mut p = self.layout.params;
        p.viewport_w = width;
        p.viewport_h = height;
        self.scale = scale;
        if p != self.layout.params {
            self.relayout(p, None);
        } else {
            self.dirty = true;
        }
    }

    pub fn set_tile(&mut self, tile: f64) {
        let mut p = self.layout.params;
        p.tile = tile.max(8.0);
        if p != self.layout.params {
            self.relayout(p, None);
        }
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

    pub fn select_all(&mut self) {
        Arc::make_mut(&mut self.selection).select_all();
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
            None => sel.clear(),
        }
        self.dirty = true;
    }

    pub fn clear_selection(&mut self) {
        Arc::make_mut(&mut self.selection).clear();
        self.dirty = true;
    }

    /// Selects the item with `id`, if present, and reveals it.
    pub fn select_id(&mut self, id: i64) -> Option<u32> {
        let index = self.items.iter().position(|it| it.id == id)? as u32;
        Arc::make_mut(&mut self.selection).select_only(index);
        self.reveal(index);
        self.dirty = true;
        Some(index)
    }

    // ---- hand-over ----------------------------------------------------------------

    /// Publishes a new [`View`] if anything changed since the last call.
    /// Returns whether it did, so the caller can ask for a frame.
    pub fn publish(&mut self) -> bool {
        if !self.dirty {
            return false;
        }
        self.dirty = false;
        self.serial += 1;
        self.slot.put(Arc::new(self.view()));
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
        assert_eq!(m.anchor().map(|b| b.id), Some(a.id));
        m.scroll_by(10.0);
        assert!(m.drift(&a).unwrap() > 9.0);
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
        let before = m.scroll();
        let kept: Vec<Item> = m.items().iter().copied().filter(|it| it.id != a.id).collect();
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
