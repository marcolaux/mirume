//! Context menus and their submenus: one look everywhere.
//!
//! Every right-click menu goes through [`context_menu`], which gives the
//! popup (and, through egui's `MenuConfig`, every submenu it opens) the same
//! metrics: 24 pt rows, a 6 pt panel inset, 10 pt row padding and an accent
//! selection pill. Rows carry a leading Lucide icon in a fixed column
//! ([`item`]); rows without one ([`plain`], [`check`], [`swatch`]) keep the
//! column empty, so every label in a menu starts at the same x.
//!
//! ```ignore
//! ctx_menu::context_menu(&resp, p, |ui| {
//!     if ctx_menu::item(ui, Lucide::Maximize2, "Open").clicked() { … }
//!     ctx_menu::separator(ui);
//!     ctx_menu::submenu(ui, Lucide::Star, "Rate", |ui| { … });
//! });
//! ```

use egui::containers::menu::SubMenuButton;
use egui::{
    Atom, AtomKind, Button, Color32, CornerRadius, InnerResponse, Margin, Popup, Pos2, Rect, Response, Sense, Stroke,
    Ui, Vec2, WidgetText,
};

use crate::lucide::{self, Lucide};
use crate::theme::Palette;

/// Edge of the icon column.
pub const ICON_SIZE: f32 = 15.0;
/// Row height.
pub const ROW_HEIGHT: f32 = 24.0;
/// Narrowest a context menu draws.
pub const MIN_WIDTH: f32 = 216.0;
/// Gap between the icon column and the label.
const ICON_GAP: f32 = 8.0;

/// The style every context menu and submenu shares.
pub fn style(p: &Palette) -> egui::style::StyleModifier {
    let accent = p.accent;
    let on_accent = p.on_accent;
    egui::style::StyleModifier::from(move |style: &mut egui::Style| {
        style.spacing.menu_margin = Margin::same(6);
        style.spacing.button_padding = Vec2::new(10.0, 3.0);
        style.spacing.interact_size.y = ROW_HEIGHT;
        style.spacing.item_spacing = Vec2::new(ICON_GAP, 1.0);
        style.spacing.icon_spacing = ICON_GAP;
        let v = &mut style.visuals;
        v.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
        v.widgets.inactive.bg_stroke = Stroke::NONE;
        for w in [&mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
            w.weak_bg_fill = accent;
            w.bg_fill = accent;
            w.bg_stroke = Stroke::NONE;
            w.fg_stroke = Stroke::new(1.0, on_accent);
            w.corner_radius = CornerRadius::same(5);
            w.expansion = 0.0;
        }
        v.selection.bg_fill = accent;
        v.selection.stroke = Stroke::new(1.0, on_accent);
    })
}

/// Shows `add` as a context menu on a secondary click of `resp`.
///
/// The replacement for `Response::context_menu`: same opening rules, our
/// style, inherited by every submenu.
pub fn context_menu(resp: &Response, p: &Palette, add: impl FnOnce(&mut Ui)) -> Option<InnerResponse<()>> {
    Popup::context_menu(resp).style(style(p)).show(|ui| {
        ui.set_min_width(MIN_WIDTH);
        add(ui);
    })
}

/// [`context_menu`] for a container's response (`Ui::scope`, `Ui::response`):
/// opens on a secondary click anywhere inside, even on a child that senses clicks.
pub fn container_context_menu(resp: &Response, p: &Palette, add: impl FnOnce(&mut Ui)) -> Option<InnerResponse<()>> {
    let open = resp.container_secondary_clicked();
    let popup = Popup::context_menu(resp).style(style(p));
    let popup = if open { popup.open_memory(Some(egui::SetOpenCommand::Bool(true))) } else { popup };
    popup.show(|ui| {
        ui.set_min_width(MIN_WIDTH);
        add(ui);
    })
}

/// An atom painting `icon` in the widget's current text colour (white on the
/// hover pill, dimmed when disabled).
pub fn icon_atom(icon: Lucide) -> Atom<'static> {
    paint_atom(move |ui, rect, color| lucide::paint(ui.painter(), rect, icon, color))
}

/// An empty icon-column atom, so a row without an icon still lines up.
pub fn blank_atom() -> Atom<'static> {
    paint_atom(|_, _, _| {})
}

