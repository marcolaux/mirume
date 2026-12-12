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
    pub cols: u32,
    pub pitch: f64,
    /// Left edge of the first column (grid) or top of the row (strip).
    pub cross_origin: f64,
    sections: Vec<Section>,
    /// Document length along the scroll axis.
    pub extent: f64,
    pub count: u32,
}

impl Layout {
    pub fn new(runs: &[Run], count: u32, params: Params) -> Layout {
        let pitch = params.tile + params.gap;
        match params.mode {
            Mode::Grid => {
                let usable = (params.viewport_w - 2.0 * params.margin + params.gap).max(pitch);
                let cols = ((usable / pitch).floor() as u32).max(1);
                let row_w = cols as f64 * pitch - params.gap;
                let cross_origin = ((params.viewport_w - row_w) / 2.0).max(0.0);
                let mut sections = Vec::with_capacity(runs.len());
                let mut y = params.margin;
                for run in runs {
                    sections.push(Section { first: run.first, count: run.count, day: run.day, top: y });
                    let rows = run.count.div_ceil(cols) as f64;
                    y += params.header + rows * pitch;
                }
                let extent = if sections.is_empty() { 2.0 * params.margin } else { y - params.gap + params.margin };
                Layout { params, cols, pitch, cross_origin, sections, extent, count }
            }
            Mode::Strip => Layout {
                params,
                cols: count.max(1),
                pitch,
                cross_origin: ((params.viewport_h - params.tile) / 2.0).max(0.0),
                sections: vec![Section { first: 0, count, day: 0, top: params.margin }],
                extent: (2.0 * params.margin + count as f64 * pitch - params.gap).max(2.0 * params.margin),
                count,
            },
        }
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
        let tile = self.params.tile;
        match self.params.mode {
            Mode::Strip => Rect { x: self.params.margin + index as f64 * self.pitch, y: self.cross_origin, w: tile, h: tile },
            Mode::Grid => {
                let s = &self.sections[self.section_of(index)];
                let local = index - s.first;
                let row = (local / self.cols) as f64;
                let col = (local % self.cols) as f64;
                Rect { x: self.cross_origin + col * self.pitch, y: s.top + self.params.header + row * self.pitch, w: tile, h: tile }
            }
        }
    }

    fn header_rect(&self, s: &Section) -> Rect {
        Rect { x: self.cross_origin, y: s.top, w: self.cols as f64 * self.pitch - self.params.gap, h: self.params.header }
    }

    /// Everything that intersects `[from, to)` along the scroll axis, in order.
    pub fn visit(&self, from: f64, to: f64, mut f: impl FnMut(Placed)) {
        if self.count == 0 || to <= from {
            return;
        }
        let tile = self.params.tile;
        match self.params.mode {
            Mode::Strip => {
                let first = ((from - self.params.margin) / self.pitch).floor().max(0.0) as u32;
                let last = (((to - self.params.margin) / self.pitch).ceil().max(0.0) as u32).min(self.count);
                for index in first..last {
                    f(Placed::Tile { index, rect: self.item_rect(index) });
                }
            }
            Mode::Grid => {
                let start = self.sections.partition_point(|s| s.top <= from).saturating_sub(1);
                for (n, s) in self.sections[start..].iter().enumerate() {
                    if s.top >= to {
                        break;
                    }
                    let header = self.header_rect(s);
                    if header.y + header.h > from {
                        f(Placed::Header { section: (start + n) as u32, rect: header });
                    }
                    let body = s.top + self.params.header;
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
                if self.header_rect(s).contains(x, y) {
                    return Some(Hit::Header(n as u32));
                }
                let row = ((y - s.top - self.params.header) / self.pitch).floor();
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
                let n = self.sections.partition_point(|s| s.top <= y).saturating_sub(1);
                let s = &self.sections[n];
                let rows = s.count.div_ceil(self.cols);
                let row = ((y - s.top - self.params.header) / self.pitch).floor().clamp(0.0, (rows - 1) as f64) as u32;
                let col = ((x - self.cross_origin) / self.pitch).floor().clamp(0.0, (self.cols - 1) as f64) as u32;
                (s.first + row * self.cols + col).min(s.first + s.count - 1)
            }
        })
    }

    /// The item nearest the middle of the viewport, and where it sits.
    pub fn middle(&self, scroll: f64) -> Option<(u32, f64)> {
        let view = self.viewport_len();
        let centre = scroll + view / 2.0;
        let cross_centre = match self.params.mode {
            Mode::Grid => self.params.viewport_w / 2.0,
            Mode::Strip => self.params.viewport_h / 2.0,
        };
        let mut best: Option<(f64, u32, Rect)> = None;
        self.visit(centre - self.pitch * 2.0, centre + self.pitch * 2.0, |p| {
            if let Placed::Tile { index, rect } = p {
                let (start, len) = self.main_axis(&rect);
                let cross = match self.params.mode {
                    Mode::Grid => rect.x + rect.w / 2.0,
                    Mode::Strip => rect.y + rect.h / 2.0,
                };
                let d = (start + len / 2.0 - centre).abs() * 4.0 + (cross - cross_centre).abs();
                if best.is_none_or(|(b, _, _)| d < b) {
                    best = Some((d, index, rect));
                }
            }
        });
        let (_, index, rect) = best?;
        let (start, len) = self.main_axis(&rect);
        Some((index, (start + len / 2.0 - scroll) / view))
    }

    /// The scroll position that puts `index`'s centre at `fraction` of the viewport.
    pub fn scroll_to_place(&self, index: u32, fraction: f64) -> f64 {
        let rect = self.item_rect(index.min(self.count.saturating_sub(1)));
        let (start, len) = self.main_axis(&rect);
        (start + len / 2.0 - fraction * self.viewport_len()).clamp(0.0, self.max_scroll())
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
        start -= pad;
        if start <= self.params.margin {
            start = 0.0;
        }
        let view = self.viewport_len();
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
        // (1000 - 40 + 10) / 160 = 6 columns, centred.
        assert_eq!(layout.cols, 6);
        assert_eq!(layout.cross_origin, (1000.0 - (6.0 * 160.0 - 10.0)) / 2.0);
        // Section 0: header at 20, one row. Section 1 starts after it.
        assert_eq!(layout.sections()[1].top, 20.0 + 30.0 + 160.0);
        // 17 items: 3 rows.
        assert_eq!(layout.extent, 20.0 + 30.0 + 160.0 + 30.0 + 3.0 * 160.0 - 10.0 + 20.0);
        let r = layout.item_rect(3 + 7);
        assert_eq!((r.x, r.y), (layout.cross_origin + 160.0, 210.0 + 30.0 + 160.0));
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
    }
}
