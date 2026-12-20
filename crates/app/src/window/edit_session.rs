use std::path::PathBuf;
use std::sync::Arc;
use mirume_db::Library;
use mirume_develop::masks::ExternalMaskProvider;
use mirume_develop::{EditHistory, EditRecipe};
use mirume_ml::AiMaskCache;

use crate::App;
use crate::wave3_actions::{recipe_needs_external_masks, rehydrate_cached_masks_for_recipe};
use crate::workers::{DbWriter, mark_own_write};
use crate::workspace::LibrarySnapshot;
use super::Win;

pub(crate) struct ActiveEdit {
    /// Grid/Viewer item key (`> 0` for master, `< 0` synthetic key for virtual copy tile).
    pub(crate) item_key: i64,
    /// Underlying SQLite `file.key` (`> 0`).
    pub(crate) file_key: i64,
    pub(crate) copy_id: Option<String>,
    pub(crate) recipe: EditRecipe,
    pub(crate) history: EditHistory,
}



impl Win {
    pub(crate) fn sync_edit_for_selection(
        &mut self,
        library: &Library,
        snap: &LibrarySnapshot,
        ai_cache: Option<&AiMaskCache>,
    ) -> bool {
        let cur_item = self.selected.and_then(|i| self.items.get(i)).cloned();
        let cur_key = cur_item.as_ref().map(|it| it.key);
        let eff_copy_id = cur_key.and_then(|ik| {
            let (_, vc_cid, _) = snap.resolve_item_target(ik);
            vc_cid.map(str::to_owned).or_else(|| self.active_copy_id.clone())
        });
        let same_target = match (&self.active_edit, cur_key) {
            (None, None) => true,
            (Some(e), Some(k)) => e.item_key == k && e.copy_id == eff_copy_id,
            _ => false,
        };
        if same_target {
            return false;
        }
        self.active_edit = cur_item.as_ref().map(|item| {
            let (file_key, _, _) = snap.resolve_item_target(item.key);
            let recipe = if let Some(cid) = &eff_copy_id {
                self.selected_meta
                    .as_ref()
                    .and_then(|m| m.copies.iter().find(|c| c.id == *cid))
                    .and_then(|c| c.edit_recipe.as_deref())
                    .and_then(|b| EditRecipe::from_json_bytes(b).ok())
                    .unwrap_or_default()
            } else {
                library
                    .file_edit(file_key)
                    .ok()
                    .flatten()
                    .and_then(|rec| EditRecipe::from_json_bytes(&rec.recipe).ok())
                    .unwrap_or_default()
            };
            let history = EditHistory::new(recipe.clone());
            ActiveEdit {
                item_key: item.key,
                file_key,
                copy_id: eff_copy_id.clone(),
                recipe,
                history,
            }
        });
        let recipe = self.active_edit.as_ref().map(|e| e.recipe.clone()).unwrap_or_default();
        self.external_masks = ExternalMaskProvider::default();
        self.detected_face_count = 0;
        self.has_faces = false;
        if let (Some(item), Some(cache)) = (cur_item.as_ref(), ai_cache) {
            let master_key = snap.master_file_key(item.key);
            let (prov, face_cnt) = rehydrate_cached_masks_for_recipe(
                cache,
                master_key,
                item.size,
                item.orientation,
                item.pixel_size,
                &recipe,
            );
            if let Some(cnt) = face_cnt {
                self.detected_face_count = cnt;
                self.has_faces = cnt > 0;
            }
            let has_any_mask = prov.subject.is_some()
                || prov.people.is_some()
                || !prov.selections.is_empty()
                || !prov.faces.is_empty();
            self.external_masks = prov;
            if has_any_mask || recipe_needs_external_masks(&recipe) {
                self.viewer.set_external_masks(Some(Arc::new(self.external_masks.clone())));
            } else {
                self.viewer.set_external_masks(None);
            }
        } else {
            self.viewer.set_external_masks(None);
        }
        self.viewer.set_recipe(recipe, false);
        self.last_grid_hist_sig = None;
        self.pending_grid_hist_sig = None;
        self.dirty = true;
        true
    }


    pub(crate) fn persist_edit(db_writer: &DbWriter, library: &Library, file_key: i64, copy_id: Option<&str>, recipe: &EditRecipe) {
        mark_own_write();
        let norm = recipe.normalized();
        let cid_owned = copy_id.map(str::to_owned);
        let payload = if norm.is_identity() {
            None
        } else {
            norm.canonical_json_bytes().ok().map(|b| (b, norm.content_hash()))
        };
        db_writer.submit(library, move |lib| {
            mark_own_write();
            if let Some(cid) = cid_owned.as_deref() {
                match payload.as_ref() {
                    Some((bytes, hash)) => {
                        let _ = lib.set_virtual_copy_edit(cid, Some(bytes), Some(hash));
                    }
                    None => {
                        let _ = lib.set_virtual_copy_edit(cid, None, None);
                    }
                }
            } else {
                match payload.as_ref() {
                    Some((bytes, hash)) => {
                        let _ = lib.set_file_edit(file_key, bytes, hash);
                    }
                    None => {
                        let _ = lib.delete_file_edit(file_key);
                    }
                }
            }
            mark_own_write();
        });
    }


