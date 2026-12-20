//! Crisp pure-vector macOS photography iconography painted directly with egui.
//!
//! Every glyph is drawn on a centred square canvas inside the target `Rect`
//! with proportional stroke weight (~1.35–1.5 px at 14–16 pt), matching Apple
//! SF Symbols proportions with zero ASCII or emoji placeholders.

use std::f32::consts::{FRAC_PI_2, PI, TAU};

use egui::epaint::{Mesh, PathShape, Vertex};
use egui::{Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2};

/// Every vector icon used across Mirume's chrome, sidebar, toolbar, viewer and inspector.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Icon {
    Sidebar,
    Inspector,
    Plus,
    Grid,
    Folder,
    FolderOpen,
    ChevronRight,
    ChevronDown,
    Album,
    SmartAlbum,
    Camera,
    StagingTray,
    Trash,
    StarFilled,
    StarOutline,
    Reject,
    Filter,
    Sort,
    Search,
    Sliders,
    Info,
    Layers,
    MaskLinear,
    MaskRadial,
    MaskLuma,
    Histogram,
    Compare,
    Filmstrip,
    Play,
    Pause,
    Volume,
    Mute,
    Undo,
    Redo,
    Reset,
    Export,
    TabPlus,
    Split,
    Close,
    Pin,
    Check,
    Eye,
    EyeOff,
    VirtualCopy,
    Copy,
    Paste,
    Sparkles,
    Sun,
    Palette,
    Wrench,
    Focus,
    Crop,
    Keystone,
    Brush,
    Heal,
    Eyedropper,
    Person,
    Link,
    Cloud,
    Eject,
    Warning,
    StepBack,
    StepForward,
    SplitVertical,
    Activity,
    Film,
    Grip,
}

impl Icon {
    /// Complete list of all icons (useful for gallery previews and unit tests).
    pub const ALL: &'static [Icon] = &[
        Icon::Sidebar,
        Icon::Inspector,
        Icon::Plus,
        Icon::Grid,
        Icon::Folder,
        Icon::FolderOpen,
        Icon::ChevronRight,
        Icon::ChevronDown,
        Icon::Album,
        Icon::SmartAlbum,
        Icon::Camera,
        Icon::StagingTray,
        Icon::Trash,
        Icon::StarFilled,
        Icon::StarOutline,
        Icon::Reject,
        Icon::Filter,
        Icon::Sort,
        Icon::Search,
        Icon::Sliders,
        Icon::Info,
        Icon::Layers,
        Icon::MaskLinear,
        Icon::MaskRadial,
        Icon::MaskLuma,
        Icon::Histogram,
        Icon::Compare,
        Icon::Filmstrip,
        Icon::Play,
        Icon::Pause,
        Icon::Volume,
        Icon::Mute,
        Icon::Undo,
        Icon::Redo,
        Icon::Reset,
        Icon::Export,
        Icon::TabPlus,
        Icon::Split,
        Icon::Close,
        Icon::Pin,
        Icon::Check,
        Icon::Eye,
        Icon::EyeOff,
        Icon::VirtualCopy,
        Icon::Copy,
        Icon::Paste,
        Icon::Sparkles,
        Icon::Sun,
        Icon::Palette,
        Icon::Wrench,
        Icon::Focus,
        Icon::Crop,
        Icon::Keystone,
        Icon::Brush,
        Icon::Heal,
        Icon::Eyedropper,
        Icon::Person,
        Icon::Link,
        Icon::Cloud,
        Icon::Eject,
        Icon::Warning,
        Icon::StepBack,
        Icon::StepForward,
        Icon::SplitVertical,
        Icon::Activity,
        Icon::Film,
        Icon::Grip,
    ];
}

