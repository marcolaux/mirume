use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use mirume_core::MediaKind;
use mirume_db::{Library, Root};
use mirume_develop::EditRecipe;
use mirume_grid::PlaceAnchor;
use mirume_media::ThumbnailStore;
use mirume_session::Item as SessionItem;
use mirume_ui::chrome::{
    CopyRailRole, FocusDirection, GridFilter, PasteEditsState, PasteToolGroup, RatingFilter, SidebarData,
    SidebarScope, SortMode, TabKind, WorkspaceSplitAxis,
};
use mirume_ui::i18n::Tr;

use super::filter_sort::{compute_raw_jpg_pairs, contains_ascii_ci, rel_under_prefix};
use super::*;

use mirume_develop::{Clarity, Exposure, WhiteBalance};

fn make_item(key: i64, root_key: i64, rel: &str, rating: Option<u8>, is_binned: bool) -> SessionItem {
    SessionItem {
        key,
        root_key,
        path: PathBuf::from(format!("/root/{rel}")),
        rel_path: rel.to_owned(),
        kind: MediaKind::Image,
        size: 1024,
        modified: None,
        modified_secs: Some(1_700_000_000.0 + key as f64 * 100.0),
        pixel_size: Some((1000, 800)),
        orientation: Some(1),
        rating,
        is_rejected: false,
        label: None,
        camera_make: Some("SONY".into()),
        camera_model: Some("ILCE-7M4".into()),
        has_edit: false,
        has_note: false,
        is_binned,
        duration_seconds: None,
    }
}

#[test]
fn sidebar_builds_nested_folder_tree_clean_camera_models_and_excludes_binned() {
    let roots = vec![Root {
        key: 1,
        id: "r1".into(),
        volume_id: "v1".into(),
        path: "/Volumes/Work/Shoot".into(),
        last_scanned_at: None,
    }];
    let items = vec![
        make_item(1, 1, "2026/Day1/a.jpg", Some(4), false),
        make_item(2, 1, "2026/Day1/b.jpg", Some(2), false),
        make_item(3, 1, "2026/Day2/c.jpg", None, false),
        make_item(4, 1, "2026/Day2/binned.jpg", None, true),
    ];
    let sd = build_sidebar_data(&roots, &items, &[], &[], &[], &[("Hero".into(), 2)], 1);
    assert_eq!(sd.all_count, 3);
    assert_eq!(sd.binned_count, 1);
    assert_eq!(sd.missing_count, 1);
    assert_eq!(sd.roots.len(), 1);
    assert_eq!(sd.roots[0].count, 3);
    assert_eq!(sd.roots[0].folders.len(), 1);
    assert_eq!(sd.roots[0].folders[0].name, "2026");
    assert_eq!(sd.roots[0].folders[0].children.len(), 2);
    assert_eq!(sd.cameras, vec![("ILCE-7M4".into(), 3)]);
}

#[test]
fn selective_paste_copies_only_enabled_groups() {
    let src = EditRecipe {
        white_balance: Some(WhiteBalance { temperature: Some(5800.0), tint: Some(-4.0) }),
        exposure: Some(Exposure { exposure: 1.2, ..Default::default() }),
        clarity: Some(Clarity { amount: 0.35, structure: 0.2, ..Default::default() }),
        ..Default::default()
    };
    let dst = EditRecipe { exposure: Some(Exposure { exposure: -0.5, ..Default::default() }), ..Default::default() };

    let opts = PasteEditsState {
        open: false,
        include_wb: true,
        include_tone: false,
        include_hdr: false,
        include_clarity: true,
        include_color_bw: false,
        include_effects: false,
        include_masks: false,
        ..PasteEditsState::default()
    };
    let merged = apply_selective_paste(&dst, &src, &opts);
    assert_eq!(merged.white_balance, src.white_balance);
    assert_eq!(merged.exposure, dst.exposure);
    assert_eq!(merged.clarity, src.clarity);
}

#[test]
fn filter_and_sort_respects_scope_multi_labels_and_rating() {
    let mut a = make_item(1, 1, "Day1/a.jpg", Some(2), false);
    a.label = Some("red".into());
    let mut b = make_item(2, 1, "Day1/b.jpg", Some(5), false);
    b.label = Some("green".into());
    let c = make_item(3, 1, "Day2/c.jpg", Some(5), true);
    let snap = LibrarySnapshot { items: Arc::from(vec![a, b, c]), ..Default::default() };

    let filter = GridFilter {
        rating: RatingFilter::AtLeast(4),
        labels: vec!["red".into(), "green".into()],
        sort: SortMode::Rating,
        ..Default::default()
    };
    let (items, _) = filter_and_sort_items(&snap, &SidebarScope::AllMedia, &filter);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].key, 2);

    let (binned, _) = filter_and_sort_items(&snap, &SidebarScope::Bin, &GridFilter::default());
    assert_eq!(binned.len(), 1);
    assert_eq!(binned[0].key, 3);
}

#[test]
fn workspace_manager_splits_links_focuses_and_tears_off_tabs() {
    let mut ws = WorkspaceManager::new(WorkspaceTab::new(1, SidebarScope::AllMedia));
    assert_eq!(ws.pane_count(), 1);
    assert!(!ws.has_split());

    // Split Right (`⌘\`) with linked viewer pane
    let p2 = ws.split_focused_pane(WorkspaceSplitAxis::Horizontal, true, true);
    assert_eq!(ws.pane_count(), 2);
    assert_eq!(ws.focused_pane_id, p2);
    assert!(ws.active_tab().viewing);

    // Focus Left (`⌥⌘←`) back to pane 1 (Grid)
    assert!(ws.focus_pane_in_direction(FocusDirection::Left));
    assert_eq!(ws.focused_pane_id, 1);

    // Linked selection syncs to pane 2 (both primary and multi-selection keys)
    assert!(ws.pane_has_linked_viewer(1));
    assert_eq!(ws.linked_grid_for_viewer(p2), Some(1));
    assert!(ws.sync_linked_selection(Some(42), &[42, 43, 44]));
    assert!(ws.focus_pane(p2));
    assert_eq!(ws.active_tab().selected_key, Some(42));
    assert_eq!(ws.active_tab().selected_keys, vec![42, 43, 44]);
    assert_eq!(ws.active_linked_multi_selection_viewer_panes(), vec![p2]);

    // Toggle unlink (`⌥⌘L`)
    assert!(ws.toggle_link_pane(p2));
    assert!(!ws.pane_has_linked_viewer(1));
    assert_eq!(ws.linked_grid_for_viewer(p2), None);
    assert!(ws.has_any_unlinked_viewer());
    assert!(!ws.sync_linked_selection(Some(99), &[99]));

    // Open 12 tabs and close them -> 10-deep closed_tabs stack (`⇧⌘T`)
    for _ in 0..12 {
        let tid = ws.new_tab(SidebarScope::AllMedia);
        assert!(ws.close_tab(tid));
    }
    assert_eq!(ws.closed_tabs.len(), 10);
    assert!(ws.reopen_closed_tab().is_some());
    assert_eq!(ws.closed_tabs.len(), 9);

    // Tear-off tab extracts cleanly for a secondary winit window (p2 had 2 tabs after reopen)
    let tear_id = ws.active_tab().id;
    let torn = ws.tear_off_tab(tear_id).expect("tear off reopened tab");
    assert_eq!(torn.id, tear_id);
    assert_eq!(ws.pane_count(), 2);

    // Tearing off the last tab in p2 collapses the split back to 1 pane
    let last_p2_tab = ws.active_tab().id;
    let torn2 = ws.tear_off_tab(last_p2_tab).expect("tear off last tab in p2");
    assert_eq!(torn2.id, last_p2_tab);
    assert_eq!(ws.pane_count(), 1);
}

#[test]
fn raw_jpg_pairing_and_multi_scope_union() {
    let raw = SessionItem {
        kind: MediaKind::Raw,
        ..make_item(1, 1, "Day1/DSC0001.ARW", Some(5), false)
    };
    let jpg = make_item(2, 1, "Day1/DSC0001.JPG", Some(3), false);
    let other = make_item(3, 2, "Other/IMG_2.JPG", Some(4), false);
    let (paired, map) = compute_raw_jpg_pairs(&[raw.clone(), jpg.clone(), other.clone()]);
    assert!(paired.contains(&1));
    assert_eq!(map.get(&1), Some(&jpg.path));

    let snap = LibrarySnapshot {
        items: Arc::from(vec![raw, jpg, other]),
        ..Default::default()
    };
    let (union, _) = filter_and_sort_items_multi(
        &snap,
        &SidebarScope::Root(1),
        &[SidebarScope::Root(1), SidebarScope::Root(2)],
        &GridFilter::default(),
    );
    assert_eq!(union.len(), 3);
}

