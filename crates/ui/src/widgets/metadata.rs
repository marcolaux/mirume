use egui::epaint::{Mesh, PathShape, Vertex};
use egui::{Align2, Color32, CornerRadius, FontFamily, FontId, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, Vec2};
use mirume_develop::Histogram;

use crate::icons::{self, Icon};
use crate::theme::{Palette, color_label_rgb, semibold};

fn smooth_bins(raw: &[u32; 256]) -> [f32; 256] {
    let mut out = [0.0f32; 256];
    out[0] = raw[0] as f32 * 0.75 + raw[1] as f32 * 0.25;
    for i in 1..255 {
        out[i] = raw[i - 1] as f32 * 0.25 + raw[i] as f32 * 0.50 + raw[i + 1] as f32 * 0.25;
    }
    out[255] = raw[254] as f32 * 0.25 + raw[255] as f32 * 0.75;
    out
}

fn paint_histogram_channel(
    painter: &egui::Painter,
    plot: Rect,
    bins: &[f32; 256],
    peak: f32,
    fill: Color32,
    stroke: Color32,
) {
    let mut mesh = Mesh::default();
    let mut crest = Vec::with_capacity(256);
    let w = plot.width().max(1.0);
    let h = plot.height().max(1.0);
    let base_y = plot.bottom();

    for (i, &v) in bins.iter().enumerate() {
        let t = i as f32 / 255.0;
        let x = plot.left() + t * w;
        let norm = (v / peak).clamp(0.0, 1.0);
        let y = base_y - norm * h;
        crest.push(Pos2::new(x, y));
        mesh.vertices.push(Vertex { pos: Pos2::new(x, y), uv: egui::epaint::WHITE_UV, color: fill });
        mesh.vertices.push(Vertex { pos: Pos2::new(x, base_y), uv: egui::epaint::WHITE_UV, color: fill });
    }
    for i in 0..255u32 {
        let a = i * 2;
        let b = a + 1;
        let c = a + 2;
        let d = a + 3;
        mesh.indices.extend_from_slice(&[a, b, c, b, d, c]);
    }
    painter.add(Shape::mesh(mesh));
    painter.add(Shape::Path(PathShape::line(crest, Stroke::new(1.1, stroke))));
}

