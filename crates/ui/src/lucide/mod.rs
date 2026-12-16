//! Lucide icons (<https://lucide.dev>, ISC licence), painted as vector strokes.
//!
//! Each icon is Lucide's own 24×24 drawing: `path`, `circle`, `rect`, `line`,
//! `ellipse` and `polyline` elements stroked 2 units wide with round caps and
//! joins. They are vendored as data (`generated.rs`, from `icons.txt` by
//! `scripts/gen_lucide.py`), flattened once into polylines and painted with
//! egui's painter, so no SVG library or texture is involved and the glyph
//! takes whatever colour the widget around it paints its text in.

mod generated;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use egui::epaint::PathShape;
use egui::{Color32, Painter, Pos2, Rect, Stroke, Vec2};

pub use generated::Lucide;

/// One element of a Lucide drawing, in the icon's 24×24 coordinate space.
// Not every element kind occurs in the icons vendored at any one time.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug)]
pub(crate) enum Node {
    Path(&'static str),
    Circle { cx: f32, cy: f32, r: f32, filled: bool },
    Ellipse { cx: f32, cy: f32, rx: f32, ry: f32 },
    Rect { x: f32, y: f32, w: f32, h: f32, rx: f32, ry: f32 },
    Line { x1: f32, y1: f32, x2: f32, y2: f32 },
    Polyline(&'static [f32]),
}

/// A flattened stroke in 24×24 icon units.
#[derive(Clone, Debug, PartialEq)]
struct Poly {
    points: Vec<Pos2>,
    closed: bool,
    filled: bool,
}

/// Lucide's viewBox edge.
const VIEW: f32 = 24.0;

/// Paints `icon` centred in `rect` (a square of the shorter side) in `color`.
///
/// The stroke follows Lucide's 2-on-24 weight, floored so a 12 pt glyph
/// still reads.
pub fn paint(painter: &Painter, rect: Rect, icon: Lucide, color: Color32) {
    let side = rect.width().min(rect.height());
    if side <= 1.0 {
        return;
    }
    let scale = side / VIEW;
    let origin = rect.center() - Vec2::splat(side * 0.5);
    let width = (2.0 * scale).max(1.1);
    let stroke = Stroke::new(width, color);
    let map = |p: Pos2| Pos2::new(origin.x + p.x * scale, origin.y + p.y * scale);
    for poly in flattened(icon).iter() {
        let pts: Vec<Pos2> = poly.points.iter().copied().map(map).collect();
        if pts.len() < 2 {
            continue;
        }
        if poly.filled {
            painter.add(PathShape::convex_polygon(pts, color, Stroke::NONE));
        } else if poly.closed {
            painter.add(PathShape::closed_line(pts, stroke));
        } else {
            // Round caps, as Lucide draws them: without them a short tick
            // (the dot of an `i`, an arrow's barb) reads blunt at 14 pt.
            let (first, last) = (pts[0], pts[pts.len() - 1]);
            painter.add(PathShape::line(pts, stroke));
            painter.circle_filled(first, width * 0.5, color);
            painter.circle_filled(last, width * 0.5, color);
        }
    }
}

fn flattened(icon: Lucide) -> Arc<Vec<Poly>> {
    static CACHE: OnceLock<Mutex<HashMap<Lucide, Arc<Vec<Poly>>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = cache.lock().unwrap_or_else(|e| e.into_inner());
    Arc::clone(map.entry(icon).or_insert_with(|| Arc::new(flatten_nodes(icon.nodes()))))
}

fn flatten_nodes(nodes: &[Node]) -> Vec<Poly> {
    let mut out = Vec::new();
    for node in nodes {
        match *node {
            Node::Path(d) => out.extend(flatten_path(d)),
            Node::Circle { cx, cy, r, filled } => {
                out.push(Poly { points: ellipse_points(cx, cy, r, r), closed: true, filled });
            }
            Node::Ellipse { cx, cy, rx, ry } => {
                out.push(Poly { points: ellipse_points(cx, cy, rx, ry), closed: true, filled: false });
            }
            Node::Rect { x, y, w, h, rx, ry } => {
                out.push(Poly { points: rect_points(x, y, w, h, rx, ry), closed: true, filled: false });
            }
            Node::Line { x1, y1, x2, y2 } => {
                out.push(Poly { points: vec![Pos2::new(x1, y1), Pos2::new(x2, y2)], closed: false, filled: false });
            }
            Node::Polyline(xy) => {
                let points = xy.as_chunks::<2>().0.iter().map(|&[x, y]| Pos2::new(x, y)).collect();
                out.push(Poly { points, closed: false, filled: false });
            }
        }
    }
    out
}

fn ellipse_points(cx: f32, cy: f32, rx: f32, ry: f32) -> Vec<Pos2> {
    let n = segments_for(rx.max(ry) * std::f32::consts::TAU, 12, 48);
    (0..n)
        .map(|i| {
            let t = i as f32 / n as f32 * std::f32::consts::TAU;
            Pos2::new(cx + rx * t.cos(), cy + ry * t.sin())
        })
        .collect()
}

fn rect_points(x: f32, y: f32, w: f32, h: f32, rx: f32, ry: f32) -> Vec<Pos2> {
    let rx = rx.clamp(0.0, w * 0.5);
    let ry = ry.clamp(0.0, h * 0.5);
    if rx <= 0.0 || ry <= 0.0 {
        return vec![Pos2::new(x, y), Pos2::new(x + w, y), Pos2::new(x + w, y + h), Pos2::new(x, y + h)];
    }
    let mut pts = Vec::with_capacity(4 * 7);
    // Corner centres, clockwise from top-right, each swept a quarter turn.
    let corners = [
        (x + w - rx, y + ry, -std::f32::consts::FRAC_PI_2),
        (x + w - rx, y + h - ry, 0.0),
        (x + rx, y + h - ry, std::f32::consts::FRAC_PI_2),
        (x + rx, y + ry, std::f32::consts::PI),
    ];
    let n = segments_for(rx.max(ry) * std::f32::consts::FRAC_PI_2, 3, 8);
    for (ccx, ccy, start) in corners {
        for i in 0..=n {
            let t = start + i as f32 / n as f32 * std::f32::consts::FRAC_PI_2;
            pts.push(Pos2::new(ccx + rx * t.cos(), ccy + ry * t.sin()));
        }
    }
    pts
}

/// Segments for a curve of `length` icon units: about one per unit, so a
/// curve stays smooth at 32 pt without paying for it at 14.
fn segments_for(length: f32, min: usize, max: usize) -> usize {
    (length.abs().ceil() as usize).clamp(min, max)
}

// ---- SVG path data ----------------------------------------------------------

struct Tokens<'a> {
    s: &'a [u8],
    i: usize,
}

impl<'a> Tokens<'a> {
    fn new(s: &'a str) -> Self {
        Self { s: s.as_bytes(), i: 0 }
    }

