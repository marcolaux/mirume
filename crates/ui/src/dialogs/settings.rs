use std::path::PathBuf;

use egui::{Align, Layout, Margin, RichText, Ui};

use crate::design::{self, ButtonSize, ButtonVariant, ModalSheetConfig, SemanticTone, Space, TextFieldConfig, Type};
use crate::i18n::Language;
use crate::icons::Icon;
use crate::state::{
    Action, Appearance, Frame, Output, Settings, SettingsTab, SurroundBg, UpdateChannelUi, WindowUi,
};
use crate::theme::Palette;

use super::activity_updates::render_update_controls;
use super::{confirm_leave_team_dialog, consume_escape, format_bytes};

// ============================================================================
// 8. 3-Tab Settings (Native Preferences Window + Fallback Sheet)
// ============================================================================

/// Renders the standalone native Preferences window content (`General`, `Immich`, `Team`)
/// using Mirume's macOS design language (`design::preferences_tab_bar`, grouped inset
/// cards, animated toggle switches, sliding segmented controls, and semantic buttons).
///
/// Pressing `Esc` sets `st.settings_open = false` so the host window closes cleanly.
pub fn settings_window_ui(ui: &mut Ui, st: &mut WindowUi, f: &Frame<'_>) -> Output {
    let mut out = Output::default();
    let p = f.palette;
    let leave_was_open = st.confirm_leave_team;
    if !leave_was_open && consume_escape(ui.ctx()) {
        st.settings_open = false;
        st.confirm_clear_cache = false;
        return out;
    }

    let mut s = f.settings;

    let general_lbl = f.tr.t("settings-tab-general");
    let team_lbl = f.tr.t("settings-tab-team");

    egui::Panel::top("mirume-settings-toolbar")
        .frame(egui::Frame::new().fill(p.bar))
        .show_separator_line(false)
        .show(ui, |ui| {
            design::preferences_tab_bar(
                ui,
                p,
                &mut st.settings_tab,
                &[
                    (SettingsTab::General, Icon::Wrench, &general_lbl),
                    (SettingsTab::Immich, Icon::Cloud, "Immich"),
                    (SettingsTab::Team, Icon::Person, &team_lbl),
                ],
            );
        });

    egui::CentralPanel::default()
        .frame(
            egui::Frame::new()
                .fill(design::preferences_canvas(p))
                .inner_margin(Margin::symmetric(20, 16)),
        )
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("mirume-settings-body-scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    render_settings_tab_body(ui, p, st, &mut s, f, &mut out);
                });
        });

    if st.confirm_leave_team {
        confirm_leave_team_dialog(ui.ctx(), st, f, &mut out);
    }

    if s != f.settings {
        out.actions.push(Action::Settings(s));
    }
    out
}

/// In-window 3-tab Settings sheet fallback (used in single-window tests or when
/// `st.settings_open` is explicitly toggled on a main window).
pub fn settings_sheet(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    if !st.settings_open {
        return;
    }

    let p = f.palette;
    let mut open = st.settings_open;
    let mut s = f.settings;

    let outcome = design::modal_sheet_frame(
        ctx,
        p,
        ModalSheetConfig::fixed_size("mirume-settings-sheet", None, 560.0, 520.0)
            .with_fill(design::preferences_canvas(p))
            .with_inner_margin(Margin::ZERO)
            .with_allow_escape(!st.confirm_leave_team),
        |ui, _handle| {
            let general_lbl = f.tr.t("settings-tab-general");
            let team_lbl = f.tr.t("settings-tab-team");
            design::preferences_tab_bar(
                ui,
                p,
                &mut st.settings_tab,
                &[
                    (SettingsTab::General, Icon::Wrench, &general_lbl),
                    (SettingsTab::Immich, Icon::Cloud, "Immich"),
                    (SettingsTab::Team, Icon::Person, &team_lbl),
                ],
            );
            egui::Frame::new()
                .inner_margin(Margin::symmetric(18, 14))
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("mirume-settings-sheet-scroll")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            render_settings_tab_body(ui, p, st, &mut s, f, out);
                        });
                });
        },
    );

    if outcome.dismissed {
        open = false;
    }
    if !open {
        st.confirm_clear_cache = false;
    }
    st.settings_open = open;
    if s != f.settings {
        out.actions.push(Action::Settings(s));
    }
}

