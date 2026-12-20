use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use mirume_develop::lut::LutResolver;
use mirume_develop::masks::ExternalMaskProvider;
use mirume_gpu::test_pattern::TestPattern;
use mirume_gpu::{CHROME_FORMAT, GpuContext, SurfaceOptions, WindowRenderer, wgpu};
use mirume_grid::{Colors as GridColors, GridModel, Params, PlaceAnchor};
use mirume_ui::chrome::{Appearance, CompareChoice, ExternalWorkspaceDragKind, ExternalWorkspaceDragUi, Settings, WindowUi};
use mirume_ui::i18n::Tr;
use mirume_ui::theme::{self, Palette, SystemFonts, SystemLook};
use mirume_viewer::ViewerModel;
#[cfg(not(target_os = "macos"))]
use winit::event::MouseScrollDelta;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::ActiveEventLoop;
use winit::window::{Window, WindowId};

use crate::{App, BenchMode, look_previews};
use crate::events::UserEvent;
use crate::{decoded_app_icon, trace};
use crate::layer::{ActiveMode, ContentConfig, ContentLayer, LayerHandle};
#[cfg(target_os = "macos")]
use crate::mac;
use crate::power;
use crate::prefs::UiPrefs;
use crate::workspace::{WorkspaceManager, WorkspaceTab, filter_and_sort_items_multi, to_viewer_bg};
use super::Win;
use super::helpers::{to_grid_item, to_viewer_item};
use crate::workers::FilmstripThumbCache;

impl App {
    pub(crate) fn save_prefs_from_focused(&mut self, force: bool) {
        if self.prefs_path.is_none() || self.loading_initial_snapshot {
            return;
        }
        if !force && self.prefs_last_saved.elapsed() < Duration::from_millis(500) {
            return;
        }
        let target = self.focused.or_else(|| self.order.first().copied());
        let Some(win) = target.and_then(|id| self.windows.get_mut(&id)) else { return };
        win.save_current_scroll_anchor();
        win.ui.extra.showing_jpeg_companion = win.showing_jpeg_companion;
        let scale = win.window.scale_factor().max(1.0);
        let sz = win.window.inner_size();
        let win_size = (sz.width as f64 / scale, sz.height as f64 / scale);
        let tab = win.tab();
        let next = UiPrefs::capture_from(
            &win.ui,
            win.grid.params().tile as f32,
            tab.filter.sort,
            &tab.scope,
            win_size,
            self.settings,
        )
        .with_workspace(&win.workspace);
        if next != self.prefs {
            self.prefs = next.clone();
            self.prefs_writer.submit(next);
            self.prefs_last_saved = Instant::now();
        }
    }


    pub(crate) fn open_window(&mut self, event_loop: &ActiveEventLoop) {
        self.open_window_with_tab_at(event_loop, None, None);
    }


    pub(crate) fn open_window_with_tab(&mut self, event_loop: &ActiveEventLoop, custom_tab: Option<WorkspaceTab>) {
        self.open_window_with_tab_at(event_loop, custom_tab, None);
    }


