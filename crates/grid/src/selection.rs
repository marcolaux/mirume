//! The selection: one bit per item in display order, plus the anchor (where
//! a Shift range starts) and the focus (the keyboard cursor).
//!
//! A bit set rather than a set of ids: select-all at 300,000 items is a
//! 37 KB fill, a range is a word-wise fill, and drawing asks for one bit per
//! visible tile. Ids matter only when the items are re-delivered, and
//! [`Selection::remap`] carries the bits over by item `id`.

use std::collections::HashMap;

use crate::item::{Item, SortOrder};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Selection {
    bits: Vec<u64>,
    len: u32,
    count: u32,
    anchor: Option<u32>,
    focus: Option<u32>,
    /// The range the last Shift move selected, so the next one replaces it.
    range: Option<(u32, u32)>,
}

/// How a click or key changes the selection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    /// Shift: extend from the anchor.
    pub extend: bool,
    /// ⌘ on macOS, Ctrl elsewhere: toggle one item.
    pub toggle: bool,
}

impl Modifiers {
    pub const NONE: Modifiers = Modifiers { extend: false, toggle: false };
    pub const EXTEND: Modifiers = Modifiers { extend: true, toggle: false };
    pub const TOGGLE: Modifiers = Modifiers { extend: false, toggle: true };
}

impl Selection {
    pub fn new(len: u32) -> Selection {
        Selection { bits: vec![0; words(len)], len, ..Default::default() }
    }

    pub fn len(&self) -> u32 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// How many items are selected.
    pub fn count(&self) -> u32 {
        self.count
    }

    pub fn anchor(&self) -> Option<u32> {
        self.anchor
    }

    pub fn focus(&self) -> Option<u32> {
        self.focus
    }

    pub fn contains(&self, index: u32) -> bool {
        index < self.len && self.bits[(index / 64) as usize] & (1 << (index % 64)) != 0
    }

