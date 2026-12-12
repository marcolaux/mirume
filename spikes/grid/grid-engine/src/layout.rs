//! Layout: uniform square cells grouped in day sections (grid), or one row
//! (filmstrip).
//!
//! Document coordinates are `f64` points. 300,000 items at a 200 pt pitch and
//! eight columns is 7.5 million points tall, past the range where `f32` holds
//! whole points exactly. Only positions relative to the viewport go to the GPU.
//!
//! Building a layout is O(sections); finding what is on screen is a binary
//! search plus the visible rows. Neither depends on the item count.

#[derive(Clone, Copy, Debug)]
pub struct Item {
    pub id: i64,
    /// Sort key, newest first. Capture time in seconds.
    pub key: i64,
    /// Day number, for sections.
    pub day: i32,
    /// Width over height, known before the thumbnail is.
    pub aspect: f32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Grid,
    Strip,
}

#[derive(Clone, Copy, Debug)]
pub struct Params {
    pub viewport_w: f64,
    pub viewport_h: f64,
    pub tile: f64,
    pub gap: f64,
    pub header: f64,
    pub margin: f64,
    pub mode: Mode,
}

/// A run of items sharing a day: `first` index and `count`.
#[derive(Clone, Copy, Debug)]
pub struct Run {
    pub first: u32,
    pub count: u32,
}

/// O(n) over the items; done once per delivery, not per layout.
pub fn day_runs(items: &[Item]) -> Vec<Run> {
    let mut runs = Vec::new();
    let mut start = 0usize;
    for i in 1..=items.len() {
        if i == items.len() || items[i].day != items[start].day {
            runs.push(Run { first: start as u32, count: (i - start) as u32 });
            start = i;
        }
    }
    runs
}

#[derive(Clone, Copy, Debug)]
struct Section {
    first: u32,
    count: u32,
    /// Top of the header, document points.
    top: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Clone, Copy, Debug)]
pub enum Placed {
    Header { rect: Rect },
    Tile { index: u32, rect: Rect },
}

/// Which item stays put through a relayout, and where on screen.
#[derive(Clone, Copy, Debug)]
pub struct Anchor {
    pub key: i64,
    pub id: i64,
    /// The item's centre along the scroll axis, as a fraction of the viewport.
    pub fraction: f64,
}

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
                    sections.push(Section { first: run.first, count: run.count, top: y });
                    let rows = run.count.div_ceil(cols) as f64;
                    y += params.header + rows * pitch;
                }
                Layout {
                    params,
                    cols,
                    pitch,
                    cross_origin,
                    sections,
                    extent: y - params.gap + params.margin,
                    count,
                }
            }
            Mode::Strip => Layout {
                params,
                cols: count.max(1),
                pitch,
                cross_origin: ((params.viewport_h - params.tile) / 2.0).max(0.0),
                sections: vec![Section { first: 0, count, top: params.margin }],
                extent: 2.0 * params.margin + count as f64 * pitch - params.gap,
                count,
            },
        }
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

    pub fn section_count(&self) -> usize {
        self.sections.len()
    }

    fn section_of(&self, index: u32) -> usize {
        self.sections.partition_point(|s| s.first <= index).saturating_sub(1)
    }

    pub fn item_rect(&self, index: u32) -> Rect {
        let tile = self.params.tile;
        match self.params.mode {
            Mode::Strip => Rect {
                x: self.params.margin + index as f64 * self.pitch,
                y: self.cross_origin,
                w: tile,
                h: tile,
            },
            Mode::Grid => {
                let s = &self.sections[self.section_of(index)];
                let local = index - s.first;
                let row = (local / self.cols) as f64;
                let col = (local % self.cols) as f64;
                Rect {
                    x: self.cross_origin + col * self.pitch,
                    y: s.top + self.params.header + row * self.pitch,
                    w: tile,
                    h: tile,
                }
            }
        }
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
                for s in &self.sections[start..] {
                    if s.top >= to {
                        break;
                    }
                    let header = Rect {
                        x: self.cross_origin,
                        y: s.top,
                        w: self.cols as f64 * self.pitch - self.params.gap,
                        h: self.params.header,
                    };
                    if header.y + header.h > from {
                        f(Placed::Header { rect: header });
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
                            f(Placed::Tile {
                                index,
                                rect: Rect { x: self.cross_origin + col * self.pitch, y, w: tile, h: tile },
                            });
                        }
                    }
                }
            }
        }
    }

    fn main_axis(&self, r: &Rect) -> (f64, f64) {
        match self.params.mode {
            Mode::Grid => (r.y, r.h),
            Mode::Strip => (r.x, r.w),
        }
    }

    /// The item nearest the middle of the viewport.
    pub fn anchor(&self, items: &[Item], scroll: f64) -> Option<Anchor> {
        let view = self.viewport_len();
        let centre = scroll + view / 2.0;
        let mut best: Option<(f64, u32, Rect)> = None;
        let cross_centre = match self.params.mode {
            Mode::Grid => self.params.viewport_w / 2.0,
            Mode::Strip => self.params.viewport_h / 2.0,
        };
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
        let item = items.get(index as usize)?;
        Some(Anchor { key: item.key, id: item.id, fraction: (start + len / 2.0 - scroll) / view })
    }

    /// Where to scroll so the anchor's item sits where it was.
    pub fn scroll_for(&self, items: &[Item], anchor: &Anchor) -> Option<f64> {
        let index = find(items, anchor.key, anchor.id)?;
        let rect = self.item_rect(index);
        let (start, len) = self.main_axis(&rect);
        let scroll = start + len / 2.0 - anchor.fraction * self.viewport_len();
        Some(scroll.clamp(0.0, self.max_scroll()))
    }
}

