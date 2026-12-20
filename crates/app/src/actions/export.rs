use std::path::PathBuf;
use std::sync::Arc;
use mirume_core::MediaKind;
use mirume_develop::lut::{ExportLutOptions, LutResolver, write_export_lut};
use mirume_fsio::write::WriteGate;
use mirume_ui::chrome::Action;
use winit::window::WindowId;

use crate::App;
use crate::events::UserEvent;
use crate::wave3_actions::{recipe_needs_external_masks, rehydrate_cached_masks_for_recipe, run_multi_recipe_export_job};
use crate::window::Win;
use crate::workspace::{ExportItemSpec, ExportRequest, run_export_job};

impl App {
    pub(crate) fn handle_export_action(&mut self, id: WindowId, action: Action) {
        match action {
            Action::OpenExportLutSheet => {
                if let Some(win) = self.windows.get_mut(&id) {
                    win.ui.export_lut_sheet.open = true;
                    win.ui.export_lut_sheet.status = None;
                    win.dirty = true;
                }
            }

            Action::RunExportLut { cube_size, lumix_photo_style, title, destination } => {
                self.run_export_lut_with_domain(
                    id,
                    cube_size,
                    lumix_photo_style,
                    mirume_develop::LutDomain::DisplaySrgb,
                    title,
                    destination,
                );
            }

            // ---- Export Sheet (single & batch + Capture One Multi-Recipe) ----
            Action::OpenExportSheet => {
                if let Some(win) = self.windows.get_mut(&id) {
                    win.open_export_sheet();
                }
            }

            Action::PickExportDestination => {
                if let Some(folder) =
                    rfd::FileDialog::new().set_title(self.tr.t("export-choose-folder")).pick_folder()
                    && let Some(win) = self.windows.get_mut(&id)
                {
                    win.ui.export_sheet.destination = Some(folder.clone());
                    win.ui.export_sheet.status = None;
                    win.ui.multi_export_sheet.library.last_folder = Some(folder.to_string_lossy().into_owned());
                    win.dirty = true;
                }
            }

            Action::RunExport { format, quality, resize, resize_px, resize_percent, destination, filename } => {
                let selected = self.windows.get(&id).map(Win::selected_items_cloned).unwrap_or_default();
                let active = self
                    .windows
                    .get(&id)
                    .and_then(|w| w.active_edit.as_ref().map(|e| (e.item_key, e.recipe.clone())));
                let as_shot_live = self.windows.get(&id).and_then(|w| w.layer.as_shot_wb_slot().get());
                let ext = format.extension();
                let single = selected.len() == 1;
                let specs: Vec<ExportItemSpec> = selected
                    .iter()
                    .map(|item| {
                        let recipe = match &active {
                            Some((k, r)) if *k == item.key => r.clone(),
                            _ => self.item_recipe(item.key),
                        };
                        let master_key = self.snapshot.master_file_key(item.key);
                        let external_masks = recipe_needs_external_masks(&recipe).then(|| {
                            let (prov, _) = rehydrate_cached_masks_for_recipe(
                                &self.ai_cache,
                                master_key,
                                item.size,
                                item.orientation,
                                item.pixel_size,
                                &recipe,
                            );
                            Arc::new(prov)
                        });
                        let output_filename = if single {
                            filename.clone()
                        } else {
                            let stem = item
                                .path
                                .file_stem()
                                .map(|s| s.to_string_lossy().into_owned())
                                .filter(|s| !s.is_empty())
                                .unwrap_or_else(|| format!("photo-{master_key}"));
                            match self.snapshot.resolve_item_target(item.key) {
                                (_, Some(_), num) if num > 0 => format!("{stem}_copy{num}.{ext}"),
                                _ => format!("{stem}.{ext}"),
                            }
                        };
                        ExportItemSpec {
                            source_path: item.path.clone(),
                            kind: item.kind,
                            orientation: item.orientation,
                            recipe,
                            output_filename,
                            external_masks,
                            as_shot_wb: if single && item.kind == MediaKind::Raw { as_shot_live } else { None },
                        }
                    })
                    .collect();
                if specs.is_empty() {
                    return;
                }
                if let Some(win) = self.windows.get_mut(&id) {
                    win.ui.export_sheet.status = Some("Exporting…".to_owned());
                    win.dirty = true;
                }
                let req = ExportRequest {
                    protected_roots: self.snapshot.roots.clone(),
                    items: specs,
                    format,
                    quality,
                    resize,
                    resize_px,
                    resize_percent,
                    destination,
                    lut_resolver: Some(Arc::clone(&self.lut_resolver) as Arc<dyn LutResolver>),
                    library: Some(Arc::clone(&self.library)),
                };
                let fs = Arc::clone(&self.fs);
                let gpu = self.gpu.clone();
                let proxy = self.proxy.clone();
                let _ = std::thread::Builder::new().name("mirume-export".into()).spawn(move || {
                    let result = run_export_job(&*fs, &req, gpu.as_deref());
                    let _ = proxy.send_event(UserEvent::ExportFinished { window: id, result });
                });
            }

            Action::SaveExportPresetLibrary(preset_lib) => {
                if let Some(win) = self.windows.get_mut(&id) {
                    win.ui.multi_export_sheet.library = preset_lib;
                    win.dirty = true;
                }
                self.save_prefs_from_focused(true);
            }

            Action::RunMultiRecipeExport(preset_lib) => {
                let selected = self.windows.get(&id).map(Win::selected_items_cloned).unwrap_or_default();
                if selected.is_empty() {
                    return;
                }
                let chosen_folder = preset_lib.last_folder.as_deref().map(PathBuf::from).or_else(|| {
                    rfd::FileDialog::new().set_title(self.tr.t("export-choose-folder")).pick_folder()
                });
                let total = selected.len();
                let (act_id, cancel) = self.begin_activity(
                    self.tr.t("cmd-develop-export"),
                    format!("0 / {total} items"),
                    true,
                );
                if let Some(win) = self.windows.get_mut(&id) {
                    win.ui.multi_export_sheet.library = preset_lib.clone();
                    win.ui.multi_export_sheet.running = true;
                    win.ui.multi_export_sheet.completed_files = 0;
                    win.ui.multi_export_sheet.total_files = total;
                    win.ui.multi_export_sheet.status = Some("Exporting…".to_owned());
                    win.dirty = true;
                }
                let fs = Arc::clone(&self.fs);
                let library = Arc::clone(&self.library);
                let roots = self.snapshot.roots.clone();
                let vc_map = self.snapshot.virtual_copy_map.clone();
                let lut_resolver = Arc::clone(&self.lut_resolver) as Arc<dyn LutResolver>;
                let ai_cache = Arc::clone(&self.ai_cache);
                let applies_log_correction = self.settings.applies_log_correction;
                let gpu = self.gpu.clone();
                let proxy = self.proxy.clone();
                let _ = std::thread::Builder::new().name("mirume-multi-export".into()).spawn(move || {
                    let p2 = proxy.clone();
                    let result = run_multi_recipe_export_job(
                        fs,
                        &library,
                        &roots,
                        &selected,
                        &vc_map,
                        &preset_lib,
                        chosen_folder.as_deref(),
                        Some(lut_resolver),
                        Some(&ai_cache),
                        applies_log_correction,
                        gpu.as_deref(),
                        &cancel,
                        move |done, tot| {
                            let _ = p2.send_event(UserEvent::ActivityUpdate {
                                id: act_id,
                                title: "Multi-Recipe Export".to_owned(),
                                detail: format!("{done} / {tot} items"),
                                fraction: (tot > 0).then_some(done as f32 / tot as f32),
                                finished: false,
                            });
                        },
                    );
                    let _ = proxy.send_event(UserEvent::MultiExportFinished {
                        window: id,
                        activity_id: act_id,
                        result,
                    });
                });
            }

            Action::PickExportLutDestination => {
                let default_name = self
                    .windows
                    .get(&id)
                    .map(|w| format!("{}.cube", w.ui.export_lut_sheet.title.trim()))
                    .unwrap_or_else(|| "Mirume Look.cube".to_owned());
                if let Some(dest) = rfd::FileDialog::new()
                    .set_title("Export LUT")
                    .set_file_name(&default_name)
                    .add_filter("3D LUT", &["cube"])
                    .save_file()
                    && let Some(win) = self.windows.get_mut(&id)
                {
                    win.ui.export_lut_sheet.destination = Some(dest);
                    win.ui.export_lut_sheet.status = None;
                    win.dirty = true;
                }
            }

            Action::RunExportLutWithDomain { cube_size, lumix_photo_style, log_domain, title, destination } => {
                self.run_export_lut_with_domain(id, cube_size, lumix_photo_style, log_domain, title, destination);
            }

            _ => unreachable!("non-export action routed to handle_export_action"),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn run_export_lut_with_domain(
        &mut self,
        id: WindowId,
        cube_size: u32,
        lumix_photo_style: bool,
        log_domain: mirume_develop::LutDomain,
        title: String,
        destination: PathBuf,
    ) {
        let Some(recipe) = self.windows.get(&id).and_then(|w| w.active_edit.as_ref().map(|e| e.recipe.clone())) else {
            return;
        };
        if let Some(win) = self.windows.get_mut(&id) {
            win.ui.export_lut_sheet.status = Some("Exporting .cube LUT…".to_owned());
            win.dirty = true;
        }
        let opts = ExportLutOptions {
            size: cube_size.clamp(2, 65) as usize,
            lumix_realtime_lut: lumix_photo_style,
            title: Some(title),
            domain: log_domain,
            ..ExportLutOptions::default()
        };
        let roots = self.snapshot.roots.clone();
        let library = Arc::clone(&self.library);
        let lut_resolver = Arc::clone(&self.lut_resolver);
        let proxy = self.proxy.clone();
        let _ = std::thread::Builder::new().name("mirume-lut-export".into()).spawn(move || {
            let gate = WriteGate::new();
            for root in &roots {
                let _ = gate.protect(root);
            }
            let parent = destination.parent().map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
            let status = match crate::workspace::allow_and_register_export_dir(
                &gate,
                Some(&library),
                &roots,
                &parent,
            ) {
                Err(e) => format!("LUT export error: {e}"),
                Ok(()) => match write_export_lut(&destination, &recipe, &opts, Some(&*lut_resolver as &dyn LutResolver), &gate) {
                    Ok((bytes, warnings)) if warnings.is_empty() => {
                        format!("Exported {} ({:.1} KB)", destination.display(), bytes as f64 / 1024.0)
                    }
                    Ok((bytes, warnings)) => format!("Exported ({:.1} KB) · {}", bytes as f64 / 1024.0, warnings.join("; ")),
                    Err(e) => format!("LUT export error: {e}"),
                },
            };
            let _ = proxy.send_event(UserEvent::LutExportFinished { window: id, status });
        });
    }

}
