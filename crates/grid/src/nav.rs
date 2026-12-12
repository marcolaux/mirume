//! Keyboard navigation over a layout: where each key moves the focus.

use crate::layout::{Layout, Mode};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nav {
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
}

/// The index `nav` moves to from `from`.
///
/// - ← → step through the items, across sections.
/// - ↑ ↓ keep the column. At a section's edge they enter the next section's
///   first row or the previous section's last row, clamped to that row's
///   length, as a photo grid with day sections should.
/// - Page Up / Down move by a viewport (less one row), keeping the column.
/// - In the filmstrip, ↑ ↓ act as ← → and a page is the items in view.
pub fn target(layout: &Layout, from: u32, nav: Nav) -> u32 {
    let count = layout.count;
    if count == 0 {
        return 0;
    }
    let last = count - 1;
    let from = from.min(last);
    match (layout.mode(), nav) {
        (_, Nav::Home) => 0,
        (_, Nav::End) => last,
        (Mode::Strip, Nav::Left | Nav::Up) | (Mode::Grid, Nav::Left) => from.saturating_sub(1),
        (Mode::Strip, Nav::Right | Nav::Down) | (Mode::Grid, Nav::Right) => (from + 1).min(last),
        (Mode::Strip, Nav::PageUp | Nav::PageDown) => {
            let page = ((layout.params.viewport_w / layout.pitch).floor() as u32).max(1);
            if nav == Nav::PageUp { from.saturating_sub(page) } else { (from + page).min(last) }
        }
        (Mode::Grid, Nav::Up) => {
            let n = layout.section_of(from);
            let s = layout.sections()[n];
            let local = from - s.first;
            let col = local % layout.cols;
            if local >= layout.cols {
                from - layout.cols
            } else if n > 0 {
                let p = layout.sections()[n - 1];
                let last_row = (p.count - 1) / layout.cols * layout.cols;
                p.first + (last_row + col).min(p.count - 1)
            } else {
                from
            }
        }
        (Mode::Grid, Nav::Down) => {
            let n = layout.section_of(from);
            let s = layout.sections()[n];
            let local = from - s.first;
            let col = local % layout.cols;
            let row_start = local - col;
            if row_start + layout.cols < s.count {
                s.first + (local + layout.cols).min(s.count - 1)
            } else if n + 1 < layout.sections().len() {
                let next = layout.sections()[n + 1];
                next.first + col.min(next.count - 1)
            } else {
                from
            }
        }
        (Mode::Grid, Nav::PageUp | Nav::PageDown) => {
            let r = layout.item_rect(from);
            let page = (layout.params.viewport_h - layout.pitch).max(layout.pitch);
            let y = r.y + r.h / 2.0 + if nav == Nav::PageUp { -page } else { page };
            let to = layout.nearest(r.x + r.w / 2.0, y).unwrap_or(from);
            // Never stick on a section edge: a page always moves at least a row.
            if to == from {
                target(layout, from, if nav == Nav::PageUp { Nav::Up } else { Nav::Down })
            } else {
                to
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item::day_runs;
    use crate::item::tests::items;
    use crate::layout::Params;

    /// 6 columns; sections of 3, 17 (rows 6/6/5) and 8 items.
    fn layout(mode: Mode) -> Layout {
        let it = items(&[3, 17, 8]);
        let p = Params { viewport_w: 1000.0, viewport_h: 600.0, tile: 150.0, gap: 10.0, header: 30.0, margin: 20.0, mode };
        Layout::new(&day_runs(&it), it.len() as u32, p)
    }

    #[test]
    fn left_right_cross_sections() {
        let l = layout(Mode::Grid);
        assert_eq!(target(&l, 2, Nav::Right), 3);
        assert_eq!(target(&l, 3, Nav::Left), 2);
        assert_eq!(target(&l, 0, Nav::Left), 0);
        assert_eq!(target(&l, 27, Nav::Right), 27);
        assert_eq!(target(&l, 13, Nav::Home), 0);
        assert_eq!(target(&l, 13, Nav::End), 27);
    }

    #[test]
    fn up_down_keep_the_column_across_sections() {
        let l = layout(Mode::Grid);
        assert_eq!(l.cols, 6);
        // Section 0 (items 0–2, one short row) down into section 1's first row.
        assert_eq!(target(&l, 1, Nav::Down), 3 + 1);
        // Within section 1: rows start at 3, 9, 15.
        assert_eq!(target(&l, 4, Nav::Down), 10);
        // Row 2 of section 1 is 15..=19 (5 items); column 5 from row 1 clamps to 19.
        assert_eq!(target(&l, 14, Nav::Down), 19);
        // Last row of section 1 down into section 2, same column.
        assert_eq!(target(&l, 17, Nav::Down), 20 + 2);
        // Column 4 into section 2 (8 items: 20..=27).
        assert_eq!(target(&l, 19, Nav::Down), 20 + 4);
        // Up from section 2's first row into section 1's last row (15..=19).
        assert_eq!(target(&l, 22, Nav::Up), 15 + 2);
        // Column 5 up into a 5-item row clamps to its end.
        assert_eq!(target(&l, 25, Nav::Up), 19);
        // Up from section 1's first row into section 0's short row.
        assert_eq!(target(&l, 3 + 5, Nav::Up), 2);
        assert_eq!(target(&l, 3 + 1, Nav::Up), 1);
        // Edges stay.
        assert_eq!(target(&l, 1, Nav::Up), 1);
        assert_eq!(target(&l, 27, Nav::Down), 27);
        assert_eq!(target(&l, 21, Nav::Down), 27);
        assert_eq!(target(&l, 26, Nav::Down), 26);
    }

    #[test]
    fn pages() {
        let it = items(&[400]);
        let p = Params { viewport_w: 1000.0, viewport_h: 600.0, tile: 150.0, gap: 10.0, header: 30.0, margin: 20.0, mode: Mode::Grid };
        let l = Layout::new(&day_runs(&it), it.len() as u32, p);
        // A page is 600 - 160 = 440 pt: two rows of 160 pt plus change → 3 rows.
        let to = target(&l, 6 * 10 + 2, Nav::PageDown);
        assert_eq!(to % 6, 2);
        assert_eq!(to, 6 * 13 + 2);
        assert_eq!(target(&l, to, Nav::PageUp), 6 * 10 + 2);
        assert_eq!(target(&l, 2, Nav::PageUp), 2.min(target(&l, 2, Nav::Up)));
        // The last row stays put.
        assert_eq!(target(&l, 397, Nav::PageDown), 397);

        let s = layout(Mode::Strip);
        // (1000 / 160) = 6 per page.
        assert_eq!(target(&s, 10, Nav::PageDown), 16);
        assert_eq!(target(&s, 3, Nav::PageUp), 0);
        assert_eq!(target(&s, 10, Nav::Down), 11);
        assert_eq!(target(&s, 10, Nav::Up), 9);
    }
}