/// Dark-backed overlapping filled-area RGB + Luma histogram widget.
///
/// Renders 256 lightly smoothed bins with translucent additive-feel R/G/B/Luma
/// curves, subtle 25% / 50% / 75% vertical quartile guides, and shadow/highlight
/// clipping indicator dots when bin 0 or bin 255 exceeds 1% of pixels.
pub fn histogram_widget(ui: &mut Ui, p: &Palette, hist: Option<&Histogram>, height: f32) {
    let h = height.max(48.0);
    let w = ui.available_width().max(80.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());

    if !ui.is_rect_visible(rect) {
        return;
    }

    let painter = ui.painter();
    let radius = CornerRadius::same(6);
    let bg = if p.dark { Color32::from_rgb(0x13, 0x13, 0x15) } else { Color32::from_rgb(0x1c, 0x1c, 0x1f) };
    painter.rect_filled(rect, radius, bg);

    let plot = rect.shrink2(Vec2::new(4.0, 5.0));

    // Vertical quartile guide lines at 25%, 50%, 75%
    let guide_stroke = Stroke::new(1.0, Color32::from_white_alpha(18));
    for frac in [0.25f32, 0.50, 0.75] {
        let gx = plot.left() + plot.width() * frac;
        painter.line_segment([Pos2::new(gx, rect.top() + 2.0), Pos2::new(gx, rect.bottom() - 2.0)], guide_stroke);
    }

    if let Some(hist) = hist {
        let r = smooth_bins(&hist.r);
        let g = smooth_bins(&hist.g);
        let b = smooth_bins(&hist.b);
        let luma = smooth_bins(&hist.luma);

        let interior_peak = (2..254)
            .map(|i| r[i].max(g[i]).max(b[i]).max(luma[i]))
            .fold(0.0f32, f32::max);
        let full_peak = (0..256)
            .map(|i| r[i].max(g[i]).max(b[i]).max(luma[i]))
            .fold(0.0f32, f32::max);
        let peak = if interior_peak > 0.0 { interior_peak } else { full_peak };

        if peak > 0.0 {
            paint_histogram_channel(
                painter,
                plot,
                &r,
                peak,
                Color32::from_rgba_unmultiplied(235, 66, 61, 108),
                Color32::from_rgba_unmultiplied(245, 96, 90, 210),
            );
            paint_histogram_channel(
                painter,
                plot,
                &g,
                peak,
                Color32::from_rgba_unmultiplied(61, 198, 98, 108),
                Color32::from_rgba_unmultiplied(96, 224, 130, 210),
            );
            paint_histogram_channel(
                painter,
                plot,
                &b,
                peak,
                Color32::from_rgba_unmultiplied(64, 146, 248, 114),
                Color32::from_rgba_unmultiplied(104, 174, 255, 215),
            );
            paint_histogram_channel(
                painter,
                plot,
                &luma,
                peak,
                Color32::from_rgba_unmultiplied(235, 235, 242, 58),
                Color32::from_rgba_unmultiplied(245, 245, 250, 185),
            );

            // Clipping indicators when bin 0 or bin 255 exceeds 1% of total pixels
            let total: u64 = hist.luma.iter().map(|&v| v as u64).sum();
            if total > 0 {
                let threshold = (total as f64) * 0.01;
                let shadow_clip = (hist.r[0].max(hist.g[0]).max(hist.b[0]).max(hist.luma[0]) as f64) > threshold;
                let highlight_clip =
                    (hist.r[255].max(hist.g[255]).max(hist.b[255]).max(hist.luma[255]) as f64) > threshold;

                if shadow_clip {
                    painter.circle_filled(
                        Pos2::new(rect.left() + 7.5, rect.top() + 7.5),
                        2.6,
                        Color32::from_rgb(0x5a, 0xa8, 0xff),
                    );
                }
                if highlight_clip {
                    painter.circle_filled(
                        Pos2::new(rect.right() - 7.5, rect.top() + 7.5),
                        2.6,
                        Color32::from_rgb(0xff, 0x5c, 0x52),
                    );
                }
            }
        }
    } else {
        // Calm subtle empty baseline when no histogram is loaded yet
        painter.line_segment(
            [Pos2::new(plot.left(), plot.bottom() - 1.0), Pos2::new(plot.right(), plot.bottom() - 1.0)],
            Stroke::new(1.0, Color32::from_white_alpha(26)),
        );
    }

    painter.rect_stroke(rect, radius, Stroke::new(1.0, p.pill_stroke), StrokeKind::Inside);
}

/// 11-segment Ansel Adams Zone System tonal reference strip (`Zone 0` black
/// through `Zone X` pure white) drawn directly beneath the histogram.
pub fn zone_strip(ui: &mut Ui, p: &Palette, height: f32) {
    let _ = interactive_zone_strip_with_height(ui, p, height.max(6.0), None, None);
}

/// Clickable 11-Zone Ansel Adams strip (`0, I..X`, `14 pt` height, `3 pt` gap,
/// chip grey `(z + 0.5) / 11.0`). Clicking zone `z` returns `Some(next_active_zone)`
/// toggling `active_zone`, and highlights `hovered_zone` with a crisp indicator border.
pub fn interactive_zone_strip(
    ui: &mut Ui,
    p: &Palette,
    active_zone: Option<u8>,
    hovered_zone: Option<u8>,
) -> Option<Option<u8>> {
    interactive_zone_strip_with_height(ui, p, 14.0, active_zone, hovered_zone)
}