/// Paints `icon` centred within `rect` using `color`.
pub fn paint(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let s = rect.width().min(rect.height());
    if s <= 0.5 {
        return;
    }
    let sq = Rect::from_center_size(rect.center(), Vec2::splat(s));
    let sw = (s * 0.095).clamp(1.25, 1.65);
    let c = Canvas { painter, origin: sq.min, s, sw, color };

    match icon {
        Icon::Sidebar => paint_sidebar(&c),
        Icon::Inspector => paint_inspector(&c),
        Icon::Plus => paint_plus(&c),
        Icon::Grid => paint_grid(&c),
        Icon::Folder => paint_folder(&c),
        Icon::FolderOpen => paint_folder_open(&c),
        Icon::ChevronRight => paint_chevron_right(&c),
        Icon::ChevronDown => paint_chevron_down(&c),
        Icon::Album => paint_album(&c),
        Icon::SmartAlbum => paint_smart_album(&c),
        Icon::Camera => paint_camera(&c),
        Icon::StagingTray => paint_staging_tray(&c),
        Icon::Trash => paint_trash(&c),
        Icon::StarFilled => paint_star_filled(&c),
        Icon::StarOutline => paint_star_outline(&c),
        Icon::Reject => paint_reject(&c),
        Icon::Filter => paint_filter(&c),
        Icon::Sort => paint_sort(&c),
        Icon::Search => paint_search(&c),
        Icon::Sliders => paint_sliders(&c),
        Icon::Info => paint_info(&c),
        Icon::Layers => paint_layers(&c),
        Icon::MaskLinear => paint_mask_linear(&c),
        Icon::MaskRadial => paint_mask_radial(&c),
        Icon::MaskLuma => paint_mask_luma(&c),
        Icon::Histogram => paint_histogram(&c),
        Icon::Compare => paint_compare(&c),
        Icon::Filmstrip => paint_filmstrip(&c),
        Icon::Play => paint_play(&c),
        Icon::Pause => paint_pause(&c),
        Icon::Volume => paint_volume(&c),
        Icon::Mute => paint_mute(&c),
        Icon::Undo => paint_undo(&c),
        Icon::Redo => paint_redo(&c),
        Icon::Reset => paint_reset(&c),
        Icon::Export => paint_export(&c),
        Icon::TabPlus => paint_tab_plus(&c),
        Icon::Split => paint_split(&c),
        Icon::Close => paint_close(&c),
        Icon::Pin => paint_pin(&c),
        Icon::Check => paint_check(&c),
        Icon::Eye => paint_eye(&c),
        Icon::EyeOff => paint_eye_off(&c),
        Icon::VirtualCopy => paint_virtual_copy(&c),
        Icon::Copy => paint_copy(&c),
        Icon::Paste => paint_paste(&c),
        Icon::Sparkles => paint_sparkles(&c),
        Icon::Sun => paint_sun(&c),
        Icon::Palette => paint_palette(&c),
        Icon::Wrench => paint_wrench(&c),
        Icon::Focus => paint_focus(&c),
        Icon::Crop => paint_crop(&c),
        Icon::Keystone => paint_keystone(&c),
        Icon::Brush => paint_brush(&c),
        Icon::Heal => paint_heal(&c),
        Icon::Eyedropper => paint_eyedropper(&c),
        Icon::Person => paint_person(&c),
        Icon::Link => paint_link(&c),
        Icon::Cloud => paint_cloud(&c),
        Icon::Eject => paint_eject(&c),
        Icon::Warning => paint_warning(&c),
        Icon::StepBack => paint_step_back(&c),
        Icon::StepForward => paint_step_forward(&c),
        Icon::SplitVertical => paint_split_vertical(&c),
        Icon::Activity => paint_activity(&c),
        Icon::Film => paint_film(&c),
        Icon::Grip => paint_grip(&c),
    }
}

struct Canvas<'a> {
    painter: &'a Painter,
    origin: Pos2,
    s: f32,
    sw: f32,
    color: Color32,
}