    fn skip_separators(&mut self) {
        while self.i < self.s.len() && (self.s[self.i].is_ascii_whitespace() || self.s[self.i] == b',') {
            self.i += 1;
        }
    }

    /// The next command letter, if one comes before the next number.
    fn command(&mut self) -> Option<u8> {
        self.skip_separators();
        let c = *self.s.get(self.i)?;
        if c.is_ascii_alphabetic() && c != b'e' && c != b'E' {
            self.i += 1;
            Some(c)
        } else {
            None
        }
    }

    fn at_number(&mut self) -> bool {
        self.skip_separators();
        self.s.get(self.i).is_some_and(|c| c.is_ascii_digit() || matches!(c, b'-' | b'+' | b'.'))
    }

    fn number(&mut self) -> Option<f32> {
        self.skip_separators();
        let start = self.i;
        if matches!(self.s.get(self.i), Some(b'-' | b'+')) {
            self.i += 1;
        }
        let mut seen_dot = false;
        while let Some(&c) = self.s.get(self.i) {
            if c.is_ascii_digit() {
                self.i += 1;
            } else if c == b'.' && !seen_dot {
                seen_dot = true;
                self.i += 1;
            } else {
                break;
            }
        }
        if matches!(self.s.get(self.i), Some(b'e' | b'E')) {
            self.i += 1;
            if matches!(self.s.get(self.i), Some(b'-' | b'+')) {
                self.i += 1;
            }
            while self.s.get(self.i).is_some_and(u8::is_ascii_digit) {
                self.i += 1;
            }
        }
        std::str::from_utf8(&self.s[start..self.i]).ok()?.parse().ok()
    }