fn interactive_zone_strip_with_height(
    ui: &mut Ui,
    p: &Palette,
    height: f32,
    active_zone: Option<u8>,
    hovered_zone: Option<u8>,
) -> Option<Option<u8>> {
    const ZONES: [&str; 11] = ["0", "I", "II", "III", "IV", "V", "VI", "VII", "VIII", "IX", "X"];
    const ZONE_NAMES: [&str; 11] = [
        "Zone 0", "Zone I", "Zone II", "Zone III", "Zone IV", "Zone V", "Zone VI", "Zone VII", "Zone VIII",
        "Zone IX", "Zone X",
    ];
    let h = height.max(8.0);
    let w = ui.available_width().max(80.0);
    let gap = 3.0f32;
    let (rect, outer_resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());

    let chip_w = ((rect.width() - gap * 10.0) / 11.0).max(4.0);
    let mut toggled = None;

    for (i, (&short, &tip)) in ZONES.iter().zip(ZONE_NAMES.iter()).enumerate() {
        let z = i as u8;
        let x0 = rect.left() + (i as f32) * (chip_w + gap);
        let x1 = if i == 10 { rect.right() } else { (x0 + chip_w).min(rect.right()) };
        let chip = Rect::from_min_max(Pos2::new(x0, rect.top()), Pos2::new(x1, rect.bottom()));
        let resp = ui
            .interact(chip, outer_resp.id.with(("zone-chip", i)), Sense::click())
            .on_hover_text(tip);
        if resp.clicked() {
            toggled = Some(if active_zone == Some(z) { None } else { Some(z) });
        }

        if ui.is_rect_visible(chip) {
            let painter = ui.painter();
            let luma = (((z as f32 + 0.5) / 11.0) * 255.0).round().clamp(0.0, 255.0) as u8;
            let fill = Color32::from_gray(luma);
            let cr = CornerRadius::same(2);
            painter.rect_filled(chip, cr, fill);

            let is_active = active_zone == Some(z);
            let is_hovered = hovered_zone == Some(z) || resp.hovered();
            if is_active {
                painter.rect_stroke(chip, cr, Stroke::new(1.8, p.accent), StrokeKind::Inside);
            } else if is_hovered {
                let border = if z <= 5 { Color32::WHITE } else { p.accent };
                painter.rect_stroke(chip, cr, Stroke::new(1.3, border), StrokeKind::Inside);
            } else {
                let subtle = if z <= 5 { Color32::from_white_alpha(28) } else { Color32::from_black_alpha(48) };
                painter.rect_stroke(chip, cr, Stroke::new(0.75, subtle), StrokeKind::Inside);
            }

            if h >= 12.0 && chip.width() >= 11.0 {
                let label_color = if z <= 5 {
                    Color32::from_rgba_unmultiplied(0xf0, 0xf0, 0xf5, if is_active { 245 } else { 175 })
                } else {
                    Color32::from_rgba_unmultiplied(0x18, 0x18, 0x1c, if is_active { 245 } else { 185 })
                };
                painter.text(
                    chip.center(),
                    Align2::CENTER_CENTER,
                    short,
                    FontId::new(8.0, if is_active { semibold() } else { FontFamily::Proportional }),
                    label_color,
                );
            }
        }
    }

    toggled
}