impl Canvas<'_> {
    #[inline]
    fn pt(&self, u: f32, v: f32) -> Pos2 {
        Pos2::new(self.origin.x + u * self.s, self.origin.y + v * self.s)
    }

    #[inline]
    fn rect(&self, u0: f32, v0: f32, u1: f32, v1: f32) -> Rect {
        Rect::from_min_max(self.pt(u0, v0), self.pt(u1, v1))
    }

    #[inline]
    fn stroke(&self) -> Stroke {
        Stroke::new(self.sw, self.color)
    }

    #[inline]
    fn thin_stroke(&self) -> Stroke {
        Stroke::new((self.sw * 0.82).max(1.0), self.color)
    }

    #[inline]
    fn radius(&self, frac: f32) -> CornerRadius {
        CornerRadius::same((frac * self.s).round().clamp(0.0, 255.0) as u8)
    }

    fn line(&self, u0: f32, v0: f32, u1: f32, v1: f32) {
        self.painter.line_segment([self.pt(u0, v0), self.pt(u1, v1)], self.stroke());
    }

    fn thin_line(&self, u0: f32, v0: f32, u1: f32, v1: f32) {
        self.painter.line_segment([self.pt(u0, v0), self.pt(u1, v1)], self.thin_stroke());
    }

    fn polyline(&self, pts: &[(f32, f32)]) {
        let points: Vec<Pos2> = pts.iter().map(|&(u, v)| self.pt(u, v)).collect();
        self.painter.add(Shape::Path(PathShape::line(points, self.stroke())));
    }

    fn closed_poly(&self, pts: &[(f32, f32)]) {
        let points: Vec<Pos2> = pts.iter().map(|&(u, v)| self.pt(u, v)).collect();
        self.painter.add(Shape::Path(PathShape::closed_line(points, self.stroke())));
    }

    fn rounded_rect_stroke(&self, u0: f32, v0: f32, u1: f32, v1: f32, r_frac: f32) {
        self.painter.rect_stroke(self.rect(u0, v0, u1, v1), self.radius(r_frac), self.stroke(), StrokeKind::Middle);
    }

    fn rounded_rect_fill(&self, u0: f32, v0: f32, u1: f32, v1: f32, r_frac: f32) {
        self.painter.rect_filled(self.rect(u0, v0, u1, v1), self.radius(r_frac), self.color);
    }

    fn circle_stroke(&self, cx: f32, cy: f32, r_frac: f32) {
        self.painter.circle_stroke(self.pt(cx, cy), r_frac * self.s, self.stroke());
    }

    fn circle_fill(&self, cx: f32, cy: f32, r_frac: f32) {
        self.painter.circle_filled(self.pt(cx, cy), r_frac * self.s, self.color);
    }

    fn arc(&self, cx: f32, cy: f32, r_frac: f32, start: f32, end: f32, steps: usize) {
        let steps = steps.max(4);
        let mut pts = Vec::with_capacity(steps + 1);
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            let a = start + (end - start) * t;
            pts.push(self.pt(cx + r_frac * a.cos(), cy + r_frac * a.sin()));
        }
        self.painter.add(Shape::Path(PathShape::line(pts, self.stroke())));
    }

    fn fill_fan(&self, center: Pos2, ring: &[Pos2], color: Color32) {
        if ring.len() < 3 {
            return;
        }
        let mut mesh = Mesh::default();
        mesh.vertices.push(Vertex { pos: center, uv: egui::epaint::WHITE_UV, color });
        for &p in ring {
            mesh.vertices.push(Vertex { pos: p, uv: egui::epaint::WHITE_UV, color });
        }
        let n = ring.len() as u32;
        for i in 0..n {
            let a = 1 + i;
            let b = 1 + (i + 1) % n;
            mesh.indices.extend_from_slice(&[0, a, b]);
        }
        self.painter.add(Shape::mesh(mesh));
    }
}

fn star_points(c: &Canvas<'_>, cx: f32, cy: f32, r_outer: f32, r_inner: f32) -> Vec<Pos2> {
    let mut pts = Vec::with_capacity(10);
    for i in 0..10 {
        let angle = -FRAC_PI_2 + (i as f32) * (TAU / 10.0);
        let r = if i % 2 == 0 { r_outer } else { r_inner };
        pts.push(c.pt(cx + r * angle.cos(), cy + r * angle.sin()));
    }
    pts
}

fn paint_sidebar(c: &Canvas<'_>) {
    c.rounded_rect_stroke(0.11, 0.17, 0.89, 0.83, 0.12);
    c.line(0.38, 0.17, 0.38, 0.83);
    c.thin_line(0.19, 0.34, 0.30, 0.34);
    c.thin_line(0.19, 0.50, 0.30, 0.50);
    c.thin_line(0.19, 0.66, 0.28, 0.66);
}

fn paint_inspector(c: &Canvas<'_>) {
    c.rounded_rect_stroke(0.11, 0.17, 0.89, 0.83, 0.12);
    c.line(0.62, 0.17, 0.62, 0.83);
    c.thin_line(0.70, 0.34, 0.81, 0.34);
    c.thin_line(0.70, 0.50, 0.81, 0.50);
    c.thin_line(0.70, 0.66, 0.79, 0.66);
}

fn paint_plus(c: &Canvas<'_>) {
    c.line(0.50, 0.18, 0.50, 0.82);
    c.line(0.18, 0.50, 0.82, 0.50);
}

fn paint_grid(c: &Canvas<'_>) {
    c.rounded_rect_stroke(0.14, 0.14, 0.44, 0.44, 0.07);
    c.rounded_rect_stroke(0.56, 0.14, 0.86, 0.44, 0.07);
    c.rounded_rect_stroke(0.14, 0.56, 0.44, 0.86, 0.07);
    c.rounded_rect_stroke(0.56, 0.56, 0.86, 0.86, 0.07);
}

fn paint_folder(c: &Canvas<'_>) {
    c.closed_poly(&[(0.12, 0.24), (0.42, 0.24), (0.50, 0.34), (0.88, 0.34), (0.88, 0.80), (0.12, 0.80)]);
}