    pub(crate) fn open_window_with_tab_at(
        &mut self,
        event_loop: &ActiveEventLoop,
        custom_tab: Option<WorkspaceTab>,
        logical_pos: Option<(i32, i32)>,
    ) -> Option<WindowId> {
        let n = self.order.len();
        #[allow(unused_mut)]
        let mut attrs = Window::default_attributes()
            .with_title("Mirume")
            .with_inner_size(winit::dpi::LogicalSize::new(self.prefs.window_width, self.prefs.window_height))
            .with_min_inner_size(winit::dpi::LogicalSize::new(780.0, 500.0))
            .with_visible(false);
        #[cfg(target_os = "macos")]
        {
            use winit::platform::macos::WindowAttributesExtMacOS;
            attrs = attrs
                .with_transparent(true)
                .with_titlebar_transparent(true)
                .with_title_hidden(true)
                .with_fullsize_content_view(true);
        }
        #[cfg(not(target_os = "macos"))]
        {
            if let Some((rgba, w, h)) = decoded_app_icon()
                && let Ok(icon) = winit::window::Icon::from_rgba(rgba.clone(), w, h)
            {
                attrs = attrs.with_window_icon(Some(icon));
            }
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            use winit::platform::wayland::WindowAttributesExtWayland;
            use winit::platform::x11::WindowAttributesExtX11;
            attrs = WindowAttributesExtWayland::with_name(attrs, crate::updater::APP_ID, "mirume");
            attrs = WindowAttributesExtX11::with_name(attrs, "mirume", crate::updater::APP_ID);
        }
        if let Some((lx, ly)) = logical_pos {
            attrs = attrs.with_position(winit::dpi::LogicalPosition::new(lx, ly));
        } else if let Some(prev) = self.focused.and_then(|id| self.windows.get(&id))
            && let Ok(pos) = prev.window.outer_position()
        {
            // Cascade new windows from the focused one, as AppKit does.
            let scale = prev.window.scale_factor();
            attrs = attrs.with_position(winit::dpi::PhysicalPosition::new(
                pos.x + (28.0 * scale) as i32,
                pos.y + (28.0 * scale) as i32,
            ));
        }
        trace(self.started, "open_window");
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                eprintln!("mirume: cannot open a window: {e}");
                return None;
            }
        };
        trace(self.started, "window created");
        #[cfg(not(target_os = "macos"))]
        if self.windows.is_empty()
            && let Some(t) = window.theme()
        {
            self.system_look.dark = t == winit::window::Theme::Dark;
            self.look = self.effective_look();
            self.palette = Palette::new(self.look);
        }
        window.set_theme(match self.settings.appearance {
            Appearance::System => None,
            Appearance::Light => Some(winit::window::Theme::Light),
            Appearance::Dark => Some(winit::window::Theme::Dark),
        });
        if self.gpu.is_none()
            && let Some(init) = self.gpu_init.take()
        {
            match init.join() {
                Ok(Ok(gpu)) => self.gpu = Some(gpu),
                Ok(Err(e)) => eprintln!("mirume: background device: {e}"),
                Err(_) => eprintln!("mirume: background device panicked"),
            }
            trace(self.started, "device joined");
        }
        if let Some(gpu) = &self.gpu
            && let Ok(surface) = gpu.create_surface(window.clone())
            && !gpu.supports(&surface)
        {
            drop(surface);
            self.gpu = None;
        }
        let (gpu, surface) = match &self.gpu {
            Some(gpu) => match gpu.create_surface(window.clone()) {
                Ok(s) => (gpu.clone(), s),
                Err(e) => {
                    eprintln!("mirume: {e}");
                    return None;
                }
            },
            None => match GpuContext::new(window.clone()) {
                Ok((gpu, s)) => {
                    self.gpu = Some(gpu.clone());
                    (gpu, s)
                }
                Err(e) => {
                    eprintln!("mirume: {e}");
                    event_loop.exit();
                    return None;
                }
            },
        };
        trace(self.started, "window + gpu");
        let size = window.inner_size();
        let scale = window.scale_factor();
        let is_first_main_window = custom_tab.is_none() && self.order.is_empty();
        let workspace = match custom_tab {
            Some(mut t) => {
                t.id = 1;
                WorkspaceManager::new(t)
            }
            None => {
                if is_first_main_window && let Some(persisted) = &self.prefs.persisted_workspace {
                    WorkspaceManager::from_persisted(persisted)
                } else if is_first_main_window && let Some(tree) = &self.prefs.workspace_tree {
                    let mut ws = WorkspaceManager::from_tree_ui(tree);
                    let default_sort = self.prefs.sort_mode();
                    ws.for_each_tab_mut(|tab| {
                        tab.filter.sort = default_sort;
                    });
                    ws
                } else {
                    let mut t = WorkspaceTab::new(1, self.prefs.sidebar_scope());
                    t.filter.sort = self.prefs.sort_mode();
                    WorkspaceManager::new(t)
                }
            }
        };
        let initial_tab = workspace.active_tab().clone();
        let (initial_items, initial_order) = filter_and_sort_items_multi(
            &self.snapshot,
            &initial_tab.scope,
            &initial_tab.multi_scopes,
            &initial_tab.filter,
        );
        let initial_selected = initial_tab
            .selected_key
            .and_then(|k| initial_items.iter().position(|it| it.key == k));
        let mut grid = GridModel::new(
            initial_items.iter().map(to_grid_item).collect(),
            initial_order,
            Params {
                viewport_w: size.width as f64 / scale,
                viewport_h: size.height as f64 / scale,
                tile: f64::from(self.prefs.grid_tile.clamp(64.0, 320.0)),
                ..Params::default()
            },
            scale,
        );
        grid.set_group_by_day(initial_tab.filter.sort.groups_by_day());
        if let Some(idx) = initial_selected {
            grid.select_single(Some(idx as u32));
        }
        if let Some(anchor) = initial_tab
            .scroll_anchor
            .map(Into::into)
            .or_else(|| is_first_main_window.then_some(self.prefs.last_scroll_anchor).flatten().map(Into::into))
        {
            grid.set_place_anchor(Some(anchor));
        } else {
            grid.set_place_anchor(Some(PlaceAnchor::Top));
        }
        grid.publish();
        let initial_mode = if self.args.test_image {
            ActiveMode::TestPattern
        } else if self.snapshot.roots.is_empty() || initial_items.is_empty() {
            ActiveMode::Empty
        } else if workspace.has_split() || initial_tab.split {
            ActiveMode::Split
        } else if initial_tab.viewing && initial_selected.is_some() {
            ActiveMode::Viewer
        } else {
            ActiveMode::Grid
        };
        let mut viewer = ViewerModel::new();
        viewer.set_background(to_viewer_bg(self.settings.default_surround_bg));
        let viewer_initially_open = matches!(initial_mode, ActiveMode::Viewer | ActiveMode::Split);
        let viewer_items_dirty = if viewer_initially_open {
            viewer.set_items(Arc::new(initial_items.iter().map(to_viewer_item).collect()));
            viewer.set_current(initial_selected);
            false
        } else {
            !initial_items.is_empty()
        };
        viewer.publish();

        let layer_handle = LayerHandle::new(initial_mode);
        #[cfg(target_os = "macos")]
        layer_handle.set_reduce_motion(mac::reduce_motion());
        layer_handle.set_virtual_copy_masters(self.snapshot.virtual_copy_masters());
        let layer_cfg = ContentConfig {
            handle: layer_handle.clone(),
            grid_slot: grid.view_slot(),
            viewer_slot: viewer.view_slot(),
            fs: Arc::clone(&self.fs),
            scheduler: Arc::clone(&self.session_handles.scheduler),
            thumbs: Arc::clone(&self.thumbs),
            thumbs_path: self.thumbs_path.clone(),
            test_pattern: self.args.test_image.then(|| {
                let animate = self.settings.animate || self.args.bench == Some(BenchMode::Pacing);
                let pattern_size = if self.args.bench.is_some() { TestPattern::SPIKE_SIZE } else { (4096, 2732) };
                (pattern_size, animate)
            }),
            grid_colors: GridColors::for_appearance(self.look.dark, self.look.accent),
        };

        let options = SurfaceOptions { hdr: !self.args.sdr, present_mode: wgpu::PresentMode::Fifo };
        let renderer = match WindowRenderer::new(
            gpu.clone(),
            surface,
            (size.width, size.height),
            options,
            move |gpu, format, _| Box::new(ContentLayer::new(gpu, format, layer_cfg)),
            &n.to_string(),
        ) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("mirume: {e}");
                return None;
            }
        };
        trace(self.started, "renderer + layer");
        let want_present = Arc::new(AtomicBool::new(false));
        {
            let proxy = self.proxy.clone();
            let first_window = self.order.is_empty();
            let want = want_present.clone();
            renderer.set_present_hook(move |n| {
                if n == 1 && first_window {
                    let _ = proxy.send_event(UserEvent::FirstPresent);
                }
                if want.swap(false, Ordering::AcqRel) {
                    let _ = proxy.send_event(UserEvent::Presented);
                }
            });
        }
        let surface_label = match renderer.format() {
            wgpu::TextureFormat::Rgba16Float if renderer.extended() => "16-bit float · EDR".to_owned(),
            other => format!("{other:?} · SDR"),
        };

        let ctx = egui::Context::default();
        theme::install_fonts(&ctx, SystemFonts { proportional: self.fonts.0.clone(), monospace: self.fonts.1.clone() });
        theme::apply(&ctx, &self.palette);
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        trace(self.started, "egui context + fonts");
        let mut state = egui_winit::State::new(
            ctx.clone(),
            egui::ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            None,
            Some(gpu.device.limits().max_texture_dimension_2d as usize),
        );
        // VoiceOver: the adapter must exist before the window is shown.
        state.init_accesskit(event_loop, &window, self.proxy.clone());
        let egui = egui_wgpu::Renderer::new(&gpu.device, CHROME_FORMAT, egui_wgpu::RendererOptions::default());
        let app_icon_tex = decoded_app_icon().map(|(rgba, w, h)| {
            let color_img = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
            ctx.load_texture("mirume-app-icon", color_img, egui::TextureOptions::LINEAR)
        });
        let mut ui = WindowUi {
            force_viewer: self.args.test_image,
            animate_overlay: self.args.chrome_anim,
            app_icon: app_icon_tex.as_ref().map(egui::TextureHandle::id),
            ..WindowUi::default()
        };
        self.prefs.apply_to_ui(&mut ui);
        trace(self.started, "egui state + renderer");
        window.set_visible(true);
        window.focus_window();
        trace(self.started, "visible");
        #[cfg(target_os = "macos")]
        {
            if (self.args.bench.is_some() || std::env::var_os("MIRUME_TRACE").is_some())
                && let Some(n) = mac::window_number(&window)
            {
                eprintln!("window_number {n}");
            }
            if let Some(screen) = self.args.screen.as_deref() {
                mac::place_on_screen(&window, screen != "sdr");
            }
            if std::env::var_os("MIRUME_NO_TOOLBAR").is_none() {
                mac::install_unified_toolbar(&window);
            }
            if std::env::var_os("MIRUME_NO_VIBRANCY").is_none() {
                mac::install_window_vibrancy(&window, self.settings.liquid_glass_transparency);
            }
            if std::env::var_os("MIRUME_PROBE_HITTEST").is_some() {
                mac::probe_hit_test(&window);
            }
        }
        let id = window.id();
        let mut viewer = viewer;
        viewer.set_lut_resolver(Some(Arc::clone(&self.lut_resolver) as Arc<dyn LutResolver>));
        let mut win = Win {
            window,
            renderer,
            layer: layer_handle,
            grid,
            last_thumb_scroll: 0.0,
            thumb_scroll_dir: 1.0,
            viewer,
            viewer_pointer_down: false,
            viewer_pan_dragging: false,
            extra_grids: HashMap::new(),
            extra_viewers: HashMap::new(),
            marquee_base_selection: None,
            edited_preview_tex: None,
            trashed_thumb_textures: HashMap::new(),
            workspace,
            items: initial_items,
            visible_rail_roles: HashMap::new(),
            visible_rail_roles_grid: Arc::new(HashMap::new()),
            last_synced_snapshot_gen: 0,
            filter_sync_due: None,
            smart_album_count_sig: None,
            portrait_probe_key: None,
            selected: initial_selected,
            viewer_items_dirty,
            video_player: None,
            video_open_gen: 0,
            video_pending_key: None,
            video_open_worker: self.video_open_worker.clone(),
            db_writer: self.db_writer.clone(),
            battery_saver: self.battery_saver,
            last_max_fps: None,
            video_muted: false,
            video_volume: 1.0,
            log_profile: None,
            last_log_profile: None,
            compare: CompareChoice::Off,
            surround_bg: self.settings.default_surround_bg,
            showing_jpeg_companion: self.prefs.preferred_jpeg_companion,
            has_faces: false,
            detected_face_count: 0,
            foreign_xmp: None,
            foreign_xmp_checked_key: None,
            active_brush_stroke_open: false,
            active_look_profile: None,
            external_masks: ExternalMaskProvider::default(),
            edited_thumb_dirty: false,
            last_grid_hist_sig: None,
            pending_grid_hist_sig: None,
            last_thumb_refresh_rev: 0,
            last_preview_dragging: false,
            last_traffic_lights_alpha: 1.0,
            last_window_title: String::from("Mirume"),
            last_cursor_x_frac: 0.75,
            last_drag_cursor_pts: None,
            drop_batch_copy_and_import: None,
            pane_rects_pts: Vec::new(),
            pending_xmp_edit: None,
            cached_multi_exif: None,
            history_labels_cache: None,
            selected_meta: None,
            active_copy_id: None,
            active_edit: None,
            filmstrip_thumbs: FilmstripThumbCache::default(),
            look_previews: look_previews::LazyLookPreviewManager::new(),
            _app_icon_tex: app_icon_tex,
            hover_preview_active: false,
            last_hover_preview_hash: None,
            last_histogram_ptr: 0,
            last_viewer_image_size: None,
            content_rect_pts: None,
            viewer_rect_pts: None,
            last_grid_rect_pts: None,
            pending_transition: None,
            last_scope_anchor: initial_tab.scope,
            fs: Arc::clone(&self.fs),
            companion_orientations: HashMap::new(),
            ctx,
            state,
            egui,
            chrome: None,
            ui,
            dirty: true,
            next_repaint: None,
            injected: Vec::new(),
            release_pointer: false,
            surface_label,
            headroom: None,
            fps: None,
            fps_window: (Instant::now(), 0),
            chrome_ms: Vec::new(),
            last_ticket: 0,
            want_present,
        };
        if !self.loading_initial_snapshot {
            win.sync_items_for_tab_switch(&self.snapshot);
            win.sync_video_player();
        }
        win.sync_frame_rate(self.battery_saver);
        self.windows.insert(id, win);
        self.order.push(id);
        self.focused = Some(id);
        self.update_headroom(id);
        Some(id)
    }


    pub(crate) fn update_headroom(&mut self, id: WindowId) {
        #[cfg(target_os = "macos")]
        if let Some(win) = self.windows.get_mut(&id) {
            win.headroom = mac::edr_headroom(&win.window).map(|(current, _)| current as f32);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = id;
    }


    pub(crate) fn close_window(&mut self, event_loop: &ActiveEventLoop, id: WindowId) {
        self.save_prefs_from_focused(true);
        self.flush_pending_xmp_edits();
        self.video_open_worker.remove_window(id);
        if let Some(mut win) = self.windows.remove(&id) {
            #[cfg(target_os = "macos")]
            mac::remove_window_vibrancy(&win.window);
            win.renderer.stop();
        }
        self.order.retain(|w| *w != id);
        if self.focused == Some(id) {
            self.focused = self.order.last().copied();
        }
        if self.windows.is_empty() {
            self.close_settings_window();
            event_loop.exit();
        } else {
            self.sync_viewport_thumbnails(false);
        }
    }


    pub(crate) fn mark_all_dirty(&mut self) {
        for win in self.windows.values_mut() {
            win.dirty = true;
        }
        if let Some(sw) = self.settings_window.as_mut() {
            sw.dirty = true;
        }
    }


    pub(crate) fn effective_look(&self) -> SystemLook {
        match self.settings.appearance {
            Appearance::System => self.system_look,
            Appearance::Light => SystemLook { dark: false, accent: self.system_look.accent },
            Appearance::Dark => SystemLook { dark: true, accent: self.system_look.accent },
        }
    }


    pub(crate) fn apply_appearance_to_all_windows(&mut self) {
        #[cfg(target_os = "macos")]
        mac::apply_app_appearance(self.settings.appearance);
        self.look = self.effective_look();
        self.palette = Palette::new(self.look);
        let grid_colors = GridColors::for_appearance(self.look.dark, self.look.accent);
        let winit_theme = match self.settings.appearance {
            Appearance::System => None,
            Appearance::Light => Some(winit::window::Theme::Light),
            Appearance::Dark => Some(winit::window::Theme::Dark),
        };
        for win in self.windows.values_mut() {
            win.window.set_theme(winit_theme);
            theme::apply(&win.ctx, &self.palette);
            win.layer.set_grid_colors(grid_colors);
            win.dirty = true;
            win.renderer.request_frame();
        }
        if let Some(sw) = self.settings_window.as_mut() {
            sw.window.set_theme(winit_theme);
            theme::apply(&sw.ctx, &self.palette);
            sw.dirty = true;
            sw.renderer.request_frame();
        }
    }


    pub(crate) fn refresh_power_state(&mut self) {
        let saver = power::is_battery_saver_enabled();
        self.battery_saver = saver;
        self.last_power_check = Instant::now();
        for win in self.windows.values_mut() {
            win.sync_frame_rate(saver);
        }
    }


    pub(crate) fn refresh_look(&mut self) {
        #[cfg(target_os = "macos")]
        {
            self.system_look = mac::system_look();
        }
        let look = self.effective_look();
        if look != self.look {
            self.look = look;
            self.palette = Palette::new(look);
            let grid_colors = GridColors::for_appearance(look.dark, look.accent);
            for win in self.windows.values_mut() {
                theme::apply(&win.ctx, &self.palette);
                win.layer.set_grid_colors(grid_colors);
                win.dirty = true;
                win.renderer.request_frame();
            }
            if let Some(sw) = self.settings_window.as_mut() {
                theme::apply(&sw.ctx, &self.palette);
                sw.dirty = true;
                sw.renderer.request_frame();
            }
        }
        #[cfg(target_os = "macos")]
        {
            let rm = mac::reduce_motion();
            for win in self.windows.values() {
                win.layer.set_reduce_motion(rm);
            }
        }
        // Re-evaluate behind-window vibrancy in case macOS Reduce Transparency changed live.
        #[cfg(target_os = "macos")]
        if std::env::var_os("MIRUME_NO_VIBRANCY").is_none() {
            for win in self.windows.values() {
                mac::install_window_vibrancy(&win.window, self.settings.liquid_glass_transparency);
            }
        }
    }


    pub(crate) fn rebuild_menu(&mut self) {
        #[cfg(target_os = "macos")]
        match mirume_ui::menu::build(&self.tr) {
            Ok(bar) => {
                bar.install();
                self.menu = Some(bar);
            }
            Err(e) => eprintln!("mirume: menu: {e}"),
        }
    }


    pub(crate) fn find_hovered_other_window(&self, source_id: WindowId) -> Option<(WindowId, egui::Pos2)> {
        #[cfg(target_os = "macos")]
        {
            for &other_id in self.order.iter().rev() {
                if other_id == source_id {
                    continue;
                }
                let Some(other) = self.windows.get(&other_id) else {
                    continue;
                };
                if let Some(pt) = mac::window_mouse_position_pts(&other.window) {
                    let scale = other.window.scale_factor().max(1.0) as f32;
                    let sz = other.window.inner_size();
                    let w_pts = sz.width as f32 / scale;
                    let h_pts = sz.height as f32 / scale;
                    if pt[0] >= 0.0 && pt[1] >= 0.0 && pt[0] <= w_pts && pt[1] <= h_pts {
                        return Some((other_id, egui::Pos2::new(pt[0], pt[1])));
                    }
                }
            }
            None
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = source_id;
            None
        }
    }


    pub(crate) fn update_cross_window_drag_hover(&mut self, source_id: WindowId, kind: ExternalWorkspaceDragKind) {
        let hovered = self.find_hovered_other_window(source_id);
        for (&wid, win) in &mut self.windows {
            if let Some((dest_id, pointer_pos)) = hovered
                && wid == dest_id
            {
                let next = Some(ExternalWorkspaceDragUi {
                    kind: kind.clone(),
                    pointer_pos,
                });
                if win.ui.extra.external_workspace_drag != next {
                    win.ui.extra.external_workspace_drag = next;
                    win.dirty = true;
                }
            } else if win.ui.extra.external_workspace_drag.take().is_some() {
                win.dirty = true;
            }
        }
    }


    pub(crate) fn clear_cross_window_drag(&mut self) {
        for win in self.windows.values_mut() {
            if win.ui.extra.external_workspace_drag.take().is_some() {
                win.dirty = true;
            }
        }
    }


    pub(crate) fn screen_drop_position(&self, source_id: WindowId, local_pos: [f32; 2]) -> Option<(i32, i32)> {
        #[cfg(target_os = "macos")]
        {
            self.windows
                .get(&source_id)
                .and_then(|win| mac::screen_position_for_window_point(&win.window, local_pos))
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (source_id, local_pos);
            None
        }
    }


    pub(crate) fn begin_drag_out(&mut self, id: WindowId, paths: &[PathBuf]) {
        #[cfg(target_os = "macos")]
        if let Some(win) = self.windows.get_mut(&id)
            && mac::begin_file_drag(&win.window, paths)
        {
            // AppKit runs the drag; the mouse-up never reaches egui.
            win.release_pointer = true;
            win.dirty = true;
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (id, paths);
    }


    pub(crate) fn apply_settings(&mut self, s: Settings) {
        let old = self.settings;
        self.settings = s;
        if s.language != old.language {
            self.tr = Tr::new(self.language());
            self.rebuild_menu();
            if let Some(sw) = self.settings_window.as_mut() {
                sw.window.set_title(&self.tr.t("settings-title"));
                sw.dirty = true;
            }
        }
        if s.appearance != old.appearance {
            self.apply_appearance_to_all_windows();
        }
        if s.auto_check_updates != old.auto_check_updates {
            self.updater.set_auto_checks(s.auto_check_updates);
        }
        for win in self.windows.values_mut() {
            if s.animate != old.animate {
                let on = s.animate;
                win.renderer.with_layer(move |layer| layer.set_animating(on));
                win.fps = None;
            }
            if s.default_surround_bg != old.default_surround_bg {
                win.set_surround_bg(s.default_surround_bg);
            }
            #[cfg(target_os = "macos")]
            if s.liquid_glass_transparency != old.liquid_glass_transparency
                && std::env::var_os("MIRUME_NO_VIBRANCY").is_none()
            {
                mac::install_window_vibrancy(&win.window, s.liquid_glass_transparency);
            }
            win.dirty = true;
        }
        if let Some(sw) = self.settings_window.as_mut() {
            sw.dirty = true;
        }
    }

    pub(crate) fn handle_window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if self.settings_window.as_ref().is_some_and(|sw| sw.window.id() == id) {
            if let Some(sw) = self.settings_window.as_mut()
                && !matches!(event, WindowEvent::RedrawRequested)
                && sw.state.on_window_event(&sw.window, &event).repaint
            {
                sw.dirty = true;
            }
            match event {
                WindowEvent::CloseRequested => self.close_settings_window(),
                WindowEvent::Focused(true) => {
                    self.refresh_look();
                    if let Some(sw) = self.settings_window.as_mut() {
                        sw.dirty = true;
                    }
                }
                WindowEvent::ThemeChanged(theme) => {
                    #[cfg(not(target_os = "macos"))]
                    {
                        self.system_look.dark = theme == winit::window::Theme::Dark;
                    }
                    #[cfg(target_os = "macos")]
                    let _ = theme;
                    self.refresh_look();
                }
                WindowEvent::Occluded(false) => {
                    if let Some(sw) = self.settings_window.as_ref() {
                        sw.renderer.request_frame();
                    }
                }
                WindowEvent::Moved(_) | WindowEvent::ScaleFactorChanged { .. } => {
                    if let Some(sw) = self.settings_window.as_mut() {
                        sw.dirty = true;
                    }
                }
                WindowEvent::Resized(_) => {
                    if let Some((ticket, actions, wants_close)) = self.render_settings_window() {
                        if let Some(sw) = self.settings_window.as_ref() {
                            sw.renderer.wait_presented(ticket, Duration::from_millis(40));
                        }
                        if let Some(target_id) = self.focused.or_else(|| self.order.first().copied())
                            && !actions.is_empty()
                        {
                            self.handle_actions(event_loop, target_id, actions, Vec::new());
                        }
                        if wants_close {
                            self.close_settings_window();
                        }
                    }
                }
                WindowEvent::RedrawRequested => {
                    if let Some((_, actions, wants_close)) = self.render_settings_window() {
                        if let Some(target_id) = self.focused.or_else(|| self.order.first().copied())
                            && !actions.is_empty()
                        {
                            self.handle_actions(event_loop, target_id, actions, Vec::new());
                        }
                        if wants_close {
                            self.close_settings_window();
                        }
                    }
                }
                _ => {}
            }
            return;
        }
        let Some(win) = self.windows.get_mut(&id) else { return };
        if !matches!(event, WindowEvent::RedrawRequested) && win.state.on_window_event(&win.window, &event).repaint {
            if std::env::var_os("MIRUME_DEBUG_REPAINT").is_some() {
                eprintln!("dirty from event: {event:?}");
            }
            win.dirty = true;
        }
        match event {
            WindowEvent::CloseRequested => self.close_window(event_loop, id),
            WindowEvent::Focused(false) => {
                win.viewer_pointer_down = false;
                win.viewer_pan_dragging = false;
                win.viewer.stop_pan_inertia();
            }
            WindowEvent::Focused(true) => {
                self.focused = Some(id);
                self.refresh_look();
                self.refresh_power_state();
                self.update_headroom(id);
                let load_thumbs = self.any_window_in_os_trash();
                self.reconcile_trash_entries(load_thumbs);
                #[cfg(target_os = "macos")]
                self.sync_menu_state();
            }
            WindowEvent::ThemeChanged(theme) => {
                #[cfg(not(target_os = "macos"))]
                {
                    self.system_look.dark = theme == winit::window::Theme::Dark;
                }
                #[cfg(target_os = "macos")]
                let _ = theme;
                self.refresh_look();
            }
            WindowEvent::Occluded(false) => win.renderer.request_frame(),
            WindowEvent::Moved(_) | WindowEvent::ScaleFactorChanged { .. } => {
                self.update_headroom(id);
                if let Some(win) = self.windows.get_mut(&id) {
                    win.dirty = true;
                }
            }
            WindowEvent::Resized(_) => {
                if let Some((ticket, actions, keys)) = self.render_chrome(id) {
                    if let Some(win) = self.windows.get(&id) {
                        win.renderer.wait_presented(ticket, Duration::from_millis(40));
                    }
                    self.handle_actions(event_loop, id, actions, keys);
                }
            }
            WindowEvent::HoveredFile(_) => {
                win.ui.hovered_files += 1;
                win.drop_batch_copy_and_import = None;
                #[cfg(target_os = "macos")]
                {
                    win.update_drag_cursor_from_macos();
                }
                win.dirty = true;
            }
            WindowEvent::HoveredFileCancelled => {
                win.ui.hovered_files = 0;
                win.last_drag_cursor_pts = None;
                win.drop_batch_copy_and_import = None;
                win.dirty = true;
            }
            WindowEvent::DroppedFile(path) => {
                // Latch the drop zone once on the first `DroppedFile` in a Finder drop batch
                // so mouse movement mid-batch cannot split files between Copy & Import and Add in Place.
                let copy_and_import = match win.drop_batch_copy_and_import {
                    Some(v) => v,
                    None => {
                        #[cfg(target_os = "macos")]
                        {
                            win.update_drag_cursor_from_macos();
                        }
                        // Swift `FinderDropOverlay`: left half = Copy & Import, right half = Add in Place.
                        let v = win.last_cursor_x_frac < 0.5;
                        win.drop_batch_copy_and_import = Some(v);
                        v
                    }
                };
                win.ui.hovered_files = 0;
                win.last_drag_cursor_pts = None;
                win.dirty = true;
                self.pending_drops.push((Some(id), path, copy_and_import));
            }
            WindowEvent::MouseInput { state, button, .. } => {
                if matches!(button, MouseButton::Left | MouseButton::Middle) {
                    match state {
                        ElementState::Pressed => {
                            win.viewer_pointer_down = true;
                            if win.viewer.is_pan_inertia_animating() {
                                win.viewer.stop_pan_inertia();
                                win.dirty = true;
                            }
                        }
                        ElementState::Released => {
                            win.viewer_pointer_down = false;
                            if win.viewer_pan_dragging {
                                win.viewer_pan_dragging = false;
                                if let Some((vp, img, _)) = win.viewer_zoom_geometry() {
                                    let rm = win.ui.extra.reduce_motion;
                                    if win.viewer.end_pan_drag(vp, img, rm, Instant::now()) {
                                        win.dirty = true;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                if win.viewer.is_pan_inertia_animating() {
                    win.viewer.stop_pan_inertia();
                }
                #[cfg(target_os = "macos")]
                {
                    let _ = delta;
                    win.ui.extra.scroll_event_is_precise = mac::current_scroll_event_is_precise();
                }
                #[cfg(not(target_os = "macos"))]
                {
                    win.ui.extra.scroll_event_is_precise = matches!(delta, MouseScrollDelta::PixelDelta(_));
                }
            }
            WindowEvent::DoubleTapGesture { .. } => win.smart_zoom_at_pointer(),
            WindowEvent::CursorMoved { position, .. } => {
                let w = f64::from(win.window.inner_size().width.max(1));
                win.last_cursor_x_frac = (position.x / w).clamp(0.0, 1.0) as f32;
            }
            WindowEvent::CursorLeft { .. } => {
                win.viewer_pointer_down = false;
            }
            WindowEvent::RedrawRequested => {
                if let Some((_, actions, keys)) = self.render_chrome(id) {
                    if !self.first_present {
                        self.first_present = true;
                        trace(self.started, "first chrome frame handed over");
                    }
                    self.handle_actions(event_loop, id, actions, keys);
                }
            }
            _ => {}
        }
    }
}