#[test]
fn capture_date_sorting_raw_jpg_collapse_and_virtual_copy_rail_roles() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root_path = dir.path().join("Shoot");
    std::fs::create_dir_all(&root_path).expect("create shoot dir");

    let lib = Library::open_in_memory().expect("in-memory library");
    let thumbs = ThumbnailStore::open_in_memory().expect("in-memory thumbs");
    let vol = mirume_fsio::Volume {
        id: "vol-test".into(),
        mount_point: dir.path().to_path_buf(),
        is_local: true,
        fs_type: "apfs".into(),
    };
    let root = lib.add_root(&root_path.to_string_lossy(), &vol).expect("add root");

    // DSC0001.ARW + DSC0001.JPG have late filesystem mtime (day 10) but early EXIF capture_date (day 1).
    // IMG_0002.JPG has early filesystem mtime (day 2) and no EXIF capture_date.
    let day_1 = 1_700_000_000.0;
    let day_2 = day_1 + 86_400.0;
    let day_10 = day_1 + 9.0 * 86_400.0;
    let inserted = lib
        .apply_listing(
            root.key,
            &vol.id,
            &[
                mirume_core::ObservedFile {
                    rel: "Day1/DSC0001.ARW".into(),
                    kind: MediaKind::Raw,
                    size: 24_000_000,
                    modified: Some(day_10),
                },
                mirume_core::ObservedFile {
                    rel: "Day1/DSC0001.JPG".into(),
                    kind: MediaKind::Image,
                    size: 6_000_000,
                    modified: Some(day_10),
                },
                mirume_core::ObservedFile {
                    rel: "Day2/IMG_0002.JPG".into(),
                    kind: MediaKind::Image,
                    size: 5_000_000,
                    modified: Some(day_2),
                },
            ],
            &[],
        )
        .expect("apply listing");
    let raw_key = inserted[0];
    let jpg_key = inserted[1];
    let img2_key = inserted[2];

    let exif_day_1 = mirume_core::FileMetadata {
        capture_date: Some(day_1),
        ..Default::default()
    };
    lib.write_metadata(&[(raw_key, exif_day_1.clone()), (jpg_key, exif_day_1)])
        .expect("write metadata");

    // Create two virtual copies on the RAW master -> [master, copy_1, copy_2]
    let vc1 = lib.create_virtual_copy(raw_key, None, None).expect("vc1");
    let vc2 = lib.create_virtual_copy(raw_key, None, None).expect("vc2");

    let snap = read_snapshot(&lib, &thumbs, None);

    // Companion JPEG is collapsed out of `snap.items`, leaving RAW + 2 virtual copies + IMG_0002.JPG = 4 items
    assert_eq!(snap.items.len(), 4);
    assert!(!snap.items.iter().any(|it| it.key == jpg_key));
    assert!(snap.raw_jpg_paired_keys.contains(&raw_key));
    assert_eq!(snap.raw_to_jpeg_companion.get(&raw_key), Some(&root_path.join("Day1/DSC0001.JPG")));

    let vc1_key = synthetic_virtual_copy_key(raw_key, &vc1.id, vc1.number);
    let vc2_key = synthetic_virtual_copy_key(raw_key, &vc2.id, vc2.number);
    assert!(vc1_key < 0 && vc2_key < 0);
    assert_eq!(snap.master_file_key(vc1_key), raw_key);
    assert_eq!(snap.master_file_key(vc2_key), raw_key);
    assert!(snap.raw_jpg_paired_keys.contains(&vc1_key));

    // Rail roles across [master, copy_1, copy_2] -> Leading, Middle, Trailing
    assert_eq!(snap.copy_group_positions.get(&raw_key), Some(&CopyRailRole::Leading));
    assert_eq!(snap.copy_group_positions.get(&vc1_key), Some(&CopyRailRole::Middle));
    assert_eq!(snap.copy_group_positions.get(&vc2_key), Some(&CopyRailRole::Trailing));
    assert_eq!(snap.copy_group_positions.get(&img2_key), None);

    // DateOldest sorts by EXIF capture_date (day_1 before day_2, ignoring day_10 mtime!)
    let oldest_filter = GridFilter { sort: SortMode::DateOldest, ..Default::default() };
    let (oldest, _) = filter_and_sort_items(&snap, &SidebarScope::AllMedia, &oldest_filter);
    let oldest_keys: Vec<i64> = oldest.iter().map(|it| it.key).collect();
    assert_eq!(oldest_keys, vec![raw_key, vc1_key, vc2_key, img2_key]);

    // DateNewest puts day_2 first, and keeps [master, copy_1, copy_2] in [Leading, Middle, Trailing] order!
    let newest_filter = GridFilter { sort: SortMode::DateNewest, ..Default::default() };
    let (newest, _) = filter_and_sort_items(&snap, &SidebarScope::AllMedia, &newest_filter);
    let newest_keys: Vec<i64> = newest.iter().map(|it| it.key).collect();
    assert_eq!(newest_keys, vec![img2_key, raw_key, vc1_key, vc2_key]);
    let visible_roles = compute_visible_copy_rail_roles(&snap, &newest);
    assert_eq!(visible_roles.get(&raw_key), Some(&CopyRailRole::Leading));
    assert_eq!(visible_roles.get(&vc1_key), Some(&CopyRailRole::Middle));
    assert_eq!(visible_roles.get(&vc2_key), Some(&CopyRailRole::Trailing));
}

#[test]
fn selective_paste_covers_all_28_tool_groups() {
    use mirume_develop::{
        AdaptiveTone, BaseCharacteristics, BaseToneCurve, BlackAndWhite, BurnEdge, BurnEdges, Clarity,
        ColorAdjustment, ColorBalance, ColorBalanceZone, ColorBand, ColorEditor, CurvePoint, Dehaze, Exposure,
        Geometry, Grain, GrainKind, GrainStyle, HighDynamicRange, Keystone, LensCorrection, Levels, LevelsChannel,
        LutDomain, LutEntry, MaskComponent, MaskLayer, MaskShape, Moire, Monochrome, NoiseReduction,
        NormalizedRect, PurpleFringe, Sharpening, Smoothing, SwiftMask, TonalityProtection, ToneCurve, Vignette,
        VignetteGeometry, WhiteBalance,
    };

    let mut color_editor = ColorEditor::default();
    color_editor.set_band(ColorBand::Red, ColorAdjustment::new(12.0, 15.0, -5.0));

    let mut levels = Levels::default();
    levels.set_rgb(LevelsChannel {
        input_black: 0.05,
        input_white: 0.95,
        midtone: 1.1,
        output_black: 0.02,
        output_white: 0.98,
    });

    let src = EditRecipe {
        base: Some(BaseCharacteristics {
            tone_curve: BaseToneCurve::Linear,
            highlight_recovery: false,
            ..Default::default()
        }),
        geometry: Some(Geometry {
            crop: Some(NormalizedRect::new(0.1, 0.1, 0.8, 0.8)),
            angle: 2.5,
            quarter_turns: 1,
            flip_horizontal: true,
            flip_vertical: false,
        }),
        keystone: Some(Keystone { vertical: 15.0, horizontal: -10.0, ..Default::default() }),
        lens: Some(LensCorrection { distortion: 12.0, red_cyan: 5.0, ..Default::default() }),
        white_balance: Some(WhiteBalance { temperature: Some(5400.0), tint: Some(6.0) }),
        exposure: Some(Exposure { exposure: 0.75, contrast: 12.0, brightness: 4.0, saturation: 8.0 }),
        high_dynamic_range: Some(HighDynamicRange {
            highlights: 25.0,
            shadows: 30.0,
            whites: -10.0,
            blacks: 5.0,
        }),
        adaptive_tone: Some(AdaptiveTone { dynamic_brightness: 40.0, ..Default::default() }),
        levels: Some(levels),
        curves: Some(ToneCurve {
            points: vec![
                CurvePoint::new(0.0, 0.0),
                CurvePoint::new(0.5, 0.62),
                CurvePoint::new(1.0, 1.0),
            ],
        }),
        clarity: Some(Clarity { amount: 22.0, structure: 14.0, ..Default::default() }),
        dehaze: Some(Dehaze { amount: 18.0 }),
        color_balance: Some(ColorBalance {
            shadows: ColorBalanceZone::new(210.0, 18.0, 0.0, 0.0),
            ..Default::default()
        }),
        color_editor: Some(color_editor),
        black_and_white: Some(BlackAndWhite { enabled: true, red: 20.0, ..Default::default() }),
        monochrome: Some(Monochrome { structure: 25.0, ..Default::default() }),
        luts: Some(vec![LutEntry {
            digest: "abc123".into(),
            name: "Portra 400".into(),
            input_domain: LutDomain::DisplaySrgb,
            intensity: 80.0,
            is_enabled: true,
        }]),
        vignette: Some(Vignette { amount: -25.0, ..Default::default() }),
        vignette_geometry: Some(VignetteGeometry { roundness: 15.0, center_x: 0.4, center_y: 0.6 }),
        burn_edges: Some(BurnEdges {
            top: BurnEdge::new(20.0, 25.0, 50.0),
            ..Default::default()
        }),
        grain: Some(Grain { amount: 30.0, size: 45.0, seed: 0 }),
        grain_style: Some(GrainStyle { kind: GrainKind::Film, hardness: 55.0 }),
        sharpening: Some(Sharpening { amount: 45.0, radius: 1.2, threshold: 2.0, halo_suppression: 0.0 }),
        noise_reduction: Some(NoiseReduction { luminance: Some(35.0), color: Some(25.0), detail: None }),
        smoothing: Some(Smoothing { amount: 30.0, texture: 50.0 }),
        purple_fringe: Some(PurpleFringe { amount: 40.0 }),
        moire: Some(Moire { amount: Some(25.0) }),
        protection: Some(TonalityProtection::new(15.0, 35.0)),
        mask_layers: Some(vec![MaskLayer::new(
            "Subject",
            SwiftMask {
                components: vec![MaskComponent::new(MaskShape::Subject)],
                feather: 0.0,
            },
            EditRecipe {
                exposure: Some(Exposure { exposure: 0.5, ..Default::default() }),
                ..Default::default()
            },
        )]),
        ..Default::default()
    }
    .normalized();

    let state_all = PasteEditsState::from_copied_recipe(&src);
    assert_eq!(PasteToolGroup::ALL.len(), 28);
    for group in PasteToolGroup::ALL {
        assert!(group.is_modified_in(&src), "expected {group:?} to be modified in src");
        assert!(state_all.is_checked(group), "expected {group:?} to be checked");

        // Paste ONLY this single tool group onto a blank destination recipe.
        let single = PasteEditsState {
            open: false,
            use_tool_mask: true,
            tool_mask: group.bit(),
            modified_mask: state_all.modified_mask,
            ..PasteEditsState::default()
        };
        let pasted = apply_selective_paste(&EditRecipe::default(), &src, &single);
        assert!(group.is_modified_in(&pasted), "expected {group:?} to be present after single paste");
        for other in PasteToolGroup::ALL {
            if other != group {
                assert!(
                    !other.is_modified_in(&pasted),
                    "expected {other:?} to remain unmodified when pasting only {group:?}"
                );
            }
        }
    }
}