fn paint_folder_open(c: &Canvas<'_>) {
    c.polyline(&[(0.12, 0.78), (0.12, 0.23), (0.41, 0.23), (0.49, 0.33), (0.82, 0.33), (0.82, 0.46)]);
    c.closed_poly(&[(0.12, 0.78), (0.23, 0.47), (0.90, 0.47), (0.79, 0.78)]);
}

fn paint_chevron_right(c: &Canvas<'_>) {
    c.polyline(&[(0.37, 0.22), (0.65, 0.50), (0.37, 0.78)]);
}

fn paint_chevron_down(c: &Canvas<'_>) {
    c.polyline(&[(0.22, 0.37), (0.50, 0.65), (0.78, 0.37)]);
}

fn paint_album(c: &Canvas<'_>) {
    c.thin_line(0.24, 0.15, 0.76, 0.15);
    c.rounded_rect_stroke(0.14, 0.25, 0.86, 0.85, 0.10);
    c.circle_fill(0.34, 0.43, 0.065);
    c.polyline(&[(0.20, 0.79), (0.43, 0.56), (0.57, 0.70), (0.68, 0.60), (0.81, 0.79)]);
}

fn paint_smart_album(c: &Canvas<'_>) {
    c.rounded_rect_stroke(0.14, 0.16, 0.86, 0.84, 0.11);
    c.circle_stroke(0.50, 0.50, 0.14);
    for i in 0..6 {
        let a = (i as f32) * (TAU / 6.0);
        let x0 = 0.50 + 0.15 * a.cos();
        let y0 = 0.50 + 0.15 * a.sin();
        let x1 = 0.50 + 0.23 * a.cos();
        let y1 = 0.50 + 0.23 * a.sin();
        c.thin_line(x0, y0, x1, y1);
    }
}

fn paint_camera(c: &Canvas<'_>) {
    c.polyline(&[(0.33, 0.29), (0.39, 0.19), (0.61, 0.19), (0.67, 0.29)]);
    c.rounded_rect_stroke(0.11, 0.29, 0.89, 0.81, 0.11);
    c.circle_stroke(0.50, 0.55, 0.16);
    c.circle_fill(0.75, 0.41, 0.04);
}

fn paint_staging_tray(c: &Canvas<'_>) {
    // Open-top darkroom staging tray in subtle perspective: wide horizontal
    // footprint (distinct from vertical Trash can) with centered finger scoop
    // and inner shelf/print line.
    c.closed_poly(&[
        (0.24, 0.22),
        (0.76, 0.22),
        (0.87, 0.56),
        (0.87, 0.78),
        (0.13, 0.78),
        (0.13, 0.56),
    ]);
    // Front rim with centered thumb notch.
    c.polyline(&[
        (0.13, 0.56),
        (0.36, 0.56),
        (0.41, 0.65),
        (0.59, 0.65),
        (0.64, 0.56),
        (0.87, 0.56),
    ]);
    // Subtle resting print edge inside the tray.
    c.thin_line(0.30, 0.40, 0.70, 0.40);
}

fn paint_trash(c: &Canvas<'_>) {
    c.line(0.18, 0.26, 0.82, 0.26);
    c.polyline(&[(0.37, 0.26), (0.39, 0.16), (0.61, 0.16), (0.63, 0.26)]);
    c.polyline(&[(0.24, 0.26), (0.29, 0.84), (0.71, 0.84), (0.76, 0.26)]);
    c.thin_line(0.42, 0.40, 0.44, 0.72);
    c.thin_line(0.58, 0.40, 0.56, 0.72);
}

fn paint_star_filled(c: &Canvas<'_>) {
    let pts = star_points(c, 0.50, 0.52, 0.40, 0.17);
    c.fill_fan(c.pt(0.50, 0.52), &pts, c.color);
    c.painter.add(Shape::Path(PathShape::closed_line(pts, Stroke::new(0.75, c.color))));
}

fn paint_star_outline(c: &Canvas<'_>) {
    let pts = star_points(c, 0.50, 0.52, 0.39, 0.17);
    c.painter.add(Shape::Path(PathShape::closed_line(pts, c.stroke())));
}

fn paint_reject(c: &Canvas<'_>) {
    c.circle_stroke(0.50, 0.50, 0.37);
    c.line(0.35, 0.35, 0.65, 0.65);
    c.line(0.65, 0.35, 0.35, 0.65);
}

fn paint_filter(c: &Canvas<'_>) {
    c.line(0.15, 0.27, 0.85, 0.27);
    c.line(0.27, 0.50, 0.73, 0.50);
    c.line(0.39, 0.73, 0.61, 0.73);
}