/// Interactive 5-star rating bar with gold filled stars and subtle outline stars.
///
/// Clicking the currently active star clears the rating to `0`.
pub fn star_rating_bar(ui: &mut Ui, p: &Palette, rating: u8, size: f32) -> Option<u8> {
    let star_size = size.max(10.0);
    let gap = (star_size * 0.22).max(2.0);
    let hit_pad = 2.0;
    let total_w = star_size * 5.0 + gap * 4.0 + hit_pad * 2.0;
    let total_h = star_size + hit_pad * 2.0;

    let (outer_rect, outer_resp) = ui.allocate_exact_size(Vec2::new(total_w, total_h), Sense::hover());

    let mut hovered_star: Option<u8> = None;
    let mut clicked_star: Option<u8> = None;
    let mut rects = [Rect::NOTHING; 5];

    for (i, slot) in rects.iter_mut().enumerate() {
        let star_num = (i + 1) as u8;
        let x = outer_rect.left() + hit_pad + (i as f32) * (star_size + gap);
        let r = Rect::from_min_size(Pos2::new(x, outer_rect.top() + hit_pad), Vec2::splat(star_size));
        *slot = r;
        let resp = ui.interact(r.expand(gap * 0.45), outer_resp.id.with(("star", i)), Sense::click());
        if resp.hovered() {
            hovered_star = Some(star_num);
        }
        if resp.clicked() {
            clicked_star = Some(star_num);
        }
    }

    if ui.is_rect_visible(outer_rect) {
        let preview = hovered_star.unwrap_or(rating);
        for (i, &r) in rects.iter().enumerate() {
            let star_num = (i + 1) as u8;
            let filled = star_num <= preview;
            let icon = if filled { Icon::StarFilled } else { Icon::StarOutline };
            let color = if filled {
                if hovered_star.is_some() && star_num > rating {
                    p.star_gold.gamma_multiply(0.72)
                } else {
                    p.star_gold
                }
            } else {
                p.tertiary
            };
            icons::paint(ui.painter(), r, icon, color);
        }
    }

    clicked_star.map(|k| if k == rating { 0 } else { k })
}

pub const COLOR_LABELS: [&str; 7] = ["red", "orange", "yellow", "green", "blue", "purple", "pink"];

/// Seven macOS Finder / Mirume colour-label dots (Red, Orange, Yellow, Green,
/// Blue, Purple, Pink). Clicking the active dot clears the label (`Some(None)`).
pub fn color_label_picker(ui: &mut Ui, p: &Palette, current: Option<&str>) -> Option<Option<&'static str>> {
    let dot_d = 12.5;
    let cell = 19.0;
    let gap = 2.5;
    let total_w = cell * (COLOR_LABELS.len() as f32) + gap * ((COLOR_LABELS.len() - 1) as f32);
    let (outer_rect, outer_resp) = ui.allocate_exact_size(Vec2::new(total_w, cell), Sense::hover());

    let mut result = None;

    for (i, &name) in COLOR_LABELS.iter().enumerate() {
        let x = outer_rect.left() + (i as f32) * (cell + gap);
        let cell_rect = Rect::from_min_size(Pos2::new(x, outer_rect.top()), Vec2::splat(cell));
        let resp = ui.interact(cell_rect, outer_resp.id.with(("color_label", i)), Sense::click());
        let is_active = current.is_some_and(|c| c.eq_ignore_ascii_case(name));

        if resp.clicked() {
            result = Some(if is_active { None } else { Some(name) });
        }

        if ui.is_rect_visible(cell_rect) {
            let fill = color_label_rgb(name).unwrap_or(p.accent);
            let hovered = resp.hovered();
            let radius = if hovered { dot_d * 0.5 + 0.7 } else { dot_d * 0.5 };
            let center = cell_rect.center();

            if is_active {
                ui.painter().circle_stroke(center, radius + 2.3, Stroke::new(1.5, fill));
            } else if hovered {
                ui.painter().circle_stroke(center, radius + 2.0, Stroke::new(1.0, p.pill_stroke));
            }
            ui.painter().circle_filled(center, radius, fill);
            ui.painter().circle_stroke(
                center,
                radius,
                Stroke::new(0.8, Color32::from_black_alpha(if p.dark { 75 } else { 45 })),
            );
            if is_active {
                let ck_rect = Rect::from_center_size(center, Vec2::splat(8.0));
                icons::paint(ui.painter(), ck_rect, Icon::Check, Color32::WHITE);
            }
        }
    }

    result
}
