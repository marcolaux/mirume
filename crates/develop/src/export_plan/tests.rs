//! Unit tests for `export_plan` types, templates, and preset library serialization.

use super::*;

#[test]
fn seeded_library_roundtrips_json_and_tracks_groups() {
    let mut lib = ExportPresetLibrary::seeded();
    assert_eq!(lib.presets.len(), 6);
    assert_eq!(lib.checked_presets().len(), 1);

    let first = lib.presets[0].id;
    let second = lib.presets[1].id;
    let gid = lib.add_group("Web & Full", vec![first, second]);
    assert_eq!(lib.check_state_of_group(gid), GroupCheckState::Some);

    lib.toggle_group(gid);
    assert_eq!(lib.check_state_of_group(gid), GroupCheckState::All);

    let json = ExportSettingsStore::to_json_pretty(&lib).expect("serialize library");
    let decoded = ExportSettingsStore::from_json(&json).expect("deserialize library");
    assert_eq!(decoded, lib);
}

#[test]
fn template_expands_tokens_and_rejects_traversal() {
    let vals = TemplateValues {
        filename: "DSC01234".into(),
        capture_date: Some((2026, 4, 9)),
        today: Some((2026, 12, 20)),
        camera: Some("ILCE-7M4".into()),
        rating: Some(5),
        counter: 7,
        preset: "web-2048".into(),
        copy_suffix: "_copy2".into(),
    };
    let name = ExportTemplate::expand_name("{date}_{filename}_{seq:4}_{preset}{copy}", &vals);
    assert_eq!(name, "2026-04-09_DSC01234_0007_web-2048_copy2");

    assert_eq!(
        ExportTemplate::validate_folder_template("../escape"),
        Some(FolderTemplateProblem::RelativeStep)
    );
    assert_eq!(
        ExportTemplate::validate_folder_template("/abs/path"),
        Some(FolderTemplateProblem::Absolute)
    );
    assert_eq!(
        ExportTemplate::expand_folder("exports/{year}/{preset}", &vals).expect("safe folder"),
        vec!["exports", "2026", "web-2048"]
    );
}

#[test]
fn export_scale_respects_never_enlarge_and_pixel_cap() {
    assert_eq!(ExportScale::LongEdge(2048).target_dimensions(6000, 4000, true), (2048, 1365));
    assert_eq!(ExportScale::LongEdge(4000).target_dimensions(1000, 500, true), (1000, 500));
    assert_eq!(ExportScale::LongEdge(4000).target_dimensions(1000, 500, false), (4000, 2000));
    let (cw, ch) = ExportScale::Percentage(400.0).target_dimensions(10_000, 10_000, false);
    assert!(u64::from(cw) * u64::from(ch) <= MAXIMUM_EXPORT_PIXELS + 100_000);
}