fn paint_sort(c: &Canvas<'_>) {
    // Up arrow left
    c.line(0.33, 0.80, 0.33, 0.22);
    c.polyline(&[(0.20, 0.35), (0.33, 0.21), (0.46, 0.35)]);
    // Down arrow right
    c.line(0.67, 0.20, 0.67, 0.78);
    c.polyline(&[(0.54, 0.65), (0.67, 0.79), (0.80, 0.65)]);
}

fn paint_search(c: &Canvas<'_>) {
    c.circle_stroke(0.43, 0.43, 0.26);
    c.line(0.62, 0.62, 0.85, 0.85);
}

fn paint_sliders(c: &Canvas<'_>) {
    for (y, knob) in [(0.25, 0.34), (0.50, 0.66), (0.75, 0.42)] {
        c.line(0.14, y, knob - 0.10, y);
        c.line(knob + 0.10, y, 0.86, y);
        c.circle_stroke(knob, y, 0.085);
    }
}

fn paint_info(c: &Canvas<'_>) {
    c.circle_stroke(0.50, 0.50, 0.38);
    c.circle_fill(0.50, 0.33, 0.055);
    c.line(0.50, 0.46, 0.50, 0.70);
}

fn paint_layers(c: &Canvas<'_>) {
    c.closed_poly(&[(0.50, 0.15), (0.86, 0.33), (0.50, 0.51), (0.14, 0.33)]);
    c.polyline(&[(0.14, 0.51), (0.50, 0.69), (0.86, 0.51)]);
    c.polyline(&[(0.14, 0.68), (0.50, 0.86), (0.86, 0.68)]);
}

fn paint_mask_linear(c: &Canvas<'_>) {
    c.rounded_rect_stroke(0.14, 0.14, 0.86, 0.86, 0.10);
    c.line(0.16, 0.46, 0.84, 0.46);
    c.thin_line(0.24, 0.60, 0.76, 0.60);
    c.thin_line(0.32, 0.73, 0.68, 0.73);
    c.circle_fill(0.50, 0.46, 0.055);
}

fn paint_mask_radial(c: &Canvas<'_>) {
    c.circle_stroke(0.50, 0.50, 0.38);
    c.painter.circle_stroke(c.pt(0.50, 0.50), 0.21 * c.s, c.thin_stroke());
    c.circle_fill(0.50, 0.50, 0.06);
}

fn paint_mask_luma(c: &Canvas<'_>) {
    c.circle_stroke(0.50, 0.50, 0.37);
    let steps = 16;
    let mut half = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let a = -FRAC_PI_2 + (i as f32 / steps as f32) * PI;
        half.push(c.pt(0.50 + 0.35 * a.cos(), 0.50 + 0.35 * a.sin()));
    }
    c.fill_fan(c.pt(0.50, 0.50), &half, c.color);
}

fn paint_histogram(c: &Canvas<'_>) {
    c.line(0.12, 0.82, 0.88, 0.82);
    let bars = [(0.20, 0.64), (0.32, 0.42), (0.44, 0.24), (0.56, 0.36), (0.68, 0.52), (0.80, 0.68)];
    for (x, top) in bars {
        c.rounded_rect_fill(x - 0.042, top, x + 0.042, 0.82, 0.02);
    }
}

fn paint_compare(c: &Canvas<'_>) {
    c.rounded_rect_stroke(0.12, 0.18, 0.88, 0.82, 0.10);
    c.line(0.50, 0.12, 0.50, 0.88);
    // Subtle shading on left half to indicate Before/After split
    c.painter.rect_filled(c.rect(0.15, 0.21, 0.48, 0.79), c.radius(0.06), c.color.gamma_multiply(0.32));
}

fn paint_filmstrip(c: &Canvas<'_>) {
    c.rounded_rect_stroke(0.10, 0.20, 0.90, 0.80, 0.09);
    c.line(0.36, 0.20, 0.36, 0.80);
    c.line(0.64, 0.20, 0.64, 0.80);
    for x in [0.23, 0.50, 0.77] {
        c.thin_line(x - 0.05, 0.30, x + 0.05, 0.30);
        c.thin_line(x - 0.05, 0.70, x + 0.05, 0.70);
    }
}

fn paint_play(c: &Canvas<'_>) {
    let pts = [c.pt(0.30, 0.18), c.pt(0.80, 0.50), c.pt(0.30, 0.82)];
    let center = c.pt(0.46, 0.50);
    c.fill_fan(center, &pts, c.color);
    c.painter.add(Shape::Path(PathShape::closed_line(pts.to_vec(), Stroke::new(0.75, c.color))));
}