fn render_settings_tab_body(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    s: &mut Settings,
    f: &Frame<'_>,
    out: &mut Output,
) {
    match st.settings_tab {
        SettingsTab::General => render_settings_general_tab(ui, p, st, s, f, out),
        SettingsTab::Immich => render_settings_immich_tab(ui, p, st, f, out),
        SettingsTab::Team => render_settings_team_tab(ui, p, st, f, out),
    }
}

fn render_settings_general_tab(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    s: &mut Settings,
    f: &Frame<'_>,
    out: &mut Output,
) {
    // 1. Appearance & Interface
    design::settings_card(ui, p, Some("Appearance"), None, |ui| {
        let lang_title = f.tr.t("settings-language");
        let lang_label = |l: Option<Language>| match l {
            None => f.tr.t("settings-language-system"),
            Some(Language::English) => "English".to_owned(),
            Some(Language::German) => "Deutsch".to_owned(),
        };
        design::settings_row(ui, p, &lang_title, None, |ui| {
            egui::ComboBox::from_id_salt("settings-sheet-lang")
                .popup_style(design::macos_menu_style(p))
                .width(150.0)
                .selected_text(lang_label(s.language))
                .show_ui(ui, |ui| {
                    for l in [None, Some(Language::English), Some(Language::German)] {
                        ui.selectable_value(&mut s.language, l, lang_label(l));
                    }
                });
        });

        design::settings_row_divider(ui, p);

        let app_title = f.tr.t("settings-appearance");
        let sys_lbl = f.tr.t("settings-appearance-system");
        let light_lbl = f.tr.t("settings-appearance-light");
        let dark_lbl = f.tr.t("settings-appearance-dark");
        design::settings_row(ui, p, &app_title, None, |ui| {
            design::segmented_control(
                ui,
                p,
                "settings-appearance-seg",
                &mut s.appearance,
                &[
                    (Appearance::System, sys_lbl.as_str()),
                    (Appearance::Light, light_lbl.as_str()),
                    (Appearance::Dark, dark_lbl.as_str()),
                ],
            );
        });

        design::settings_row_divider(ui, p);

        let bg_title = f.tr.t("settings-viewer-bg");
        design::settings_row(
            ui,
            p,
            &bg_title,
            Some("Neutral greys stay fixed across Light and Dark mode."),
            |ui| {
                design::surround_swatch_picker(ui, p, &mut s.default_surround_bg, |bg| match bg {
                    SurroundBg::Black => f.tr.t("viewer-bg-black"),
                    SurroundBg::Dark => f.tr.t("viewer-bg-dark"),
                    SurroundBg::MidGrey => f.tr.t("viewer-bg-grey"),
                    SurroundBg::LightGrey => f.tr.t("viewer-bg-light-grey"),
                    SurroundBg::White => f.tr.t("viewer-bg-white"),
                });
            },
        );

        design::settings_row_divider(ui, p);

        let glass_title = f.tr.t("settings-liquid-glass");
        design::settings_row(
            ui,
            p,
            &glass_title,
            Some("Frosted vibrancy on the sidebar and floating viewer controls."),
            |ui| {
                design::toggle_switch(ui, p, &mut s.liquid_glass_transparency);
            },
        );

        design::settings_row_divider(ui, p);

        let chime_title = f.tr.t("settings-rating-chime");
        design::settings_row(
            ui,
            p,
            &chime_title,
            Some("Subtle chime when assigning star ratings."),
            |ui| {
                design::toggle_switch(ui, p, &mut s.rating_chime);
            },
        );
    });

    ui.add_space(Space::LG);

    // 2. Video & XMP Sidecars
    design::settings_card(ui, p, Some("Video & XMP Sidecars"), None, |ui| {
        let log_title = f.tr.t("settings-auto-log");
        design::settings_row(
            ui,
            p,
            &log_title,
            Some("Display-only GPU Rec. 709 preview for detected LOG clips. Originals stay untouched."),
            |ui| {
                design::toggle_switch(ui, p, &mut s.applies_log_correction);
            },
        );

        design::settings_row_divider(ui, p);

        let xmp_ratings = f.tr.t("settings-xmp-ratings");
        design::settings_row(
            ui,
            p,
            &xmp_ratings,
            Some("Save star ratings, rejects, and color labels into .xmp sidecars."),
            |ui| {
                design::toggle_switch(ui, p, &mut s.write_xmp_ratings);
            },
        );

        design::settings_row_divider(ui, p);

        let xmp_tags = f.tr.t("settings-xmp-tags");
        design::settings_row(
            ui,
            p,
            &xmp_tags,
            Some("Write keywords to dc:subject in .xmp sidecars."),
            |ui| {
                design::toggle_switch(ui, p, &mut s.write_xmp_tags);
            },
        );

        design::settings_row_divider(ui, p);

        let xmp_edits = f.tr.t("settings-xmp-edits");
        design::settings_row(
            ui,
            p,
            &xmp_edits,
            Some("Write Lightroom-compatible adjustments without overwriting foreign settings."),
            |ui| {
                design::toggle_switch(ui, p, &mut s.write_xmp_edits);
            },
        );

        design::settings_row_divider(ui, p);

        let xmp_foreign = f.tr.t("settings-read-foreign-xmp");
        design::settings_row(
            ui,
            p,
            &xmp_foreign,
            Some("Offer to import develop settings when a Lightroom/ACR sidecar is detected."),
            |ui| {
                design::toggle_switch(ui, p, &mut s.read_foreign_xmp);
            },
        );
    });

    ui.add_space(Space::LG);

    // 3. Storage & Diagnostics
    design::settings_card(ui, p, Some("Storage & Diagnostics"), None, |ui| {
        let cache_title = f.tr.t("settings-cache");
        design::settings_row(
            ui,
            p,
            &cache_title,
            Some("Cached grid thumbnails and previews. Photos, ratings, and edits are never touched."),
            |ui| {
                if st.confirm_clear_cache {
                    let cancel_lbl = f.tr.t("export-cancel");
                    if design::button(ui, p, &cancel_lbl, ButtonVariant::Secondary, ButtonSize::Small).clicked() {
                        st.confirm_clear_cache = false;
                    }
                    let confirm_lbl = f.tr.t("settings-cache-confirm-btn");
                    if design::button(ui, p, &confirm_lbl, ButtonVariant::Destructive, ButtonSize::Small).clicked() {
                        st.confirm_clear_cache = false;
                        out.actions.push(Action::ClearThumbnailCache);
                    }
                    ui.label(
                        RichText::new(f.tr.t("settings-cache-confirm-prompt"))
                            .font(Type::caption())
                            .color(p.warning),
                    );
                } else {
                    let clear_lbl = f.tr.t("settings-cache-clear");
                    if design::button(ui, p, &clear_lbl, ButtonVariant::Secondary, ButtonSize::Small).clicked() {
                        st.confirm_clear_cache = true;
                    }
                    design::status_badge(ui, p, &format_bytes(f.cache_bytes), SemanticTone::Neutral, false);
                }
            },
        );

        design::settings_row_divider(ui, p);

        design::settings_row(
            ui,
            p,
            "Diagnostics Log",
            Some("Local log of startup, Immich, project, thumbnail, and crash events."),
            |ui| {
                if design::button(ui, p, "Show in Finder", ButtonVariant::Secondary, ButtonSize::Small).clicked() {
                    out.actions.push(Action::RevealDebugLog);
                }
            },
        );
    });

    ui.add_space(Space::LG);

    // 4. Updates
    let updates_title = f.tr.t("settings-updates");
    design::settings_card(ui, p, Some(&updates_title), None, |ui| {
        match st.update_ui.channel {
            UpdateChannelUi::LinuxFlatpak => {
                design::settings_row(ui, p, "Mirume", Some(&f.tr.t("settings-updates-flatpak")), |ui| {
                    design::status_badge(ui, p, f.app_version, SemanticTone::Neutral, false);
                });
            }
            _ => {
                if f.updates_available {
                    let auto_lbl = f.tr.t("settings-auto-check");
                    design::settings_row(
                        ui,
                        p,
                        &auto_lbl,
                        Some("Periodically check for new versions in the background."),
                        |ui| {
                            design::toggle_switch(ui, p, &mut s.auto_check_updates);
                        },
                    );
                    design::settings_row_divider(ui, p);
                }

                design::settings_row(ui, p, "Software Update", Some(f.app_version), |ui| {
                    if f.updates_available {
                        render_update_controls(ui, p, st, f, out);
                    } else {
                        design::status_badge(
                            ui,
                            p,
                            &f.tr.t("settings-updates-unavailable"),
                            SemanticTone::Neutral,
                            false,
                        );
                    }
                });

                if let Some(warn) = &st.update_ui.preflight_warning {
                    ui.add_space(Space::SM);
                    design::callout_banner(ui, p, SemanticTone::Warning, Icon::Warning, warn, None);
                }
            }
        }
    });

    ui.add_space(Space::MD);
    ui.label(
        RichText::new("Bundled film emulation LUTs include spektrafilm profiles licensed under CC BY-SA 4.0.")
            .font(Type::micro())
            .color(p.tertiary),
    );
}


