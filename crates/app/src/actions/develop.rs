use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use mirume_core::MediaKind;
use mirume_develop::lut::LutResolver;
use mirume_develop::masks::ExternalMaskProvider;
use mirume_develop::{AiSelection, EditRecipe, FacePart, FaceRegion, MaskComponent, MaskLayer, MaskShape, SwiftMask};
use mirume_ml::Rgba8ImageView;
use mirume_session::{SessionAiMaskKind, estimate_auto_straighten_for_pixels, estimate_auto_wb_relative, pick_white_balance_at_relative, sample_color_range_at, solve_auto_light_for_pixels};
use mirume_ui::chrome::{Action, AiMaskRequestKind, InspectorFace, OverlayTool, PasteEditsState};
use winit::window::WindowId;

use crate::App;
use crate::events::UserEvent;
#[cfg(target_os = "macos")]
use crate::mac;
use crate::wave3_actions::{
    apply_brush_dab_to_recipe, apply_lut_to_recipe, apply_retouch_dab_to_recipe, decode_image_bytes_srgb,
    decode_image_file_srgb, decode_item_pixels, ensure_mask_layers_in_recipe, ensure_retouch_layer_in_recipe,
    persist_imported_user_lut, pick_skin_tone_at, sample_luminance_range_at, set_ai_mask_component_on_recipe,
    set_color_range_on_recipe, set_luminance_range_on_recipe,
};
use crate::window::Win;
use crate::workers::{CapturedThumbJob, LiveThumbJob, mark_own_write};
use crate::workspace::apply_selective_paste;

impl App {
    pub(crate) fn handle_develop_action(&mut self, id: WindowId, action: Action, hover_preview_requested: &mut bool) {
        match action {
            // ---- Develop, Solvers, AI Masks, LookMatch, LUTs, History, Copy/Paste, Snapshots, Styles, Virtual Copies ----
            Action::DevelopPreview { recipe, wb_dragging } => {
                let mut should_submit_live = false;
                if let Some(win) = self.windows.get_mut(&id)
                    && let Some(edit) = &mut win.active_edit
                {
                    edit.recipe = recipe.clone();
                    win.last_preview_dragging = wb_dragging;
                    win.viewer.set_recipe(recipe, wb_dragging);
                    win.dirty = true;
                    should_submit_live = !(win.uses_gpu_viewer_for_selected() && wb_dragging);
                }
                if should_submit_live {
                    self.submit_live_preview_for_window(id);
                }
            }

            Action::DevelopCommit(recipe) => {
                let lib = Arc::clone(&self.library);
                let mut edited: Option<(i64, EditRecipe)> = None;
                if let Some(win) = self.windows.get_mut(&id) {
                    let prev_layer_counts = win.active_edit.as_ref().map(|e| {
                        let layers = e.recipe.effective_mask_layers();
                        let comps: usize = layers.iter().map(|l| l.mask.components.len()).sum();
                        (layers.len(), comps)
                    });
                    let next_layers = recipe.effective_mask_layers();
                    let next_layer_count = next_layers.len();
                    let next_comp_count: usize = next_layers.iter().map(|l| l.mask.components.len()).sum();
                    if win.commit_recipe(&lib, recipe).is_some() {
                        if let Some((prev_l, prev_c)) = prev_layer_counts {
                            if prev_l > next_layer_count {
                                win.ui.push_toast(self.tr.t("toast-deleted-layer"));
                            } else if prev_l == next_layer_count && prev_c > next_comp_count {
                                win.ui.push_toast(self.tr.t("toast-removed-mask"));
                            }
                        }
                        edited = win.active_edit.as_ref().map(|e| (e.item_key, e.recipe.clone()));
                    }
                }
                // Keep both the edit badge and `edit_recipe_hashes` in sync immediately so
                // returning to Grid never triggers a stale re-seed before DbWriter settles.
                if let Some((item_key, committed_recipe)) = edited {
                    self.sync_committed_edit_to_snapshot(item_key, &committed_recipe);
                }
            }

            Action::DevelopUndo => {
                let lib = Arc::clone(&self.library);
                if let Some(win) = self.windows.get_mut(&id) {
                    win.undo_edit(&lib);
                }
            }

            Action::DevelopRedo => {
                let lib = Arc::clone(&self.library);
                if let Some(win) = self.windows.get_mut(&id) {
                    win.redo_edit(&lib);
                }
            }

            Action::DevelopJumpHistory(index) => {
                let lib = Arc::clone(&self.library);
                if let Some(win) = self.windows.get_mut(&id) {
                    win.jump_edit_history(&lib, index);
                }
            }

            Action::DevelopReset => {
                let lib = Arc::clone(&self.library);
                if let Some(win) = self.windows.get_mut(&id)
                    && win.commit_recipe(&lib, EditRecipe::default()).is_some()
                {
                    win.ui.push_toast(self.tr.t("toast-reset-edits"));
                }
            }

            Action::DevelopSyncToSelected => {
                let (src_opt, sel_count) = self
                    .windows
                    .get(&id)
                    .map(|win| {
                        (
                            win.active_edit.as_ref().map(|e| e.recipe.normalized()),
                            win.selected_file_keys().len().max(1),
                        )
                    })
                    .unwrap_or((None, 0));
                if let Some(src) = src_opt {
                    self.apply_recipe_to_window_selection(id, |_, _| src.clone());
                    let msg = if sel_count > 1 {
                        self.tr.count("toast-synced-edits-many", sel_count)
                    } else {
                        self.tr.t("toast-synced-edits")
                    };
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ui.push_toast(msg);
                        win.dirty = true;
                    }
                }
            }

            Action::AutoLight => self.run_auto_light(id),

            Action::AutoWhiteBalance => self.run_auto_wb(id),

            Action::AutoStraighten => self.run_auto_straighten(id),

            Action::PickWhiteBalanceAt(pt) => self.run_pick_wb(id, pt),

            Action::SampleColorRangeAt { layer_idx, component_idx, point } => {
                self.run_sample_color_range(id, layer_idx, component_idx, point);
            }

            Action::SampleLuminanceRangeAt { layer_idx, component_idx, point } => {
                self.run_sample_luminance_range(id, layer_idx, component_idx, point);
            }

            Action::RequestAiMask { layer_idx, component_idx, kind } => {
                self.run_request_ai_mask(id, layer_idx, component_idx, kind);
            }

            Action::SetPortraitSliders { sliders, commit } => {
                self.ensure_portrait_face_masks_for_window(id);
                let lib = Arc::clone(&self.library);
                let mut live_updated = false;
                if let Some(win) = self.windows.get_mut(&id)
                    && let Some(edit) = &win.active_edit
                {
                    let mut recipe = edit.recipe.clone();
                    let face = win.ui.selected_face_idx.map(|i| i as i32);
                    sliders.sync_into_recipe(&mut recipe, face);
                    if commit {
                        win.commit_recipe(&lib, recipe);
                    } else if let Some(edit_mut) = &mut win.active_edit {
                        edit_mut.recipe = recipe.clone();
                        win.viewer.set_recipe(recipe, false);
                        win.dirty = true;
                        live_updated = true;
                    }
                }
                if live_updated {
                    self.submit_live_preview_for_window(id);
                }
            }

            Action::BrushDab { layer_idx, component_idx, point, radius, hardness, flow, pressure, erase, finished } => {
                #[cfg(target_os = "macos")]
                let effective_pressure = {
                    let p = mac::current_event_pressure();
                    if (p - 1.0).abs() > 0.01 { p } else { pressure }
                };
                #[cfg(not(target_os = "macos"))]
                let effective_pressure = pressure;

                let lib = Arc::clone(&self.library);
                if let Some(win) = self.windows.get_mut(&id)
                    && let Some(edit) = &win.active_edit
                {
                    let mut recipe = edit.recipe.clone();
                    let start_new = !win.active_brush_stroke_open;
                    let p_sizes = win.ui.brush_pressure_sizes;
                    let p_flows = win.ui.brush_pressure_flows;
                    if matches!(win.ui.overlay_tool, OverlayTool::Heal | OverlayTool::Clone) {
                        let is_clone = win.ui.overlay_tool == OverlayTool::Clone;
                        let retouch_idx = apply_retouch_dab_to_recipe(
                            &mut recipe,
                            layer_idx,
                            component_idx,
                            point,
                            radius,
                            hardness,
                            flow,
                            effective_pressure,
                            erase,
                            start_new,
                            is_clone,
                        );
                        win.ui.active_layer_idx = Some(retouch_idx);
                        win.ui.active_component_idx = 0;
                    } else {
                        let (res_l, res_c) = apply_brush_dab_to_recipe(
                            &mut recipe,
                            layer_idx,
                            component_idx,
                            point,
                            radius,
                            hardness,
                            flow,
                            effective_pressure,
                            erase,
                            start_new,
                            p_sizes,
                            p_flows,
                        );
                        win.ui.active_layer_idx = Some(res_l);
                        win.ui.active_component_idx = res_c;
                    }
                    win.active_brush_stroke_open = !finished;
                    if finished {
                        win.commit_recipe(&lib, recipe);
                    } else if let Some(edit_mut) = &mut win.active_edit {
                        edit_mut.recipe = recipe.clone();
                        win.viewer.set_recipe(recipe, true);
                        win.dirty = true;
                    }
                }
            }

            Action::PickLutFile { slot_idx } => {
                if let Some(file) = rfd::FileDialog::new()
                    .set_title("Choose 3D LUT (.cube)")
                    .add_filter("3D LUT", &["cube"])
                    .pick_file()
                {
                    match self.import_user_lut(&file) {
                        Ok((name, digest)) => {
                            let lib = Arc::clone(&self.library);
                            if let Some(win) = self.windows.get_mut(&id)
                                && let Some(edit) = &win.active_edit
                            {
                                let mut recipe = edit.recipe.clone();
                                apply_lut_to_recipe(&mut recipe, slot_idx, name, digest);
                                win.commit_recipe(&lib, recipe);
                            }
                        }
                        Err(e) => eprintln!("mirume: load LUT {}: {e}", file.display()),
                    }
                }
            }

            Action::ApplyBundledFilmLut { slot_idx, lut_id } => {
                if let Some(meta) = self
                    .film_luts_ui
                    .iter()
                    .chain(self.user_luts_ui.iter())
                    .find(|l| l.id == lut_id)
                    .cloned()
                {
                    let lib = Arc::clone(&self.library);
                    if let Some(win) = self.windows.get_mut(&id)
                        && let Some(edit) = &win.active_edit
                    {
                        let mut recipe = edit.recipe.clone();
                        apply_lut_to_recipe(&mut recipe, slot_idx, meta.name, meta.id);
                        win.commit_recipe(&lib, recipe);
                    }
                }
            }

            Action::HoverPreviewRecipe(opt_recipe) => {
                if let Some(preview_recipe) = opt_recipe {
                    *hover_preview_requested = true;
                    if let Some(win) = self.windows.get_mut(&id) {
                        let h = preview_recipe.content_hash();
                        if win.last_hover_preview_hash.as_deref() != Some(h.as_str()) {
                            win.viewer.set_recipe(preview_recipe, false);
                            win.hover_preview_active = true;
                            win.last_hover_preview_hash = Some(h);
                            win.dirty = true;
                        }
                    }
                }
            }

            Action::HoverPreviewBundledLut { slot_idx, lut_id } => {
                if let Some(lut_id) = lut_id
                    && let Some(meta) = self
                        .film_luts_ui
                        .iter()
                        .chain(self.user_luts_ui.iter())
                        .find(|l| l.id == lut_id)
                        .cloned()
                {
                    *hover_preview_requested = true;
                    if let Some(win) = self.windows.get_mut(&id)
                        && let Some(edit) = &win.active_edit
                    {
                        let mut preview = edit.recipe.clone();
                        apply_lut_to_recipe(&mut preview, slot_idx, meta.name, meta.id);
                        let h = preview.content_hash();
                        if win.last_hover_preview_hash.as_deref() != Some(h.as_str()) {
                            win.viewer.set_recipe(preview, false);
                            win.hover_preview_active = true;
                            win.last_hover_preview_hash = Some(h);
                            win.dirty = true;
                        }
                    }
                }
            }

            Action::PickLookMatchReferenceImage => {
                if let Some(file) = rfd::FileDialog::new()
                    .set_title("Choose Reference Image")
                    .add_filter("Images", &["jpg", "jpeg", "png", "tif", "tiff", "heic", "webp"])
                    .pick_file()
                {
                    self.load_look_reference_from_file(id, &file);
                }
            }

            Action::ApplyLookMatchTake(take) => self.run_apply_look_match_take(id, take),

            Action::SaveReferenceLook(name) => {
                let trimmed = name.trim().to_owned();
                let profile = self
                    .windows
                    .get(&id)
                    .and_then(|w| w.active_look_profile.as_ref().map(|(_, p)| p.clone()));
                if !trimmed.is_empty()
                    && let Some(prof) = profile
                {
                    let handles = self.session_handles.clone();
                    let proxy = self.proxy.clone();
                    let _ = std::thread::Builder::new().name("mirume-save-ref-look".into()).spawn(move || {
                        if let Err(e) = handles.save_reference_look(
                            &trimmed,
                            &prof,
                            mirume_develop::look_match::LookMatchTake::Balanced,
                        ) {
                            eprintln!("mirume: save_reference_look: {e}");
                        }
                        let _ = proxy.send_event(UserEvent::ReferenceLooksUpdated);
                    });
                }
            }

            Action::ApplySavedReferenceLook { id: look_id, take } => {
                let loaded = (|| {
                    let meta = self
                        .session_handles
                        .saved_reference_looks()
                        .into_iter()
                        .find(|l| l.id == look_id)?;
                    let prof = self.session_handles.load_reference_look_profile(&look_id)?;
                    Some((meta.name, prof))
                })();
                if let Some((name, prof)) = loaded {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.active_look_profile = Some((name, prof));
                    }
                    self.run_apply_look_match_take(id, take);
                }
            }