fn paint_pause(c: &Canvas<'_>) {
    c.rounded_rect_fill(0.24, 0.19, 0.42, 0.81, 0.05);
    c.rounded_rect_fill(0.58, 0.19, 0.76, 0.81, 0.05);
}

fn paint_volume(c: &Canvas<'_>) {
    c.closed_poly(&[(0.14, 0.38), (0.31, 0.38), (0.50, 0.21), (0.50, 0.79), (0.31, 0.62), (0.14, 0.62)]);
    c.arc(0.52, 0.50, 0.18, -0.80, 0.80, 8);
    c.arc(0.52, 0.50, 0.32, -0.85, 0.85, 10);
}

fn paint_mute(c: &Canvas<'_>) {
    c.closed_poly(&[(0.12, 0.38), (0.29, 0.38), (0.48, 0.21), (0.48, 0.79), (0.29, 0.62), (0.12, 0.62)]);
    c.line(0.62, 0.37, 0.86, 0.63);
    c.line(0.86, 0.37, 0.62, 0.63);
}

fn paint_undo(c: &Canvas<'_>) {
    c.arc(0.52, 0.57, 0.26, -FRAC_PI_2, 0.78 * PI, 14);
    c.line(0.52, 0.31, 0.24, 0.31);
    c.polyline(&[(0.37, 0.18), (0.23, 0.31), (0.37, 0.44)]);
}

fn paint_redo(c: &Canvas<'_>) {
    c.arc(0.48, 0.57, 0.26, -FRAC_PI_2, -1.78 * PI, 14);
    c.line(0.48, 0.31, 0.76, 0.31);
    c.polyline(&[(0.63, 0.18), (0.77, 0.31), (0.63, 0.44)]);
}

fn paint_reset(c: &Canvas<'_>) {
    c.arc(0.50, 0.52, 0.32, -0.78 * PI, 0.88 * PI, 20);
    c.polyline(&[(0.23, 0.16), (0.24, 0.36), (0.44, 0.35)]);
}

fn paint_export(c: &Canvas<'_>) {
    c.line(0.50, 0.60, 0.50, 0.15);
    c.polyline(&[(0.33, 0.31), (0.50, 0.14), (0.67, 0.31)]);
    c.polyline(&[(0.32, 0.40), (0.18, 0.40), (0.18, 0.84), (0.82, 0.84), (0.82, 0.40), (0.68, 0.40)]);
}

fn paint_tab_plus(c: &Canvas<'_>) {
    c.rounded_rect_stroke(0.12, 0.18, 0.88, 0.82, 0.12);
    c.line(0.50, 0.34, 0.50, 0.66);
    c.line(0.34, 0.50, 0.66, 0.50);
}

fn paint_split(c: &Canvas<'_>) {
    c.rounded_rect_stroke(0.11, 0.18, 0.89, 0.82, 0.11);
    c.line(0.50, 0.18, 0.50, 0.82);
}

fn paint_close(c: &Canvas<'_>) {
    c.line(0.24, 0.24, 0.76, 0.76);
    c.line(0.76, 0.24, 0.24, 0.76);
}

fn paint_pin(c: &Canvas<'_>) {
    c.closed_poly(&[(0.44, 0.16), (0.84, 0.56), (0.72, 0.68), (0.58, 0.54), (0.46, 0.42), (0.32, 0.28)]);
    c.line(0.52, 0.48, 0.18, 0.82);
}

fn paint_check(c: &Canvas<'_>) {
    c.polyline(&[(0.18, 0.52), (0.40, 0.75), (0.83, 0.26)]);
}

fn paint_eye(c: &Canvas<'_>) {
    let steps = 12;
    let mut upper = Vec::with_capacity(steps + 1);
    let mut lower = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let x = 0.10 + 0.80 * t;
        let arch = (t * PI).sin() * 0.26;
        upper.push(c.pt(x, 0.50 - arch));
        lower.push(c.pt(x, 0.50 + arch));
    }
    c.painter.add(Shape::Path(PathShape::line(upper, c.stroke())));
    c.painter.add(Shape::Path(PathShape::line(lower, c.stroke())));
    c.circle_fill(0.50, 0.50, 0.11);
}

fn paint_eye_off(c: &Canvas<'_>) {
    paint_eye(c);
    c.line(0.18, 0.82, 0.82, 0.18);
}

fn paint_virtual_copy(c: &Canvas<'_>) {
    // Back offset frame
    c.polyline(&[(0.28, 0.14), (0.84, 0.14), (0.84, 0.70)]);
    // Front card with folded bottom-right corner
    c.closed_poly(&[(0.16, 0.26), (0.72, 0.26), (0.72, 0.68), (0.56, 0.84), (0.16, 0.84)]);
    c.polyline(&[(0.56, 0.84), (0.56, 0.68), (0.72, 0.68)]);
}

