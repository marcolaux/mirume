use egui::{Color32, Pos2, Rect, Vec2};
use mirume_develop::Histogram;

use super::sliders::{SLIDER_GAP, slider_label_need};
use super::*;
use crate::icons::Icon;
use crate::theme::{Palette, SystemLook, lerp_color};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Face {
    Info,
    Edit,
}

#[test]
fn all_widgets_render_without_panicking_in_dark_and_light() {
    for dark in [true, false] {
        let p = Palette::new(SystemLook { dark, accent: None });
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx, &p);

        let mut face = Face::Info;
        let mut exposure = 0.25f32;
        let mut hist = Histogram::default();
        hist.r[64] = 120;
        hist.g[128] = 240;
        hist.b[192] = 180;
        hist.luma[128] = 300;
        hist.luma[0] = 20;
        hist.luma[255] = 25;

        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let _ = chrome_icon_button(ui, &p, Icon::Sidebar, true, "Sidebar");
            let _ = chrome_icon_button(ui, &p, Icon::Inspector, false, "Inspector");
            let _ = toolbar_pill_button(ui, &p, Some(Icon::Filter), "Rating", false);
            let _ = toolbar_pill_button(ui, &p, Some(Icon::Sort), "Date", true);
            let _ = mode_pill(
                ui,
                &p,
                &mut face,
                &[(Face::Info, Icon::Info, "Info"), (Face::Edit, Icon::Sliders, "Edit")],
            );
            let row = sidebar_row(ui, &p, Icon::Folder, "2026 Trips — Very Long Folder Name", Some(42), true, 12.0, Some(true));
            assert!(!row.clicked);
            let s = precision_slider(ui, &p, "exp", "Exposure", &mut exposure, -5.0..=5.0, 0.0, 2, " EV");
            assert!(!s.changed);
            let mut kelvin = 5500.0f32;
            let sk = precision_slider_gradient(
                ui,
                &p,
                "temp",
                "Temp",
                &mut kelvin,
                2500.0..=12000.0,
                5500.0,
                0,
                " K",
                SliderGradient::Kelvin,
            );
            assert!(!sk.changed);
            let mut tint = 0.0f32;
            let st = precision_slider_gradient(
                ui,
                &p,
                "tint",
                "Tint",
                &mut tint,
                -150.0..=150.0,
                0.0,
                0,
                "",
                SliderGradient::Tint,
            );
            assert!(!st.changed);
            let body = collapsible_section(ui, &p, "sec_light", "Light", true, Some("2"), |ui| {
                histogram_widget(ui, &p, Some(&hist), 76.0);
                zone_strip(ui, &p, 8.0);
                histogram_widget(ui, &p, None, 60.0);
                42
            });
            assert_eq!(body, Some(42));
            let reset = collapsible_section_reset(ui, &p, "sec_color", "Color", true, true, |ui| {
                ui.label("color body");
            });
            assert!(!reset);
            assert!(!filter_chip(ui, &p, "5★"));
            assert_eq!(star_rating_bar(ui, &p, 3, 14.0), None);
            assert_eq!(color_label_picker(ui, &p, Some("blue")), None);
        });
        out.textures_delta.clear();
    }
}

#[test]
fn slider_formatting_avoids_negative_zero() {
    assert_eq!(format_slider_value(-0.0, 2, " EV", true), "0.00 EV");
    assert_eq!(format_slider_value(1.25, 2, " EV", true), "+1.25 EV");
    assert_eq!(format_slider_value(-0.5, 2, " EV", true), "-0.50 EV");
    assert_eq!(format_slider_value(5500.0, 0, " K", false), "5500 K");
    assert_eq!(parse_slider_input("+1.25 EV", " EV"), Some(1.25));
    assert_eq!(parse_slider_input("-0,50", ""), Some(-0.5));
    assert_eq!(parse_slider_input("5500 K", " K"), Some(5500.0));
    assert_eq!(parse_slider_input("abc", ""), None);
}

#[test]
fn lerp_color_blends_opaque_and_translucent_cleanly() {
    let hover = Color32::from_white_alpha(15);
    assert_eq!(lerp_color(Color32::TRANSPARENT, hover, 0.0), Color32::TRANSPARENT);
    assert_eq!(lerp_color(Color32::TRANSPARENT, hover, 1.0), hover);
    let mid = lerp_color(Color32::from_rgb(0, 100, 200), Color32::from_rgb(100, 200, 0), 0.5);
    assert_eq!(mid, Color32::from_rgb(50, 150, 100));
}

mod slider_layout_tests {
    use super::*;

    #[test]
    fn slider_row_is_compact_and_columns_leave_a_usable_track() {
        const { assert!(SLIDER_ROW_H <= 24.0) }; // single-row slider must be ~22 pt
        for width in [180.0_f32, 240.0, 292.0, 340.0, 480.0] {
            for need in [0.0_f32, 60.0, 200.0] {
                let (label, readout) = slider_columns(width, need);
                let track = width - label - readout - 2.0 * SLIDER_GAP;
                assert!(track >= 40.0, "track {track} too short at width {width}");
                assert!(readout >= 56.0);
                assert!((40.0..=96.0).contains(&label));
            }
        }
        // Normal inspector width (292 pt) with short labels ("Saturation" ≈ 60 pt):
        // the column follows the labels, leaving the track ≥ 140 pt.
        let (label, readout) = slider_columns(292.0, 62.0);
        assert!((label - 62.0).abs() < 0.01);
        assert!(292.0 - label - readout - 2.0 * SLIDER_GAP >= 140.0);
        // A long label never takes more than 30 % of the row; it is truncated instead.
        assert!(slider_columns(292.0, 200.0).0 <= 292.0 * 0.30 + 0.01);
    }

