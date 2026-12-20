use egui::{Align, CornerRadius, FontId, Layout, Margin, RichText, Sense, Stroke, Ui, Vec2};
use mirume_core::MediaKind;
use mirume_develop::look_match::LookMatchTake;
use mirume_develop::{BwFilmStock, EditRecipe, LutEntry, MonochromeStyle};

use super::{
    ALL_LUT_DOMAINS, EditDelta, compact_pill, lut_domain_label, monochrome_style_label, opaque_tint,
    show_preview_thumb_card,
};
use crate::design;
use crate::icons::{self, Icon};
use crate::state::{Action, FilmLutUi, Frame, Output, WindowUi};
use crate::theme::{Palette, semibold};
use crate::widgets;

// ---- Tab 5: Looks (4-Slot LUT Stack + Film Stock Library + LookMatch + Styles) ----

fn film_lut_matches_category(lut: &FilmLutUi, is_user: bool, category_filter: &str) -> bool {
    let cat = lut.category.trim();
    let lower = cat.to_ascii_lowercase();
    match category_filter {
        "" | "All" => true,
        "Custom" => is_user || lower == "custom" || lower == "user",
        "Color Negative" => {
            !is_user
                && (cat.eq_ignore_ascii_case("Color Negative")
                    || lower.contains("negative")
                    || lower.contains("color neg"))
        }
        "Slide" => {
            !is_user
                && (cat.eq_ignore_ascii_case("Slide")
                    || lower.contains("slide")
                    || lower.contains("reversal")
                    || lower.contains("chrome"))
        }
        "B&W" => {
            !is_user
                && (cat.eq_ignore_ascii_case("B&W")
                    || cat.eq_ignore_ascii_case("BW")
                    || lower.contains("b&w")
                    || lower.contains("mono")
                    || lower.contains("black"))
        }
        other => cat.eq_ignore_ascii_case(other),
    }
}

fn find_lut_notes<'a>(
    st: &'a WindowUi,
    entry: &LutEntry,
) -> Option<&'a crate::state::FilmLutNotesUi> {
    if !entry.digest.is_empty()
        && let Some(notes) = st.extra.film_lut_notes.get(&entry.digest)
    {
        return Some(notes);
    }
    if !entry.name.is_empty()
        && let Some(notes) = st.extra.film_lut_notes.get(&entry.name)
    {
        return Some(notes);
    }
    for lut in st.extra.film_luts.iter().chain(st.extra.user_luts.iter()) {
        if ((!entry.digest.is_empty() && lut.id == entry.digest)
            || (!entry.name.is_empty() && lut.name.eq_ignore_ascii_case(&entry.name)))
            && let Some(notes) = st.extra.film_lut_notes.get(&lut.id)
        {
            return Some(notes);
        }
    }
    None
}

fn show_film_lut_notes_card(ui: &mut Ui, p: &Palette, title: &str, notes: &crate::state::FilmLutNotesUi) {
    if notes.stock_summary.is_empty() && notes.push_pull_ev.is_empty() && notes.best_for.is_empty() {
        return;
    }
    egui::Frame::NONE
        .fill(opaque_tint(p, p.accent, if p.dark { 0.11 } else { 0.07 }))
        .stroke(Stroke::new(1.0, opaque_tint(p, p.accent, 0.32)))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.horizontal(|ui| {
                let (ir, _) = ui.allocate_exact_size(Vec2::splat(11.5), Sense::hover());
                icons::paint(ui.painter(), ir, Icon::Film, p.accent);
                ui.label(
                    RichText::new(format!("{title} · Stock Notes"))
                        .font(FontId::new(10.5, semibold()))
                        .color(p.accent),
                );
            });
            if !notes.stock_summary.is_empty() {
                ui.add(
                    egui::Label::new(RichText::new(&notes.stock_summary).size(10.5).color(p.text)).wrap(),
                );
            }
            if !notes.push_pull_ev.is_empty() {
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("Push / Pull: {}", notes.push_pull_ev))
                            .size(10.0)
                            .color(p.secondary),
                    )
                    .wrap(),
                );
            }
            if !notes.best_for.is_empty() {
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("Best for: {}", notes.best_for))
                            .size(10.0)
                            .color(p.secondary),
                    )
                    .wrap(),
                );
            }
        });
}