fn paint_copy(c: &Canvas<'_>) {
    c.rounded_rect_stroke(0.30, 0.14, 0.84, 0.68, 0.09);
    c.polyline(&[(0.70, 0.68), (0.70, 0.86), (0.16, 0.86), (0.16, 0.32), (0.30, 0.32)]);
}

fn paint_paste(c: &Canvas<'_>) {
    c.rounded_rect_stroke(0.34, 0.12, 0.66, 0.27, 0.05);
    c.polyline(&[(0.34, 0.20), (0.20, 0.20), (0.20, 0.86), (0.80, 0.86), (0.80, 0.20), (0.66, 0.20)]);
    c.thin_line(0.34, 0.46, 0.66, 0.46);
    c.thin_line(0.34, 0.63, 0.58, 0.63);
}

fn paint_sparkles(c: &Canvas<'_>) {
    // Primary 4-point star
    let big = [
        c.pt(0.42, 0.14),
        c.pt(0.50, 0.42),
        c.pt(0.76, 0.50),
        c.pt(0.50, 0.58),
        c.pt(0.42, 0.86),
        c.pt(0.34, 0.58),
        c.pt(0.08, 0.50),
        c.pt(0.34, 0.42),
    ];
    c.fill_fan(c.pt(0.42, 0.50), &big, c.color);
    // Companion small sparkle top-right
    let small = [
        c.pt(0.78, 0.14),
        c.pt(0.81, 0.23),
        c.pt(0.90, 0.26),
        c.pt(0.81, 0.29),
        c.pt(0.78, 0.38),
        c.pt(0.75, 0.29),
        c.pt(0.66, 0.26),
        c.pt(0.75, 0.23),
    ];
    c.fill_fan(c.pt(0.78, 0.26), &small, c.color);
}

fn paint_sun(c: &Canvas<'_>) {
    c.circle_stroke(0.50, 0.50, 0.19);
    for i in 0..8 {
        let a = (i as f32) * (TAU / 8.0);
        c.line(0.50 + 0.29 * a.cos(), 0.50 + 0.29 * a.sin(), 0.50 + 0.40 * a.cos(), 0.50 + 0.40 * a.sin());
    }
}

fn paint_palette(c: &Canvas<'_>) {
    c.arc(0.50, 0.50, 0.37, 0.18 * PI, 1.82 * PI, 24);
    // Thumb notch curve at bottom-right
    c.polyline(&[(0.81, 0.69), (0.64, 0.66), (0.65, 0.82)]);
    c.circle_fill(0.33, 0.42, 0.055);
    c.circle_fill(0.50, 0.30, 0.055);
    c.circle_fill(0.66, 0.42, 0.055);
}

fn paint_wrench(c: &Canvas<'_>) {
    // Handle diagonal bottom-left to top-right
    c.line(0.20, 0.80, 0.55, 0.45);
    // Open wrench jaw at top-right
    c.arc(0.68, 0.32, 0.18, 0.15 * PI, 1.35 * PI, 12);
    c.line(0.75, 0.25, 0.63, 0.37);
}

fn paint_focus(c: &Canvas<'_>) {
    // 4 viewfinder corner brackets
    c.polyline(&[(0.16, 0.34), (0.16, 0.16), (0.34, 0.16)]);
    c.polyline(&[(0.66, 0.16), (0.84, 0.16), (0.84, 0.34)]);
    c.polyline(&[(0.16, 0.66), (0.16, 0.84), (0.34, 0.84)]);
    c.polyline(&[(0.66, 0.84), (0.84, 0.84), (0.84, 0.66)]);
    c.circle_fill(0.50, 0.50, 0.06);
}

fn paint_crop(c: &Canvas<'_>) {
    c.polyline(&[(0.28, 0.12), (0.28, 0.72), (0.88, 0.72)]);
    c.polyline(&[(0.12, 0.28), (0.72, 0.28), (0.72, 0.88)]);
}

fn paint_keystone(c: &Canvas<'_>) {
    c.closed_poly(&[(0.26, 0.18), (0.74, 0.18), (0.86, 0.82), (0.14, 0.82)]);
    c.thin_line(0.50, 0.18, 0.50, 0.82);
}

fn paint_brush(c: &Canvas<'_>) {
    c.line(0.78, 0.16, 0.44, 0.50);
    c.closed_poly(&[(0.40, 0.48), (0.52, 0.60), (0.34, 0.82), (0.16, 0.84), (0.22, 0.66)]);
}

