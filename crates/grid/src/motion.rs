//! Time-based tweens for grid motion (tile-size zoom). Pure: the caller
//! supplies `Instant`s, so tests need no sleeping.

use std::time::{Duration, Instant};

/// Duration of a tile-size zoom, seconds.
pub const ZOOM_SECS: f64 = 0.18;

/// Cubic ease-out, `t` clamped to `0..=1`.
pub fn ease_out_cubic(t: f64) -> f64 {
    let t = if t.is_finite() { t.clamp(0.0, 1.0) } else { 1.0 };
    let inv = 1.0 - t;
    1.0 - inv * inv * inv
}

/// A value moving from `from` to `to` with ease-out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tween {
    pub from: f64,
    pub to: f64,
    pub start: Instant,
    pub secs: f64,
}

impl Tween {
    pub fn new(from: f64, to: f64, start: Instant, secs: f64) -> Tween {
        Tween { from, to, start, secs: secs.max(1e-3) }
    }

    /// The value at `now` and whether the tween has finished.
    pub fn at(&self, now: Instant) -> (f64, bool) {
        let elapsed = now.saturating_duration_since(self.start).as_secs_f64();
        if elapsed >= self.secs {
            return (self.to, true);
        }
        (self.from + (self.to - self.from) * ease_out_cubic(elapsed / self.secs), false)
    }

    /// When the tween ends.
    pub fn end(&self) -> Instant {
        self.start + Duration::from_secs_f64(self.secs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn easing_is_monotonic_and_decelerates() {
        assert_eq!(ease_out_cubic(0.0), 0.0);
        assert_eq!(ease_out_cubic(1.0), 1.0);
        assert_eq!(ease_out_cubic(f64::NAN), 1.0);
        let mut prev = 0.0;
        let mut prev_step = f64::MAX;
        for i in 1..=20 {
            let v = ease_out_cubic(f64::from(i) / 20.0);
            assert!(v > prev);
            assert!(v - prev <= prev_step + 1e-12, "steps shrink (ease-out)");
            prev_step = v - prev;
            prev = v;
        }
    }

    #[test]
    fn tween_runs_to_its_target_and_settles() {
        let t0 = Instant::now();
        let tw = Tween::new(100.0, 200.0, t0, 0.2);
        assert_eq!(tw.at(t0), (100.0, false));
        let (mid, done) = tw.at(t0 + Duration::from_millis(100));
        assert!(!done && mid > 150.0 && mid < 200.0, "ease-out is past halfway at half time: {mid}");
        assert_eq!(tw.at(t0 + Duration::from_millis(200)), (200.0, true));
        assert_eq!(tw.at(t0 + Duration::from_secs(5)), (200.0, true));
    }
}