            Action::DeleteSavedReferenceLook(look_id) => {
                self.reference_looks_ui.retain(|l| l.id != look_id);
                let handles = self.session_handles.clone();
                let proxy = self.proxy.clone();
                let _ = std::thread::Builder::new().name("mirume-del-ref-look".into()).spawn(move || {
                    let _ = handles.delete_reference_look(&look_id);
                    let _ = proxy.send_event(UserEvent::ReferenceLooksUpdated);
                });
                self.mark_all_dirty();
            }

            Action::CopyEdits => {
                if let Some(recipe) = self
                    .windows
                    .get(&id)
                    .and_then(|w| w.active_edit.as_ref().map(|e| e.recipe.normalized()))
                {
                    self.copied_recipe = Some(recipe);
                    let msg = self.tr.t("toast-copied-edits");
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ui.push_toast(msg);
                    }
                    self.mark_all_dirty();
                }
            }

            Action::PasteEditsAll => {
                if let Some(src) = self.copied_recipe.clone() {
                    let sel_count = self
                        .windows
                        .get(&id)
                        .map_or(0, |w| w.selected_file_keys().len().max(usize::from(w.active_edit.is_some())));
                    // Safe quick-paste: exclude Crop, Rotation/Flip, Keystone, and Mask Layers
                    // by default so `⇧⌘V` never wrecks crops or painted masks across a batch.
                    let excluded = mirume_ui::state::PasteToolGroup::Crop.bit()
                        | mirume_ui::state::PasteToolGroup::RotationFlip.bit()
                        | mirume_ui::state::PasteToolGroup::Keystone.bit()
                        | mirume_ui::state::PasteToolGroup::MaskLayers.bit();
                    let safe_opts = PasteEditsState {
                        use_tool_mask: true,
                        tool_mask: mirume_ui::state::PasteToolGroup::ALL_MASK & !excluded,
                        ..PasteEditsState::default()
                    };
                    self.apply_recipe_to_window_selection(id, |_, current| {
                        apply_selective_paste(current, &src, &safe_opts)
                    });
                    if sel_count > 0 {
                        let msg = if sel_count > 1 {
                            self.tr.count("toast-pasted-edits-many", sel_count)
                        } else {
                            self.tr.t("toast-pasted-edits")
                        };
                        if let Some(win) = self.windows.get_mut(&id) {
                            win.ui.push_toast(msg);
                            win.dirty = true;
                        }
                    }
                }
            }

            Action::PasteEditsSelective(opts) => {
                if let Some(src) = self.copied_recipe.clone() {
                    let sel_count = self
                        .windows
                        .get(&id)
                        .map_or(0, |w| w.selected_file_keys().len().max(usize::from(w.active_edit.is_some())));
                    self.apply_recipe_to_window_selection(id, |_, current| {
                        apply_selective_paste(current, &src, &opts)
                    });
                    if sel_count > 0 {
                        let msg = if sel_count > 1 {
                            self.tr.count("toast-pasted-edits-many", sel_count)
                        } else {
                            self.tr.t("toast-pasted-edits")
                        };
                        if let Some(win) = self.windows.get_mut(&id) {
                            win.ui.push_toast(msg);
                            win.dirty = true;
                        }
                    }
                }
            }

            Action::CreateSnapshot(name) => {
                let trimmed = name.trim().to_owned();
                if !trimmed.is_empty()
                    && let Some((file_key, copy_id, bytes)) = self.windows.get(&id).and_then(|w| {
                        let e = w.active_edit.as_ref()?;
                        let b = e.recipe.normalized().canonical_json_bytes().ok();
                        Some((e.file_key, e.copy_id.clone(), b))
                    })
                {
                    self.db_writer.submit(&self.library, move |lib| {
                        let _ = lib.create_edit_snapshot(file_key, copy_id.as_deref(), &trimmed, bytes.as_deref());
                    });
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.selected_meta = None;
                        win.dirty = true;
                    }
                    self.mark_all_dirty();
                }
            }

            Action::ApplySnapshot(snap_id) => {
                let lib = Arc::clone(&self.library);
                if let Some(win) = self.windows.get_mut(&id) {
                    let recipe = win
                        .selected_meta
                        .as_ref()
                        .and_then(|m| m.snapshots.iter().find(|s| s.id == snap_id))
                        .and_then(|s| s.recipe.as_deref())
                        .and_then(|b| EditRecipe::from_json_bytes(b).ok())
                        .unwrap_or_default();
                    win.commit_recipe(&lib, recipe);
                }
            }

            Action::DeleteSnapshot(snap_id) => {
                if let Some(win) = self.windows.get_mut(&id)
                    && let Some(meta) = win.selected_meta.as_mut()
                {
                    meta.snapshots.retain(|s| s.id != snap_id);
                    meta.snapshot_entries.retain(|s| s.id != snap_id);
                }
                self.db_writer.submit(&self.library, move |lib| {
                    let _ = lib.delete_edit_snapshot(&snap_id);
                });
                self.mark_all_dirty();
            }

            Action::SaveStyle(name) => {
                let trimmed = name.trim().to_owned();
                if !trimmed.is_empty()
                    && let Some(bytes) = self.windows.get(&id).and_then(|w| {
                        w.active_edit.as_ref()?.recipe.normalized().canonical_json_bytes().ok()
                    })
                {
                    let proxy = self.proxy.clone();
                    self.db_writer.submit(&self.library, move |lib| {
                        let _ = lib.create_edit_style(&trimmed, "user", &bytes);
                        let _ = proxy.send_event(UserEvent::StyleImported);
                    });
                }
            }

            Action::ApplyStyle(style_id) => {
                if let Some(style_recipe) = self
                    .snapshot
                    .styles
                    .iter()
                    .find(|s| s.id == style_id)
                    .and_then(|s| EditRecipe::from_json_bytes(&s.recipe).ok())
                {
                    // Overlay style non-destructively so target photo's Crop, WB, Geometry & Layers survive!
                    self.apply_recipe_to_window_selection(id, |_, current| current.applying_style(&style_recipe));
                }
            }

            Action::DeleteStyle(style_id) => {
                self.snapshot.styles.retain(|s| s.id != style_id);
                self.snapshot.style_entries.retain(|s| s.id != style_id);
                self.db_writer.submit(&self.library, move |lib| {
                    let _ = lib.delete_edit_style(&style_id);
                });
                self.mark_all_dirty();
                self.refresh_snapshot(None);
            }

            Action::ImportStyleFile => {
                if let Some(file) = rfd::FileDialog::new()
                    .set_title("Import Mirume Style")
                    .add_filter("Mirume Style", &["mirumestyle", "imagelancerstyle"])
                    .pick_file()
                {
                    let handles = self.session_handles.clone();
                    let proxy = self.proxy.clone();
                    let _ = std::thread::Builder::new().name("mirume-import-style".into()).spawn(move || {
                        if let Err(e) = handles.import_style_file(&file) {
                            eprintln!("mirume: import_style_file: {e}");
                        }
                        let _ = proxy.send_event(UserEvent::StyleImported);
                    });
                }
            }

            Action::ExportStyleFile(style_id) => {
                if let Some(folder) =
                    rfd::FileDialog::new().set_title("Export Mirume Style").pick_folder()
                {
                    let handles = self.session_handles.clone();
                    let _ = std::thread::Builder::new().name("mirume-export-style".into()).spawn(move || {
                        if let Err(e) = handles.export_style_file(&style_id, &folder) {
                            eprintln!("mirume: export_style_file: {e}");
                        }
                    });
                }
            }

            Action::CreateVirtualCopy => self.create_virtual_copy(id),

            Action::SelectVirtualCopy(copy_id) => {
                if let Some(win) = self.windows.get_mut(&id) {
                    let cur_master = win
                        .selected
                        .and_then(|i| win.items.get(i))
                        .map(|it| self.snapshot.master_file_key(it.key));
                    let target_tile_key = match &copy_id {
                        Some(cid) => self
                            .snapshot
                            .virtual_copy_map
                            .iter()
                            .find_map(|(&vc_key, (_, c, _))| (c == cid).then_some(vc_key)),
                        None => cur_master,
                    };
                    if let Some(tk) = target_tile_key
                        && let Some(idx) = win.items.iter().position(|it| it.key == tk)
                    {
                        win.set_selected(&self.snapshot, Some(idx), true);
                    }
                    win.active_copy_id = copy_id;
                    win.dirty = true;
                }
            }

            Action::DeleteVirtualCopy(copy_id) => {
                let reselect_info = self.windows.get(&id).and_then(|win| {
                    let cur_key = win.selected.and_then(|i| win.items.get(i)).map(|it| it.key)?;
                    let (mk, vc_cid, _) = self.snapshot.resolve_item_target(cur_key);
                    if vc_cid == Some(copy_id.as_str()) || win.active_copy_id.as_deref() == Some(copy_id.as_str()) {
                        Some((mk, win.is_viewing()))
                    } else {
                        None
                    }
                });
                if let Some((mk, _)) = reselect_info
                    && let Some(win) = self.windows.get_mut(&id)
                {
                    win.active_copy_id = None;
                    win.tab_mut().selected_key = Some(mk);
                    win.selected = win.items.iter().position(|it| it.key == mk);
                }
                let copy_id_for_db = copy_id.clone();
                self.db_writer.submit(&self.library, move |lib| {
                    let _ = lib.delete_virtual_copy(&copy_id_for_db);
                });
                self.refresh_snapshot(None);
                if let Some(win) = self.windows.get_mut(&id) {
                    if win.active_copy_id.as_deref() == Some(copy_id.as_str()) {
                        win.active_copy_id = None;
                    }
                    if let Some((mk, was_viewing)) = reselect_info
                        && let Some(idx) = win.items.iter().position(|it| it.key == mk)
                    {
                        win.set_selected(&self.snapshot, Some(idx), true);
                        if was_viewing && !win.is_split() {
                            win.tab_mut().viewing = true;
                        }
                    }
                    win.dirty = true;
                }
            }

            Action::SetCropEditing(on) => {
                if let Some(win) = self.windows.get_mut(&id) {
                    win.viewer.set_crop_editing(on);
                    win.dirty = true;
                }
            }

            Action::PickSkinToneAt(pt) => self.run_pick_skin_tone(id, pt),

            Action::DetectFacesNow => {
                self.ensure_portrait_face_masks_for_window(id);
                self.mark_all_dirty();
            }

            Action::TogglePinLut(lut_id) => {
                if let Some(pos) = self.prefs.pinned_luts.iter().position(|p| *p == lut_id) {
                    self.prefs.pinned_luts.remove(pos);
                } else {
                    self.prefs.pinned_luts.push(lut_id);
                }
                let pinned: HashSet<String> = self.prefs.pinned_luts.iter().cloned().collect();
                for win in self.windows.values_mut() {
                    win.ui.extra.pinned_luts = pinned.clone();
                    win.dirty = true;
                }
                self.save_prefs_from_focused(true);
            }

            Action::DropLookMatchReferenceImage(path) => self.load_look_reference_from_file(id, &path),

            Action::PasteLookMatchReferenceImage => self.paste_look_reference(id),

            Action::UseSelectedAsLookMatchReference => self.use_selected_as_look_reference(id),

            Action::ReorderMaskLayer { from, to } => {
                let lib = Arc::clone(&self.library);
                if let Some(win) = self.windows.get_mut(&id)
                    && let Some(edit) = &win.active_edit
                {
                    let mut recipe = edit.recipe.clone();
                    let layers = ensure_mask_layers_in_recipe(&mut recipe);
                    if from < layers.len() && to < layers.len() && from != to {
                        let layer = layers.remove(from);
                        layers.insert(to, layer);
                        win.ui.active_layer_idx = Some(to);
                        win.commit_recipe(&lib, recipe);
                    }
                }
            }

            Action::UpdateSnapshot(snap_id) => {
                let bytes = self.windows.get(&id).and_then(|w| {
                    w.active_edit.as_ref()?.recipe.normalized().canonical_json_bytes().ok()
                });
                if let Some(bytes) = bytes {
                    self.db_writer.submit(&self.library, move |lib| {
                        let _ = lib.write(|tx| {
                            tx.execute("UPDATE edit_snapshot SET recipe = ?1 WHERE id = ?2", (&bytes, &snap_id))?;
                            Ok(())
                        });
                    });
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.selected_meta = None;
                        win.dirty = true;
                    }
                    self.mark_all_dirty();
                }
            }

            Action::RenameSnapshot { id: snap_id, name } => {
                let trimmed = name.trim().to_owned();
                if !trimmed.is_empty() {
                    if let Some(win) = self.windows.get_mut(&id)
                        && let Some(meta) = win.selected_meta.as_mut()
                    {
                        for s in &mut meta.snapshots {
                            if s.id == snap_id {
                                s.name = trimmed.clone();
                            }
                        }
                        for s in &mut meta.snapshot_entries {
                            if s.id == snap_id {
                                s.name = trimmed.clone();
                            }
                        }
                    }
                    self.db_writer.submit(&self.library, move |lib| {
                        let _ = lib.write(|tx| {
                            tx.execute("UPDATE edit_snapshot SET name = ?1 WHERE id = ?2", (&trimmed, &snap_id))?;
                            Ok(())
                        });
                    });
                    self.mark_all_dirty();
                }
            }

            Action::CreateSnapshotFromHistory { index, name } => {
                let trimmed = name.trim().to_owned();
                let payload = self.windows.get(&id).and_then(|w| {
                    let e = w.active_edit.as_ref()?;
                    let mut history = e.history.clone();
                    let recipe = history.jump(index)?.normalized();
                    Some((e.file_key, e.copy_id.clone(), recipe.canonical_json_bytes().ok()))
                });
                if !trimmed.is_empty()
                    && let Some((file_key, copy_id, bytes)) = payload
                {
                    self.db_writer.submit(&self.library, move |lib| {
                        let _ = lib.create_edit_snapshot(file_key, copy_id.as_deref(), &trimmed, bytes.as_deref());
                    });
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.selected_meta = None;
                        win.dirty = true;
                    }
                    self.mark_all_dirty();
                }
            }

            Action::SetPortraitSlidersForFace { sliders, face_idx, commit } => {
                self.ensure_portrait_face_masks_for_window(id);
                let lib = Arc::clone(&self.library);
                let mut live_updated = false;
                if let Some(win) = self.windows.get_mut(&id) {
                    win.ui.selected_face_idx = face_idx;
                    if let Some(edit) = &win.active_edit {
                        let mut recipe = edit.recipe.clone();
                        sliders.sync_into_recipe(&mut recipe, face_idx.map(|i| i as i32));
                        if commit {
                            win.commit_recipe(&lib, recipe);
                        } else if let Some(edit_mut) = &mut win.active_edit {
                            edit_mut.recipe = recipe.clone();
                            win.viewer.set_recipe(recipe, false);
                            win.dirty = true;
                            live_updated = true;
                        }
                    }
                }
                if live_updated {
                    self.submit_live_preview_for_window(id);
                }
            }

            Action::RequestAiFaceMaskForFace { layer_idx, part, face_idx } => {
                self.run_request_ai_face_mask(id, layer_idx, part, face_idx);
            }

            Action::EnsureRetouchLayer { is_clone } => {
                let lib = Arc::clone(&self.library);
                let mut live_updated = false;
                if let Some(win) = self.windows.get_mut(&id)
                    && let Some(edit) = &win.active_edit
                {
                    let mut recipe = edit.recipe.clone();
                    let actual_idx = ensure_retouch_layer_in_recipe(&mut recipe, is_clone);
                    win.ui.active_layer_idx = Some(actual_idx);
                    win.ui.active_component_idx = 0;
                    win.commit_recipe(&lib, recipe);
                    live_updated = true;
                }
                if live_updated {
                    self.submit_live_preview_for_window(id);
                }
            }

            Action::SetColorRangePreview(on) => {
                if let Some(win) = self.windows.get_mut(&id) {
                    win.ui.color_range_preview = on;
                    win.dirty = true;
                }
            }

            _ => unreachable!("non-develop action routed to handle_develop_action"),
        }
    }

    /// Imports a user `.cube` LUT, persists it under `UserLuts/` so it survives restarts,
    /// and points every viewer at the combined (bundled + user) resolver.
    pub(crate) fn import_user_lut(&mut self, path: &Path) -> Result<(String, String), String> {
        let res = persist_imported_user_lut(
            self.user_luts_base_dir.as_deref(),
            &self.gate,
            path,
            &self.custom_luts,
            &mut self.user_luts_ui,
        )?;
        for win in self.windows.values_mut() {
            win.viewer.set_lut_resolver(Some(Arc::clone(&self.lut_resolver) as Arc<dyn LutResolver>));
            win.dirty = true;
        }
        Ok(res)
    }


    pub(crate) fn run_pick_skin_tone(&mut self, id: WindowId, pt: mirume_develop::NormalizedPoint) {
        let Some((item, base)) = self.windows.get(&id).and_then(|w| {
            let item = w.selected.and_then(|i| w.items.get(i))?.clone();
            let base = w.active_edit.as_ref()?.recipe.clone();
            Some((item, base))
        }) else {
            return;
        };
        let fs = Arc::clone(&self.fs);
        let proxy = self.proxy.clone();
        let item_key = item.key;
        let _ = std::thread::Builder::new().name("mirume-dev-skin".into()).spawn(move || {
            if let Ok((w, h, linear, _)) = decode_item_pixels(&*fs, &item, 512) {
                let mut next = base;
                pick_skin_tone_at(&linear, w, h, pt, &mut next);
                let _ = proxy.send_event(UserEvent::DevelopComputeFinished {
                    window: id,
                    item_key,
                    recipe: Some(Box::new(next)),
                    external_masks: None,
                    face_count: None,
                    clear_foreign_xmp: false,
                });
            }
        });
    }


    pub(crate) fn load_look_reference_from_file(&mut self, id: WindowId, file: &Path) {
        let ref_name = file.file_stem().map_or_else(|| "Reference".to_owned(), |s| s.to_string_lossy().into_owned());
        let file = file.to_path_buf();
        let fs = Arc::clone(&self.fs);
        let handles = self.session_handles.clone();
        let proxy = self.proxy.clone();
        let _ = std::thread::Builder::new().name("mirume-look-ref".into()).spawn(move || {
            if let Ok((w, h, rgba)) = decode_image_file_srgb(&*fs, &file, 512) {
                let hash = format!("ref:{}:{w}x{h}", file.display());
                let view = Rgba8ImageView { width: w, height: h, data: &rgba };
                let profile = handles.extract_reference_look(&hash, 1, &view);
                let _ = proxy.send_event(UserEvent::LookReferenceReady {
                    window: id,
                    name: ref_name,
                    profile,
                });
            }
        });
    }


    pub(crate) fn paste_look_reference(&mut self, id: WindowId) {
        #[cfg(target_os = "macos")]
        if let Some((path, bytes)) = mac::read_image_or_path_from_pasteboard() {
            if let Some(p) = path {
                self.load_look_reference_from_file(id, &p);
            } else if let Some(b) = bytes {
                let handles = self.session_handles.clone();
                let proxy = self.proxy.clone();
                let _ = std::thread::Builder::new().name("mirume-look-ref".into()).spawn(move || {
                    if let Ok((w, h, rgba)) = decode_image_bytes_srgb(&b, 512) {
                        let digest = rgba.iter().step_by(97).fold(0u64, |acc, v| acc.wrapping_mul(31).wrapping_add(u64::from(*v)));
                        let hash = format!("ref:pasteboard:{w}x{h}:{digest:016x}");
                        let view = Rgba8ImageView { width: w, height: h, data: &rgba };
                        let profile = handles.extract_reference_look(&hash, 1, &view);
                        let _ = proxy.send_event(UserEvent::LookReferenceReady {
                            window: id,
                            name: "Pasted Image".to_owned(),
                            profile,
                        });
                    }
                });
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (id, decode_image_bytes_srgb);
    }


    pub(crate) fn use_selected_as_look_reference(&mut self, id: WindowId) {
        let Some(item) = self.windows.get(&id).and_then(|w| w.selected.and_then(|i| w.items.get(i)).cloned()) else {
            return;
        };
        let master_key = self.snapshot.master_file_key(item.key);
        let fs = Arc::clone(&self.fs);
        let handles = self.session_handles.clone();
        let proxy = self.proxy.clone();
        let _ = std::thread::Builder::new().name("mirume-look-ref".into()).spawn(move || {
            if let Ok((w, h, _, rgba)) = decode_item_pixels(&*fs, &item, 512) {
                let name = item.path.file_stem().map_or_else(|| "Selected".to_owned(), |s| s.to_string_lossy().into_owned());
                let hash = format!("item:{master_key}:{}", item.size);
                let view = Rgba8ImageView { width: w, height: h, data: &rgba };
                let profile = handles.extract_reference_look(&hash, 1, &view);
                let _ = proxy.send_event(UserEvent::LookReferenceReady {
                    window: id,
                    name,
                    profile,
                });
            }
        });
    }


    pub(crate) fn run_auto_light(&mut self, id: WindowId) {
        let Some((item, base)) = self.windows.get(&id).and_then(|w| {
            let item = w.selected.and_then(|i| w.items.get(i))?.clone();
            let base = w.active_edit.as_ref()?.recipe.clone();
            Some((item, base))
        }) else {
            return;
        };
        let fs = Arc::clone(&self.fs);
        let proxy = self.proxy.clone();
        let item_key = item.key;
        let _ = std::thread::Builder::new().name("mirume-dev-light".into()).spawn(move || {
            if let Ok((w, h, linear, _)) = decode_item_pixels(&*fs, &item, 512) {
                let next = solve_auto_light_for_pixels(&linear, w, h, &base);
                let _ = proxy.send_event(UserEvent::DevelopComputeFinished {
                    window: id,
                    item_key,
                    recipe: Some(Box::new(next)),
                    external_masks: None,
                    face_count: None,
                    clear_foreign_xmp: false,
                });
            }
        });
    }


    pub(crate) fn run_auto_wb(&mut self, id: WindowId) {
        let Some((item, base, as_shot_wb)) = self.windows.get(&id).and_then(|w| {
            let item = w.selected.and_then(|i| w.items.get(i))?.clone();
            let base = w.active_edit.as_ref()?.recipe.clone();
            let as_shot = (item.kind == MediaKind::Raw).then(|| w.layer.as_shot_wb_slot().get()).flatten();
            Some((item, base, as_shot))
        }) else {
            return;
        };
        let fs = Arc::clone(&self.fs);
        let proxy = self.proxy.clone();
        let item_key = item.key;
        let _ = std::thread::Builder::new().name("mirume-dev-wb".into()).spawn(move || {
            if let Ok((w, h, linear, _)) = decode_item_pixels(&*fs, &item, 512) {
                let wb = estimate_auto_wb_relative(&linear, w, h, base.white_balance, as_shot_wb);
                let mut next = base;
                next.white_balance = Some(wb);
                let _ = proxy.send_event(UserEvent::DevelopComputeFinished {
                    window: id,
                    item_key,
                    recipe: Some(Box::new(next)),
                    external_masks: None,
                    face_count: None,
                    clear_foreign_xmp: false,
                });
            }
        });
    }


    pub(crate) fn run_auto_straighten(&mut self, id: WindowId) {
        let Some((item, base)) = self.windows.get(&id).and_then(|w| {
            let item = w.selected.and_then(|i| w.items.get(i))?.clone();
            let base = w.active_edit.as_ref()?.recipe.clone();
            Some((item, base))
        }) else {
            return;
        };
        let fs = Arc::clone(&self.fs);
        let proxy = self.proxy.clone();
        let item_key = item.key;
        let _ = std::thread::Builder::new().name("mirume-dev-straighten".into()).spawn(move || {
            if let Ok((w, h, linear, _)) = decode_item_pixels(&*fs, &item, 512) {
                let angle_opt = estimate_auto_straighten_for_pixels(&linear, w, h);
                if let Some(angle) = angle_opt {
                    let mut next = base;
                    let mut geo = next.geometry.unwrap_or_default();
                    geo.angle = angle;
                    next.geometry = Some(geo);
                    let _ = proxy.send_event(UserEvent::DevelopComputeFinished {
                        window: id,
                        item_key,
                        recipe: Some(Box::new(next)),
                        external_masks: None,
                        face_count: None,
                        clear_foreign_xmp: false,
                    });
                }
            }
        });
    }


    pub(crate) fn run_pick_wb(&mut self, id: WindowId, pt: mirume_develop::NormalizedPoint) {
        let Some((item, base, as_shot_wb)) = self.windows.get(&id).and_then(|w| {
            let item = w.selected.and_then(|i| w.items.get(i))?.clone();
            let base = w.active_edit.as_ref()?.recipe.clone();
            let as_shot = (item.kind == MediaKind::Raw).then(|| w.layer.as_shot_wb_slot().get()).flatten();
            Some((item, base, as_shot))
        }) else {
            return;
        };
        let fs = Arc::clone(&self.fs);
        let proxy = self.proxy.clone();
        let item_key = item.key;
        let _ = std::thread::Builder::new().name("mirume-dev-pick-wb".into()).spawn(move || {
            if let Ok((w, h, linear, _)) = decode_item_pixels(&*fs, &item, 512) {
                let wb = pick_white_balance_at_relative(&linear, w, h, pt, base.white_balance, as_shot_wb);
                let mut next = base;
                next.white_balance = Some(wb);
                let _ = proxy.send_event(UserEvent::DevelopComputeFinished {
                    window: id,
                    item_key,
                    recipe: Some(Box::new(next)),
                    external_masks: None,
                    face_count: None,
                    clear_foreign_xmp: false,
                });
            }
        });
    }


    pub(crate) fn run_sample_color_range(
        &mut self,
        id: WindowId,
        layer_idx: usize,
        component_idx: usize,
        pt: mirume_develop::NormalizedPoint,
    ) {
        let Some((item, base)) = self.windows.get(&id).and_then(|w| {
            let item = w.selected.and_then(|i| w.items.get(i))?.clone();
            let base = w.active_edit.as_ref()?.recipe.clone();
            Some((item, base))
        }) else {
            return;
        };
        let fs = Arc::clone(&self.fs);
        let proxy = self.proxy.clone();
        let item_key = item.key;
        let _ = std::thread::Builder::new().name("mirume-dev-color".into()).spawn(move || {
            if let Ok((w, h, linear, _)) = decode_item_pixels(&*fs, &item, 512) {
                let range = sample_color_range_at(&linear, w, h, pt);
                let mut next = base;
                set_color_range_on_recipe(&mut next, layer_idx, component_idx, range);
                let _ = proxy.send_event(UserEvent::DevelopComputeFinished {
                    window: id,
                    item_key,
                    recipe: Some(Box::new(next)),
                    external_masks: None,
                    face_count: None,
                    clear_foreign_xmp: false,
                });
            }
        });
    }


    pub(crate) fn run_sample_luminance_range(
        &mut self,
        id: WindowId,
        layer_idx: usize,
        component_idx: usize,
        pt: mirume_develop::NormalizedPoint,
    ) {
        let Some((item, base)) = self.windows.get(&id).and_then(|w| {
            let item = w.selected.and_then(|i| w.items.get(i))?.clone();
            let base = w.active_edit.as_ref()?.recipe.clone();
            Some((item, base))
        }) else {
            return;
        };
        let fs = Arc::clone(&self.fs);
        let proxy = self.proxy.clone();
        let item_key = item.key;
        let _ = std::thread::Builder::new().name("mirume-dev-luma".into()).spawn(move || {
            if let Ok((w, h, linear, _)) = decode_item_pixels(&*fs, &item, 512) {
                let range = sample_luminance_range_at(&linear, w, h, pt);
                let mut next = base;
                set_luminance_range_on_recipe(&mut next, layer_idx, component_idx, range);
                let _ = proxy.send_event(UserEvent::DevelopComputeFinished {
                    window: id,
                    item_key,
                    recipe: Some(Box::new(next)),
                    external_masks: None,
                    face_count: None,
                    clear_foreign_xmp: false,
                });
            }
        });
    }


    pub(crate) fn run_request_ai_mask(
        &mut self,
        id: WindowId,
        layer_idx: usize,
        component_idx: usize,
        kind: AiMaskRequestKind,
    ) {
        let Some((item, base)) = self.windows.get(&id).and_then(|w| {
            let item = w.selected.and_then(|i| w.items.get(i))?.clone();
            let base = w.active_edit.as_ref()?.recipe.clone();
            Some((item, base))
        }) else {
            return;
        };
        let master_key = self.snapshot.master_file_key(item.key);
        let item_key = item.key;
        let fs = Arc::clone(&self.fs);
        let handles = self.session_handles.clone();
        let proxy = self.proxy.clone();
        let _ = std::thread::Builder::new().name("mirume-ai-mask".into()).spawn(move || {
            if let Ok((w, h, _, rgba)) = decode_item_pixels(&*fs, &item, 512) {
                let view = Rgba8ImageView { width: w, height: h, data: &rgba };
                let hash = format!("item:{master_key}:{}", item.size);
                let orient = item.orientation.unwrap_or(1) as u8;
                let req = match &kind {
                    AiMaskRequestKind::Subject => SessionAiMaskKind::Subject,
                    AiMaskRequestKind::People => SessionAiMaskKind::People,
                    AiMaskRequestKind::Select { positive, negative } => SessionAiMaskKind::Select {
                        positive: positive.iter().map(|p| [p.x as f32, p.y as f32]).collect(),
                        negative: negative.iter().map(|p| [p.x as f32, p.y as f32]).collect(),
                        bbox: None,
                    },
                    AiMaskRequestKind::Face(part) => SessionAiMaskKind::Face(*part),
                };
                let (mask_opt, face_count) = {
                    let mask = handles.compute_ai_mask(&hash, orient, &view, &req).ok();
                    let faces = handles.detect_faces_for_image(&hash, orient, &view).ok().map_or(0, |f| f.len());
                    (mask, faces)
                };
                let mut next = base;
                set_ai_mask_component_on_recipe(&mut next, layer_idx, component_idx, &kind);
                let mut ext = ExternalMaskProvider::default();
                if let Some(mask) = mask_opt {
                    match &kind {
                        AiMaskRequestKind::Subject => ext.subject = Some(mask),
                        AiMaskRequestKind::People => ext.people = Some(mask),
                        AiMaskRequestKind::Select { positive, negative } => {
                            ext.selections.push((
                                AiSelection { include: positive.clone(), exclude: negative.clone() },
                                mask,
                            ));
                        }
                        AiMaskRequestKind::Face(part) => {
                            ext.faces.insert(FaceRegion { part: *part, face: None }, mask);
                        }
                    }
                }
                let _ = proxy.send_event(UserEvent::DevelopComputeFinished {
                    window: id,
                    item_key,
                    recipe: Some(Box::new(next)),
                    external_masks: Some(ext),
                    face_count: Some(face_count),
                    clear_foreign_xmp: false,
                });
            }
        });
    }


    pub(crate) fn run_request_ai_face_mask(&mut self, id: WindowId, layer_idx: usize, part: FacePart, face_idx: Option<usize>) {
        let Some((item, base)) = self.windows.get_mut(&id).and_then(|w| {
            w.ui.selected_face_idx = face_idx;
            let item = w.selected.and_then(|i| w.items.get(i))?.clone();
            let base = w.active_edit.as_ref()?.recipe.clone();
            Some((item, base))
        }) else {
            return;
        };
        let master_key = self.snapshot.master_file_key(item.key);
        let item_key = item.key;
        let fs = Arc::clone(&self.fs);
        let handles = self.session_handles.clone();
        let proxy = self.proxy.clone();
        let _ = std::thread::Builder::new().name("mirume-ai-face".into()).spawn(move || {
            if let Ok((w, h, _, rgba)) = decode_item_pixels(&*fs, &item, 512) {
                let view = Rgba8ImageView { width: w, height: h, data: &rgba };
                let hash = format!("item:{master_key}:{}", item.size);
                let orient = item.orientation.unwrap_or(1) as u8;
                let region = FaceRegion { part, face: face_idx.map(|i| i as i32) };
                let (mask_opt, face_count) = {
                    let detected = handles.detect_faces_for_image(&hash, orient, &view).ok().unwrap_or_default();
                    let face_count = detected.len();
                    let mask = if !detected.is_empty() {
                        let converted = mirume_session::convert_detected_faces(&detected);
                        Some(mirume_develop::portrait::rasterize_face_external_mask(&converted, region, w, h))
                    } else if face_idx.is_none() {
                        handles.compute_ai_mask(&hash, orient, &view, &SessionAiMaskKind::Face(part)).ok()
                    } else {
                        None
                    };
                    (mask, face_count)
                };
                let mut next = base;
                let part_label = match part {
                    FacePart::Skin => "Skin",
                    FacePart::Eyes => "Eyes",
                    FacePart::Irises => "Irises",
                    FacePart::Teeth => "Teeth",
                    FacePart::Lips => "Lips",
                };
                let layer_name = match face_idx {
                    Some(fi) => format!("Portrait · Face {} {part_label}", fi + 1),
                    None => format!("Portrait · {part_label}"),
                };
                let shape = MaskShape::Face(region);
                let layers = next.mask_layers.get_or_insert_with(Vec::new);
                if layer_idx < layers.len() {
                    if let Some(first) = layers[layer_idx].mask.components.first_mut() {
                        first.shape = shape;
                    } else {
                        layers[layer_idx].mask.components.push(MaskComponent::new(shape));
                    }
                } else {
                    layers.push(MaskLayer::new(
                        layer_name,
                        SwiftMask { components: vec![MaskComponent::new(shape)], feather: 0.0 },
                        EditRecipe::default(),
                    ));
                }
                let mut ext = ExternalMaskProvider::default();
                if let Some(mask) = mask_opt {
                    ext.faces.insert(region, mask);
                }
                let _ = proxy.send_event(UserEvent::DevelopComputeFinished {
                    window: id,
                    item_key,
                    recipe: Some(Box::new(next)),
                    external_masks: Some(ext),
                    face_count: Some(face_count),
                    clear_foreign_xmp: false,
                });
            }
        });
    }


    pub(crate) fn ensure_portrait_face_masks_for_window(&mut self, id: WindowId) {
        let Some(item) = self.windows.get_mut(&id).and_then(|w| {
            let item = w.selected.and_then(|i| w.items.get(i))?.clone();
            if !w.external_masks.faces.is_empty() || w.portrait_probe_key == Some(item.key) {
                return None;
            }
            w.portrait_probe_key = Some(item.key);
            Some(item)
        }) else {
            return;
        };
        let master_key = self.snapshot.master_file_key(item.key);
        let item_key = item.key;
        let fs = Arc::clone(&self.fs);
        let handles = self.session_handles.clone();
        let proxy = self.proxy.clone();
        let _ = std::thread::Builder::new().name("mirume-portrait-faces".into()).spawn(move || {
            if let Ok((w, h, _, rgba)) = decode_item_pixels(&*fs, &item, 512) {
                let view = Rgba8ImageView { width: w, height: h, data: &rgba };
                let hash = format!("item:{master_key}:{}", item.size);
                let orient = item.orientation.unwrap_or(1) as u8;
                let parts = [FacePart::Skin, FacePart::Eyes, FacePart::Irises, FacePart::Teeth, FacePart::Lips];
                let (face_count, out) = {
                    let detected = handles.detect_faces_for_image(&hash, orient, &view).ok().unwrap_or_default();
                    let face_count = detected.len();
                    let mut out = Vec::new();
                    if face_count > 0 {
                        let converted = mirume_session::convert_detected_faces(&detected);
                        for part in parts {
                            if let Ok(m) = handles.compute_ai_mask(&hash, orient, &view, &SessionAiMaskKind::Face(part)) {
                                out.push((FaceRegion { part, face: None }, m));
                            }
                            for fi in 0..face_count {
                                let region = FaceRegion { part, face: Some(fi as i32) };
                                let m = mirume_develop::portrait::rasterize_face_external_mask(&converted, region, w, h);
                                out.push((region, m));
                            }
                        }
                    }
                    (face_count, out)
                };
                let _ = proxy.send_event(UserEvent::PortraitFacesReady {
                    window: id,
                    item_key,
                    face_count,
                    faces: out,
                });
            }
        });
    }


    /// Keeps `self.snapshot` (`has_edit` + `edit_recipe_hashes`) and all open windows'
    /// `items` immediately synchronized with a locally committed recipe so returning to Grid
    /// never sees a stale/empty recipe hash while `DbWriter` is still flushing to SQLite.
    pub(crate) fn sync_committed_edit_to_snapshot(&mut self, item_key: i64, recipe: &EditRecipe) {
        let norm = recipe.normalized();
        let has_edit = !norm.is_identity();
        let hash = has_edit.then(|| norm.content_hash());
        if !has_edit {
            self.gpu_captured_edited_hash.remove(&item_key);
        }
        self.snapshot.patch_edit_in_memory(&[(item_key, has_edit, hash)]);
        for win in self.windows.values_mut() {
            if let Some(it) = win.items.iter_mut().find(|it| it.key == item_key)
                && it.has_edit != has_edit
            {
                it.has_edit = has_edit;
                win.dirty = true;
            }
        }
    }

    /// Validates a settled GPU-developed thumbnail captured asynchronously by `ViewerRenderer`
    /// (ignoring transient hover-preview recipes) and dispatches it to `EditedThumbPool` for
    /// off-thread JPEG encoding and `thumbs.sqlite` persistence.
    pub(crate) fn handle_viewer_developed_thumb_capture(
        &mut self,
        wid: WindowId,
        cap: mirume_viewer::DevelopedThumbCapture,
    ) {
        let active_match = self.windows.get(&wid).and_then(|w| {
            if w.hover_preview_active
                && w.active_edit.as_ref().is_some_and(|e| e.item_key == cap.item_id)
            {
                return Some(Err(()));
            }
            w.active_edit.as_ref().and_then(|e| {
                (e.item_key == cap.item_id && e.recipe.content_hash() == cap.recipe_hash)
                    .then_some(Ok((e.file_key, e.recipe.process_version)))
            })
        });
        let (master_key, process_version) = match active_match {
            Some(Err(())) => return,
            Some(Ok(v)) => v,
            None => {
                let matches_snapshot = self
                    .snapshot
                    .edit_recipe_hashes
                    .get(&cap.item_id)
                    .is_some_and(|h| h == &cap.recipe_hash);
                let matches_requested = self
                    .latest_requested_edited_hash
                    .get(&cap.item_id)
                    .is_some_and(|h| h == &cap.recipe_hash);
                if !matches_snapshot && !matches_requested {
                    return;
                }
                (
                    self.snapshot.master_file_key(cap.item_id),
                    EditRecipe::default().process_version,
                )
            }
        };
        self.latest_requested_edited_hash.insert(cap.item_id, cap.recipe_hash.clone());
        self.gpu_captured_edited_hash.insert(cap.item_id, cap.recipe_hash.clone());
        self.edited_thumb_pool.submit_captured(CapturedThumbJob {
            item_key: cap.item_id,
            master_key,
            recipe_hash: cap.recipe_hash,
            process_version: process_version as u32,
            width: cap.width,
            height: cap.height,
            rgba: cap.rgba,
        });
    }

    pub(crate) fn schedule_edited_thumb_for_window(&mut self, id: WindowId) {
        let Some(job) = self.windows.get(&id).and_then(|w| {
            let e = w.active_edit.as_ref()?;
            let is_raw = w.selected.and_then(|i| w.items.get(i)).is_some_and(|it| it.kind == MediaKind::Raw);
            let ext = (!w.external_masks.faces.is_empty()
                || w.external_masks.subject.is_some()
                || w.external_masks.people.is_some()
                || !w.external_masks.selections.is_empty())
            .then(|| Arc::new(w.external_masks.clone()));
            let compute_hist = !w.uses_gpu_viewer_for_selected()
                && w.ui.inspector
                && w.ui.inspector_face == InspectorFace::Edit
                && !w.is_edit_mode_disabled();
            Some((
                e.item_key,
                e.file_key,
                e.recipe.clone(),
                ext,
                is_raw,
                w.layer.as_shot_wb_slot().get(),
                compute_hist,
            ))
        }) else {
            return;
        };
        let (item_key, master_key, recipe, ext, is_raw, as_shot_wb, compute_hist) = job;
        self.sync_committed_edit_to_snapshot(item_key, &recipe);
        let rhash = recipe.content_hash();
        if !compute_hist
            && !recipe.is_visually_neutral()
            && self.gpu_captured_edited_hash.get(&item_key).is_some_and(|h| h == &rhash)
        {
            return;
        }
        self.schedule_edited_thumb_with_context(item_key, master_key, recipe, ext, is_raw, as_shot_wb, compute_hist);
    }


    pub(crate) fn schedule_edited_thumb_for_item(&mut self, item_key: i64, recipe: EditRecipe) {
        let master_key = self.snapshot.master_file_key(item_key);
        let is_raw = self
            .snapshot
            .item_by_key(item_key)
            .or_else(|| self.snapshot.item_by_key(master_key))
            .is_some_and(|it| it.kind == MediaKind::Raw);
        self.schedule_edited_thumb_with_context(item_key, master_key, recipe, None, is_raw, None, false);
    }


    pub(crate) fn apply_recipe_to_window_selection<F>(&mut self, id: WindowId, mut build: F)
    where
        F: FnMut(i64, &EditRecipe) -> EditRecipe,
    {
        let Some((selected_keys, active_pair)) = self.windows.get(&id).map(|w| {
            let active = w.active_edit.as_ref().map(|e| (e.item_key, e.recipe.clone()));
            (w.selected_file_keys(), active)
        }) else {
            return;
        };

        if selected_keys.len() <= 1 {
            let Some(target_key) = selected_keys.first().copied().or_else(|| active_pair.as_ref().map(|(k, _)| *k)) else {
                return;
            };
            let current = match &active_pair {
                Some((ak, r)) if *ak == target_key => r.clone(),
                _ => self.item_recipe(target_key),
            };
            let next = build(target_key, &current).normalized();
            let lib = Arc::clone(&self.library);
            let committed_via_active = self
                .windows
                .get_mut(&id)
                .is_some_and(|win| win.active_edit.as_ref().is_some_and(|e| e.item_key == target_key) && win.commit_recipe(&lib, next.clone()).is_some());
            if !committed_via_active {
                let (master_key, copy_id, _) = self.snapshot.resolve_item_target(target_key);
                let copy_id_owned = copy_id.map(str::to_owned);
                Win::persist_edit(&self.db_writer, &self.library, master_key, copy_id_owned.as_deref(), &next);
                if self.settings.write_xmp_edits
                    && copy_id_owned.is_none()
                    && let Some(item) = self.snapshot.item_by_key(master_key)
                {
                    self.xmp_writer.write_develop(item.path.clone(), next.clone());
                }
                let has_edit = !next.is_identity();
                let next_hash = has_edit.then(|| next.content_hash());
                self.schedule_edited_thumb_for_item(target_key, next);
                self.snapshot.patch_edit_in_memory(&[(target_key, has_edit, next_hash)]);
                self.sync_windows_from_current_snapshot();
                self.refresh_snapshot(None);
            }
            return;
        }

        const MAX_BULK_EDITED_THUMBS: usize = 256;
        type OwnedEditPayload = Option<(Vec<u8>, String)>;
        let mut xmp_writes: Vec<(PathBuf, EditRecipe)> = Vec::new();
        let mut active_updated: Option<(i64, EditRecipe)> = None;
        let mut master_payloads: Vec<(i64, OwnedEditPayload)> = Vec::new();
        let mut copy_payloads: Vec<(String, OwnedEditPayload)> = Vec::new();
        let mut edit_patches: Vec<(i64, bool, Option<String>)> = Vec::with_capacity(selected_keys.len());
        let mut thumb_jobs: Vec<(i64, EditRecipe)> = Vec::new();

        for item_key in selected_keys {
            let current = match &active_pair {
                Some((ak, r)) if *ak == item_key => r.clone(),
                _ => self.item_recipe(item_key),
            };
            let merged = build(item_key, &current).normalized();
            let (master_key, copy_id, _) = self.snapshot.resolve_item_target(item_key);
            let copy_id_owned = copy_id.map(str::to_owned);
            let payload = if merged.is_identity() {
                None
            } else {
                merged.canonical_json_bytes().ok().map(|b| (b, merged.content_hash()))
            };
            if let Some(cid) = &copy_id_owned {
                copy_payloads.push((cid.clone(), payload));
            } else {
                master_payloads.push((master_key, payload));
            }
            let has_edit = !merged.is_identity();
            let merged_hash = has_edit.then(|| merged.content_hash());
            edit_patches.push((item_key, has_edit, merged_hash));
            if self.settings.write_xmp_edits
                && copy_id_owned.is_none()
                && let Some(item) = self.snapshot.item_by_key(master_key)
            {
                xmp_writes.push((item.path.clone(), merged.clone()));
            }
            if thumb_jobs.len() < MAX_BULK_EDITED_THUMBS {
                thumb_jobs.push((item_key, merged.clone()));
            }
            if active_pair.as_ref().is_some_and(|(ak, _)| *ak == item_key) {
                active_updated = Some((item_key, merged));
            }
        }

        mark_own_write();
        self.db_writer.submit(&self.library, move |lib| {
            let master_refs: Vec<mirume_db::MasterEditBatchEntry<'_>> = master_payloads
                .iter()
                .map(|(k, p)| (*k, p.as_ref().map(|(b, h)| (b.as_slice(), h.as_str()))))
                .collect();
            let copy_refs: Vec<mirume_db::CopyEditBatchEntry<'_>> = copy_payloads
                .iter()
                .map(|(c, p)| (c.as_str(), p.as_ref().map(|(b, h)| (b.as_slice(), h.as_str()))))
                .collect();
            mark_own_write();
            let _ = lib.set_file_edits_batch(&master_refs, &copy_refs);
            mark_own_write();
        });

        for (item_key, recipe) in thumb_jobs {
            self.schedule_edited_thumb_for_item(item_key, recipe);
        }

        for (path, recipe) in xmp_writes {
            self.xmp_writer.write_develop(path, recipe);
        }

        if let Some((active_key, merged)) = active_updated
            && let Some(win) = self.windows.get_mut(&id)
            && let Some(edit) = &mut win.active_edit
            && edit.item_key == active_key
        {
            edit.history.push(merged.clone());
            edit.recipe = merged.clone();
            win.edited_thumb_dirty = true;
            win.last_preview_dragging = false;
            win.pending_grid_hist_sig = None;
            win.viewer.set_recipe(merged, false);
            win.dirty = true;
        }

        self.snapshot.patch_edit_in_memory(&edit_patches);
        self.sync_windows_from_current_snapshot();
        self.refresh_snapshot(None);
    }


    /// Resolves `(path, size, modified_secs)` for `master_key` so background edited-thumbnail
    /// workers can decode actual RAW sensor data via `SourceFs` and key their RAM LRU cleanly.
    pub(crate) fn source_meta_for_item(&self, master_key: i64) -> (Option<PathBuf>, u64, Option<f64>) {
        if let Some(it) = self.snapshot.item_by_key(master_key) {
            return (Some(it.path.clone()), it.size, it.modified_secs);
        }
        (None, 0, None)
    }

    /// Renders one edited grid thumbnail (plus optional CPU histogram) on the
    /// bounded `EditedThumbPool`, so bulk operations never spawn unbounded OS
    /// threads while still keeping per-item renders isolated from the latest-wins
    /// interactive slider worker.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn schedule_edited_thumb_with_context(
        &mut self,
        item_key: i64,
        master_key: i64,
        recipe: EditRecipe,
        external_masks: Option<Arc<ExternalMaskProvider>>,
        is_raw: bool,
        as_shot_wb: Option<(f64, f64)>,
        compute_histogram: bool,
    ) {
        self.latest_requested_edited_hash.insert(item_key, recipe.content_hash());
        let (source_path, source_size, source_modified) = self.source_meta_for_item(master_key);
        let job = LiveThumbJob {
            item_key,
            master_key,
            source_path,
            source_size,
            source_modified,
            recipe,
            lut_resolver: Arc::clone(&self.lut_resolver),
            external_masks,
            is_raw,
            as_shot_wb,
            compute_histogram,
            persist_to_disk: true,
        };
        self.edited_thumb_pool.submit(job);
    }


    pub(crate) fn run_apply_look_match_take(&mut self, id: WindowId, take: mirume_develop::look_match::LookMatchTake) {
        let Some((item, base, ref_name, profile)) = self.windows.get(&id).and_then(|w| {
            let item = w.selected.and_then(|i| w.items.get(i))?.clone();
            let base = w.active_edit.as_ref()?.recipe.clone();
            let (name, prof) = w.active_look_profile.as_ref()?.clone();
            Some((item, base, name, prof))
        }) else {
            return;
        };
        let master_key = self.snapshot.master_file_key(item.key);
        let item_key = item.key;
        let fs = Arc::clone(&self.fs);
        let handles = self.session_handles.clone();
        let proxy = self.proxy.clone();
        let _ = std::thread::Builder::new().name("mirume-look-match".into()).spawn(move || {
            if let Ok((w, h, _, rgba)) = decode_item_pixels(&*fs, &item, 512) {
                let view = Rgba8ImageView { width: w, height: h, data: &rgba };
                let hash = format!("item:{master_key}:{}", item.size);
                let orient = item.orientation.unwrap_or(1) as u8;
                let predicted = handles
                    .predict_look_match_takes(&profile, &ref_name, &hash, orient, &view, &base)
                    .ok()
                    .and_then(|mut map| map.remove(&take));
                if let Some(recipe) = predicted {
                    let _ = proxy.send_event(UserEvent::DevelopComputeFinished {
                        window: id,
                        item_key,
                        recipe: Some(Box::new(recipe)),
                        external_masks: None,
                        face_count: None,
                        clear_foreign_xmp: false,
                    });
                }
            }
        });
    }


    pub(crate) fn create_virtual_copy(&mut self, id: WindowId) {
        let info = self.windows.get(&id).and_then(|win| {
            if let Some(edit) = &win.active_edit {
                Some((edit.file_key, edit.recipe.normalized()))
            } else {
                let it = win.selected.and_then(|i| win.items.get(i))?;
                let master_key = self.snapshot.master_file_key(it.key);
                Some((master_key, self.item_recipe(it.key).normalized()))
            }
        });
        let Some((file_key, norm)) = info else { return };
        let (bytes, hash) = if norm.is_identity() {
            (None, None)
        } else {
            let Ok(b) = norm.canonical_json_bytes() else { return };
            let h = norm.content_hash();
            (Some(b), Some(h))
        };
        let proxy = self.proxy.clone();
        self.db_writer.submit(&self.library, move |lib| {
            match lib.create_virtual_copy(file_key, bytes.as_deref(), hash.as_deref()) {
                Ok(copy) => {
                    let _ = proxy.send_event(UserEvent::VirtualCopyCreated {
                        window: id,
                        file_key,
                        copy_id: copy.id,
                        copy_number: copy.number,
                        recipe: Box::new(norm),
                    });
                }
                Err(e) => eprintln!("mirume: create_virtual_copy: {e}"),
            }
        });
    }

}