    /// An arc flag: a single `0` or `1`, which minified paths run together
    /// with what follows (`a1 1 0 01-1 1`).
    fn flag(&mut self) -> Option<bool> {
        self.skip_separators();
        let c = *self.s.get(self.i)?;
        self.i += 1;
        match c {
            b'0' => Some(false),
            b'1' => Some(true),
            _ => None,
        }
    }
}

fn flatten_path(d: &str) -> Vec<Poly> {
    let mut out = Vec::new();
    let mut tok = Tokens::new(d);
    let mut cur = Pos2::ZERO;
    let mut start = Pos2::ZERO;
    let mut pts: Vec<Pos2> = Vec::new();
    // The previous segment's second control point, for `S`/`T` reflection.
    let mut last_cubic: Option<Pos2> = None;
    let mut last_quad: Option<Pos2> = None;
    let mut cmd = b'M';

    let flush = |pts: &mut Vec<Pos2>, out: &mut Vec<Poly>, closed: bool| {
        if pts.len() >= 2 {
            out.push(Poly { points: std::mem::take(pts), closed, filled: false });
        } else {
            pts.clear();
        }
    };

    loop {
        if let Some(c) = tok.command() {
            cmd = c;
        } else if !tok.at_number() {
            break;
        }
        let rel = cmd.is_ascii_lowercase();
        let base = if rel { cur } else { Pos2::ZERO };
        let abs = |x: f32, y: f32| Pos2::new(base.x + x, base.y + y);
        match cmd.to_ascii_uppercase() {
            b'M' => {
                let (Some(x), Some(y)) = (tok.number(), tok.number()) else { break };
                flush(&mut pts, &mut out, false);
                cur = abs(x, y);
                start = cur;
                pts.push(cur);
                // Further pairs after a moveto are linetos.
                cmd = if rel { b'l' } else { b'L' };
                last_cubic = None;
                last_quad = None;
            }
            b'L' => {
                let (Some(x), Some(y)) = (tok.number(), tok.number()) else { break };
                cur = abs(x, y);
                pts.push(cur);
                last_cubic = None;
                last_quad = None;
            }
            b'H' => {
                let Some(x) = tok.number() else { break };
                cur = Pos2::new(if rel { cur.x + x } else { x }, cur.y);
                pts.push(cur);
                last_cubic = None;
                last_quad = None;
            }
            b'V' => {
                let Some(y) = tok.number() else { break };
                cur = Pos2::new(cur.x, if rel { cur.y + y } else { y });
                pts.push(cur);
                last_cubic = None;
                last_quad = None;
            }
            b'C' | b'S' => {
                let c1 = if cmd.eq_ignore_ascii_case(&b'C') {
                    let (Some(x), Some(y)) = (tok.number(), tok.number()) else { break };
                    abs(x, y)
                } else {
                    last_cubic.map_or(cur, |c| Pos2::new(2.0 * cur.x - c.x, 2.0 * cur.y - c.y))
                };
                let (Some(x2), Some(y2), Some(x), Some(y)) = (tok.number(), tok.number(), tok.number(), tok.number())
                else {
                    break;
                };
                let (c2, end) = (abs(x2, y2), abs(x, y));
                ensure_started(&mut pts, cur);
                cubic(&mut pts, cur, c1, c2, end);
                cur = end;
                last_cubic = Some(c2);
                last_quad = None;
            }
            b'Q' | b'T' => {
                let c = if cmd.eq_ignore_ascii_case(&b'Q') {
                    let (Some(x), Some(y)) = (tok.number(), tok.number()) else { break };
                    abs(x, y)
                } else {
                    last_quad.map_or(cur, |q| Pos2::new(2.0 * cur.x - q.x, 2.0 * cur.y - q.y))
                };
                let (Some(x), Some(y)) = (tok.number(), tok.number()) else { break };
                let end = abs(x, y);
                // Degree-elevate to a cubic: one flattener for both.
                let c1 = cur + (c - cur) * (2.0 / 3.0);
                let c2 = end + (c - end) * (2.0 / 3.0);
                ensure_started(&mut pts, cur);
                cubic(&mut pts, cur, c1, c2, end);
                cur = end;
                last_quad = Some(c);
                last_cubic = None;
            }
            b'A' => {
                let (Some(rx), Some(ry), Some(rot)) = (tok.number(), tok.number(), tok.number()) else { break };
                let (Some(large), Some(sweep)) = (tok.flag(), tok.flag()) else { break };
                let (Some(x), Some(y)) = (tok.number(), tok.number()) else { break };
                let end = abs(x, y);
                ensure_started(&mut pts, cur);
                arc(&mut pts, cur, rx, ry, rot, large, sweep, end);
                cur = end;
                last_cubic = None;
                last_quad = None;
            }
            b'Z' => {
                cur = start;
                flush(&mut pts, &mut out, true);
                pts.push(cur);
                last_cubic = None;
                last_quad = None;
                // `z` takes no numbers; a number after it starts an implicit lineto.
                cmd = if rel { b'l' } else { b'L' };
            }
            _ => break,
        }
    }
    flush(&mut pts, &mut out, false);
    out
}

fn ensure_started(pts: &mut Vec<Pos2>, cur: Pos2) {
    if pts.is_empty() {
        pts.push(cur);
    }
}

fn cubic(pts: &mut Vec<Pos2>, p0: Pos2, p1: Pos2, p2: Pos2, p3: Pos2) {
    let len = (p1 - p0).length() + (p2 - p1).length() + (p3 - p2).length();
    let n = segments_for(len * 1.5, 4, 32);
    for i in 1..=n {
        let t = i as f32 / n as f32;
        let u = 1.0 - t;
        let w0 = u * u * u;
        let w1 = 3.0 * u * u * t;
        let w2 = 3.0 * u * t * t;
        let w3 = t * t * t;
        pts.push(Pos2::new(
            w0 * p0.x + w1 * p1.x + w2 * p2.x + w3 * p3.x,
            w0 * p0.y + w1 * p1.y + w2 * p2.y + w3 * p3.y,
        ));
    }
}

/// SVG elliptical arc, endpoint form (SVG 1.1 implementation notes, F.6.5).
#[allow(clippy::too_many_arguments)]
fn arc(pts: &mut Vec<Pos2>, p0: Pos2, rx: f32, ry: f32, rot_deg: f32, large: bool, sweep: bool, p1: Pos2) {
    let (mut rx, mut ry) = (rx.abs(), ry.abs());
    if rx < 1e-6 || ry < 1e-6 || (p0 - p1).length() < 1e-6 {
        pts.push(p1);
        return;
    }
    let phi = rot_deg.to_radians();
    let (sin_phi, cos_phi) = phi.sin_cos();
    let dx = (p0.x - p1.x) * 0.5;
    let dy = (p0.y - p1.y) * 0.5;
    let x1p = cos_phi * dx + sin_phi * dy;
    let y1p = -sin_phi * dx + cos_phi * dy;
    // Radii too small to reach: scale them up just enough.
    let lambda = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
    if lambda > 1.0 {
        let s = lambda.sqrt();
        rx *= s;
        ry *= s;
    }
    let num = rx * rx * ry * ry - rx * rx * y1p * y1p - ry * ry * x1p * x1p;
    let den = rx * rx * y1p * y1p + ry * ry * x1p * x1p;
    let mut coef = if den > 0.0 { (num / den).max(0.0).sqrt() } else { 0.0 };
    if large == sweep {
        coef = -coef;
    }
    let cxp = coef * rx * y1p / ry;
    let cyp = -coef * ry * x1p / rx;
    let cx = cos_phi * cxp - sin_phi * cyp + (p0.x + p1.x) * 0.5;
    let cy = sin_phi * cxp + cos_phi * cyp + (p0.y + p1.y) * 0.5;
    let angle = |ux: f32, uy: f32, vx: f32, vy: f32| {
        let dot = ux * vx + uy * vy;
        let len = (ux * ux + uy * uy).sqrt() * (vx * vx + vy * vy).sqrt();
        let a = (dot / len).clamp(-1.0, 1.0).acos();
        if ux * vy - uy * vx < 0.0 { -a } else { a }
    };
    let ux = (x1p - cxp) / rx;
    let uy = (y1p - cyp) / ry;
    let vx = (-x1p - cxp) / rx;
    let vy = (-y1p - cyp) / ry;
    let theta1 = angle(1.0, 0.0, ux, uy);
    let mut delta = angle(ux, uy, vx, vy);
    let tau = std::f32::consts::TAU;
    if !sweep && delta > 0.0 {
        delta -= tau;
    } else if sweep && delta < 0.0 {
        delta += tau;
    }
    let n = segments_for(delta.abs() * rx.max(ry) * 1.5, 2, 48);
    for i in 1..=n {
        let t = theta1 + delta * (i as f32 / n as f32);
        let (st, ct) = t.sin_cos();
        let x = cos_phi * rx * ct - sin_phi * ry * st + cx;
        let y = sin_phi * rx * ct + cos_phi * ry * st + cy;
        pts.push(Pos2::new(x, y));
    }
    // Land exactly on the endpoint, so a closing `z` meets it.
    if let Some(last) = pts.last_mut() {
        *last = p1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: Pos2, b: Pos2) -> bool {
        (a - b).length() < 1e-3
    }

    #[test]
    fn every_vendored_icon_flattens_inside_the_view_box() {
        for &icon in Lucide::ALL {
            let polys = flatten_nodes(icon.nodes());
            assert!(!polys.is_empty(), "{} drew nothing", icon.name());
            for poly in &polys {
                assert!(poly.points.len() >= 2, "{} has a degenerate stroke", icon.name());
                for p in &poly.points {
                    assert!(p.x.is_finite() && p.y.is_finite(), "{} produced a non-finite point", icon.name());
                    assert!(
                        (-0.5..=24.5).contains(&p.x) && (-0.5..=24.5).contains(&p.y),
                        "{} strays outside 24×24: {p:?}",
                        icon.name()
                    );
                }
            }
        }
    }

    #[test]
    fn relative_and_implicit_commands() {
        // `m` then implicit relative lineto pairs, then `h`/`v`.
        let polys = flatten_path("m3 4 2 0 0 2h-2v-2");
        assert_eq!(polys.len(), 1);
        let p = &polys[0].points;
        assert!(near(p[0], Pos2::new(3.0, 4.0)));
        assert!(near(p[1], Pos2::new(5.0, 4.0)));
        assert!(near(p[2], Pos2::new(5.0, 6.0)));
        assert!(near(p[3], Pos2::new(3.0, 6.0)));
        assert!(near(p[4], Pos2::new(3.0, 4.0)));
    }

    #[test]
    fn numbers_run_together_and_compact_arc_flags() {
        // `4.039-9.69`, `.5.5` and the run-together flags `01` all occur in Lucide.
        let polys = flatten_path("m2 16 4.039-9.69a.5.5 0 01.923 0L11 16");
        assert_eq!(polys.len(), 1);
        let p = &polys[0].points;
        assert!(near(p[1], Pos2::new(6.039, 6.31)));
        assert!(near(*p.last().unwrap_or(&Pos2::ZERO), Pos2::new(11.0, 16.0)));
    }

    #[test]
    fn a_half_circle_arc_passes_through_its_far_point() {
        // From (2,12) to (22,12) with r = 10, sweeping clockwise on screen: through (12,2).
        let polys = flatten_path("M2 12a10 10 0 0 1 20 0");
        let p = &polys[0].points;
        assert!(near(*p.last().unwrap_or(&Pos2::ZERO), Pos2::new(22.0, 12.0)));
        let top = p.iter().fold(f32::MAX, |m, q| m.min(q.y));
        assert!((top - 2.0).abs() < 0.05, "arc peaked at y = {top}");
    }

    #[test]
    fn close_path_marks_the_stroke_closed() {
        let polys = flatten_path("M4 4h16v16H4z");
        assert_eq!(polys.len(), 1);
        assert!(polys[0].closed);
    }
}
