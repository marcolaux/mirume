//! Layout: uniform square cells grouped in day sections (grid), or one row
//! (filmstrip).
//!
//! Document coordinates are `f64` points. 300,000 items at a 200 pt pitch and
//! eight columns is 7.5 million points tall, past the range where `f32` holds
//! whole points exactly. Only positions relative to the viewport go to the GPU.
//!
//! Building a layout is O(sections); finding what is on screen, hit-testing
//! and the item rectangle are a binary search plus the visible rows. None of
//! them depends on the item count.

use crate::item::Run;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Mode {
    #[default]
    Grid,
    /// One row, scrolled sideways: the filmstrip.
    Strip,
}

/// Layout parameters, in points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Params {
    pub viewport_w: f64,
    pub viewport_h: f64,
    /// Cell edge.
    pub tile: f64,
    pub gap: f64,
    /// Height of a day header band.
    pub header: f64,
    pub margin: f64,
    pub mode: Mode,
}

impl Default for Params {
    fn default() -> Self {
        Params { viewport_w: 800.0, viewport_h: 600.0, tile: 160.0, gap: 4.0, header: 28.0, margin: 12.0, mode: Mode::Grid }
    }
}

/// Extra layout options beyond [`Params`] (kept separate so [`Params`] struct
/// literals remain 100% source-compatible).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutOptions {
    /// Additional top inset in points before the first section in [`Mode::Grid`]
    /// so row 0 and the first day header rest cleanly below floating top bars
    /// while scrolling edge-to-edge underneath them.
    pub top_inset: f64,
    /// Group items into day sections with header bands in [`Mode::Grid`].
    /// When `false` (Filename / Size / Rating sorts), all items flow in a single
    /// continuous headerless multi-column section.
    pub group_by_day: bool,
}