    pub(crate) fn commit_recipe(&mut self, library: &Library, recipe: EditRecipe) -> Option<(i64, Option<String>, EditRecipe)> {
        if let Some(edit) = &mut self.active_edit {
            let norm = recipe.normalized();
            edit.history.push(norm.clone());
            edit.recipe = norm.clone();
            let fk = edit.file_key;
            let cid = edit.copy_id.clone();
            Win::persist_edit(&self.db_writer, library, fk, cid.as_deref(), &norm);
            self.edited_thumb_dirty = true;
            self.last_preview_dragging = false;
            self.hover_preview_active = false;
            self.last_hover_preview_hash = None;
            self.pending_grid_hist_sig = None;
            self.pending_xmp_edit = Some((fk, cid.clone(), norm.clone()));
            self.viewer.set_recipe(norm.clone(), false);
            self.dirty = true;
            return Some((fk, cid, norm));
        }
        None
    }


    pub(crate) fn undo_edit(&mut self, library: &Library) -> Option<(i64, Option<String>, EditRecipe)> {
        if let Some(edit) = &mut self.active_edit
            && let Some(prev) = edit.history.undo().cloned()
        {
            edit.recipe = prev.clone();
            let fk = edit.file_key;
            let cid = edit.copy_id.clone();
            Win::persist_edit(&self.db_writer, library, fk, cid.as_deref(), &prev);
            self.edited_thumb_dirty = true;
            self.last_preview_dragging = false;
            self.hover_preview_active = false;
            self.last_hover_preview_hash = None;
            self.pending_grid_hist_sig = None;
            self.pending_xmp_edit = Some((fk, cid.clone(), prev.clone()));
            self.viewer.set_recipe(prev.clone(), false);
            self.dirty = true;
            return Some((fk, cid, prev));
        }
        None
    }


    pub(crate) fn redo_edit(&mut self, library: &Library) -> Option<(i64, Option<String>, EditRecipe)> {
        if let Some(edit) = &mut self.active_edit
            && let Some(next) = edit.history.redo().cloned()
        {
            edit.recipe = next.clone();
            let fk = edit.file_key;
            let cid = edit.copy_id.clone();
            Win::persist_edit(&self.db_writer, library, fk, cid.as_deref(), &next);
            self.edited_thumb_dirty = true;
            self.last_preview_dragging = false;
            self.hover_preview_active = false;
            self.last_hover_preview_hash = None;
            self.pending_grid_hist_sig = None;
            self.pending_xmp_edit = Some((fk, cid.clone(), next.clone()));
            self.viewer.set_recipe(next.clone(), false);
            self.dirty = true;
            return Some((fk, cid, next));
        }
        None
    }


    pub(crate) fn jump_edit_history(&mut self, library: &Library, index: usize) -> Option<(i64, Option<String>, EditRecipe)> {
        if let Some(edit) = &mut self.active_edit
            && let Some(target) = edit.history.jump(index).cloned()
        {
            edit.recipe = target.clone();
            let fk = edit.file_key;
            let cid = edit.copy_id.clone();
            Win::persist_edit(&self.db_writer, library, fk, cid.as_deref(), &target);
            self.edited_thumb_dirty = true;
            self.last_preview_dragging = false;
            self.hover_preview_active = false;
            self.last_hover_preview_hash = None;
            self.pending_grid_hist_sig = None;
            self.pending_xmp_edit = Some((fk, cid.clone(), target.clone()));
            self.viewer.set_recipe(target.clone(), false);
            self.dirty = true;
            return Some((fk, cid, target));
        }
        None
    }

}

impl App {
    /// Loads the persisted recipe for any grid item key (master file or synthetic virtual copy).
    pub(crate) fn item_recipe(&self, item_key: i64) -> EditRecipe {
        match self.snapshot.resolve_item_target(item_key) {
            (master_key, Some(cid), _) => self
                .library
                .virtual_copies(master_key)
                .ok()
                .and_then(|vcs| vcs.into_iter().find(|c| c.id == cid))
                .and_then(|c| c.edit_recipe)
                .and_then(|b| EditRecipe::from_json_bytes(&b).ok())
                .unwrap_or_default(),
            (master_key, None, _) => self
                .library
                .file_edit(master_key)
                .ok()
                .flatten()
                .and_then(|r| EditRecipe::from_json_bytes(&r.recipe).ok())
                .unwrap_or_default(),
        }
    }


    /// Writes opt-in develop `.xmp` sidecars (masters only, through `WriteGate`) for edits
    /// committed since the last loop turn, off the UI thread so NAS mounts never stall rendering.
    /// Never runs unless `write_xmp_edits` is on.
    pub(crate) fn flush_pending_xmp_edits(&mut self) {
        let pending: Vec<(i64, Option<String>, EditRecipe)> =
            self.windows.values_mut().filter_map(|w| w.pending_xmp_edit.take()).collect();
        if !self.settings.write_xmp_edits || pending.is_empty() {
            return;
        }
        let writes: Vec<(PathBuf, EditRecipe)> = pending
            .into_iter()
            .filter(|(_, copy_id, _)| copy_id.is_none())
            .filter_map(|(file_key, _, recipe)| {
                self.snapshot.item_by_key(file_key).map(|it| (it.path.clone(), recipe))
            })
            .collect();
        if writes.is_empty() {
            return;
        }
        for (path, recipe) in writes {
            self.xmp_writer.write_develop(path, recipe);
        }
    }

}