fn render_settings_immich_tab(ui: &mut Ui, p: &Palette, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let im = &mut st.immich_settings;

    // 1. Account & Connection
    let mut conn_badge = |ui: &mut Ui| {
        if im.syncing {
            design::status_badge(ui, p, "Syncing…", SemanticTone::Accent, true);
        } else if im.connected {
            design::status_badge(
                ui,
                p,
                &format!("Connected · {} assets", im.asset_count),
                SemanticTone::Success,
                true,
            );
        } else {
            design::status_badge(ui, p, "Not connected", SemanticTone::Neutral, true);
        }
    };
    design::settings_card(ui, p, Some("Server Connection"), Some(&mut conn_badge), |ui| {
        let url_lbl = f.tr.t("immich-server-url");
        design::settings_row(ui, p, &url_lbl, None, |ui| {
            design::text_field(
                ui,
                p,
                "immich-server-url-field",
                &mut im.server_url,
                "https://photos.example.com",
                280.0,
            );
        });

        design::settings_row_divider(ui, p);

        let key_lbl = f.tr.t("immich-api-key");
        design::settings_row(ui, p, &key_lbl, None, |ui| {
            if im.has_saved_key {
                design::status_badge(ui, p, "Keychain", SemanticTone::Success, false);
            }
            design::text_field_with_config(
                ui,
                p,
                "immich-api-key-field",
                &mut im.api_key_draft,
                TextFieldConfig::new(
                    if im.has_saved_key { "Stored in Keychain" } else { "Paste Immich API key" },
                    if im.has_saved_key { 205.0 } else { 280.0 },
                )
                .password(true),
            );
        });

        design::settings_row_divider(ui, p);

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = Space::SM;
            if design::button(ui, p, "Save Settings", ButtonVariant::Primary, ButtonSize::Regular).clicked() {
                let key = (!im.api_key_draft.trim().is_empty()).then(|| im.api_key_draft.trim().to_owned());
                out.actions.push(Action::ImmichSaveConfig {
                    server_url: im.server_url.trim().to_owned(),
                    api_key: key,
                    publish_edits: im.publish_edits,
                    edits_root: im.edits_root.clone(),
                    path_mappings: im.path_mappings.clone(),
                });
            }
            if design::button(ui, p, "Test Connection", ButtonVariant::Secondary, ButtonSize::Regular).clicked() {
                out.actions.push(Action::ImmichTestConnection);
            }
            if design::button_with_icon(
                ui,
                p,
                None,
                "Sync Now",
                ButtonVariant::Secondary,
                ButtonSize::Regular,
                !im.syncing,
            )
            .clicked()
            {
                out.actions.push(Action::ImmichSyncNow);
            }
        });
    });

    if let Some(status) = &im.status {
        ui.add_space(Space::SM);
        let tone = if status.to_ascii_lowercase().contains("error") || status.to_ascii_lowercase().contains("fail") {
            SemanticTone::Danger
        } else {
            SemanticTone::Neutral
        };
        design::callout_banner(ui, p, tone, Icon::Info, status, None);
    }

    ui.add_space(Space::LG);

    // 2. Edit Publishing (`__edit`)
    design::settings_card(ui, p, Some("Edit Publishing"), None, |ui| {
        let pub_lbl = f.tr.t("immich-publish-edits");
        design::settings_row(
            ui,
            p,
            &pub_lbl,
            Some("Export developed renders into a sibling __edit folder without touching originals."),
            |ui| {
                design::toggle_switch(ui, p, &mut im.publish_edits);
            },
        );

        design::settings_row_divider(ui, p);

        let root_lbl = im
            .edits_root
            .as_ref()
            .map(|r| r.display().to_string())
            .unwrap_or_else(|| "Default (__edit/ beside source)".to_owned());
        design::settings_row(ui, p, "Render Destination", Some(&root_lbl), |ui| {
            let pub_now = f.tr.t("immich-publish-now");
            if design::button_with_icon(
                ui,
                p,
                None,
                &pub_now,
                ButtonVariant::Secondary,
                ButtonSize::Small,
                f.selected_count > 0,
            )
            .clicked()
            {
                out.actions.push(Action::ImmichPublishSelectedEdits);
            }
            let choose_lbl = f.tr.t("immich-choose-edits-root");
            if design::button(ui, p, &choose_lbl, ButtonVariant::Secondary, ButtonSize::Small).clicked() {
                out.actions.push(Action::PickImmichEditsRoot);
            }
        });
    });

    ui.add_space(Space::LG);

    // 3. External Library Path Mappings
    let mut find_mine_clicked = false;
    let mut header_action = |ui: &mut Ui| {
        if design::button(ui, p, "Find Mine", ButtonVariant::Secondary, ButtonSize::Small)
            .on_hover_text("Auto-match Immich external paths to local folders")
            .clicked()
        {
            find_mine_clicked = true;
        }
    };
    design::settings_card(ui, p, Some("External Library Path Mappings"), Some(&mut header_action), |ui| {
        if im.path_mappings.is_empty() {
            ui.label(
                RichText::new("Map Immich server folder prefixes to where those folders are mounted on this Mac.")
                    .font(Type::caption())
                    .color(p.secondary),
            );
            ui.add_space(Space::SM);
        } else {
            let mut remove_idx = None;
            egui::ScrollArea::vertical()
                .id_salt("immich-mappings-scroll")
                .max_height(116.0)
                .show(ui, |ui| {
                    for (idx, (remote, local)) in im.path_mappings.iter_mut().enumerate() {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            design::text_field(ui, p, ("immich-map-remote", idx), remote, "/mnt/photos", 180.0);
                            ui.label(RichText::new("→").color(p.tertiary));
                            let mut local_str = local.display().to_string();
                            if design::text_field(ui, p, ("immich-map-local", idx), &mut local_str, "/Volumes/Photos", 210.0)
                                .changed
                            {
                                *local = PathBuf::from(local_str);
                            }
                            if design::button_with_icon(
                                ui,
                                p,
                                Some(Icon::Close),
                                "",
                                ButtonVariant::Subtle,
                                ButtonSize::Small,
                                true,
                            )
                            .clicked()
                            {
                                remove_idx = Some(idx);
                            }
                        });
                        ui.add_space(4.0);
                    }
                });
            if let Some(rm) = remove_idx {
                im.path_mappings.remove(rm);
            }
            design::settings_row_divider(ui, p);
        }

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = Space::SM;
            design::text_field(
                ui,
                p,
                "immich-new-remote-prefix",
                &mut im.new_remote_prefix,
                "/mnt/nas/photos",
                240.0,
            );
            let can_add = !im.new_remote_prefix.trim().is_empty();
            if design::button_with_icon(
                ui,
                p,
                Some(Icon::Plus),
                "Add Mapping",
                ButtonVariant::Secondary,
                ButtonSize::Small,
                can_add,
            )
            .clicked()
            {
                let prefix = im.new_remote_prefix.trim().to_owned();
                im.path_mappings.push((prefix, PathBuf::new()));
                im.new_remote_prefix.clear();
            }
        });
    });
    if find_mine_clicked {
        out.actions.push(Action::ImmichFindMyMappings);
    }
}

