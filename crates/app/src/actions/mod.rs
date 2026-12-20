pub(crate) mod commands;
pub(crate) mod develop;
pub(crate) mod export;
pub(crate) mod immich_team;
pub(crate) mod library_ops;
pub(crate) mod triage;
pub(crate) mod user_events;
pub(crate) mod workspace_nav;

use std::sync::atomic::Ordering;

use mirume_core::{CommandId, catalog};
use mirume_ui::chrome::Action;
use winit::event_loop::ActiveEventLoop;
use winit::window::WindowId;

use crate::App;
#[cfg(target_os = "macos")]
use crate::mac;
use crate::window::helpers::command_allowed_under_modal;
use crate::{open_external_url, reveal_path};

impl App {
    pub(crate) fn handle_actions(
        &mut self,
        event_loop: &ActiveEventLoop,
        id: WindowId,
        actions: Vec<Action>,
        keys: Vec<CommandId>,
    ) {
        // Anything that acts on the grid's items sees the search the user has typed so far.
        let acts_on_items = !keys.is_empty()
            || actions.iter().any(|a| {
                matches!(
                    a,
                    Action::Command(..)
                        | Action::GridClick { .. }
                        | Action::GridMarqueeSelect { .. }
                        | Action::GridSelectIndex(_)
                        | Action::GridDragStart { .. }
                        | Action::GridContextReveal { .. }
                        | Action::GridNav { .. }
                        | Action::DragOut(_)
                )
            });
        if acts_on_items {
            self.flush_pending_filter_sync(id);
        }
        let blocked = self.windows.get(&id).is_some_and(|w| w.ui.blocks_commands());
        let text_focus = self.windows.get(&id).is_some_and(|w| w.ctx.egui_wants_keyboard_input());
        for key in keys {
            if blocked && !command_allowed_under_modal(key, text_focus) {
                continue;
            }
            self.dispatch(event_loop, Some(id), key, Vec::new());
        }
        let mut hover_preview_requested = false;
        for action in actions {
            match action {
                Action::Command(cmd, args) => self.dispatch(event_loop, Some(id), cmd, args),

                Action::DragOut(paths) => self.begin_drag_out(id, &paths),

                Action::StartWindowDrag => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        let _ = win.window.drag_window();
                        win.release_pointer = true;
                        win.dirty = true;
                    }
                }

                Action::ZoomWindow => {
                    if let Some(win) = self.windows.get(&id) {
                        #[cfg(target_os = "macos")]
                        mac::zoom(&win.window);
                        #[cfg(not(target_os = "macos"))]
                        win.window.set_maximized(!win.window.is_maximized());
                    }
                }

                Action::Reveal(path) => reveal_path(&path),

                Action::OpenUrl(url) => open_external_url(&url),

                Action::DownloadUpdate => {
                    self.updater.start_download();
                    self.mark_all_dirty();
                }

                Action::InstallUpdate => {
                    match self.updater.install_and_relaunch() {
                        Ok(true) => {
                            self.dispatch(event_loop, Some(id), catalog::APP_QUIT, Vec::new());
                        }
                        Ok(false) => {}
                        Err(err) => {
                            eprintln!("mirume: update install failed: {err}");
                            self.mark_all_dirty();
                        }
                    }
                }

                Action::Settings(s) => self.apply_settings(s),

                Action::CancelActivity(act_id) => {
                    if let Some(token) = self.activity_cancellers.get(&act_id) {
                        token.store(true, Ordering::Release);
                    }
                    self.update_activity(act_id, None, "Cancelling…".to_owned(), None, false);
                }

                a @ (Action::CopyText(..)
                    | Action::CopyMediaToClipboard
                    | Action::CopyFilenameToClipboard
                    | Action::CopyPathToClipboard
                    | Action::CreateAlbum(..)
                    | Action::CreateAlbumGroup { .. }
                    | Action::MoveAlbumToGroup { .. }
                    | Action::NewAlbumWithSelected(..)
                    | Action::RenameAlbum { .. }
                    | Action::DeleteAlbum(..)
                    | Action::DeleteAlbumGroup(..)
                    | Action::AddSelectedToAlbum(..)
                    | Action::RemoveSelectedFromAlbum(..)
                    | Action::OpenSmartAlbumEditor(..)
                    | Action::SaveSmartAlbum { .. }
                    | Action::DeleteSmartAlbum(..)
                    | Action::PutBackFromTrash(..)
                    | Action::OpenOsTrashInFinder
                    | Action::RestoreAllCulled
                    | Action::CullKeys(..)
                    | Action::RequestConfirmTrashSelected
                    | Action::RequestConfirmTrashAllCulled
                    | Action::RequestConfirmTrashKeys(..)
                    | Action::MoveSelectedToOsTrash
                    | Action::MoveKeysToOsTrash(..)
                    | Action::SetRating(..)
                    | Action::RaiseRating
                    | Action::ToggleReject
                    | Action::SetColorLabel(..)
                    | Action::ToggleBin
                    | Action::SaveNote(..)
                    | Action::AddTag(..)
                    | Action::RemoveTag(..)
                    | Action::RenameAlbumGroup { .. }
                    | Action::EmptyBin
                    | Action::AddItemsToAlbum { .. }
                    | Action::SaveNoteForItem { .. }
                    | Action::OpenNewAlbumPrompt) => self.handle_triage_action(id, a),
                a @ (Action::DevelopPreview { .. }
                    | Action::DevelopCommit(..)
                    | Action::DevelopUndo
                    | Action::DevelopRedo
                    | Action::DevelopJumpHistory(..)
                    | Action::DevelopReset
                    | Action::DevelopSyncToSelected
                    | Action::AutoLight
                    | Action::AutoWhiteBalance
                    | Action::AutoStraighten
                    | Action::PickWhiteBalanceAt(..)
                    | Action::SampleColorRangeAt { .. }
                    | Action::SampleLuminanceRangeAt { .. }
                    | Action::RequestAiMask { .. }
                    | Action::SetPortraitSliders { .. }
                    | Action::BrushDab { .. }
                    | Action::PickLutFile { .. }
                    | Action::ApplyBundledFilmLut { .. }
                    | Action::HoverPreviewRecipe(..)
                    | Action::HoverPreviewBundledLut { .. }
                    | Action::PickLookMatchReferenceImage
                    | Action::ApplyLookMatchTake(..)
                    | Action::SaveReferenceLook(..)
                    | Action::ApplySavedReferenceLook { .. }
                    | Action::DeleteSavedReferenceLook(..)
                    | Action::CopyEdits
                    | Action::PasteEditsAll
                    | Action::PasteEditsSelective(..)
                    | Action::CreateSnapshot(..)
                    | Action::ApplySnapshot(..)
                    | Action::DeleteSnapshot(..)
                    | Action::SaveStyle(..)
                    | Action::ApplyStyle(..)
                    | Action::DeleteStyle(..)
                    | Action::ImportStyleFile
                    | Action::ExportStyleFile(..)
                    | Action::CreateVirtualCopy
                    | Action::SelectVirtualCopy(..)
                    | Action::DeleteVirtualCopy(..)
                    | Action::SetCropEditing(..)
                    | Action::PickSkinToneAt(..)
                    | Action::DetectFacesNow
                    | Action::TogglePinLut(..)
                    | Action::DropLookMatchReferenceImage(..)
                    | Action::PasteLookMatchReferenceImage
                    | Action::UseSelectedAsLookMatchReference
                    | Action::ReorderMaskLayer { .. }
                    | Action::UpdateSnapshot(..)
                    | Action::RenameSnapshot { .. }
                    | Action::CreateSnapshotFromHistory { .. }
                    | Action::SetPortraitSlidersForFace { .. }
                    | Action::RequestAiFaceMaskForFace { .. }
                    | Action::EnsureRetouchLayer { .. }
                    | Action::SetColorRangePreview(..)) => {
                    self.handle_develop_action(id, a, &mut hover_preview_requested);
                }
                a @ (Action::SetScope(..)
                    | Action::ToggleMultiScope { .. }
                    | Action::OpenInNewTab(..)
                    | Action::OpenInSplit(..)
                    | Action::SetFilter(..)
                    | Action::SearchChanged(..)
                    | Action::GridClick { .. }
                    | Action::GridMarqueeSelect { .. }
                    | Action::GridSelectIndex(..)
                    | Action::GridDragStart { .. }
                    | Action::GridContextReveal { .. }
                    | Action::GridScroll { .. }
                    | Action::GridScrollFraction(..)
                    | Action::GridScrollFractionEased(..)
                    | Action::GridTileSize(..)
                    | Action::GridZoom { .. }
                    | Action::GridNav { .. }
                    | Action::ToggleGridShowOriginal
                    | Action::ToggleRawJpegCompanion
                    | Action::SelectFilmstripIndex(..)
                    | Action::ViewerClose
                    | Action::ViewerToggleZoom { .. }
                    | Action::ViewerSetFit
                    | Action::ViewerSetActual
                    | Action::ViewerPanToNormalized(..)
                    | Action::ViewerZoom { .. }
                    | Action::ViewerZoomStep { .. }
                    | Action::ViewerPan { .. }
                    | Action::SetCompare(..)
                    | Action::SetSurroundBg(..)
                    | Action::ToggleFocusMode
                    | Action::SetDiagnostics(..)
                    | Action::SetOverlayTool(..)
                    | Action::VideoTogglePlay
                    | Action::VideoSeek(..)
                    | Action::VideoStepSecs(..)
                    | Action::VideoStepFrames(..)
                    | Action::VideoShuttle(..)
                    | Action::VideoToggleMute
                    | Action::VideoSetVolume(..)
                    | Action::CycleLogProfile
                    | Action::SetLogCorrection(..)
                    | Action::NewTab
                    | Action::DuplicateTab(..)
                    | Action::SelectTab(..)
                    | Action::CloseTab(..)
                    | Action::CloseOtherTabs(..)
                    | Action::ReopenClosedTab
                    | Action::ToggleSplit
                    | Action::SplitFocusedPane(..)
                    | Action::SetSplitRatio { .. }
                    | Action::FocusPane(..)
                    | Action::FocusPaneInDirection(..)
                    | Action::ToggleLinkPanes(..)
                    | Action::MoveTabToPane { .. }
                    | Action::TearOffTabToNewWindow(..)
                    | Action::OpenItemInNewTab(..)
                    | Action::OpenItemInSplit(..)
                    | Action::OpenItemInNewWindow(..)
                    | Action::MoveTabToPaneAt { .. }
                    | Action::GridTopInset(..)
                    | Action::NewTabInPane(..)
                    | Action::DuplicateTabInPane { .. }
                    | Action::SplitPane { .. }
                    | Action::CloseOtherTabsInPane { .. }
                    | Action::SelectTabByIndex(..)
                    | Action::CrossWindowTabDragUpdate { .. }
                    | Action::CrossWindowAssetDragUpdate { .. }
                    | Action::CrossWindowDragEnd
                    | Action::TearOffTabAt { .. }
                    | Action::DropAssetsOnPaneAt { .. }
                    | Action::TearOffAssetsAt { .. }
                    | Action::NavigateDay(..)
                    | Action::ViewerMultiClick { .. }) => {
                    self.handle_workspace_nav_action(event_loop, id, a);
                }
                a @ (Action::NewProject
                    | Action::OpenProject(..)
                    | Action::SaveProjectAs
                    | Action::OpenImportSheet(..)
                    | Action::PickImportSource
                    | Action::PickImportDestination
                    | Action::RunImport { .. }
                    | Action::EjectVolume(..)
                    | Action::OpenRelinkSheet
                    | Action::PickRelinkFolder
                    | Action::RunRelink(..)
                    | Action::OpenDuplicatesSheet
                    | Action::ScanDuplicates
                    | Action::TrashDuplicates(..)
                    | Action::OpenCaptureOneSheet
                    | Action::PickCaptureOneCatalog
                    | Action::RunCaptureOneImport(..)
                    | Action::ResolveForeignXmp { .. }
                    | Action::ClearThumbnailCache
                    | Action::RevealDebugLog
                    | Action::AddFolderToImport(..)
                    | Action::AddSingleFilesInPlace(..)
                    | Action::RescanRoot(..)
                    | Action::IncludeWholeFolder(..)
                    | Action::RelinkRoot(..)
                    | Action::RemoveRoot(..)
                    | Action::CancelScan
                    | Action::CloseProject
                    | Action::PickCaptureOneFolderMapping { .. }
                    | Action::RunCaptureOneImportWithOptions { .. }
                    | Action::SetDuplicateKeeper { .. }
                    | Action::RemoveDuplicatesFromLibrary(..)) => {
                    self.handle_library_action(id, a);
                }
                a @ (Action::ImmichSaveConfig { .. }
                    | Action::ImmichTestConnection
                    | Action::ImmichSyncNow
                    | Action::ImmichFindMyMappings
                    | Action::ImmichPublishSelectedEdits
                    | Action::TeamCreate { .. }
                    | Action::TeamJoin { .. }
                    | Action::TeamAddRoot
                    | Action::TeamSync
                    | Action::TeamToggleClaim
                    | Action::TeamForceReadAgain
                    | Action::TeamLeave
                    | Action::PickImmichEditsRoot
                    | Action::TeamLocateSharedRoot(..)
                    | Action::TeamSetAuthor(..)
                    | Action::TeamStartReview(..)
                    | Action::TeamEndReview(..)) => self.handle_immich_team_action(id, a),
                a @ (Action::OpenExportLutSheet
                    | Action::RunExportLut { .. }
                    | Action::OpenExportSheet
                    | Action::PickExportDestination
                    | Action::RunExport { .. }
                    | Action::SaveExportPresetLibrary(..)
                    | Action::RunMultiRecipeExport(..)
                    | Action::PickExportLutDestination
                    | Action::RunExportLutWithDomain { .. }) => self.handle_export_action(id, a),
            }
        }
        // Cleanly revert live hover preview whenever pointer leaves a preset/LUT card.
        if !hover_preview_requested
            && let Some(win) = self.windows.get_mut(&id)
            && win.hover_preview_active
        {
            win.hover_preview_active = false;
            win.last_hover_preview_hash = None;
            let committed = win.active_edit.as_ref().map(|e| e.recipe.clone()).unwrap_or_default();
            win.viewer.set_recipe(committed, false);
            win.dirty = true;
        }
    }
}
