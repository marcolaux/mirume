//! The chrome (`mirume-ui`) and the grid engine each carry the caption ramp
//! (the UI crate must not depend on the engine). They must agree.

#[test]
fn ui_and_grid_caption_ramps_agree() {
    assert_eq!(mirume_ui::grid_ui::CAPTION_STRIP as f64, mirume_grid::CAPTION_STRIP);
    for tile in 0..400 {
        let t = tile as f32;
        let ui = mirume_ui::grid_ui::caption_fade(t);
        let grid = mirume_grid::caption_fade(f64::from(t)) as f32;
        assert!((ui - grid).abs() < 1e-5, "tile {t}: ui {ui} vs grid {grid}");
    }
}