fn render_settings_team_tab(ui: &mut Ui, p: &Palette, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let connected_status = f.team_status.filter(|t| t.connected);

    if let Some(ts) = connected_status {
        if st.team_author_draft.is_empty() && !ts.author.is_empty() {
            st.team_author_draft = ts.author.clone();
        }

        // 1. Team Overview Card
        let mut sync_clicked = false;
        let connected_lbl = f.tr.t("team-connected");
        let sync_lbl = f.tr.t("team-sync");
        let mut header_right = |ui: &mut Ui| {
            if design::button(ui, p, &sync_lbl, ButtonVariant::Secondary, ButtonSize::Small).clicked() {
                sync_clicked = true;
            }
            design::status_badge(ui, p, &connected_lbl, SemanticTone::Success, true);
        };
        design::settings_card(ui, p, Some(&ts.team_name), Some(&mut header_right), |ui| {
            let author_lbl = f.tr.t("team-author");
            design::settings_row(ui, p, &author_lbl, None, |ui| {
                let trimmed = st.team_author_draft.trim().to_owned();
                let author_dirty = !trimmed.is_empty() && trimmed != ts.author;
                let save_lbl = f.tr.t("inspector-save");
                let clicked_save = design::button_with_icon(
                    ui,
                    p,
                    None,
                    &save_lbl,
                    ButtonVariant::Primary,
                    ButtonSize::Small,
                    author_dirty,
                )
                .clicked();
                let author_out = design::text_field(
                    ui,
                    p,
                    "team-connected-author-edit",
                    &mut st.team_author_draft,
                    "Your display name",
                    175.0,
                );
                let commit_author = clicked_save || (author_dirty && author_out.submitted);
                if commit_author {
                    out.actions.push(Action::TeamSetAuthor(trimmed));
                }
            });

            if let Some(folder) = &ts.folder {
                design::settings_row_divider(ui, p);
                let folder_lbl = f.tr.t("inspector-folder");
                let path_str = folder.display().to_string();
                design::settings_row(ui, p, &folder_lbl, Some(&path_str), |_ui| {});
            }

            design::settings_row_divider(ui, p);

            let stats_lbl = format!("{} · {}", f.tr.t("team-pending"), f.tr.t("sidebar-sources"));
            design::settings_row(ui, p, &stats_lbl, None, |ui| {
                design::status_badge(
                    ui,
                    p,
                    &format!("{} roots", ts.synced_roots),
                    SemanticTone::Neutral,
                    false,
                );
                let tone = if ts.pending_ops > 0 { SemanticTone::Accent } else { SemanticTone::Neutral };
                design::status_badge(ui, p, &format!("{} pending", ts.pending_ops), tone, false);
            });
        });
        if sync_clicked {
            out.actions.push(Action::TeamSync);
        }

        // 2. Shared Folders
        if !st.extra.team_shared_roots.is_empty() {
            ui.add_space(Space::LG);
            let roots_title = f.tr.t("team-shared-roots");
            design::settings_card(ui, p, Some(&roots_title), None, |ui| {
                for (idx, root) in st.extra.team_shared_roots.iter().enumerate() {
                    if idx > 0 {
                        design::settings_row_divider(ui, p);
                    }
                    ui.push_id(&root.id, |ui| {
                        let missing_lbl = f.tr.t("team-root-missing");
                        let desc = root
                            .local_path
                            .as_ref()
                            .map(|p| p.display().to_string())
                            .unwrap_or_else(|| missing_lbl.clone());
                        design::settings_row(ui, p, &root.label, Some(&desc), |ui| {
                            let loc_lbl = f.tr.t("team-locate-root");
                            if design::button(ui, p, &loc_lbl, ButtonVariant::Secondary, ButtonSize::Small).clicked() {
                                out.actions.push(Action::TeamLocateSharedRoot(root.id.clone()));
                            }
                            if root.local_path.is_none() {
                                design::status_badge(ui, p, "Missing", SemanticTone::Warning, true);
                            }
                        });
                    });
                }
            });
        }

        // 3. Colleagues
        if !st.extra.team_people.is_empty() {
            ui.add_space(Space::LG);
            let people_title = f.tr.t("team-colleagues");
            design::settings_card(ui, p, Some(&people_title), None, |ui| {
                for (idx, person) in st.extra.team_people.iter().enumerate() {
                    if idx > 0 {
                        design::settings_row_divider(ui, p);
                    }
                    design::settings_row(ui, p, &person.author, person.active_scope.as_deref(), |ui| {
                        let (lbl, tone) = if person.online {
                            ("Online", SemanticTone::Success)
                        } else {
                            ("Offline", SemanticTone::Neutral)
                        };
                        design::status_badge(ui, p, lbl, tone, true);
                    });
                }
            });
        }

        // 4. Reviews in Progress
        if !st.extra.team_reviews.is_empty() {
            ui.add_space(Space::LG);
            let rev_title = f.tr.t("team-active-reviews");
            design::settings_card(ui, p, Some(&rev_title), None, |ui| {
                for (idx, review) in st.extra.team_reviews.iter().enumerate() {
                    if idx > 0 {
                        design::settings_row_divider(ui, p);
                    }
                    ui.push_id(&review.scope_key, |ui| {
                        let by = format!("Claimed by {}", review.claimed_by);
                        design::settings_row(ui, p, &review.scope_label, Some(&by), |ui| {
                            let end_lbl = f.tr.t("team-end-review");
                            if design::button(ui, p, &end_lbl, ButtonVariant::Secondary, ButtonSize::Small).clicked() {
                                out.actions.push(Action::TeamEndReview(review.scope_key.clone()));
                            }
                        });
                    });
                }
            });
        }

        if let Some(msg) = ts.last_message.as_deref()
            && !msg.is_empty()
        {
            ui.add_space(Space::SM);
            design::callout_banner(ui, p, SemanticTone::Neutral, Icon::Info, msg, None);
        }

        ui.add_space(Space::LG);
        design::settings_card(ui, p, Some("Team Actions"), None, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = Space::SM;
                let add_lbl = f.tr.t("team-add-root");
                if design::button_with_icon(
                    ui,
                    p,
                    Some(Icon::Plus),
                    &add_lbl,
                    ButtonVariant::Secondary,
                    ButtonSize::Regular,
                    true,
                )
                .clicked()
                {
                    out.actions.push(Action::TeamAddRoot);
                }
                let force_lbl = f.tr.t("team-force-read");
                if design::button(ui, p, &force_lbl, ButtonVariant::Secondary, ButtonSize::Regular).clicked() {
                    out.actions.push(Action::TeamForceReadAgain);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = Space::SM;
                    let leave_lbl = f.tr.t("team-leave");
                    if design::button_destructive(ui, p, &leave_lbl).clicked() {
                        st.confirm_leave_team = true;
                    }
                });
            });
        });
    } else {
        design::callout_banner(
            ui,
            p,
            SemanticTone::Neutral,
            Icon::Person,
            &f.tr.t("team-not-connected"),
            Some("Share ratings, labels, tags, notes, edits, and albums over a NAS folder (.mirume-team) without modifying any source media."),
        );
        ui.add_space(Space::LG);

        design::settings_card(ui, p, Some("Create or Join a Team"), None, |ui| {
            let name_lbl = f.tr.t("team-name");
            design::settings_row(ui, p, &name_lbl, None, |ui| {
                design::text_field(ui, p, "team-name-field", &mut st.team_name_draft, "Studio", 240.0);
            });

            design::settings_row_divider(ui, p);

            let author_lbl = f.tr.t("team-author");
            design::settings_row(ui, p, &author_lbl, None, |ui| {
                design::text_field(ui, p, "team-author-field", &mut st.team_author_draft, "Your display name", 240.0);
            });

            design::settings_row_divider(ui, p);

            let has_name = !st.team_name_draft.trim().is_empty();
            let has_author = !st.team_author_draft.trim().is_empty();
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = Space::SM;
                let create_lbl = f.tr.t("team-create");
                if design::button_with_icon(
                    ui,
                    p,
                    Some(Icon::Plus),
                    &create_lbl,
                    ButtonVariant::Primary,
                    ButtonSize::Regular,
                    has_name && has_author,
                )
                .clicked()
                {
                    out.actions.push(Action::TeamCreate {
                        name: st.team_name_draft.trim().to_owned(),
                        author: st.team_author_draft.trim().to_owned(),
                    });
                }
                let join_lbl = f.tr.t("team-join");
                if design::button_with_icon(
                    ui,
                    p,
                    Some(Icon::FolderOpen),
                    &join_lbl,
                    ButtonVariant::Secondary,
                    ButtonSize::Regular,
                    has_author,
                )
                .clicked()
                {
                    out.actions.push(Action::TeamJoin { author: st.team_author_draft.trim().to_owned() });
                }
            });
        });

        if let Some(msg) = f.team_status.and_then(|t| t.last_message.as_deref())
            && !msg.is_empty()
        {
            ui.add_space(Space::SM);
            design::callout_banner(ui, p, SemanticTone::Neutral, Icon::Info, msg, None);
        }
    }
}