/// Binary search in newest-first order by `(key, id)`.
pub fn find(items: &[Item], key: i64, id: i64) -> Option<u32> {
    let at = items.partition_point(|it| (it.key, it.id) > (key, id));
    (items.get(at).is_some_and(|it| it.id == id)).then_some(at as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(days: &[u32]) -> Vec<Item> {
        let mut out = Vec::new();
        let mut key = 1_000_000i64;
        for (d, &n) in days.iter().enumerate() {
            for _ in 0..n {
                key -= 1;
                out.push(Item { id: key, key, day: 1000 - d as i32, aspect: 1.5 });
            }
        }
        out
    }

    fn params(mode: Mode) -> Params {
        Params { viewport_w: 1000.0, viewport_h: 600.0, tile: 150.0, gap: 10.0, header: 30.0, margin: 20.0, mode }
    }

    #[test]
    fn every_item_is_visited_once_in_order() {
        let items = items(&[3, 17, 1, 40, 6]);
        let runs = day_runs(&items);
        assert_eq!(runs.len(), 5);
        for mode in [Mode::Grid, Mode::Strip] {
            let layout = Layout::new(&runs, items.len() as u32, params(mode));
            let mut seen = Vec::new();
            let mut headers = 0;
            layout.visit(0.0, layout.extent, |p| match p {
                Placed::Tile { index, rect } => {
                    assert_eq!(rect, layout.item_rect(index));
                    seen.push(index);
                }
                Placed::Header { .. } => headers += 1,
            });
            assert_eq!(seen, (0..items.len() as u32).collect::<Vec<_>>(), "{mode:?}");
            assert_eq!(headers, if mode == Mode::Grid { 5 } else { 0 });
        }
    }

    #[test]
    fn anchor_survives_a_zoom() {
        let items = items(&[50, 120, 7, 300, 33, 80]);
        let runs = day_runs(&items);
        let mut p = params(Mode::Grid);
        let layout = Layout::new(&runs, items.len() as u32, p);
        let scroll = 2100.0;
        let anchor = layout.anchor(&items, scroll).unwrap();
        p.tile = 90.0;
        let zoomed = Layout::new(&runs, items.len() as u32, p);
        let new_scroll = zoomed.scroll_for(&items, &anchor).unwrap();
        let index = find(&items, anchor.key, anchor.id).unwrap();
        let r = zoomed.item_rect(index);
        let fraction = (r.y + r.h / 2.0 - new_scroll) / p.viewport_h;
        assert!((fraction - anchor.fraction).abs() < 1e-9);
    }

    #[test]
    fn find_uses_key_order() {
        let items = items(&[10, 10]);
        for (i, it) in items.iter().enumerate() {
            assert_eq!(find(&items, it.key, it.id), Some(i as u32));
        }
        assert_eq!(find(&items, 5, 5), None);
    }
}