#[test]
fn workspace_move_tab_to_pane_at_insert_first_index_and_from_tree_ui_roundtrip() {
    let mut ws = WorkspaceManager::new(WorkspaceTab::new(1, SidebarScope::AllMedia));
    let t2 = ws.new_tab(SidebarScope::Root(10));
    let t3 = ws.new_tab(SidebarScope::Album(20));

    // Reorder `t3` to index 0 within pane 1 (`split = None, index = Some(0)`)
    assert!(ws.move_tab_to_pane_at(t3, 1, None, Some(0)));
    let tab_ids: Vec<u64> = ws.focused_pane_tabs().iter().map(|t| t.id).collect();
    assert_eq!(tab_ids, vec![t3, 1, t2]);

    // Split pane 1 on the Left (`insert_first = true`) by moving `t2`
    assert!(ws.move_tab_to_pane_at(t2, 1, Some((WorkspaceSplitAxis::Horizontal, true)), None));
    assert_eq!(ws.pane_count(), 2);
    let new_left_pane = ws.focused_pane_id;
    assert_ne!(new_left_pane, 1);
    // Verify `new_left_pane` is `first` (leftmost leaf)!
    assert_eq!(ws.leaf_ids(), vec![new_left_pane, 1]);
    assert_eq!(ws.active_tab().scope, SidebarScope::Root(10));

    // Mark `new_left_pane`'s tab as Viewer, adjust split ratio, and round-trip through `WorkspaceTreeUi`
    ws.active_tab_mut().viewing = true;
    if let PaneNode::Split { split_id, .. } = &ws.root {
        let sid = *split_id;
        assert!(ws.set_split_ratio(sid, 0.35));
    }
    let sidebar = SidebarData::default();
    let tr = Tr::new(mirume_ui::i18n::Language::English);
    let tree_ui = ws.to_tree_ui(&sidebar, &tr);

    let restored = WorkspaceManager::from_tree_ui(&tree_ui);
    assert_eq!(restored.pane_count(), 2);
    assert_eq!(restored.leaf_ids(), vec![new_left_pane, 1]);
    assert_eq!(restored.focused_pane_id, new_left_pane);
    assert!(restored.active_tab().viewing);
    assert_eq!(restored.active_tab().scope, SidebarScope::Root(10));

    // Collapse split (`⌘D` toggle-off) keeps focused pane and pushes sibling tabs to `closed_tabs`
    let mut collapsed = restored;
    assert!(collapsed.collapse_to_focused_pane());
    assert_eq!(collapsed.pane_count(), 1);
    assert_eq!(collapsed.focused_pane_id, new_left_pane);
    assert_eq!(collapsed.closed_tabs.len(), 2);
}

#[test]
fn unfocused_pane_tab_bar_actions_never_corrupt_focused_pane() {
    let mut ws = WorkspaceManager::new(WorkspaceTab::new(1, SidebarScope::AllMedia));
    let t2 = ws.new_tab_in_pane(1, SidebarScope::Root(1), "Root 1".into()).unwrap();
    let t3 = ws.new_tab_in_pane(1, SidebarScope::Album(2), "Album 2".into()).unwrap();
    assert_eq!(ws.focused_pane_id, 1);

    // Split pane 1 -> creates pane 2 and focuses it
    let p2 = ws.split_pane(1, WorkspaceSplitAxis::Horizontal).unwrap();
    assert_ne!(p2, 1);
    assert_eq!(ws.focused_pane_id, p2);
    let p2_t1 = ws.focused_pane_active_tab_id();
    let p2_t2 = ws.new_tab_in_pane(p2, SidebarScope::Bin, "Bin".into()).unwrap();
    let p2_dup = ws.duplicate_tab_in_pane(p2, p2_t1).unwrap();
    assert_ne!(p2_dup, p2_t1);

    // Focus pane 1 again and verify pane 2 stays untouched until targeted
    assert!(ws.focus_pane(1));
    assert_eq!(ws.focused_pane_tabs().len(), 3);

    // Bug #3 guard: wrong `keep_tab_id` in pane 2 must do NOTHING (returns 0, never touches pane 1!)
    assert_eq!(ws.close_other_tabs_in_pane(p2, t3), 0);
    assert_eq!(ws.focused_pane_tabs().len(), 3);
    assert_eq!(ws.total_tab_count(), 6);

    // Now close other tabs in unfocused pane 2 keeping `p2_t2` -> closes `p2_t1` & `p2_dup` ONLY
    assert_eq!(ws.close_other_tabs_in_pane(p2, p2_t2), 2);
    assert_eq!(ws.pane_active_tab(p2).unwrap().0.id, p2_t2);
    assert_eq!(ws.focused_pane_tabs().len(), 3);

    // Legacy `close_other_tabs` locates whichever pane owns `keep_id` cleanly
    assert!(ws.focus_pane(p2));
    assert!(ws.close_other_tabs(t2));
    assert_eq!(ws.pane_active_tab(1).unwrap().0.id, t2);
    assert_eq!(ws.total_tab_count(), 2);

    // `select_tab_by_index` (`⌘1`–`⌘9` where `usize::MAX` selects last tab)
    let _ta = ws.new_tab_in_pane(p2, SidebarScope::AllMedia, String::new()).unwrap();
    let _tb = ws.new_tab_in_pane(p2, SidebarScope::AllMedia, String::new()).unwrap();
    assert_eq!(ws.select_tab_by_index(0), Some(p2_t2));
    assert_eq!(ws.select_tab_by_index(usize::MAX), Some(_tb));
    assert_ne!(t3, t2);
}