    #[test]
    fn animated_body_clips_to_open_fraction_and_skips_when_closed() {
        let ctx = egui::Context::default();
        let mut heights = Vec::new();
        for t in [0.0_f32, 0.5, 1.0] {
            let mut ran = false;
            let mut h = 0.0;
            // Several frames so the natural height is remembered by the clip.
            for _ in 0..3 {
                let mut full = ctx.run_ui(Default::default(), |ui| {
                    let id = ui.make_persistent_id("body");
                    let before = ui.cursor().min.y;
                    ran |= animated_body(ui, id, t, |ui| {
                        ui.allocate_space(Vec2::new(10.0, 100.0));
                    })
                    .is_some();
                    h = ui.cursor().min.y - before;
                });
                full.textures_delta.clear();
            }
            heights.push((ran, h));
        }
        assert!(!heights[0].0);
        assert!(heights[1].0 && heights[1].1 > 40.0 && heights[1].1 < 70.0, "{heights:?}");
        assert!(heights[2].0 && heights[2].1 >= 100.0 && heights[2].1 < 108.0, "{heights:?}");
    }

    #[test]
    fn slider_label_column_resets_on_locale_switch_and_inspector_narrowing() {
        use crate::i18n::Language;
        use crate::theme::SystemLook;

        let ctx = egui::Context::default();
        let p = Palette::new(SystemLook { dark: true, accent: None });

        // Frame 1 (German, wide 320 pt inspector): wide German label grows column.
        crate::theme::set_ui_language(&ctx, Language::German);
        let mut de_need = 0.0_f32;
        let mut full = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(320.0, 200.0))),
                ..Default::default()
            },
            |ui| {
                de_need = slider_label_need(ui, 92.0, 300.0);
                let mut v = 0.0_f32;
                let _ = precision_slider(ui, &p, "s1", "Dynamische Helligkeit", &mut v, -1.0..=1.0, 0.0, 2, "");
            },
        );
        full.textures_delta.clear();
        assert!(de_need >= 92.0);

        // Frame 2 (switch DE -> EN at same width): cached width must immediately reset to short English label.
        crate::theme::set_ui_language(&ctx, Language::English);
        let mut en_need = 0.0_f32;
        let mut full2 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(320.0, 200.0))),
                ..Default::default()
            },
            |ui| {
                en_need = slider_label_need(ui, 44.0, 300.0);
            },
        );
        full2.textures_delta.clear();
        assert!(
            (en_need - 44.0).abs() < 0.01,
            "SliderLabelColumn must reset immediately on DE -> EN locale switch, got {en_need}"
        );

        // Frame 3 (same EN locale, wide width with a 90 pt label, then Frame 4 narrowed to 210 pt):
        // narrowing the inspector must reset the bucket so column doesn't stay stuck at 90 pt.
        let mut full3 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(320.0, 200.0))),
                ..Default::default()
            },
            |ui| {
                let _ = slider_label_need(ui, 90.0, 300.0);
            },
        );
        full3.textures_delta.clear();

        let mut narrow_need = 0.0_f32;
        let mut full4 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(210.0, 200.0))),
                ..Default::default()
            },
            |ui| {
                narrow_need = slider_label_need(ui, 46.0, 200.0);
            },
        );
        full4.textures_delta.clear();
        assert!(
            (narrow_need - 46.0).abs() < 0.01,
            "SliderLabelColumn must reset when inspector width bucket shrinks, got {narrow_need}"
        );
    }

    #[test]
    fn collapsible_section_snaps_immediately_when_reduce_motion_is_enabled() {
        use crate::theme::SystemLook;

        let ctx = egui::Context::default();
        let p = Palette::new(SystemLook { dark: true, accent: None });
        crate::theme::set_reduce_motion(&ctx, true);

        let id = egui::Id::unique("reduce-motion-snap-test");
        assert_eq!(collapse_t(&ctx, id, false), 0.0);
        assert_eq!(collapse_t(&ctx, id, true), 1.0);
        assert_eq!(collapse_t(&ctx, id, false), 0.0);

        // Toggle a `collapsible_section` open by clicking its header: body must reach full height
        // on the very same frame without intermediate animation frames.
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(280.0, 400.0));
        let mut header_center = Pos2::ZERO;
        let mut ran_closed = false;
        let mut full1 = ctx.run_ui(
            egui::RawInput { screen_rect: Some(screen), ..Default::default() },
            |ui| {
                let before = ui.cursor().min;
                let res = collapsible_section(ui, &p, "rm_sec", "Tone", false, None, |ui| {
                    ui.allocate_space(Vec2::new(100.0, 80.0));
                    true
                });
                ran_closed = res.is_some();
                header_center = Pos2::new(before.x + 40.0, before.y + 13.0);
            },
        );
        full1.textures_delta.clear();
        assert!(!ran_closed);

        // Click header to open
        let mut body_h = 0.0_f32;
        let mut ran_open = false;
        let mut full2 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![
                    egui::Event::PointerMoved(header_center),
                    egui::Event::PointerButton {
                        pos: header_center,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                    egui::Event::PointerButton {
                        pos: header_center,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ui| {
                let start_y = ui.cursor().min.y;
                let res = collapsible_section(ui, &p, "rm_sec", "Tone", false, None, |ui| {
                    ui.allocate_space(Vec2::new(100.0, 80.0));
                    true
                });
                ran_open = res.is_some();
                body_h = ui.cursor().min.y - start_y;
            },
        );
        full2.textures_delta.clear();
        assert!(ran_open, "collapsible_section must open immediately on click with reduce_motion");
        assert!(
            body_h >= 26.0 + 80.0,
            "collapsible_section must snap to full height with zero animation under reduce_motion, got {body_h}"
        );
    }
}
