//! What the grid is handed: one small record per library item, in display
//! order.

use std::cmp::Ordering;

pub use mirume_core::MediaKind;

/// One library item as the grid needs it. The database hands the grid a slice
/// of these, already sorted (see [`SortOrder`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Item {
    /// The item's id; also the key of its thumbnail in the [`ThumbnailSource`](crate::ThumbnailSource).
    pub id: i64,
    /// The sort key: the modification date in seconds (CLAUDE.md: sort on
    /// modification date, never creation date). Any integer works as long as
    /// the slice is sorted by `(key, id)`.
    pub key: i64,
    /// The day the item belongs to, for the day sections. Use
    /// [`day_number`] so the sections follow the local calendar.
    pub day: i32,
    /// Width over height, known before the thumbnail is. Anything not finite
    /// and positive draws as a square.
    pub aspect: f32,
    pub kind: MediaKind,
}

impl Item {
    pub fn aspect(&self) -> f32 {
        if self.aspect.is_finite() && self.aspect > 0.0 { self.aspect } else { 1.0 }
    }
}

/// The day number of a moment: days since 1970-01-01 in the zone given by
/// `utc_offset_seconds` (the local offset at that moment, which the caller
/// knows; the grid has no time-zone database).
pub fn day_number(unix_seconds: i64, utc_offset_seconds: i32) -> i32 {
    (unix_seconds + utc_offset_seconds as i64).div_euclid(86_400) as i32
}

/// How the item slice is sorted: by `(key, id)`, one way or the other.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortOrder {
    #[default]
    NewestFirst,
    OldestFirst,
}

impl SortOrder {
    /// The order of `(key, id)` against an item's, in display order: `Less`
    /// means `(key, id)` comes before `item`.
    fn cmp(self, key: i64, id: i64, item: &Item) -> Ordering {
        let o = (key, id).cmp(&(item.key, item.id));
        match self {
            SortOrder::OldestFirst => o,
            SortOrder::NewestFirst => o.reverse(),
        }
    }
}

/// Finds an item by `(key, id)` with a binary search. `Err` carries the index
/// where it would be, which is where its neighbour now sits.
pub fn locate(items: &[Item], order: SortOrder, key: i64, id: i64) -> Result<u32, u32> {
    let at = items.partition_point(|it| order.cmp(key, id, it) == Ordering::Greater);
    match items.get(at) {
        Some(it) if it.key == key && it.id == id => Ok(at as u32),
        _ => Err(at as u32),
    }
}

/// Finds an item by `(key, id)`.
pub fn find(items: &[Item], order: SortOrder, key: i64, id: i64) -> Option<u32> {
    locate(items, order, key, id).ok()
}

/// A run of items sharing a day.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run {
    pub first: u32,
    pub count: u32,
    pub day: i32,
}

/// The day runs of a slice. O(n); done once per delivery, not per layout.
pub fn day_runs(items: &[Item]) -> Vec<Run> {
    let mut runs = Vec::new();
    let mut start = 0usize;
    for i in 1..=items.len() {
        if i == items.len() || items[i].day != items[start].day {
            runs.push(Run { first: start as u32, count: (i - start) as u32, day: items[start].day });
            start = i;
        }
    }
    runs
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Items newest first, `days[d]` items on each day.
    pub fn items(days: &[u32]) -> Vec<Item> {
        let mut out = Vec::new();
        let mut key = 1_000_000_000i64;
        for (d, &n) in days.iter().enumerate() {
            for _ in 0..n {
                key -= 60;
                out.push(Item { id: key / 60, key, day: 20_000 - d as i32, aspect: 1.5, kind: MediaKind::Image });
            }
        }
        out
    }

    #[test]
    fn locate_both_orders() {
        let newest = items(&[10, 10]);
        for (i, it) in newest.iter().enumerate() {
            assert_eq!(find(&newest, SortOrder::NewestFirst, it.key, it.id), Some(i as u32));
        }
        let mut oldest = newest.clone();
        oldest.reverse();
        for (i, it) in oldest.iter().enumerate() {
            assert_eq!(find(&oldest, SortOrder::OldestFirst, it.key, it.id), Some(i as u32));
        }
        // Missing: the insertion point.
        let gone = newest[5];
        let mut without = newest.clone();
        without.remove(5);
        assert_eq!(locate(&without, SortOrder::NewestFirst, gone.key, gone.id), Err(5));
        assert_eq!(locate(&without, SortOrder::NewestFirst, i64::MAX, 0), Err(0));
    }

    #[test]
    fn day_numbers_follow_the_offset() {
        // 23:30 UTC is already the next day at UTC+1.
        let t = 1_765_582_200;
        assert_eq!(day_number(t, 0) + 1, day_number(t, 3600));
        assert_eq!(day_number(-1, 0), -1);
    }

    #[test]
    fn runs() {
        let it = items(&[3, 1, 4]);
        let r = day_runs(&it);
        assert_eq!(r.len(), 3);
        assert_eq!((r[1].first, r[1].count), (3, 1));
        assert!(day_runs(&[]).is_empty());
    }
}