    /// Selected indices in order.
    pub fn iter(&self) -> impl Iterator<Item = u32> + '_ {
        self.bits.iter().enumerate().flat_map(|(w, &word)| {
            let mut word = word;
            std::iter::from_fn(move || {
                if word == 0 {
                    return None;
                }
                let bit = word.trailing_zeros();
                word &= word - 1;
                Some(w as u32 * 64 + bit)
            })
        })
    }

    /// Selects only `index`, which becomes anchor and focus.
    pub fn select_only(&mut self, index: u32) {
        self.clear();
        if index < self.len {
            self.set(index, true);
            self.anchor = Some(index);
            self.focus = Some(index);
        }
    }

    /// Flips `index`; it becomes anchor and focus.
    pub fn toggle(&mut self, index: u32) {
        if index < self.len {
            let on = !self.contains(index);
            self.set(index, on);
            self.anchor = Some(index);
            self.focus = Some(index);
            self.range = None;
        }
    }

    /// Selects from the anchor to `index`, replacing the range the previous
    /// Shift move selected (items toggled on outside it stay). The anchor
    /// stays; `index` becomes the focus.
    pub fn extend_to(&mut self, index: u32) {
        if index >= self.len {
            return;
        }
        let anchor = self.anchor.unwrap_or(index);
        if let Some((lo, hi)) = self.range.take() {
            self.set_range(lo, hi, false);
        }
        let (lo, hi) = (anchor.min(index), anchor.max(index));
        self.set_range(lo, hi, true);
        self.range = Some((lo, hi));
        self.anchor = Some(anchor);
        self.focus = Some(index);
    }

    /// Adds `lo..=hi` to the selection (a day's header was clicked). The
    /// anchor and focus go to `lo`.
    pub fn add_range(&mut self, lo: u32, hi: u32) {
        if lo >= self.len {
            return;
        }
        self.set_range(lo, hi, true);
        self.range = None;
        self.anchor = Some(lo);
        self.focus = Some(lo);
    }

    /// Moves the focus without changing what is selected.
    pub fn set_focus(&mut self, index: Option<u32>) {
        self.focus = index.filter(|i| *i < self.len);
    }

    /// Sets the Shift-extend anchor without changing what is selected.
    pub fn set_anchor(&mut self, index: Option<u32>) {
        self.anchor = index.filter(|i| *i < self.len);
        self.range = None;
    }

    /// Sets whether `index` is selected without altering `anchor` or `focus`.
    pub fn set_selected(&mut self, index: u32, selected: bool) {
        if index < self.len {
            self.set(index, selected);
            self.range = None;
        }
    }

    /// Applies a click or a key move to `index` with `mods`.
    pub fn apply(&mut self, index: u32, mods: Modifiers) {
        if mods.extend {
            self.extend_to(index);
        } else if mods.toggle {
            self.toggle(index);
        } else {
            self.select_only(index);
        }
    }

    pub fn select_all(&mut self) {
        if self.len == 0 {
            return;
        }
        self.set_range(0, self.len - 1, true);
        self.range = None;
    }

    /// Deselects everything; the focus stays where it is.
    pub fn clear(&mut self) {
        self.bits.iter_mut().for_each(|w| *w = 0);
        self.count = 0;
        self.anchor = None;
        self.range = None;
    }

    fn set(&mut self, index: u32, on: bool) {
        let word = &mut self.bits[(index / 64) as usize];
        let mask = 1u64 << (index % 64);
        let was = *word & mask != 0;
        if on != was {
            *word ^= mask;
            if on {
                self.count += 1;
            } else {
                self.count -= 1;
            }
        }
    }

    /// Sets `lo..=hi` word by word.
    fn set_range(&mut self, lo: u32, hi: u32, on: bool) {
        let hi = hi.min(self.len.saturating_sub(1));
        if lo > hi {
            return;
        }
        let (w0, w1) = ((lo / 64) as usize, (hi / 64) as usize);
        for w in w0..=w1 {
            let from = if w == w0 { lo % 64 } else { 0 };
            let to = if w == w1 { hi % 64 } else { 63 };
            let mask = (u64::MAX >> (63 - to)) & (u64::MAX << from);
            let word = &mut self.bits[w];
            let before = word.count_ones();
            if on {
                *word |= mask;
            } else {
                *word &= !mask;
            }
            self.count = self.count + word.count_ones() - before;
        }
    }

    /// The same selection over a re-delivered item list. Items are matched by
    /// exact `id` lookup (never assuming `(key, id)` sort order, so Filename /
    /// Size / Rating sorts, duplicate timestamps, and negative virtual-copy ids
    /// all preserve selection cleanly).
    pub fn remap(&self, old: &[Item], new: &[Item], _order: SortOrder) -> Selection {
        if self.is_empty() && self.focus.is_none() && self.anchor.is_none() {
            return Selection::new(new.len() as u32);
        }
        let mut new_index = HashMap::with_capacity(new.len());
        for (i, it) in new.iter().enumerate() {
            new_index.entry(it.id).or_insert(i);
        }
        self.remap_with_index(old, &new_index, new.len())
    }

    pub(crate) fn remap_with_index(
        &self,
        old: &[Item],
        new_index: &HashMap<i64, usize>,
        new_len: usize,
    ) -> Selection {
        let mut out = Selection::new(new_len as u32);
        if self.is_empty() && self.focus.is_none() && self.anchor.is_none() {
            return out;
        }
        let map = |i: u32| -> Option<u32> {
            let it = old.get(i as usize)?;
            new_index.get(&it.id).map(|&j| j as u32)
        };
        for i in self.iter() {
            if let Some(j) = map(i) {
                out.set(j, true);
            }
        }
        out.anchor = self.anchor.and_then(map);
        out.focus = if new_len == 0 {
            None
        } else {
            self.focus.map(|f| {
                map(f)
                    .or_else(|| nearest_surviving_index(old, f as usize, new_index))
                    .unwrap_or_else(|| f.min(new_len as u32 - 1))
            })
        };
        out
    }
}

/// Finds the closest surviving item in `old` around `pivot` that still exists in `new_index`.
pub(crate) fn nearest_surviving_index(
    old: &[Item],
    pivot: usize,
    new_index: &HashMap<i64, usize>,
) -> Option<u32> {
    if old.is_empty() || new_index.is_empty() || pivot >= old.len() {
        return None;
    }
    if let Some(&idx) = new_index.get(&old[pivot].id) {
        return Some(idx as u32);
    }
    let max_delta = old.len().min(4096);
    for d in 1..max_delta {
        if let Some(it) = old.get(pivot + d)
            && let Some(&idx) = new_index.get(&it.id)
        {
            return Some(idx as u32);
        }
        if d <= pivot
            && let Some(&idx) = new_index.get(&old[pivot - d].id)
        {
            return Some(idx as u32);
        }
    }
    None
}