fn paint_heal(c: &Canvas<'_>) {
    c.closed_poly(&[(0.34, 0.16), (0.84, 0.66), (0.66, 0.84), (0.16, 0.34)]);
    c.circle_fill(0.45, 0.45, 0.04);
    c.circle_fill(0.55, 0.55, 0.04);
}

fn paint_eyedropper(c: &Canvas<'_>) {
    c.line(0.62, 0.22, 0.78, 0.38);
    c.polyline(&[(0.72, 0.32), (0.32, 0.72), (0.18, 0.82), (0.28, 0.68), (0.68, 0.28)]);
    c.line(0.54, 0.30, 0.70, 0.46);
}

fn paint_person(c: &Canvas<'_>) {
    c.circle_stroke(0.50, 0.31, 0.14);
    c.arc(0.50, 0.86, 0.30, 1.08 * PI, 1.92 * PI, 14);
}

fn paint_link(c: &Canvas<'_>) {
    c.arc(0.36, 0.50, 0.16, 0.5 * PI, 1.5 * PI, 12);
    c.line(0.36, 0.34, 0.46, 0.34);
    c.line(0.36, 0.66, 0.46, 0.66);
    c.arc(0.64, 0.50, 0.16, -0.5 * PI, 0.5 * PI, 12);
    c.line(0.54, 0.34, 0.64, 0.34);
    c.line(0.54, 0.66, 0.64, 0.66);
    c.line(0.38, 0.50, 0.62, 0.50);
}

fn paint_cloud(c: &Canvas<'_>) {
    c.arc(0.34, 0.58, 0.15, 0.5 * PI, 1.65 * PI, 12);
    c.arc(0.52, 0.44, 0.19, 1.05 * PI, 1.95 * PI, 12);
    c.arc(0.70, 0.58, 0.14, 1.45 * PI, 2.5 * PI, 12);
    c.line(0.34, 0.72, 0.70, 0.72);
}

fn paint_eject(c: &Canvas<'_>) {
    c.closed_poly(&[(0.50, 0.20), (0.80, 0.56), (0.20, 0.56)]);
    c.line(0.20, 0.74, 0.80, 0.74);
}

fn paint_warning(c: &Canvas<'_>) {
    c.closed_poly(&[(0.50, 0.16), (0.86, 0.80), (0.14, 0.80)]);
    c.line(0.50, 0.40, 0.50, 0.60);
    c.circle_fill(0.50, 0.71, 0.04);
}

fn paint_step_back(c: &Canvas<'_>) {
    c.line(0.24, 0.24, 0.24, 0.76);
    c.closed_poly(&[(0.76, 0.24), (0.36, 0.50), (0.76, 0.76)]);
}

fn paint_step_forward(c: &Canvas<'_>) {
    c.line(0.76, 0.24, 0.76, 0.76);
    c.closed_poly(&[(0.24, 0.24), (0.64, 0.50), (0.24, 0.76)]);
}

fn paint_split_vertical(c: &Canvas<'_>) {
    c.rounded_rect_stroke(0.14, 0.18, 0.86, 0.82, 0.10);
    c.line(0.14, 0.50, 0.86, 0.50);
}

fn paint_activity(c: &Canvas<'_>) {
    c.polyline(&[(0.12, 0.52), (0.30, 0.52), (0.42, 0.22), (0.58, 0.78), (0.70, 0.52), (0.88, 0.52)]);
}

fn paint_film(c: &Canvas<'_>) {
    c.rounded_rect_stroke(0.16, 0.18, 0.84, 0.82, 0.08);
    c.thin_line(0.32, 0.18, 0.32, 0.82);
    c.thin_line(0.68, 0.18, 0.68, 0.82);
    c.thin_line(0.16, 0.50, 0.84, 0.50);
}

fn paint_grip(c: &Canvas<'_>) {
    let r = 0.075;
    for &u in &[0.36, 0.64] {
        for &v in &[0.24, 0.50, 0.76] {
            c.circle_fill(u, v, r);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_icons_paint_cleanly_at_standard_and_tiny_sizes() {
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let painter = ui.painter();
            for &icon in Icon::ALL {
                paint(painter, Rect::from_min_size(Pos2::ZERO, Vec2::splat(16.0)), icon, Color32::WHITE);
                paint(painter, Rect::from_min_size(Pos2::ZERO, Vec2::splat(12.0)), icon, Color32::BLACK);
                paint(painter, Rect::from_min_size(Pos2::ZERO, Vec2::ZERO), icon, Color32::WHITE);
            }
        });
        out.textures_delta.clear();
        assert_eq!(Icon::ALL.len(), 67);
    }
}