#[test]
fn same_pane_move_tab_to_pane_at_handles_rightward_and_leftward_reorders() {
    let mut ws = WorkspaceManager::new(WorkspaceTab::new(1, SidebarScope::AllMedia));
    let a = 1;
    let b = ws.new_tab(SidebarScope::Root(1));
    let c = ws.new_tab(SidebarScope::Album(2));
    let ids = |w: &WorkspaceManager| -> Vec<u64> { w.focused_pane_tabs().iter().map(|t| t.id).collect() };
    assert_eq!(ids(&ws), vec![a, b, c]);

    // Rightward move: `[A, B, C]` with `tab = A`, normalized `index = 1` -> `[B, A, C]`
    assert!(ws.move_tab_to_pane_at(a, 1, None, Some(1)));
    assert_eq!(ids(&ws), vec![b, a, c]);

    // Rightward move to end: `B` to `index = 2` -> `[A, C, B]`
    assert!(ws.move_tab_to_pane_at(b, 1, None, Some(2)));
    assert_eq!(ids(&ws), vec![a, c, b]);

    // Leftward move: `B` from index 2 to `index = 0` -> `[B, A, C]`
    assert!(ws.move_tab_to_pane_at(b, 1, None, Some(0)));
    assert_eq!(ids(&ws), vec![b, a, c]);

    // Leftward move to middle: `C` from index 2 to `index = 1` -> `[B, C, A]`
    assert!(ws.move_tab_to_pane_at(c, 1, None, Some(1)));
    assert_eq!(ids(&ws), vec![b, c, a]);
}

#[test]
fn open_assets_and_cross_window_tab_transfer_preserve_state_and_allocate_fresh_ids() {
    let mut src = WorkspaceManager::new(WorkspaceTab::new(1, SidebarScope::AllMedia));
    let t_transfer = src.new_tab(SidebarScope::Album(77));
    src.active_tab_mut().selected_key = Some(999);

    // Single-tab window cannot transfer its sole tab; multi-tab window extracts cleanly
    let extracted = src.take_tab_for_transfer(t_transfer).expect("extract tab");
    assert_eq!(src.total_tab_count(), 1);
    assert!(src.take_tab_for_transfer(1).is_none());

    // Destination already has tabs `[1, 2]` -> colliding `extracted.id == 2` must get fresh ID!
    let mut dst = WorkspaceManager::new(WorkspaceTab::new(1, SidebarScope::AllMedia));
    let dst_t2 = dst.new_tab(SidebarScope::Bin);
    assert_eq!(extracted.id, dst_t2);
    let new_id = dst.insert_external_tab_at(extracted, 1, None, Some(1));
    assert_ne!(new_id, dst_t2);
    let tab_ids: Vec<u64> = dst.focused_pane_tabs().iter().map(|t| t.id).collect();
    assert_eq!(tab_ids, vec![1, new_id, dst_t2]);
    assert_eq!(dst.active_tab().selected_key, Some(999));

    // `open_assets_in_pane_at`: split right creates Viewer pane
    let v_tab_id = dst
        .open_assets_in_pane_at(
            &[42, 43],
            SidebarScope::Album(77),
            "DSCF0042.RAF".into(),
            1,
            Some((WorkspaceSplitAxis::Horizontal, false)),
            None,
        )
        .expect("split viewer pane");
    assert_eq!(dst.pane_count(), 2);
    let viewer_pane = dst.focused_pane_id;
    assert!(dst.active_tab().viewing);
    assert_eq!(dst.active_tab().selected_key, Some(42));
    assert_eq!(dst.active_tab().id, v_tab_id);

    // Center drop onto Viewer pane switches its active Viewer tab's `selected_key`
    let switched_id = dst
        .open_assets_in_pane_at(&[55], SidebarScope::Album(77), "DSCF0055.RAF".into(), viewer_pane, None, None)
        .expect("center drop updates viewer");
    assert_eq!(switched_id, v_tab_id);
    assert_eq!(dst.active_tab().selected_key, Some(55));

    // Tab-bar drop inserts a new Viewer tab at `index` in target pane
    let inserted_v_id = dst
        .open_assets_in_pane_at(&[66], SidebarScope::AllMedia, "DSCF0066.RAF".into(), 1, None, Some(0))
        .expect("tab bar drop inserts viewer tab");
    assert_eq!(dst.focused_pane_id, 1);
    assert_eq!(dst.focused_pane_tabs()[0].id, inserted_v_id);
    assert!(dst.focused_pane_tabs()[0].viewing);
    assert_eq!(dst.focused_pane_tabs()[0].selected_key, Some(66));
}

#[test]
fn persisted_workspace_round_trips_selected_key_filter_viewing_and_scroll_anchors() {
    let mut ws = WorkspaceManager::new(WorkspaceTab::new(1, SidebarScope::AllMedia));
    {
        let tab = ws.active_tab_mut();
        tab.selected_key = Some(123);
        tab.filter = GridFilter {
            rating: RatingFilter::AtLeast(4),
            labels: vec!["pink".into()],
            sort: SortMode::DateNewest,
            search: "kyoto".into(),
            ..Default::default()
        };
        tab.save_scroll_anchor(PlaceAnchor::Item { id: 123, fraction: 0.42 });
    }
    let p2 = ws.split_pane(1, WorkspaceSplitAxis::Horizontal).unwrap();
    ws.active_tab_mut().viewing = true;
    ws.active_tab_mut().selected_key = Some(456);
    ws.active_tab_mut().save_scroll_anchor(PlaceAnchor::ItemAtTop { id: 456 });

    let persisted = ws.to_persisted();
    let json = serde_json::to_string(&persisted).expect("serialize persisted workspace");
    let decoded: PersistedWorkspace = serde_json::from_str(&json).expect("deserialize persisted workspace");
    let restored = WorkspaceManager::from_persisted(&decoded);

    assert_eq!(restored.pane_count(), 2);
    assert_eq!(restored.focused_pane_id, p2);
    let (p1_tab, _) = restored.pane_active_tab(1).unwrap();
    assert_eq!(p1_tab.selected_key, Some(123));
    assert_eq!(p1_tab.filter.rating, RatingFilter::AtLeast(4));
    assert_eq!(p1_tab.filter.labels, vec!["pink".to_owned()]);
    assert_eq!(p1_tab.filter.sort, SortMode::DateNewest);
    assert_eq!(p1_tab.filter.search, "kyoto");
    assert!(!p1_tab.viewing);
    assert_eq!(
        p1_tab.scroll_anchor,
        Some(SerializedPlaceAnchor::Item { id: 123, fraction: 0.42 })
    );
    let mut p1_copy = p1_tab.clone();
    assert_eq!(
        p1_copy.restore_scope_anchor(),
        Some(PlaceAnchor::Item { id: 123, fraction: 0.42 })
    );

    let (p2_tab, _) = restored.pane_active_tab(p2).unwrap();
    assert!(p2_tab.viewing);
    assert_eq!(p2_tab.selected_key, Some(456));
    assert_eq!(p2_tab.scroll_anchor, Some(SerializedPlaceAnchor::ItemAtTop { id: 456 }));

    // Backwards compatibility: older partial JSON without new fields deserializes cleanly
    let legacy_json = r#"{"root":{"Leaf":{"pane_id":1,"tabs":[{"id":1,"scope":"AllMedia"}],"active_tab_id":1}},"focused_pane_id":1}"#;
    let legacy: PersistedWorkspace = serde_json::from_str(legacy_json).expect("deserialize legacy workspace");
    let legacy_ws = WorkspaceManager::from_persisted(&legacy);
    assert_eq!(legacy_ws.active_tab().scroll_anchor, None);
    assert!(legacy_ws.active_tab().scope_anchors.is_empty());
    assert!(legacy_ws.active_tab().selected_keys.is_empty());
}

#[test]
fn toggle_link_prefers_opposite_pane_kind_and_clears_stale_third_link() {
    // Pane 1: Grid, Pane 2: Grid (linked to Pane 3: Viewer? No — set up Grid1, Grid2, Viewer3).
    let mut ws = WorkspaceManager::new(WorkspaceTab::new(1, SidebarScope::AllMedia));
    let p2 = ws.split_focused_pane(WorkspaceSplitAxis::Horizontal, false, false);
    assert!(!ws.pane_has_linked_viewer(1));
    assert!(!ws.pane_has_linked_viewer(p2));

    // Add Pane 3 as Viewer (unlinked).
    let p3 = ws.split_focused_pane(WorkspaceSplitAxis::Vertical, true, false);
    assert_eq!(ws.pane_count(), 3);

    // Linking Grid pane 1 must prefer opposite-kind Viewer pane 3 (not Grid pane 2).
    assert!(ws.toggle_link_pane(1));
    assert_eq!(ws.pane_active_tab(1).unwrap().1, Some(p3));
    assert_eq!(ws.pane_active_tab(p3).unwrap().1, Some(1));
    assert_eq!(ws.pane_active_tab(p2).unwrap().1, None);
    assert!(ws.pane_has_linked_viewer(1));
    assert_eq!(ws.linked_grid_for_viewer(p3), Some(1));

    // Now link Grid pane 2: it prefers Viewer pane 3 (opposite kind), and must clear
    // Grid pane 1's stale link so no one-way link remains!
    assert!(ws.toggle_link_pane(p2));
    assert_eq!(ws.pane_active_tab(p2).unwrap().1, Some(p3));
    assert_eq!(ws.pane_active_tab(p3).unwrap().1, Some(p2));
    assert_eq!(ws.pane_active_tab(1).unwrap().1, None);
    assert!(!ws.pane_has_linked_viewer(1));
    assert!(ws.pane_has_linked_viewer(p2));
}