/// An icon-column atom painted by `paint(ui, rect, text_color)`.
pub fn paint_atom(paint: impl Fn(&Ui, Rect, Color32) + 'static) -> Atom<'static> {
    let mut atom = Atom::from(AtomKind::paint(move |ui, args| paint(ui, args.rect, args.fallback_text_color)));
    atom.size = Some(Vec2::splat(ICON_SIZE));
    atom
}

/// A menu row button: icon column, then label.
pub fn button<'a>(icon: Option<Lucide>, label: impl Into<WidgetText>) -> Button<'a> {
    let lead = icon.map_or_else(blank_atom, icon_atom);
    Button::new((lead, label.into())).gap(ICON_GAP).min_size(Vec2::new(0.0, ROW_HEIGHT))
}

/// A row with an icon.
pub fn item(ui: &mut Ui, icon: Lucide, label: impl Into<WidgetText>) -> Response {
    ui.add(button(Some(icon), label))
}

/// A row with an icon that can be disabled.
pub fn item_enabled(ui: &mut Ui, enabled: bool, icon: Lucide, label: impl Into<WidgetText>) -> Response {
    ui.add_enabled(enabled, button(Some(icon), label))
}

/// A row with an icon and a right-aligned shortcut hint (`⌘C`).
pub fn item_shortcut(ui: &mut Ui, icon: Lucide, label: impl Into<WidgetText>, shortcut: &str) -> Response {
    ui.add(button(Some(icon), label).shortcut_text(shortcut.to_owned()))
}

/// A row without an icon (a named target: an album, a tab, a preset).
pub fn plain(ui: &mut Ui, label: impl Into<WidgetText>) -> Response {
    ui.add(button(None, label))
}

/// A row without an icon that can be disabled.
pub fn plain_enabled(ui: &mut Ui, enabled: bool, label: impl Into<WidgetText>) -> Response {
    ui.add_enabled(enabled, button(None, label))
}

/// A choice row: a check mark in the icon column when `selected`.
pub fn check(ui: &mut Ui, label: impl Into<WidgetText>, selected: bool) -> Response {
    let lead = if selected { icon_atom(Lucide::Check) } else { blank_atom() };
    ui.add(Button::new((lead, label.into())).gap(ICON_GAP).min_size(Vec2::new(0.0, ROW_HEIGHT)))
}

/// A colour choice: a swatch in the icon column, a trailing check when `selected`.
pub fn swatch(ui: &mut Ui, color: Color32, label: impl Into<WidgetText>, selected: bool) -> Response {
    let dot = paint_atom(move |ui, rect, _| {
        let r = rect.width().min(rect.height()) * 0.32;
        ui.painter().circle_filled(rect.center(), r, color);
        ui.painter().circle_stroke(rect.center(), r, Stroke::new(0.75, Color32::from_black_alpha(70)));
    });
    let mut b = Button::new((dot, label.into())).gap(ICON_GAP).min_size(Vec2::new(0.0, ROW_HEIGHT));
    if selected {
        b = b.right_text(icon_atom(Lucide::Check));
    }
    ui.add(b)
}

/// A submenu row with an icon; `add` fills the submenu, which inherits the style.
pub fn submenu<R>(ui: &mut Ui, icon: Lucide, label: impl Into<WidgetText>, add: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    submenu_button(ui, Some(icon), label, add)
}

/// A submenu row without an icon.
pub fn plain_submenu<R>(ui: &mut Ui, label: impl Into<WidgetText>, add: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    submenu_button(ui, None, label, add)
}

fn submenu_button<R>(
    ui: &mut Ui,
    icon: Option<Lucide>,
    label: impl Into<WidgetText>,
    add: impl FnOnce(&mut Ui) -> R,
) -> Option<R> {
    let b = button(icon, label).right_text(SubMenuButton::arrow_atom(None));
    let (_, inner) = SubMenuButton::from_button(b).ui(ui, |ui| {
        ui.set_min_width(MIN_WIDTH * 0.75);
        add(ui)
    });
    inner.map(|r| r.inner)
}

/// A hairline between groups, inset to the row pill's edges.
pub fn separator(ui: &mut Ui) {
    let color = ui.visuals().widgets.noninteractive.bg_stroke.color;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(full_width(ui), 9.0), Sense::hover());
    let y = rect.center().y.round() + 0.5;
    ui.painter()
        .line_segment([Pos2::new(rect.left() + 4.0, y), Pos2::new(rect.right() - 4.0, y)], Stroke::new(1.0, color));
}

/// A small dimmed heading above a group of rows.
pub fn heading(ui: &mut Ui, text: &str) {
    let color = ui.visuals().weak_text_color();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(full_width(ui), 20.0), Sense::hover());
    ui.painter().text(
        Pos2::new(rect.left() + 10.0, rect.center().y + 1.0),
        egui::Align2::LEFT_CENTER,
        text,
        egui::FontId::new(11.0, egui::FontFamily::Proportional),
        color,
    );
}

/// The width a full-width decoration (a separator, a heading) may claim.
///
/// A menu sizes itself to its widest row in a first, invisible pass. A row
/// that asked for `available_width` there would get the screen's width and
/// stretch the whole menu to it, so in that pass it asks for nothing, as
/// egui's own `Separator` does; the justified layout still stretches it to the
/// menu's width when it is drawn.
fn full_width(ui: &Ui) -> f32 {
    if ui.is_sizing_pass() { 0.0 } else { ui.available_width() }
}