pub(super) fn show_tab_looks(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
    out: &mut Output,
) {
    // 1. 4-Slot .cube LUT Stack + Lazy Live-Preview Film Stock & B&W Browser
    let is_video = f.selected_item.is_some_and(|it| it.kind == MediaKind::Video);
    let luts_mod = recipe.luts.as_ref().is_some_and(|v| !v.is_empty());
    if widgets::collapsible_section_reset(ui, p, "adv-looks-luts", "3D LUT Stack & Film Stocks", true, luts_mod, |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        let existing_count = recipe.luts.as_ref().map_or(0, Vec::len);
        let target_slot_id = ui.make_persistent_id("adv-looks-active-slot");
        let max_slot = existing_count.min(LutEntry::MAX_STACK.saturating_sub(1));
        let mut active_slot: usize = ui
            .ctx()
            .data(|d| d.get_temp::<usize>(target_slot_id))
            .unwrap_or(0)
            .min(max_slot);

        // Collect & sort merged catalog (bundled spektrafilm + user LUTs, pinned first)
        let mut catalog: Vec<(FilmLutUi, bool, bool)> = Vec::with_capacity(
            st.extra.film_luts.len() + st.extra.user_luts.len(),
        );
        for film in &st.extra.film_luts {
            let pinned = st.extra.pinned_luts.contains(&film.id);
            catalog.push((film.clone(), false, pinned));
        }
        for user_lut in &st.extra.user_luts {
            if !catalog.iter().any(|(existing, _, _)| existing.id == user_lut.id) {
                let pinned = st.extra.pinned_luts.contains(&user_lut.id);
                catalog.push((user_lut.clone(), true, pinned));
            }
        }
        catalog.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.name.cmp(&b.0.name)));

        // Compact active LUT stack (no empty slot card bloat when stack is empty)
        for slot_idx in 0..existing_count {
            let Some(e) = recipe.luts.as_ref().and_then(|v| v.get(slot_idx)).cloned() else {
                continue;
            };
            let is_target_slot = slot_idx == active_slot;
            egui::Frame::NONE
                .fill(p.surface_elevated)
                .stroke(Stroke::new(
                    1.0,
                    if is_target_slot && existing_count > 1 {
                        opaque_tint(p, p.accent, 0.55)
                    } else {
                        p.hairline
                    },
                ))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::same(6))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.horizontal(|ui| {
                        let mut en = e.is_enabled;
                        if ui.checkbox(&mut en, "").changed()
                            && let Some(list) = recipe.luts.as_mut()
                            && let Some(item) = list.get_mut(slot_idx)
                        {
                            item.is_enabled = en;
                            delta.commit = true;
                        }
                        let slot_title = if e.name.is_empty() {
                            format!("Slot {}", slot_idx + 1)
                        } else {
                            e.name.clone()
                        };
                        if ui
                            .selectable_label(
                                is_target_slot && existing_count > 1,
                                RichText::new(slot_title).font(FontId::new(11.5, semibold())).color(p.text),
                            )
                            .clicked()
                        {
                            active_slot = slot_idx;
                            ui.ctx().data_mut(|d| d.insert_temp(target_slot_id, active_slot));
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if widgets::chrome_icon_button(ui, p, Icon::Close, false, "Remove LUT").clicked()
                                && let Some(list) = recipe.luts.as_mut()
                                && slot_idx < list.len()
                            {
                                list.remove(slot_idx);
                                let new_len = list.len();
                                if new_len == 0 {
                                    recipe.luts = None;
                                }
                                active_slot = active_slot.min(new_len.saturating_sub(1));
                                ui.ctx().data_mut(|d| d.insert_temp(target_slot_id, active_slot));
                                delta.commit = true;
                            }
                        });
                    });

                    // Intensity 0..=100%
                    let mut intensity = e.intensity as f32;
                    let r = widgets::precision_slider(
                        ui,
                        p,
                        ("adv-lut-int", slot_idx),
                        "Intensity",
                        &mut intensity,
                        0.0..=100.0,
                        100.0,
                        0,
                        "%",
                    );
                    if r.changed
                        && let Some(list) = recipe.luts.as_mut()
                        && let Some(item) = list.get_mut(slot_idx)
                    {
                        item.intensity = f64::from(intensity);
                    }
                    delta.record(r, false);

                    // Folded Domain & Notes disclosure to keep active slot cards compact
                    let domain_label = lut_domain_label(e.input_domain);
                    let notes_opt = find_lut_notes(st, &e);
                    let disc_title = if notes_opt.is_some() {
                        format!("Domain: {domain_label} · Notes")
                    } else {
                        format!("Input Domain: {domain_label}")
                    };
                    egui::CollapsingHeader::new(RichText::new(disc_title).size(10.0).color(p.secondary))
                        .id_salt(("adv-lut-meta", slot_idx))
                        .default_open(false)
                        .show(ui, |ui| {
                            let mut domain = e.input_domain;
                            egui::ComboBox::from_id_salt(("adv-lut-domain", slot_idx))
                                .selected_text(lut_domain_label(domain))
                                .width(155.0)
                                .popup_style(design::macos_menu_style(p))
                                .show_ui(ui, |ui| {
                                    for d in ALL_LUT_DOMAINS {
                                        if ui.selectable_value(&mut domain, d, lut_domain_label(d)).changed()
                                            && let Some(list) = recipe.luts.as_mut()
                                            && let Some(item) = list.get_mut(slot_idx)
                                        {
                                            item.input_domain = domain;
                                            delta.commit = true;
                                        }
                                    }
                                });
                            if let Some(notes) = notes_opt {
                                show_film_lut_notes_card(
                                    ui,
                                    p,
                                    if e.name.is_empty() { "Film Stock" } else { &e.name },
                                    notes,
                                );
                            }
                        });
                });
        }

        // Compact stack action row: Load .cube…, + Add Slot (when 1..3 slots active), Export .cube
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
            if compact_pill(ui, p, Some(Icon::Folder), "Load .cube…", false).clicked() {
                out.actions.push(Action::PickLutFile { slot_idx: active_slot });
            }
            if existing_count > 0 && existing_count < LutEntry::MAX_STACK {
                let adding_new = active_slot == existing_count;
                if compact_pill(
                    ui,
                    p,
                    Some(Icon::Plus),
                    &format!("Stack Slot {}", existing_count + 1),
                    adding_new,
                )
                .on_hover_text("Target a new LUT slot to stack on top of existing LUTs")
                .clicked()
                {
                    active_slot = if adding_new { existing_count.saturating_sub(1) } else { existing_count };
                    ui.ctx().data_mut(|d| d.insert_temp(target_slot_id, active_slot));
                }
            }
            if compact_pill(ui, p, Some(Icon::Export), "Export .cube…", false).clicked() {
                out.actions.push(Action::OpenExportLutSheet);
            }
        });

        // Film Stock & Custom LUT Visual Browser (Search + Category Filter + Lazy 3-Column Preview Grid)
        ui.add_space(2.0);
        ui.label(
            RichText::new(if existing_count > 0 {
                format!("Film Stock Library (applies to Slot {})", active_slot + 1)
            } else {
                "Film Stock Library".to_owned()
            })
            .font(FontId::new(10.5, semibold()))
            .color(p.secondary),
        );

        ui.horizontal(|ui| {
            let (ir, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
            icons::paint(ui.painter(), ir, Icon::Search, p.tertiary);
            let clear_w = if st.film_lut_search.is_empty() { 0.0 } else { 22.0 };
            ui.add(
                egui::TextEdit::singleline(&mut st.film_lut_search)
                    .id_salt("adv-film-lut-search")
                    .hint_text("Search film stocks, B&W & LUTs…")
                    .desired_width((ui.available_width() - clear_w - 6.0).max(80.0)),
            );
            if !st.film_lut_search.is_empty()
                && widgets::chrome_icon_button(ui, p, Icon::Close, false, "Clear search").clicked()
            {
                st.film_lut_search.clear();
            }
        });

        let cur_cat = if st.film_lut_category.trim().is_empty() {
            "All".to_owned()
        } else {
            st.film_lut_category.clone()
        };
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
            for cat in ["All", "Color Negative", "Slide", "B&W", "Custom"] {
                let active = cur_cat.eq_ignore_ascii_case(cat);
                if compact_pill(ui, p, None, cat, active).clicked() {
                    st.film_lut_category = cat.to_owned();
                }
            }
        });

        let query = st.film_lut_search.trim().to_ascii_lowercase();
        let is_bw_cat = cur_cat.eq_ignore_ascii_case("B&W");
        let filtered_luts: Vec<&(FilmLutUi, bool, bool)> = catalog
            .iter()
            .filter(|(lut, is_user, _)| {
                film_lut_matches_category(lut, *is_user, &st.film_lut_category)
                    && (query.is_empty()
                        || lut.name.to_ascii_lowercase().contains(&query)
                        || lut.category.to_ascii_lowercase().contains(&query)
                        || lut.id.to_ascii_lowercase().contains(&query))
            })
            .collect();

        let aspect = if st.extra.lazy_preview_aspect > 0.2 { st.extra.lazy_preview_aspect } else { 1.5 };
        let cols = 3usize;
        let gap = 6.0;

        // When `B&W` filter is active (or query matches B&W stocks/styles), show B&W Film Stocks + Monochrome Styles!
        if is_bw_cat && !is_video {
            let matching_stocks: Vec<BwFilmStock> = BwFilmStock::ALL
                .into_iter()
                .filter(|s| {
                    query.is_empty()
                        || s.display_name().to_ascii_lowercase().contains(&query)
                        || s.description().to_ascii_lowercase().contains(&query)
                })
                .collect();
            let matching_styles: Vec<MonochromeStyle> = MonochromeStyle::ALL
                .into_iter()
                .filter(|s| {
                    query.is_empty()
                        || s.display_name().to_ascii_lowercase().contains(&query)
                        || s.description().to_ascii_lowercase().contains(&query)
                })
                .collect();

            if !matching_stocks.is_empty() {
                // Strictly lazy: only demand B&W film stock previews while visible in Looks B&W tab.
                out.preview_demand.bw_film_stocks = true;
                ui.label(RichText::new("B&W Film Stocks").size(10.0).color(p.tertiary));
                let avail_w = ui.available_width().max(150.0);
                let card_w = ((avail_w - gap * (cols - 1) as f32) / cols as f32).max(46.0);
                for row in matching_stocks.chunks(cols) {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        for &stock in row {
                            let active = stock.matches_recipe(recipe, st.extra.is_monochrome_sensor);
                            let tex = st.extra.bw_film_previews.get(&stock).copied();
                            let (_rect, resp, _) = show_preview_thumb_card(
                                ui,
                                p,
                                card_w,
                                aspect,
                                stock.display_name(),
                                Some(stock.description()),
                                tex,
                                active,
                                None,
                                false,
                            );
                            if resp.clicked() {
                                *recipe = stock.applied_clean(recipe, st.extra.is_monochrome_sensor);
                                delta.commit = true;
                            } else if resp.hovered() {
                                let preview = stock.applied_clean(recipe, st.extra.is_monochrome_sensor);
                                out.actions.push(Action::HoverPreviewRecipe(Some(preview)));
                            }
                        }
                    });
                }
            }

            if !matching_styles.is_empty() {
                out.preview_demand.bw_styles = true;
                ui.add_space(2.0);
                ui.label(RichText::new("Monochrome Styles").size(10.0).color(p.tertiary));
                let avail_w = ui.available_width().max(150.0);
                let card_w = ((avail_w - gap * (cols - 1) as f32) / cols as f32).max(46.0);
                for row in matching_styles.chunks(cols) {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        for &style in row {
                            let active = style.matches_recipe(recipe, st.extra.is_monochrome_sensor);
                            let tex = st.extra.bw_style_previews.get(&style).copied();
                            let (_rect, resp, _) = show_preview_thumb_card(
                                ui,
                                p,
                                card_w,
                                aspect,
                                monochrome_style_label(style),
                                Some(style.description()),
                                tex,
                                active,
                                None,
                                false,
                            );
                            if resp.clicked() {
                                *recipe = style.applied_clean(recipe, st.extra.is_monochrome_sensor);
                                delta.commit = true;
                            } else if resp.hovered() {
                                let preview = style.applied_clean(recipe, st.extra.is_monochrome_sensor);
                                out.actions.push(Action::HoverPreviewRecipe(Some(preview)));
                            }
                        }
                    });
                }
            }
        }

        // 3D LUT visual preview grid (strictly lazy: demands previews ONLY for cards inside visible viewport!)
        if !filtered_luts.is_empty() || (!is_bw_cat && !catalog.is_empty()) {
            if filtered_luts.is_empty() {
                ui.label(RichText::new("No matching film LUTs").size(10.5).color(p.tertiary));
            } else {
                if is_bw_cat {
                    ui.add_space(2.0);
                    ui.label(RichText::new("B&W 3D LUTs").size(10.0).color(p.tertiary));
                }
                out.preview_demand.target_lut_slot = active_slot;
                let has_slot_lut = recipe.luts.as_ref().and_then(|v| v.get(active_slot)).is_some();

                egui::ScrollArea::vertical()
                    .id_salt("adv-film-lut-catalog-scroll")
                    .max_height(248.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 6.0;
                        let avail_w = ui.available_width().max(150.0);
                        let card_w = ((avail_w - gap * (cols - 1) as f32) / cols as f32).max(46.0);

                        // Build visual tiles: optional "None" cell first (clears active slot) + filtered LUTs
                        let total_cells = 1 + filtered_luts.len();
                        let row_count = total_cells.div_ceil(cols);
                        for row_idx in 0..row_count {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = gap;
                                for col_idx in 0..cols {
                                    let cell_idx = row_idx * cols + col_idx;
                                    if cell_idx >= total_cells {
                                        break;
                                    }
                                    if cell_idx == 0 {
                                        let (_rect, resp, _) = show_preview_thumb_card(
                                            ui,
                                            p,
                                            card_w,
                                            aspect,
                                            "None",
                                            Some("Clear LUT from the active slot"),
                                            None,
                                            !has_slot_lut,
                                            None,
                                            true,
                                        );
                                        if resp.clicked()
                                            && has_slot_lut
                                            && let Some(list) = recipe.luts.as_mut()
                                            && active_slot < list.len()
                                        {
                                            list.remove(active_slot);
                                            if list.is_empty() {
                                                recipe.luts = None;
                                            }
                                            delta.commit = true;
                                        }
                                    } else {
                                        let (lut, is_user, pinned) = filtered_luts[cell_idx - 1];
                                        let is_active_in_slot = recipe
                                            .luts
                                            .as_ref()
                                            .and_then(|v| v.get(active_slot))
                                            .is_some_and(|e| {
                                                (!e.digest.is_empty() && e.digest == lut.id)
                                                    || (!e.name.is_empty() && e.name.eq_ignore_ascii_case(&lut.name))
                                            });
                                        let tip = st
                                            .extra
                                            .film_lut_notes
                                            .get(&lut.id)
                                            .filter(|n| !n.stock_summary.is_empty())
                                            .map(|notes| {
                                                if notes.best_for.is_empty() {
                                                    notes.stock_summary.clone()
                                                } else {
                                                    format!("{}\nBest for: {}", notes.stock_summary, notes.best_for)
                                                }
                                            })
                                            .or_else(|| {
                                                let badge = if *is_user && lut.category.is_empty() {
                                                    "Custom"
                                                } else {
                                                    lut.category.as_str()
                                                };
                                                if badge.is_empty() {
                                                    None
                                                } else {
                                                    Some(format!("{} · {badge}", lut.name))
                                                }
                                            });
                                        let tex = st.extra.lut_previews.get(&lut.id).copied();
                                        let (card_rect, resp, pin_clicked) = show_preview_thumb_card(
                                            ui,
                                            p,
                                            card_w,
                                            aspect,
                                            &lut.name,
                                            tip.as_deref(),
                                            tex,
                                            is_active_in_slot,
                                            Some(*pinned),
                                            false,
                                        );
                                        // Strictly lazy: only request preview decode/render for visible cards!
                                        if ui.is_rect_visible(card_rect) {
                                            out.preview_demand.visible_lut_ids.push(lut.id.clone());
                                        }
                                        if pin_clicked {
                                            out.actions.push(Action::TogglePinLut(lut.id.clone()));
                                        } else if resp.clicked() {
                                            out.actions.push(Action::ApplyBundledFilmLut {
                                                slot_idx: active_slot,
                                                lut_id: lut.id.clone(),
                                            });
                                        } else if resp.hovered() {
                                            out.actions.push(Action::HoverPreviewBundledLut {
                                                slot_idx: active_slot,
                                                lut_id: Some(lut.id.clone()),
                                            });
                                        }
                                    }
                                }
                            });
                        }
                    });
            }
        }
    }) {
        recipe.luts = None;
        delta.commit = true;
    }

    // 2. LookMatch AI Transfer
    let lm_mod = recipe.look_match.as_ref().is_some_and(|l| !l.is_identity());
    if widgets::collapsible_section_reset(ui, p, "adv-looks-match", "Match a Look", true, lm_mod, |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;

        // Active reference badge
        let active_ref = st
            .extra
            .active_look_reference_name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                recipe
                    .look_match
                    .as_ref()
                    .map(|l| l.name.as_str())
                    .filter(|s| !s.trim().is_empty())
            });
        if let Some(ref_name) = active_ref {
            egui::Frame::NONE
                .fill(opaque_tint(p, p.accent, if p.dark { 0.14 } else { 0.09 }))
                .stroke(Stroke::new(1.0, opaque_tint(p, p.accent, 0.38)))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::symmetric(8, 5))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let (ir, _) = ui.allocate_exact_size(Vec2::splat(11.5), Sense::hover());
                        icons::paint(ui.painter(), ir, Icon::Sparkles, p.accent);
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!("Reference: {ref_name}"))
                                    .font(FontId::new(11.0, semibold()))
                                    .color(p.text),
                            )
                            .truncate(),
                        );
                    });
                });
        }

        // Reference source buttons: Choose Image… | Paste | Use Selected
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
            if compact_pill(ui, p, Some(Icon::FolderOpen), "Choose Image…", false).clicked() {
                out.actions.push(Action::PickLookMatchReferenceImage);
            }
            if compact_pill(ui, p, Some(Icon::Paste), "Paste", false)
                .on_hover_text("Match look from clipboard image")
                .clicked()
            {
                out.actions.push(Action::PasteLookMatchReferenceImage);
            }
            if compact_pill(ui, p, Some(Icon::Sparkles), "Use Selected", false)
                .on_hover_text("Use selected library photo as reference")
                .clicked()
            {
                out.actions.push(Action::UseSelectedAsLookMatchReference);
            }
        });

        // 3 Takes: Subtle | Balanced | Bold
        let active_take = recipe.look_match.as_ref().map(|l| l.take.as_str()).unwrap_or("");
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for (take, lbl) in [
                (LookMatchTake::Subtle, "Subtle"),
                (LookMatchTake::Balanced, "Balanced"),
                (LookMatchTake::Bold, "Bold"),
            ] {
                let is_act = active_take == take.wire_name();
                if compact_pill(ui, p, None, lbl, is_act).clicked() {
                    out.actions.push(Action::ApplyLookMatchTake(take));
                }
            }
        });

        if let Some(lm) = recipe.look_match.as_mut() {
            let mut en = lm.is_enabled;
            if ui.checkbox(&mut en, if lm.name.is_empty() { "Look Match Active" } else { &lm.name }).changed() {
                lm.is_enabled = en;
                delta.commit = true;
            }
            let mut strength = lm.strength as f32;
            let r = widgets::precision_slider(
                ui,
                p,
                "adv-lm-strength",
                "Strength",
                &mut strength,
                0.0..=100.0,
                100.0,
                0,
                "%",
            );
            if r.changed {
                lm.strength = f64::from(strength);
            }
            delta.record(r, false);
        }

        // Save Reference Look (uses isolated draft state — never collides with Save Style) + two-step delete confirmation
        let ref_draft_id = ui.make_persistent_id("adv-ref-look-draft");
        let mut ref_draft: String = ui.ctx().data(|d| d.get_temp::<String>(ref_draft_id)).unwrap_or_default();
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut ref_draft)
                    .id_salt("adv-ref-look-name")
                    .hint_text("Save reference look…")
                    .desired_width((ui.available_width() - 56.0).max(60.0)),
            );
            if compact_pill(ui, p, None, "Save", false).clicked() && !ref_draft.trim().is_empty() {
                out.actions.push(Action::SaveReferenceLook(ref_draft.trim().to_owned()));
                ref_draft.clear();
            }
        });
        ui.ctx().data_mut(|d| d.insert_temp(ref_draft_id, ref_draft));

        let ref_del_id = ui.make_persistent_id("adv-ref-look-confirm-del");
        let mut confirm_del_ref: Option<String> = ui.ctx().data(|d| d.get_temp(ref_del_id));
        for look in &st.extra.reference_looks {
            ui.horizontal(|ui| {
                if compact_pill(ui, p, Some(Icon::Sparkles), &look.name, false).clicked() {
                    out.actions.push(Action::ApplySavedReferenceLook {
                        id: look.id.clone(),
                        take: LookMatchTake::Balanced,
                    });
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if confirm_del_ref.as_deref() == Some(look.id.as_str()) {
                        if compact_pill(ui, p, None, "Cancel", false).clicked() {
                            confirm_del_ref = None;
                        }
                        if compact_pill(ui, p, None, "Delete?", true).clicked() {
                            out.actions.push(Action::DeleteSavedReferenceLook(look.id.clone()));
                            confirm_del_ref = None;
                        }
                    } else if widgets::chrome_icon_button(ui, p, Icon::Close, false, "Delete Look").clicked() {
                        confirm_del_ref = Some(look.id.clone());
                    }
                });
            });
        }
        ui.ctx().data_mut(|d| d.insert_temp(ref_del_id, confirm_del_ref));
    }) {
        recipe.look_match = None;
        recipe.look_match_provenance = None;
        delta.commit = true;
    }

    // 3. Styles & .mirumestyle Import/Export (with reachable Save Style… + safe delete confirmation)
    widgets::collapsible_section(ui, p, "adv-looks-styles", "Styles & .mirumestyle", true, None, |ui| {
        ui.spacing_mut().item_spacing.y = 5.0;
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut st.new_style_name)
                    .id_salt("adv-save-style-name")
                    .hint_text("Save current edits as Style…")
                    .desired_width((ui.available_width() - 62.0).max(60.0)),
            );
            let can_save = !st.new_style_name.trim().is_empty();
            if compact_pill(ui, p, None, "Save", can_save).clicked() && can_save {
                out.actions.push(Action::SaveStyle(st.new_style_name.trim().to_owned()));
                st.new_style_name.clear();
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
            if compact_pill(ui, p, Some(Icon::FolderOpen), "Import .mirumestyle…", false).clicked() {
                out.actions.push(Action::ImportStyleFile);
            }
        });
        let style_del_id = ui.make_persistent_id("adv-style-confirm-del");
        let mut confirm_del_style: Option<String> = ui.ctx().data(|d| d.get_temp(style_del_id));
        for style in f.styles {
            ui.horizontal(|ui| {
                if compact_pill(ui, p, None, &style.name, false).clicked() {
                    out.actions.push(Action::ApplyStyle(style.id.clone()));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    if confirm_del_style.as_deref() == Some(style.id.as_str()) {
                        if compact_pill(ui, p, None, "Cancel", false).clicked() {
                            confirm_del_style = None;
                        }
                        if compact_pill(ui, p, None, "Delete?", true).clicked() {
                            out.actions.push(Action::DeleteStyle(style.id.clone()));
                            confirm_del_style = None;
                        }
                    } else {
                        if widgets::chrome_icon_button(ui, p, Icon::Close, false, "Delete Style").clicked() {
                            confirm_del_style = Some(style.id.clone());
                        }
                        if widgets::chrome_icon_button(ui, p, Icon::Export, false, "Export .mirumestyle").clicked() {
                            out.actions.push(Action::ExportStyleFile(style.id.clone()));
                        }
                    }
                });
            });
        }
        ui.ctx().data_mut(|d| d.insert_temp(style_del_id, confirm_del_style));
    });
}