#[test]
fn viewer_tab_title_resolves_filename_dynamically_and_reverts_to_scope_in_grid() {
    let sidebar = SidebarData::default();
    let tr = Tr::new(mirume_ui::i18n::Language::English);
    let items = vec![
        make_item(10, 1, "2026/Kyoto/DSCF0001.RAF", Some(5), false),
        make_item(11, 1, "2026/Kyoto/DSCF0002.RAF", Some(4), false),
    ];

    let mut tab = WorkspaceTab::new(
        1,
        SidebarScope::Folder { root_key: 1, rel_prefix: "2026/Kyoto".into() },
    );
    // Grid mode: title is the folder name.
    assert_eq!(tab.title_with_items(&sidebar, &[], &items, &tr), "Kyoto");

    // Enter Viewer on item 10: title becomes `DSCF0001.RAF`.
    tab.viewing = true;
    tab.selected_key = Some(10);
    assert_eq!(tab.title_with_items(&sidebar, &[], &items, &tr), "DSCF0001.RAF");

    // Step to item 11 while still in Viewer: title updates live to `DSCF0002.RAF`.
    tab.selected_key = Some(11);
    assert_eq!(tab.title_with_items(&sidebar, &[], &items, &tr), "DSCF0002.RAF");

    // Return to Grid (`viewing = false`): title cleanly reverts to folder name `Kyoto`.
    tab.viewing = false;
    assert_eq!(tab.title_with_items(&sidebar, &[], &items, &tr), "Kyoto");
}

#[test]
fn switching_between_grid_tab_and_viewer_tab_preserves_independent_view_and_selection() {
    let sidebar = SidebarData::default();
    let tr = Tr::new(mirume_ui::i18n::Language::English);
    let items = vec![
        make_item(101, 1, "FolderA/A1.JPG", None, false),
        make_item(201, 1, "FolderB/B1.RAF", None, false),
    ];

    let scope_a = SidebarScope::Folder { root_key: 1, rel_prefix: "FolderA".into() };
    let scope_b = SidebarScope::Folder { root_key: 1, rel_prefix: "FolderB".into() };

    let mut tab1 = WorkspaceTab::new(1, scope_a.clone());
    tab1.selected_key = Some(101);
    tab1.selected_keys = vec![101];
    tab1.viewing = false;

    let mut ws = WorkspaceManager::new(tab1);
    let tab2_id = ws.new_tab(scope_b.clone());
    {
        let tab2 = ws.active_tab_mut();
        tab2.selected_key = Some(201);
        tab2.selected_keys = vec![201];
        tab2.viewing = true;
    }

    // Verify Tab 2 is Viewer on B1 with filename title, while Tab 1 remains Grid on A1.
    let headers = ws.tab_headers_for_focused_pane_with_items(&sidebar, &[], &items, &tr);
    assert_eq!(headers.len(), 2);
    assert_eq!(headers[0].title, "FolderA");
    assert_eq!(headers[0].kind, TabKind::Grid);
    assert!(!headers[0].active);
    assert_eq!(headers[1].title, "B1.RAF");
    assert_eq!(headers[1].kind, TabKind::Viewer);
    assert!(headers[1].active);

    // Switch back to Tab 1 -> Tab 1 has FolderA, Grid, selected_key = 101.
    assert!(ws.select_tab(1));
    assert_eq!(ws.active_tab().scope, scope_a);
    assert!(!ws.active_tab().viewing);
    assert_eq!(ws.active_tab().selected_key, Some(101));
    assert_eq!(ws.active_tab().selected_keys, vec![101]);

    // Switch back to Tab 2 -> Tab 2 still has FolderB, Viewer, selected_key = 201!
    assert!(ws.select_tab(tab2_id));
    assert_eq!(ws.active_tab().scope, scope_b);
    assert!(ws.active_tab().viewing);
    assert_eq!(ws.active_tab().selected_key, Some(201));
    assert_eq!(ws.active_tab().selected_keys, vec![201]);
}

#[test]
fn project_scope_supports_subfolder_roots_and_materialized_membership() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path().canonicalize().expect("canon");
    let photos = base.join("Photos");
    let shoot_a = photos.join("ShootA");
    let shoot_b = photos.join("ShootB");
    std::fs::create_dir_all(&shoot_a).expect("mkdir a");
    std::fs::create_dir_all(&shoot_b).expect("mkdir b");

    let lib = Library::open_in_memory().expect("lib");
    let thumbs = ThumbnailStore::open_in_memory().expect("thumbs");
    let vol = mirume_fsio::Volume {
        id: "vol-test".into(),
        mount_point: base.clone(),
        is_local: true,
        fs_type: "apfs".into(),
    };
    let parent_root = lib.add_root(&photos.to_string_lossy(), &vol).expect("add parent root");
    let keys = lib
        .apply_listing(
            parent_root.key,
            &vol.id,
            &[
                mirume_core::ObservedFile {
                    rel: "ShootA/a1.jpg".into(),
                    kind: MediaKind::Image,
                    size: 100,
                    modified: Some(10.0),
                },
                mirume_core::ObservedFile {
                    rel: "ShootB/b1.jpg".into(),
                    kind: MediaKind::Image,
                    size: 100,
                    modified: Some(20.0),
                },
            ],
            &[],
        )
        .expect("listing");

    // 1. Subfolder project root inside an ancestor library root includes ONLY ShootA.
    let sub_scope = ActiveProjectScope {
        roots: vec![shoot_a.clone()],
        root_ids: HashSet::new(),
        member_file_keys: HashSet::new(),
    };
    let snap_sub = read_snapshot_with_project(&lib, &thumbs, None, Some(&sub_scope));
    assert_eq!(snap_sub.items.len(), 1);
    assert_eq!(snap_sub.items[0].key, keys[0]);

    // 2. Materialized `membership` matches files even when `project_root` is empty.
    let mem_scope = ActiveProjectScope {
        roots: Vec::new(),
        root_ids: HashSet::new(),
        member_file_keys: HashSet::from([keys[1]]),
    };
    let snap_mem = read_snapshot_with_project(&lib, &thumbs, None, Some(&mem_scope));
    assert_eq!(snap_mem.items.len(), 1);
    assert_eq!(snap_mem.items[0].key, keys[1]);
    assert_eq!(snap_mem.sidebar_data.roots.len(), 1);

    // 3. Classify legacy `.imagelancer` & `.imagelancerstyle` paths.
    assert_eq!(
        crate::wave3_actions::classify_opened_path(Path::new("/tmp/Old.imagelancer")),
        crate::wave3_actions::OpenedFileKind::Project
    );
    assert_eq!(
        crate::wave3_actions::classify_opened_path(Path::new("/tmp/Film.imagelancerstyle")),
        crate::wave3_actions::OpenedFileKind::Style
    );
}