impl Default for LayoutOptions {
    fn default() -> Self {
        LayoutOptions { top_inset: 0.0, group_by_day: true }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

/// One day section.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Section {
    pub first: u32,
    pub count: u32,
    pub day: i32,
    /// Top of the header, document points.
    pub top: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Placed {
    Header { section: u32, rect: Rect },
    Tile { index: u32, rect: Rect },
}

/// What is under a point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Tile(u32),
    Header(u32),
}

#[derive(Clone, Debug)]
pub struct Layout {
    pub params: Params,
    options: LayoutOptions,
    pub cols: u32,
    /// The laid-out cell edge. In [`Mode::Grid`] this is `params.tile`
    /// stretched so `cols` cells fill the row exactly (macOS Photos style);
    /// `params.tile` stays the user's *target* size.
    pub tile: f64,
    /// `tile + gap`.
    pub pitch: f64,
    /// Left edge of the first column (grid) or top of the row (strip).
    pub cross_origin: f64,
    sections: Vec<Section>,
    /// Document length along the scroll axis.
    pub extent: f64,
    pub count: u32,
}

/// Column count and stretched cell edge for a grid row.
///
/// Columns come from the target `tile` (`floor`, so cells are never smaller
/// than asked for); the cell edge is then derived so the row fills the usable
/// width exactly — no ragged margins and no jump when the window resizes.
pub fn fill_columns(viewport_w: f64, margin: f64, gap: f64, tile: f64) -> (u32, f64) {
    let usable = viewport_w - 2.0 * margin;
    let pitch = tile + gap;
    let cols = (((usable + gap) / pitch).floor().max(1.0)) as u32;
    let filled = (usable - (cols - 1) as f64 * gap) / cols as f64;
    // A viewport narrower than one cell keeps the target size (clipped).
    (cols, if filled.is_finite() && filled >= tile { filled } else { tile })
}

/// Height of the filename caption strip below a cell of edge `tile`.
///
/// Ramps smoothly from nothing (`tile <= CAPTION_FADE_START`) to the full
/// strip (`tile >= CAPTION_FADE_END`) so zooming never pops it in or out.
pub fn caption_height(tile: f64) -> f64 {
    CAPTION_STRIP * caption_fade(tile)
}

/// `0.0..=1.0` visibility of the caption at cell edge `tile` (smoothstep).
pub fn caption_fade(tile: f64) -> f64 {
    let t = ((tile - CAPTION_FADE_START) / (CAPTION_FADE_END - CAPTION_FADE_START)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

pub const CAPTION_STRIP: f64 = 22.0;
pub const CAPTION_FADE_START: f64 = 72.0;
pub const CAPTION_FADE_END: f64 = 100.0;

impl Layout {
    pub fn new(runs: &[Run], count: u32, params: Params) -> Layout {
        Self::new_with_options(runs, count, params, LayoutOptions::default())
    }

    pub fn new_with_options(runs: &[Run], count: u32, params: Params, opts: LayoutOptions) -> Layout {
        let top_inset = if opts.top_inset.is_finite() { opts.top_inset.max(0.0) } else { 0.0 };
        let options = LayoutOptions { top_inset, group_by_day: opts.group_by_day };
        match params.mode {
            Mode::Grid => {
                let (cols, tile) = fill_columns(params.viewport_w, params.margin, params.gap, params.tile);
                let pitch = tile + params.gap;
                let cross_origin = params.margin.min((params.viewport_w / 2.0).max(0.0));
                let start_y = params.margin + top_inset;
                let mut y = start_y;
                let sections = if options.group_by_day {
                    let mut sections = Vec::with_capacity(runs.len());
                    for run in runs {
                        sections.push(Section { first: run.first, count: run.count, day: run.day, top: y });
                        let rows = run.count.div_ceil(cols) as f64;
                        y += params.header + rows * pitch;
                    }
                    sections
                } else if count > 0 {
                    let rows = count.div_ceil(cols) as f64;
                    y += rows * pitch;
                    vec![Section { first: 0, count, day: 0, top: start_y }]
                } else {
                    Vec::new()
                };
                let extent = if sections.is_empty() { start_y + params.margin } else { y - params.gap + params.margin };
                Layout { params, options, cols, tile, pitch, cross_origin, sections, extent, count }
            }
            Mode::Strip => Layout {
                params,
                options,
                cols: count.max(1),
                tile: params.tile,
                pitch: params.tile + params.gap,
                cross_origin: ((params.viewport_h - params.tile) / 2.0).max(0.0),
                sections: vec![Section { first: 0, count, day: 0, top: params.margin }],
                extent: (2.0 * params.margin + count as f64 * (params.tile + params.gap) - params.gap)
                    .max(2.0 * params.margin),
                count,
            },
        }
    }

    pub fn options(&self) -> LayoutOptions {
        self.options
    }

    pub fn header_height(&self) -> f64 {
        if self.params.mode == Mode::Grid && self.options.group_by_day { self.params.header } else { 0.0 }
    }

    pub fn mode(&self) -> Mode {
        self.params.mode
    }

    pub fn viewport_len(&self) -> f64 {
        match self.params.mode {
            Mode::Grid => self.params.viewport_h,
            Mode::Strip => self.params.viewport_w,
        }
    }

    pub fn max_scroll(&self) -> f64 {
        (self.extent - self.viewport_len()).max(0.0)
    }

    pub fn sections(&self) -> &[Section] {
        &self.sections
    }

    pub fn section_count(&self) -> usize {
        match self.params.mode {
            Mode::Grid => self.sections.len(),
            Mode::Strip => 0,
        }
    }

    /// The section holding `index` (grid mode).
    pub fn section_of(&self, index: u32) -> usize {
        self.sections.partition_point(|s| s.first <= index).saturating_sub(1)
    }

    /// Start and length of a rectangle along the scroll axis.
    pub fn main_axis(&self, r: &Rect) -> (f64, f64) {
        match self.params.mode {
            Mode::Grid => (r.y, r.h),
            Mode::Strip => (r.x, r.w),
        }
    }

    pub fn item_rect(&self, index: u32) -> Rect {
        let tile = self.tile;
        match self.params.mode {
            Mode::Strip => Rect { x: self.params.margin + index as f64 * self.pitch, y: self.cross_origin, w: tile, h: tile },
            Mode::Grid => {
                let s = &self.sections[self.section_of(index)];
                let local = index - s.first;
                let row = (local / self.cols) as f64;
                let col = (local % self.cols) as f64;
                Rect {
                    x: self.cross_origin + col * self.pitch,
                    y: s.top + self.header_height() + row * self.pitch,
                    w: tile,
                    h: tile,
                }
            }
        }
    }

    fn header_rect(&self, s: &Section) -> Rect {
        Rect {
            x: self.cross_origin,
            y: s.top,
            w: self.cols as f64 * self.pitch - self.params.gap,
            h: self.header_height(),
        }
    }

    /// Everything that intersects `[from, to)` along the scroll axis, in order.
    pub fn visit(&self, from: f64, to: f64, mut f: impl FnMut(Placed)) {
        if self.count == 0 || to <= from {
            return;
        }
        let tile = self.tile;
        match self.params.mode {
            Mode::Strip => {
                let first = ((from - self.params.margin) / self.pitch).floor().max(0.0) as u32;
                let last = (((to - self.params.margin) / self.pitch).ceil().max(0.0) as u32).min(self.count);
                for index in first..last {
                    f(Placed::Tile { index, rect: self.item_rect(index) });
                }
            }
            Mode::Grid => {
                let header_h = self.header_height();
                let start = self.sections.partition_point(|s| s.top <= from).saturating_sub(1);
                for (n, s) in self.sections[start..].iter().enumerate() {
                    if s.top >= to {
                        break;
                    }
                    if self.options.group_by_day && header_h > 0.0 {
                        let header = self.header_rect(s);
                        if header.y + header.h > from {
                            f(Placed::Header { section: (start + n) as u32, rect: header });
                        }
                    }
                    let body = s.top + header_h;
                    let rows = s.count.div_ceil(self.cols);
                    let r0 = ((from - body) / self.pitch).floor().max(0.0) as u32;
                    let r1 = (((to - body) / self.pitch).ceil().max(0.0) as u32).min(rows);
                    for row in r0..r1 {
                        let y = body + row as f64 * self.pitch;
                        let first = s.first + row * self.cols;
                        let last = (first + self.cols).min(s.first + s.count);
                        for index in first..last {
                            let col = (index - first) as f64;
                            f(Placed::Tile { index, rect: Rect { x: self.cross_origin + col * self.pitch, y, w: tile, h: tile } });
                        }
                    }
                }
            }
        }
    }

    /// Visits every tile whose document-space rectangle overlaps `[x0..=x1, y0..=y1]`,
    /// in display order (working across offscreen rows during autoscroll).
    pub fn tiles_in_rect(&self, x0: f64, y0: f64, x1: f64, y1: f64, mut f: impl FnMut(u32, Rect)) {
        if self.count == 0 {
            return;
        }
        let (min_x, max_x) = (x0.min(x1), x0.max(x1));
        let (min_y, max_y) = (y0.min(y1), y0.max(y1));
        let (from, to) = match self.params.mode {
            Mode::Grid => (min_y, (max_y + 1e-6).max(min_y + 1e-6)),
            Mode::Strip => (min_x, (max_x + 1e-6).max(min_x + 1e-6)),
        };
        self.visit(from, to, |p| {
            if let Placed::Tile { index, rect } = p
                && rect.x + rect.w >= min_x
                && rect.x <= max_x
                && rect.y + rect.h >= min_y
                && rect.y <= max_y
            {
                f(index, rect);
            }
        });
    }

    /// What is exactly under a document point: a tile (not the gap around
    /// it) or a header band.
    pub fn hit(&self, x: f64, y: f64) -> Option<Hit> {
        if self.count == 0 {
            return None;
        }
        match self.params.mode {
            Mode::Strip => {
                let i = ((x - self.params.margin) / self.pitch).floor();
                if i < 0.0 || i >= self.count as f64 {
                    return None;
                }
                let index = i as u32;
                self.item_rect(index).contains(x, y).then_some(Hit::Tile(index))
            }
            Mode::Grid => {
                let n = self.sections.partition_point(|s| s.top <= y).checked_sub(1)?;
                let s = &self.sections[n];
                let header_h = self.header_height();
                if self.options.group_by_day && header_h > 0.0 && self.header_rect(s).contains(x, y) {
                    return Some(Hit::Header(n as u32));
                }
                let row = ((y - s.top - header_h) / self.pitch).floor();
                let col = ((x - self.cross_origin) / self.pitch).floor();
                if row < 0.0 || col < 0.0 || col >= self.cols as f64 {
                    return None;
                }
                let local = row as u64 * self.cols as u64 + col as u64;
                if local >= s.count as u64 {
                    return None;
                }
                let index = s.first + local as u32;
                self.item_rect(index).contains(x, y).then_some(Hit::Tile(index))
            }
        }
    }

    /// The item nearest a document point, clamped into the grid: a point in a
    /// header or below a short last row lands on the nearest item. For
    /// page-wise keyboard moves and rubber bands.
    pub fn nearest(&self, x: f64, y: f64) -> Option<u32> {
        if self.count == 0 {
            return None;
        }
        Some(match self.params.mode {
            Mode::Strip => ((x - self.params.margin) / self.pitch).floor().clamp(0.0, (self.count - 1) as f64) as u32,
            Mode::Grid => {
                let header_h = self.header_height();
                let n = self.sections.partition_point(|s| s.top <= y).saturating_sub(1);
                let s = &self.sections[n];
                let rows = s.count.div_ceil(self.cols);
                let row = ((y - s.top - header_h) / self.pitch).floor().clamp(0.0, (rows - 1) as f64) as u32;
                let col = ((x - self.cross_origin) / self.pitch).floor().clamp(0.0, (self.cols - 1) as f64) as u32;
                (s.first + row * self.cols + col).min(s.first + s.count - 1)
            }
        })
    }

    /// Start and length of the visible band along the scroll axis (accounting
    /// for `top_inset` in grid mode), in document points.
    pub fn visible_band(&self, scroll: f64) -> (f64, f64) {
        match self.params.mode {
            Mode::Grid => {
                let top_inset = self.options.top_inset.min((self.params.viewport_h - 1.0).max(0.0));
                (scroll + top_inset, (self.params.viewport_h - top_inset).max(1.0))
            }
            Mode::Strip => (scroll, self.params.viewport_w.max(1.0)),
        }
    }

    /// The item nearest the middle of the viewport, and where it sits.
    pub fn middle(&self, scroll: f64) -> Option<(u32, f64)> {
        if self.count == 0 {
            return None;
        }
        let (band_start, band_len) = self.visible_band(scroll);
        let centre = band_start + band_len / 2.0;
        let cross_centre = match self.params.mode {
            Mode::Grid => self.params.viewport_w / 2.0,
            Mode::Strip => self.params.viewport_h / 2.0,
        };
        let mut best: Option<(f64, u32, Rect)> = None;
        self.visit(band_start, band_start + band_len, |p| {
            if let Placed::Tile { index, rect } = p {
                let (start, len) = self.main_axis(&rect);
                if start + len <= band_start || start >= band_start + band_len {
                    return;
                }
                let cross = match self.params.mode {
                    Mode::Grid => rect.x + rect.w / 2.0,
                    Mode::Strip => rect.y + rect.h / 2.0,
                };
                let d = (start + len / 2.0 - centre).hypot(cross - cross_centre);
                if best.is_none_or(|(b, _, _)| d < b) {
                    best = Some((d, index, rect));
                }
            }
        });
        if let Some((_, index, rect)) = best {
            let (start, len) = self.main_axis(&rect);
            return Some((index, ((start + len / 2.0 - band_start) / band_len).clamp(0.0, 1.0)));
        }
        // Fallback when the visible band has no overlapping tiles (e.g. a
        // header-only band or sparse viewport).
        let (nx, ny) = match self.params.mode {
            Mode::Grid => (cross_centre, centre),
            Mode::Strip => (centre, cross_centre),
        };
        let idx = self.nearest(nx, ny)?;
        let rect = self.item_rect(idx);
        let (start, len) = self.main_axis(&rect);
        Some((idx, ((start + len / 2.0 - band_start) / band_len).clamp(0.0, 1.0)))
    }

    /// The scroll position that puts `index`'s centre at `fraction` of the visible band.
    pub fn scroll_to_place(&self, index: u32, fraction: f64) -> f64 {
        let rect = self.item_rect(index.min(self.count.saturating_sub(1)));
        let (start, len) = self.main_axis(&rect);
        let (band_start, band_len) = self.visible_band(0.0);
        (start + len / 2.0 - fraction * band_len - band_start).clamp(0.0, self.max_scroll())
    }

    /// The scroll position that puts `index`'s leading edge flush with the top
    /// of the visible band (below `top_inset` in grid mode).
    pub fn scroll_to_place_at_top(&self, index: u32) -> f64 {
        let rect = self.item_rect(index.min(self.count.saturating_sub(1)));
        let (start, _) = self.main_axis(&rect);
        let (band_start, _) = self.visible_band(0.0);
        (start - band_start).clamp(0.0, self.max_scroll())
    }

    /// The smallest scroll change that shows all of `index` with `pad` points
    /// around it. In the grid, an item in a section's first row brings its
    /// header along.
    pub fn reveal(&self, index: u32, scroll: f64, pad: f64) -> f64 {
        if self.count == 0 {
            return 0.0;
        }
        let rect = self.item_rect(index.min(self.count - 1));
        let (mut start, len) = self.main_axis(&rect);
        let mut end = start + len + pad;
        // Near the end, show the end margin too.
        if end >= self.extent - self.params.margin {
            end = self.extent;
        }
        if self.params.mode == Mode::Grid {
            let s = &self.sections[self.section_of(index)];
            if index - s.first < self.cols {
                start = s.top;
            }
        }
        let view = self.viewport_len();
        let top_clear = if self.params.mode == Mode::Grid {
            self.options.top_inset.min((view - len - 2.0 * pad).max(0.0))
        } else {
            0.0
        };
        start -= pad + top_clear;
        if start <= self.params.margin {
            start = 0.0;
        }
        let scroll = if start < scroll {
            start
        } else if end > scroll + view {
            (end - view).min(start)
        } else {
            scroll
        };
        scroll.clamp(0.0, self.max_scroll())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item::day_runs;
    use crate::item::tests::items;

    pub(crate) fn params(mode: Mode) -> Params {
        Params { viewport_w: 1000.0, viewport_h: 600.0, tile: 150.0, gap: 10.0, header: 30.0, margin: 20.0, mode }
    }

    #[test]
    fn every_item_is_visited_once_in_order() {
        let items = items(&[3, 17, 1, 40, 6]);
        let runs = day_runs(&items);
        for mode in [Mode::Grid, Mode::Strip] {
            let layout = Layout::new(&runs, items.len() as u32, params(mode));
            let mut seen = Vec::new();
            let mut headers = Vec::new();
            layout.visit(0.0, layout.extent, |p| match p {
                Placed::Tile { index, rect } => {
                    assert_eq!(rect, layout.item_rect(index));
                    seen.push(index);
                }
                Placed::Header { section, .. } => headers.push(section),
            });
            assert_eq!(seen, (0..items.len() as u32).collect::<Vec<_>>(), "{mode:?}");
            assert_eq!(headers, if mode == Mode::Grid { vec![0, 1, 2, 3, 4] } else { vec![] });
        }
    }

    #[test]
    fn grid_geometry() {
        let items = items(&[3, 17]);
        let layout = Layout::new(&day_runs(&items), items.len() as u32, params(Mode::Grid));
        // (1000 - 40 + 10) / 160 = 6 columns; the cell stretches to fill: (960 - 50) / 6.
        assert_eq!(layout.cols, 6);
        let tile = (960.0 - 50.0) / 6.0;
        assert!((layout.tile - tile).abs() < 1e-9);
        assert_eq!(layout.cross_origin, 20.0);
        let pitch = tile + 10.0;
        // Section 0: header at 20, one row. Section 1 starts after it.
        assert!((layout.sections()[1].top - (20.0 + 30.0 + pitch)).abs() < 1e-9);
        // 17 items: 3 rows.
        assert!((layout.extent - (20.0 + 30.0 + pitch + 30.0 + 3.0 * pitch - 10.0 + 20.0)).abs() < 1e-9);
        let r = layout.item_rect(3 + 7);
        assert!((r.x - (20.0 + pitch)).abs() < 1e-9);
        assert!((r.y - (20.0 + 30.0 + pitch + 30.0 + pitch)).abs() < 1e-9);
        assert!((r.w - tile).abs() < 1e-9);
    }

    #[test]
    fn rows_fill_the_width_exactly_at_every_window_size() {
        let items = items(&[40]);
        let runs = day_runs(&items);
        let mut last_cols = 0;
        for w in (300..2400).step_by(7) {
            let mut p = params(Mode::Grid);
            p.viewport_w = w as f64;
            let layout = Layout::new(&runs, items.len() as u32, p);
            assert!(layout.tile >= p.tile - 1e-9, "never smaller than the target at {w}");
            let right = layout.item_rect(layout.cols - 1).x + layout.tile;
            assert!((layout.cross_origin - p.margin).abs() < 1e-9);
            assert!((right - (w as f64 - p.margin)).abs() < 1e-6, "ragged right margin at {w}");
            assert!(layout.cols >= last_cols, "columns only grow with width");
            last_cols = layout.cols;
        }
        // Narrower than a single cell keeps the target size.
        let mut p = params(Mode::Grid);
        p.viewport_w = 100.0;
        let l = Layout::new(&runs, items.len() as u32, p);
        assert_eq!((l.cols, l.tile), (1, 150.0));
    }

    #[test]
    fn caption_ramps_without_a_pop() {
        assert_eq!(caption_height(40.0), 0.0);
        assert_eq!(caption_height(CAPTION_FADE_START), 0.0);
        assert_eq!(caption_height(CAPTION_FADE_END), CAPTION_STRIP);
        assert_eq!(caption_height(400.0), CAPTION_STRIP);
        let mut prev = 0.0;
        for t in 60..120 {
            let h = caption_height(t as f64);
            assert!(h >= prev && h - prev < 2.5, "monotonic, no step at {t}");
            prev = h;
        }
    }

    #[test]
    fn hit_testing() {
        let items = items(&[3, 17]);
        let layout = Layout::new(&day_runs(&items), items.len() as u32, params(Mode::Grid));
        for i in 0..items.len() as u32 {
            let r = layout.item_rect(i);
            assert_eq!(layout.hit(r.x + 1.0, r.y + 1.0), Some(Hit::Tile(i)));
            assert_eq!(layout.hit(r.x + r.w - 0.01, r.y + r.h - 0.01), Some(Hit::Tile(i)));
            // The gap to the right of a tile is nothing.
            assert_eq!(layout.hit(r.x + r.w + 5.0, r.y + 5.0).filter(|h| *h == Hit::Tile(i)), None);
        }
        let h = layout.sections()[1];
        assert_eq!(layout.hit(layout.cross_origin + 5.0, h.top + 5.0), Some(Hit::Header(1)));
        // Past the short first row (3 of 6 columns).
        let r = layout.item_rect(2);
        assert_eq!(layout.hit(r.x + 170.0, r.y + 5.0), None);
        // Above everything, left margin, below everything.
        assert_eq!(layout.hit(500.0, 5.0), None);
        assert_eq!(layout.hit(1.0, 300.0), None);
        assert_eq!(layout.hit(500.0, layout.extent + 100.0), None);

        let strip = Layout::new(&day_runs(&items), items.len() as u32, params(Mode::Strip));
        let r = strip.item_rect(4);
        assert_eq!(strip.hit(r.x + 3.0, r.y + 3.0), Some(Hit::Tile(4)));
        assert_eq!(strip.hit(r.x + 3.0, r.y - 3.0), None);
    }

    #[test]
    fn nearest_clamps() {
        let items = items(&[3, 17]);
        let layout = Layout::new(&day_runs(&items), items.len() as u32, params(Mode::Grid));
        // In the second header: the first row of section 1, same column.
        let s1 = layout.sections()[1];
        let x = layout.item_rect(4).x + 10.0;
        assert_eq!(layout.nearest(x, s1.top + 2.0), Some(3 + 1));
        // Right of the short first row: its last item.
        assert_eq!(layout.nearest(layout.item_rect(2).x + 400.0, layout.item_rect(2).y + 10.0), Some(2));
        // Far below: the last item's row, clamped to the last item.
        assert_eq!(layout.nearest(900.0, 1e9), Some(19));
        assert_eq!(layout.nearest(-50.0, -50.0), Some(0));
    }

    #[test]
    fn middle_and_place_round_trip_through_a_zoom() {
        let items = items(&[50, 120, 7, 300, 33, 80]);
        let runs = day_runs(&items);
        let mut p = params(Mode::Grid);
        let layout = Layout::new(&runs, items.len() as u32, p);
        let (index, fraction) = layout.middle(2100.0).unwrap();
        p.tile = 90.0;
        let zoomed = Layout::new(&runs, items.len() as u32, p);
        let scroll = zoomed.scroll_to_place(index, fraction);
        let r = zoomed.item_rect(index);
        assert!(((r.y + r.h / 2.0 - scroll) / p.viewport_h - fraction).abs() < 1e-9);
    }

    #[test]
    fn reveal_scrolls_the_least() {
        let items = items(&[3, 200]);
        let layout = Layout::new(&day_runs(&items), items.len() as u32, params(Mode::Grid));
        // Already visible: no change.
        let r = layout.item_rect(10);
        let scroll = r.y - 100.0;
        assert_eq!(layout.reveal(10, scroll, 8.0), scroll);
        // Below: its bottom edge plus the pad lands on the viewport's bottom.
        let r = layout.item_rect(150);
        assert_eq!(layout.reveal(150, 0.0, 8.0), r.y + r.h + 8.0 - 600.0);
        // Above, in a first row: the header comes along.
        let s1 = layout.sections()[1];
        assert_eq!(layout.reveal(4, 5000.0, 8.0), s1.top - 8.0);
        // Clamped at the top.
        assert_eq!(layout.reveal(0, 5000.0, 8.0), 0.0);
    }

    #[test]
    fn empty_layout() {
        let layout = Layout::new(&[], 0, params(Mode::Grid));
        assert_eq!(layout.max_scroll(), 0.0);
        assert_eq!(layout.hit(10.0, 10.0), None);
        assert_eq!(layout.nearest(10.0, 10.0), None);
        assert_eq!(layout.middle(0.0), None);
        layout.visit(0.0, 100.0, |_| panic!("nothing to visit"));

        let ungrouped_empty = Layout::new_with_options(
            &[],
            0,
            params(Mode::Grid),
            LayoutOptions { top_inset: 72.0, group_by_day: false },
        );
        assert!(ungrouped_empty.sections().is_empty());
        assert_eq!(ungrouped_empty.hit(50.0, 80.0), None);
    }

    #[test]
    fn top_inset_shifts_row_zero_and_preserves_hit_testing() {
        let items = items(&[3, 17]);
        let runs = day_runs(&items);
        let p = params(Mode::Grid);
        let base = Layout::new(&runs, items.len() as u32, p);
        let inset = 84.0;
        let shifted = Layout::new_with_options(
            &runs,
            items.len() as u32,
            p,
            LayoutOptions { top_inset: inset, group_by_day: true },
        );

        assert_eq!(shifted.sections()[0].top, p.margin + inset);
        assert_eq!(shifted.extent, base.extent + inset);

        // Overlaid top chrome band above section 0 hits nothing.
        assert_eq!(shifted.hit(shifted.cross_origin + 10.0, p.margin + 10.0), None);
        assert_eq!(shifted.hit(shifted.cross_origin + 10.0, p.margin + inset - 0.5), None);

        // Shifted header and every tile hit cleanly at their shifted coordinates.
        assert_eq!(
            shifted.hit(shifted.cross_origin + 10.0, shifted.sections()[0].top + 5.0),
            Some(Hit::Header(0))
        );
        for i in 0..items.len() as u32 {
            let rb = base.item_rect(i);
            let rs = shifted.item_rect(i);
            assert!((rs.x - rb.x).abs() < 1e-9 && (rs.y - (rb.y + inset)).abs() < 1e-9);
            assert_eq!(shifted.hit(rs.x + 2.0, rs.y + 2.0), Some(Hit::Tile(i)));
            assert_eq!(shifted.hit(rs.x + rs.w + 4.0, rs.y + 2.0).filter(|h| *h == Hit::Tile(i)), None);
        }

        // Revealing row 0 returns to scroll = 0.0 so row 0 sits below the overlaid top bar.
        assert_eq!(shifted.reveal(0, 1200.0, 8.0), 0.0);
    }

    #[test]
    fn group_by_day_false_produces_zero_headers_and_contiguous_rows() {
        // 8 items spread across 5 distinct days: with day grouping this would fragment into 5 rows,
        // whereas `group_by_day: false` packs 6 columns into row 0 and 2 columns into row 1.
        let items = items(&[1, 1, 1, 2, 3]);
        let runs = day_runs(&items);
        assert_eq!(runs.len(), 5);
        let p = params(Mode::Grid);
        let layout = Layout::new_with_options(
            &runs,
            items.len() as u32,
            p,
            LayoutOptions { top_inset: 40.0, group_by_day: false },
        );

        assert_eq!(layout.cols, 6);
        assert_eq!(layout.sections().len(), 1);
        assert_eq!(layout.sections()[0], Section { first: 0, count: 8, day: 0, top: p.margin + 40.0 });
        assert_eq!(layout.header_height(), 0.0);

        let mut visited_tiles = Vec::new();
        layout.visit(0.0, layout.extent, |placed| match placed {
            Placed::Header { .. } => panic!("group_by_day=false must never emit Placed::Header"),
            Placed::Tile { index, rect } => {
                assert_eq!(rect, layout.item_rect(index));
                visited_tiles.push(index);
            }
        });
        assert_eq!(visited_tiles, (0..8).collect::<Vec<_>>());

        // First 6 items (spanning 4 distinct days) share the exact same Y on row 0, starting right at `top`.
        let row0_y = p.margin + 40.0;
        for col in 0..6u32 {
            let r = layout.item_rect(col);
            assert_eq!(r.y, row0_y);
            assert!((r.x - (layout.cross_origin + f64::from(col) * layout.pitch)).abs() < 1e-9);
            assert_eq!(layout.hit(r.x + 4.0, r.y + 4.0), Some(Hit::Tile(col)));
        }
        // Items 6 and 7 sit on row 1 with zero header gap between row 0 and row 1.
        for col in 0..2u32 {
            let idx = 6 + col;
            let r = layout.item_rect(idx);
            assert_eq!(r.y, row0_y + layout.pitch);
            assert_eq!(layout.hit(r.x + 4.0, r.y + 4.0), Some(Hit::Tile(idx)));
        }
    }

    #[test]
    fn middle_finds_items_on_sparse_viewport_and_respects_top_inset() {
        // 1-item days separated by huge 220 pt headers so a tile can sit > 2 * pitch from viewport centre.
        let items = items(&[1, 1, 1, 1, 1]);
        let runs = day_runs(&items);
        let p = Params {
            viewport_w: 1000.0,
            viewport_h: 600.0,
            tile: 60.0,
            gap: 10.0,
            header: 220.0,
            margin: 20.0,
            mode: Mode::Grid,
        };
        let layout = Layout::new_with_options(&runs, items.len() as u32, p, LayoutOptions { top_inset: 80.0, group_by_day: true });

        // Place scroll right in the middle of a giant header gap.
        let s2_top = layout.sections()[2].top;
        let scroll = s2_top - 100.0;
        let (idx, frac) = layout.middle(scroll).expect("sparse viewport must still yield middle item");
        assert!(idx < items.len() as u32);
        assert!((0.0..=1.0).contains(&frac));

        // scroll_to_place and scroll_to_place_at_top honor top_inset = 80.0.
        let scroll_mid = layout.scroll_to_place(2, 0.5);
        let r2 = layout.item_rect(2);
        let (band_start, band_len) = layout.visible_band(scroll_mid);
        assert!((band_start - (scroll_mid + 80.0)).abs() < 1e-9);
        assert!((band_len - 520.0).abs() < 1e-9);
        assert!((r2.y + r2.h / 2.0 - (band_start + 0.5 * band_len)).abs() < 1e-9);

        let scroll_top = layout.scroll_to_place_at_top(2);
        assert!(((r2.y - scroll_top) - 80.0).abs() < 1e-9);
    }
}