fn words(len: u32) -> usize {
    len.div_ceil(64) as usize
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item::tests::items;

    fn selected(s: &Selection) -> Vec<u32> {
        s.iter().collect()
    }

    #[test]
    fn single_toggle_range() {
        let mut s = Selection::new(200);
        s.select_only(5);
        assert_eq!(selected(&s), [5]);
        s.apply(9, Modifiers::EXTEND);
        assert_eq!(selected(&s), [5, 6, 7, 8, 9]);
        assert_eq!((s.anchor(), s.focus()), (Some(5), Some(9)));
        // A second Shift move replaces the range, from the same anchor.
        s.apply(2, Modifiers::EXTEND);
        assert_eq!(selected(&s), [2, 3, 4, 5]);
        // Toggle adds one and moves the anchor.
        s.apply(100, Modifiers::TOGGLE);
        assert_eq!(selected(&s), [2, 3, 4, 5, 100]);
        assert_eq!(s.anchor(), Some(100));
        // Shift from the new anchor keeps the earlier items.
        s.apply(130, Modifiers::EXTEND);
        assert_eq!(s.count(), 4 + 31);
        assert!(s.contains(3) && s.contains(129) && !s.contains(131));
        // Toggle off.
        s.apply(3, Modifiers::TOGGLE);
        assert!(!s.contains(3));
        assert_eq!(s.count(), 34);
        s.apply(7, Modifiers::NONE);
        assert_eq!(selected(&s), [7]);
    }

    #[test]
    fn ranges_across_words_and_all() {
        let mut s = Selection::new(300);
        s.select_only(10);
        s.extend_to(250);
        assert_eq!(s.count(), 241);
        assert_eq!(selected(&s), (10..=250).collect::<Vec<_>>());
        s.select_all();
        assert_eq!(s.count(), 300);
        assert!(s.contains(299) && !s.contains(300));
        s.clear();
        assert!(s.is_empty());
        assert_eq!(s.focus(), Some(250));
        // Shift without an anchor starts at the target.
        s.extend_to(40);
        assert_eq!(selected(&s), [40]);
    }

    #[test]
    fn remap_follows_ids_on_redelivery() {
        let old = items(&[30, 40, 50]);
        let order = SortOrder::NewestFirst;
        for (picked, n_new) in [(vec![3u32, 50, 119], 10usize), ((0..120).collect::<Vec<_>>(), 1000)] {
            let mut s = Selection::new(old.len() as u32);
            for &i in &picked {
                s.toggle(i);
            }
            s.set_focus(Some(50));
            // New items at the top, one selected item removed.
            let mut new: Vec<Item> = (1..=n_new as i64)
                .rev()
                .map(|n| Item { id: 10_000_000 + n, key: old[0].key + n, ..old[0] })
                .collect();
            let removed = old[3];
            new.extend(old.iter().copied().filter(|it| it.id != removed.id));
            let r = s.remap(&old, &new, order);
            let expect: Vec<u32> =
                picked.iter().filter(|&&i| i != 3).map(|&i| if i < 3 { i } else { i - 1 } + n_new as u32).collect();
            assert_eq!(selected(&r), expect);
            assert_eq!(r.focus(), Some(49 + n_new as u32));
            assert_eq!(r.count() as usize, expect.len());
        }
    }

    #[test]
    fn remap_focus_falls_to_a_neighbour() {
        let old = items(&[10]);
        let mut s = Selection::new(10);
        s.select_only(4);
        let new: Vec<Item> = old.iter().copied().filter(|it| it.id != old[4].id).collect();
        let r = s.remap(&old, &new, SortOrder::NewestFirst);
        assert!(r.is_empty());
        assert_eq!(r.focus(), Some(4));
        let r = s.remap(&old, &[], SortOrder::NewestFirst);
        assert_eq!(r.focus(), None);
    }

    #[test]
    fn remap_preserves_selection_under_unsorted_bursts_and_negative_vc_ids() {
        use crate::item::MediaKind;
        let mk = |id: i64, key: i64| Item { id, key, day: 20_000, aspect: 1.5, kind: MediaKind::Image };
        // Non-monotonic keys (Filename/Size/Rating sort), duplicate burst keys,
        // undated key=0, and negative virtual-copy IDs.
        let old = vec![
            mk(-101, 500),
            mk(42, 100),
            mk(43, 100),
            mk(7, 0),
            mk(-102, 999),
            mk(15, 250),
        ];
        let mut s = Selection::new(old.len() as u32);
        s.toggle(0); // id -101
        s.toggle(2); // id 43 (burst duplicate key)
        s.toggle(3); // id 7 (undated)
        s.toggle(4); // id -102 (will be removed)
        s.set_focus(Some(4)); // id -102

        // Re-deliver in a totally different sort order with a new item prepended and -102 deleted.
        let new = vec![
            mk(999, 0),
            mk(43, 100),
            mk(15, 250),
            mk(-101, 500),
            mk(7, 0),
            mk(42, 100),
        ];
        let r = s.remap(&old, &new, SortOrder::NewestFirst);
        let mapped_ids: Vec<i64> = r.iter().map(|idx| new[idx as usize].id).collect();
        assert_eq!(mapped_ids, vec![43, -101, 7]);
        assert_eq!(r.anchor(), None);
        // Removed focus (-102 at index 4) falls back to its surviving neighbour (id 15 at new index 2).
        assert_eq!(r.focus().map(|idx| new[idx as usize].id), Some(15));
    }
}