#[test]
fn unlinked_immich_assets_appear_in_immich_scopes_only() {
    let lib = Library::open_in_memory().expect("lib");
    let thumbs = ThumbnailStore::open_in_memory().expect("thumbs");
    lib.upsert_immich_account(&mirume_db::ImmichAccountRecord {
        id: "acc-uuid-1".into(),
        server_url: "https://photos.example.com".into(),
        user_id: "user-1".into(),
        display_name: "Marco".into(),
        is_admin: false,
        last_sync_at: Some(1_700_000_000.0),
        last_asset_updated_at: Some(1_700_000_000.0),
    })
    .expect("account");
    lib.upsert_immich_assets(&[
        mirume_db::ImmichAssetRecord {
            asset_id: "immich-asset-live-1".into(),
            account_id: "acc-uuid-1".into(),
            owner_id: "user-1".into(),
            library_id: None,
            original_path: "/usr/src/app/upload/2026/IMG_0001.HEIC".into(),
            local_path: None,
            checksum: None,
            asset_type: "IMAGE".into(),
            is_trashed: false,
            is_favorite: false,
            rating: Some(4),
            description: None,
            width: Some(4032),
            height: Some(3024),
            make: Some("Apple".into()),
            model: Some("iPhone 16 Pro".into()),
            lens_model: None,
            date_time_original: Some(1_700_000_100.0),
            time_zone: None,
            iso: None,
            f_number: None,
            exposure_time_s: None,
            focal_length_mm: None,
            duration_ms: None,
            file_created_at: 1_700_000_100.0,
            file_modified_at: 1_700_000_100.0,
            updated_at: 1_700_000_100.0,
            file_key: None,
            visibility: Some("timeline".into()),
        },
        mirume_db::ImmichAssetRecord {
            asset_id: "immich-asset-bin-1".into(),
            account_id: "acc-uuid-1".into(),
            owner_id: "user-1".into(),
            library_id: None,
            original_path: "/usr/src/app/upload/2026/TRASH.JPG".into(),
            local_path: None,
            checksum: None,
            asset_type: "IMAGE".into(),
            is_trashed: true,
            is_favorite: false,
            rating: None,
            description: None,
            width: Some(2000),
            height: Some(1500),
            make: None,
            model: None,
            lens_model: None,
            date_time_original: Some(1_700_000_200.0),
            time_zone: None,
            iso: None,
            f_number: None,
            exposure_time_s: None,
            focal_length_mm: None,
            duration_ms: None,
            file_created_at: 1_700_000_200.0,
            file_modified_at: 1_700_000_200.0,
            updated_at: 1_700_000_200.0,
            file_key: None,
            visibility: Some("timeline".into()),
        },
    ])
    .expect("assets");
    lib.upsert_immich_album(&mirume_db::ImmichAlbumRecord {
        id: "alb-1".into(),
        account_id: "acc-uuid-1".into(),
        name: "Kyoto".into(),
        owner_user_id: "user-1".into(),
        owner_name: "Marco".into(),
        role: "owner".into(),
        is_shared: false,
        asset_count: 1,
        updated_at: 1_700_000_100.0,
        last_modified_asset_at: Some(1_700_000_100.0),
    })
    .expect("album");
    lib.set_immich_album_assets("alb-1", &["immich-asset-live-1".into()]).expect("album members");

    let snap = read_snapshot_with_project(&lib, &thumbs, None, None);
    assert!(snap.immich_connected);
    assert_eq!(snap.immich_remote_items.len(), 2);
    assert_eq!(snap.immich_remote_asset_ids.len(), 2);

    let filter = GridFilter::default();
    // Local `AllMedia` stays empty (remote-only Immich items don't pollute local folders).
    let (all_local, _) = filter_and_sort_items(&snap, &SidebarScope::AllMedia, &filter);
    assert!(all_local.is_empty());

    // `ImmichAll` and `ImmichAlbum("alb-1")` show the live remote asset!
    let (immich_all, _) = filter_and_sort_items(&snap, &SidebarScope::ImmichAll, &filter);
    assert_eq!(immich_all.len(), 1);
    assert_eq!(
        snap.immich_remote_asset_ids.get(&immich_all[0].key).map(String::as_str),
        Some("immich-asset-live-1")
    );

    let (immich_alb, _) = filter_and_sort_items(&snap, &SidebarScope::ImmichAlbum("alb-1".into()), &filter);
    assert_eq!(immich_alb.len(), 1);
    assert_eq!(immich_alb[0].key, immich_all[0].key);

    // `ImmichBin` shows the trashed remote asset!
    let (immich_bin, _) = filter_and_sort_items(&snap, &SidebarScope::ImmichBin, &filter);
    assert_eq!(immich_bin.len(), 1);
    assert_eq!(
        snap.immich_remote_asset_ids.get(&immich_bin[0].key).map(String::as_str),
        Some("immich-asset-bin-1")
    );

    // Adding a newer empty `"default"` ("Immich") row must NOT shadow the real synced account!
    lib.upsert_immich_account(&mirume_db::ImmichAccountRecord {
        id: "default".into(),
        server_url: "https://photos.example.com".into(),
        user_id: String::new(),
        display_name: "Immich".into(),
        is_admin: false,
        last_sync_at: None,
        last_asset_updated_at: None,
    })
    .expect("default account");
    let primary = primary_immich_account(&lib).expect("primary account");
    assert_eq!(primary.id, "acc-uuid-1");
}

#[test]
fn in_memory_root_removal_triage_patch_and_persisted_selection_cap() {
    let lib = Library::open_in_memory().expect("db");
    let thumbs = ThumbnailStore::open_in_memory().expect("thumbs");
    let vol = mirume_fsio::Volume {
        id: "vol-1".into(),
        mount_point: PathBuf::from("/"),
        is_local: true,
        fs_type: "apfs".into(),
    };
    let r1 = lib.add_root("/shoot-one", &vol).expect("r1");
    let r2 = lib.add_root("/shoot-two", &vol).expect("r2");
    let k1 = lib
        .apply_listing(
            r1.key,
            &vol.id,
            &[
                mirume_core::ObservedFile { rel: "a.jpg".into(), kind: MediaKind::Image, size: 10, modified: Some(1.0) },
                mirume_core::ObservedFile { rel: "b.jpg".into(), kind: MediaKind::Image, size: 20, modified: Some(2.0) },
            ],
            &[],
        )
        .expect("k1");
    let k2 = lib
        .apply_listing(
            r2.key,
            &vol.id,
            &[mirume_core::ObservedFile { rel: "c.jpg".into(), kind: MediaKind::Image, size: 30, modified: Some(3.0) }],
            &[],
        )
        .expect("k2");

    let mut snap = read_snapshot_with_project(&lib, &thumbs, None, None);
    assert_eq!(snap.items.len(), 3);
    assert_eq!(snap.sidebar_data.all_count, 3);
    assert_eq!(snap.sidebar_data.roots.len(), 2);

    // Instant in-memory triage patch updates rating + bin counts without reloading SQLite.
    snap.patch_triage_in_memory(&[TriagePatch {
        item_key: k2[0],
        rating: Some(5),
        is_rejected: false,
        label: Some("Green".into()),
        is_binned: true,
    }]);
    let patched = snap.item_by_key(k2[0]).expect("item_by_key");
    assert_eq!(patched.rating, Some(5));
    assert_eq!(patched.label.as_deref(), Some("Green"));
    assert!(patched.is_binned);
    assert_eq!(snap.sidebar_data.binned_count, 1);
    assert_eq!(snap.sidebar_data.all_count, 2);

    // Instant in-memory root removal hides r1 immediately while keeping r2 intact.
    snap.remove_root_in_memory(r1.key);
    assert_eq!(snap.items.len(), 1);
    assert!(snap.item_by_key(k1[0]).is_none());
    assert!(snap.item_by_key(k2[0]).is_some());
    assert_eq!(snap.sidebar_data.roots.len(), 1);
    assert_eq!(snap.sidebar_data.roots[0].key, r2.key);

    // Workspace persistence caps huge multi-selections (e.g. Cmd+A on 300k items) to 64 keys.
    let mut ws = WorkspaceManager::new(WorkspaceTab::new(1, SidebarScope::AllMedia));
    ws.active_tab_mut().selected_key = Some(999);
    ws.active_tab_mut().selected_keys = (1..=500).collect();
    let persisted = ws.to_persisted();
    let saved_keys = match &persisted.root {
        PaneNode::Leaf { tabs, .. } => &tabs[0].selected_keys,
        PaneNode::Split { .. } => panic!("expected leaf"),
    };
    assert_eq!(saved_keys.len(), 64);
    assert!(saved_keys.contains(&999), "primary selected_key must be preserved in persisted cap");
}

/// Timing harness for the culling and search hot path on a 300k-item library.
/// Run with `cargo test -p mirume-app --release -- --ignored --nocapture refilter_bench`.
mod refilter_bench {
    use super::*;
    use std::time::Instant;

    fn big_snapshot(n: i64) -> LibrarySnapshot {
        let items: Vec<SessionItem> = (0..n)
            .map(|key| SessionItem {
                key,
                root_key: 1,
                path: PathBuf::from(format!("/Volumes/NAS/Photos/2026/{:03}/IMG_{key:07}.ARW", key / 500)),
                rel_path: format!("2026/{:03}/IMG_{key:07}.ARW", key / 500),
                kind: MediaKind::Raw,
                size: 24_000_000 + (key as u64 % 1000),
                modified: None,
                // Scan order roughly follows capture time, with local shuffles (bursts, two cameras).
                modified_secs: Some(1_700_000_000.0 + (key * 10) as f64 + ((key * 7919) % 97) as f64),
                pixel_size: Some((6000, 4000)),
                orientation: Some(1),
                rating: (key % 7 == 0).then_some(3),
                is_rejected: false,
                label: (key % 11 == 0).then(|| "red".to_owned()),
                camera_make: Some("SONY".into()),
                camera_model: Some("ILCE-7M4".into()),
                has_edit: false,
                has_note: false,
                is_binned: false,
                duration_seconds: None,
            })
            .collect();
        let mut snap = LibrarySnapshot { items: Arc::from(items), ..Default::default() };
        snap.rebuild_key_index();
        snap
    }

    /// The in-place culling path decides membership with `ItemPredicate::passes`; it must agree
    /// with the full refilter for every scope and filter, or a rating change could leave a stale grid.
    #[test]
    fn item_predicate_agrees_with_full_refilter() {
        let mut snap = big_snapshot(3_000);
        for it in snap.items_mut_slice().iter_mut() {
            it.is_binned = it.key % 13 == 0;
            it.is_rejected = it.key % 17 == 0;
            if it.key % 5 == 0 {
                it.camera_model = None;
            }
        }
        snap.rebuild_key_index();
        let scopes = [
            SidebarScope::AllMedia,
            SidebarScope::Bin,
            SidebarScope::Root(1),
            SidebarScope::Folder { root_key: 1, rel_prefix: "2026/003".into() },
            SidebarScope::Folder { root_key: 1, rel_prefix: "2026/003/".into() },
            SidebarScope::Camera("ILCE-7M4".into()),
            SidebarScope::UnknownCamera,
        ];
        let filters = [
            GridFilter::default(),
            GridFilter { rating: RatingFilter::AtLeast(3), ..Default::default() },
            GridFilter { rating: RatingFilter::Unrated, hide_rejected: true, ..Default::default() },
            GridFilter { rating: RatingFilter::RejectedOnly, ..Default::default() },
            GridFilter { labels: vec!["Red".into()], ..Default::default() },
            GridFilter { search: "IMG_00012".into(), ..Default::default() },
            GridFilter { search: "2026/004".into(), sort: SortMode::Rating, ..Default::default() },
        ];
        for scope in &scopes {
            for filter in &filters {
                let (full, _) = filter_and_sort_items_multi(&snap, scope, &[], filter);
                let mut full_keys: Vec<i64> = full.iter().map(|i| i.key).collect();
                full_keys.sort_unstable();
                let pred = ItemPredicate::new(scope, &[], filter);
                let pred_keys: Vec<i64> =
                    snap.items.iter().filter(|it| pred.passes(&snap, it)).map(|it| it.key).collect();
                assert_eq!(full_keys, pred_keys, "{scope:?} {filter:?}");
            }
        }
        // Folder scope with Windows separators and a sibling that only shares the prefix.
        assert!(rel_under_prefix("2026\\003\\a.jpg", "2026/003"));
        assert!(rel_under_prefix("2026/003", "2026/003/"));
        assert!(!rel_under_prefix("2026/0030/a.jpg", "2026/003"));
        assert!(contains_ascii_ci("2026/IMG_0001.ARW", "img_0001"));
        assert!(!contains_ascii_ci("IMG", "img_"));
    }

    #[test]
    fn raw_jpg_pair_expands_contiguously_with_rails_when_either_half_edited() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::open_in_memory().unwrap();
        let thumbs = ThumbnailStore::open_in_memory().unwrap();
        let vol = mirume_fsio::Volume {
            id: "vol-pair".into(),
            mount_point: dir.path().to_path_buf(),
            is_local: true,
            fs_type: "apfs".into(),
        };
        let root_path = dir.path().join("Photos");
        let root = lib.add_root(&root_path.to_string_lossy(), &vol).unwrap();

        let t_earlier = 1_700_000_000.0;
        let t_pair = 1_700_050_000.0;
        let t_later = 1_700_100_000.0;
        let inserted = lib
            .apply_listing(
                root.key,
                &vol.id,
                &[
                    mirume_core::ObservedFile {
                        rel: "Day1/A_BEFORE.JPG".into(),
                        kind: MediaKind::Image,
                        size: 12_000_000,
                        modified: Some(t_earlier),
                    },
                    mirume_core::ObservedFile {
                        rel: "Day1/DSC0001.JPG".into(),
                        kind: MediaKind::Image,
                        size: 4_000_000,
                        modified: Some(t_pair + 2.0),
                    },
                    mirume_core::ObservedFile {
                        rel: "Day1/DSC0001.ARW".into(),
                        kind: MediaKind::Raw,
                        size: 48_000_000,
                        modified: Some(t_pair),
                    },
                    mirume_core::ObservedFile {
                        rel: "Day1/Z_AFTER.JPG".into(),
                        kind: MediaKind::Image,
                        size: 15_000_000,
                        modified: Some(t_later),
                    },
                ],
                &[],
            )
            .unwrap();
        let before_key = inserted[0];
        let jpg_key = inserted[1];
        let raw_key = inserted[2];
        let after_key = inserted[3];

        // (a) Unedited pair collapses: companion JPEG is omitted, RAW gets no rail.
        let snap_unedited = read_snapshot(&lib, &thumbs, None);
        assert_eq!(snap_unedited.items.len(), 3);
        assert!(!snap_unedited.items.iter().any(|it| it.key == jpg_key));
        assert!(snap_unedited.raw_jpg_paired_keys.contains(&raw_key));
        assert!(snap_unedited.expanded_pair_anchor.is_empty());
        assert_eq!(snap_unedited.copy_group_positions.get(&raw_key), None);

        // (b) Edited RAW expands pair contiguously with CopyRailRole rails across all sort modes!
        let edited_recipe = EditRecipe {
            exposure: Some(mirume_develop::Exposure { exposure: 0.75, ..Default::default() }),
            ..Default::default()
        };
        let recipe_bytes = edited_recipe.canonical_json_bytes().unwrap();
        let recipe_hash = edited_recipe.content_hash();
        lib.set_file_edit(raw_key, &recipe_bytes, &recipe_hash).unwrap();

        let snap_raw_edited = read_snapshot(&lib, &thumbs, None);
        assert_eq!(snap_raw_edited.items.len(), 4);
        assert!(snap_raw_edited.items.iter().any(|it| it.key == raw_key));
        assert!(snap_raw_edited.items.iter().any(|it| it.key == jpg_key));
        assert_eq!(snap_raw_edited.expanded_pair_anchor.get(&jpg_key), Some(&raw_key));
        assert_eq!(snap_raw_edited.copy_group_positions.get(&raw_key), Some(&CopyRailRole::Leading));
        assert_eq!(snap_raw_edited.copy_group_positions.get(&jpg_key), Some(&CopyRailRole::Trailing));
        assert_eq!(snap_raw_edited.edit_recipe_hashes.get(&raw_key).map(String::as_str), Some(recipe_hash.as_str()));

        for sort in [SortMode::DateOldest, SortMode::DateNewest, SortMode::Filename, SortMode::Size, SortMode::Rating] {
            let filter = GridFilter { sort, ..Default::default() };
            let (sorted, _) = filter_and_sort_items(&snap_raw_edited, &SidebarScope::AllMedia, &filter);
            let keys: Vec<i64> = sorted.iter().map(|it| it.key).collect();
            let raw_pos = keys.iter().position(|&k| k == raw_key).expect("RAW present");
            let jpg_pos = keys.iter().position(|&k| k == jpg_key).expect("JPG present");
            assert_eq!(jpg_pos, raw_pos + 1, "RAW and JPG must stay contiguous under {sort:?}: {keys:?}");
            let roles = compute_visible_copy_rail_roles(&snap_raw_edited, &sorted);
            assert_eq!(roles.get(&raw_key), Some(&CopyRailRole::Leading), "{sort:?}");
            assert_eq!(roles.get(&jpg_key), Some(&CopyRailRole::Trailing), "{sort:?}");
            assert_eq!(roles.get(&before_key), None);
            assert_eq!(roles.get(&after_key), None);
        }

        // (c) Clear RAW edit and edit ONLY the JPEG half -> pair also expands contiguously with rails!
        lib.delete_file_edit(raw_key).unwrap();
        lib.set_file_edit(jpg_key, &recipe_bytes, &recipe_hash).unwrap();

        let snap_jpg_edited = read_snapshot(&lib, &thumbs, None);
        assert_eq!(snap_jpg_edited.items.len(), 4);
        assert_eq!(snap_jpg_edited.expanded_pair_anchor.get(&jpg_key), Some(&raw_key));
        assert_eq!(snap_jpg_edited.copy_group_positions.get(&raw_key), Some(&CopyRailRole::Leading));
        assert_eq!(snap_jpg_edited.copy_group_positions.get(&jpg_key), Some(&CopyRailRole::Trailing));

        // Even under Size sort (where RAW=48MB, Z_AFTER=15MB, A_BEFORE=12MB, JPG=4MB),
        // the expanded JPEG stays anchored immediately after its RAW!
        let (by_size, _) = filter_and_sort_items(
            &snap_jpg_edited,
            &SidebarScope::AllMedia,
            &GridFilter { sort: SortMode::Size, ..Default::default() },
        );
        let size_keys: Vec<i64> = by_size.iter().map(|it| it.key).collect();
        assert_eq!(size_keys, vec![raw_key, jpg_key, after_key, before_key]);
        let size_roles = compute_visible_copy_rail_roles(&snap_jpg_edited, &by_size);
        assert_eq!(size_roles.get(&raw_key), Some(&CopyRailRole::Leading));
        assert_eq!(size_roles.get(&jpg_key), Some(&CopyRailRole::Trailing));
    }

    #[test]
    fn select_all_bin_restore_and_empty_bin_include_collapsed_raw_jpeg_companions_and_vcs() {
        use mirume_core::ObservedFile;
        use mirume_db::Library;
        use mirume_media::ThumbnailStore;

        let dir = tempfile::tempdir().unwrap();
        let lib = Library::open_in_memory().unwrap();
        let thumbs = ThumbnailStore::open_in_memory().unwrap();
        let vol = mirume_fsio::Volume {
            id: "vol-bin-pairs".into(),
            mount_point: dir.path().to_path_buf(),
            is_local: true,
            fs_type: "apfs".into(),
        };
        let root = lib.add_root(&dir.path().to_string_lossy(), &vol).unwrap();

        // Mix of all variations:
        // - 2 collapsed RAW+JPEG pairs (unedited)
        // - 1 edited/expanded RAW+JPEG pair
        // - 1 standalone RAW with a virtual copy
        // - 1 standalone TIFF
        let keys = lib
            .apply_listing(
                root.key,
                &vol.id,
                &[
                    ObservedFile { rel: "P1.DNG".into(), kind: MediaKind::Raw, size: 40_000_000, modified: Some(100.0) },
                    ObservedFile { rel: "P1.JPG".into(), kind: MediaKind::Image, size: 12_000_000, modified: Some(100.0) },
                    ObservedFile { rel: "P2.RW2".into(), kind: MediaKind::Raw, size: 25_000_000, modified: Some(200.0) },
                    ObservedFile { rel: "P2.JPG".into(), kind: MediaKind::Image, size: 8_000_000, modified: Some(200.0) },
                    ObservedFile { rel: "E1.CR2".into(), kind: MediaKind::Raw, size: 30_000_000, modified: Some(300.0) },
                    ObservedFile { rel: "E1.JPG".into(), kind: MediaKind::Image, size: 9_000_000, modified: Some(300.0) },
                    ObservedFile { rel: "SOLO.ARW".into(), kind: MediaKind::Raw, size: 50_000_000, modified: Some(400.0) },
                    ObservedFile { rel: "STILL.tif".into(), kind: MediaKind::Image, size: 60_000_000, modified: Some(500.0) },
                ],
                &[],
            )
            .unwrap();
        let (p1_raw, p1_jpg, p2_raw, p2_jpg, e1_raw, e1_jpg, solo_raw, tif_key) =
            (keys[0], keys[1], keys[2], keys[3], keys[4], keys[5], keys[6], keys[7]);

        // Edit E1.CR2 so E1 expands into 2 visible tiles; add a VC on SOLO.ARW.
        let edit_recipe = mirume_develop::EditRecipe {
            exposure: Some(mirume_develop::Exposure { exposure: 1.0, ..Default::default() }),
            ..Default::default()
        };
        lib.set_file_edit(e1_raw, &edit_recipe.canonical_json_bytes().unwrap(), &edit_recipe.content_hash())
            .unwrap();
        let vc = lib.create_virtual_copy(solo_raw, None, None).unwrap();

        let snap0 = read_snapshot(&lib, &thumbs, None);
        // Visible in All Media: P1(collapsed), P2(collapsed), E1.CR2, E1.JPG, SOLO, SOLO VC, STILL = 7 tiles.
        assert_eq!(snap0.sidebar_data.all_count, 7);
        assert_eq!(snap0.sidebar_data.binned_count, 0);
        assert_eq!(snap0.collapsed_raw_to_jpeg.len(), 2);
        assert_eq!(snap0.collapsed_raw_to_jpeg.get(&p1_raw).map(|c| c.key), Some(p1_jpg));
        assert_eq!(snap0.collapsed_raw_to_jpeg.get(&p2_raw).map(|c| c.key), Some(p2_jpg));
        assert!(!snap0.collapsed_raw_to_jpeg.contains_key(&e1_raw), "edited/expanded pair must not be in collapsed map");
        assert_eq!(snap0.collapsed_jpeg_by_key(p1_jpg).map(|c| c.key), Some(p1_jpg));

        // Simulate Cmd+A -> Cmd+Backspace (expand collapsed companions on all visible All Media items).
        let (all_visible, _) = filter_and_sort_items(&snap0, &SidebarScope::AllMedia, &GridFilter::default());
        assert_eq!(all_visible.len(), 7);
        let mut masters_to_bin = Vec::new();
        let mut copies_to_bin = Vec::new();
        for it in &all_visible {
            match snap0.resolve_item_target(it.key) {
                (_, Some(cid), _) => copies_to_bin.push((cid.to_owned(), None, false, None, true)),
                (mk, None, _) => {
                    masters_to_bin.push((mk, None, false, None, true));
                    if let Some(comp) = snap0.collapsed_raw_to_jpeg.get(&mk) {
                        masters_to_bin.push((comp.key, None, false, None, true));
                    }
                }
            }
        }
        let m_refs: Vec<mirume_db::MasterTriageBatchEntry<'_>> =
            masters_to_bin.iter().map(|(k, r, rej, l, b)| (*k, *r, *rej, *l, *b)).collect();
        let c_refs: Vec<mirume_db::CopyTriageBatchEntry<'_>> =
            copies_to_bin.iter().map(|(c, r, rej, l, b)| (c.as_str(), *r, *rej, *l, *b)).collect();
        lib.set_triage_batch(&m_refs, &c_refs).unwrap();

        // Reload snapshot: All Media MUST have 0 items (no orphaned JPEGs popping out!), Bin MUST have 7.
        let snap_binned = read_snapshot(&lib, &thumbs, None);
        assert_eq!(snap_binned.sidebar_data.all_count, 0, "no companion JPEGs may remain in All Media");
        assert_eq!(snap_binned.sidebar_data.binned_count, 7);
        let (all_after, _) = filter_and_sort_items(&snap_binned, &SidebarScope::AllMedia, &GridFilter::default());
        assert!(all_after.is_empty());
        let (bin_after, _) = filter_and_sort_items(&snap_binned, &SidebarScope::Bin, &GridFilter::default());
        assert_eq!(bin_after.len(), 7);
        // Collapsed companions are STILL tracked in Bin so Empty Bin & Restore cover all 8 master files + 1 VC!
        assert_eq!(snap_binned.collapsed_raw_to_jpeg.len(), 2);
        assert!(snap_binned.collapsed_raw_to_jpeg[&p1_raw].is_binned);
        assert!(snap_binned.collapsed_raw_to_jpeg[&p2_raw].is_binned);

        // Verify Empty Bin target resolution collects ALL 8 master files + 1 virtual copy.
        let mut empty_masters: HashSet<i64> = HashSet::new();
        let mut empty_copies: HashSet<String> = HashSet::new();
        for it in snap_binned.items.iter().filter(|it| it.is_binned) {
            match snap_binned.resolve_item_target(it.key) {
                (_, Some(cid), _) => {
                    empty_copies.insert(cid.to_owned());
                }
                (mk, None, _) => {
                    empty_masters.insert(mk);
                    if let Some(comp) = snap_binned.collapsed_raw_to_jpeg.get(&mk) {
                        empty_masters.insert(comp.key);
                    }
                }
            }
        }
        assert_eq!(
            empty_masters,
            HashSet::from([p1_raw, p1_jpg, p2_raw, p2_jpg, e1_raw, e1_jpg, solo_raw, tif_key])
        );
        assert_eq!(empty_copies, HashSet::from([vc.id]));
    }

    #[test]
    #[ignore = "timing harness, run explicitly in release"]
    fn refilter_bench() {
        let snap = big_snapshot(300_000);
        for (name, filter) in [
            ("all, date newest", GridFilter { sort: SortMode::DateNewest, ..Default::default() }),
            ("all, rating sort", GridFilter { sort: SortMode::Rating, ..Default::default() }),
            ("search 'img_01'", GridFilter { search: "img_01".into(), ..Default::default() }),
        ] {
            let mut best = f64::MAX;
            for _ in 0..5 {
                let t = Instant::now();
                let (items, _) = filter_and_sort_items_multi(&snap, &SidebarScope::AllMedia, &[], &filter);
                let roles = compute_visible_copy_rail_roles(&snap, &items);
                std::hint::black_box((&items, &roles));
                best = best.min(t.elapsed().as_secs_f64() * 1000.0);
            }
            println!("refilter_bench {name}: {best:.1} ms (best of 5)");
        }
    }
}
