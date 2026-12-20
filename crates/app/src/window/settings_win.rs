use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use mirume_core::{CommandId, catalog};
use mirume_gpu::{CHROME_FORMAT, FrameUpdate, SurfaceOptions, WindowRenderer, wgpu};
use mirume_session::Item as SessionItem;
use mirume_ui::chrome::{self, Action, Appearance, CompareChoice, DayBand, GridFilter, GridHeader, SidebarScope, VisibleTile, WindowUi};
use mirume_ui::theme::{self, SystemFonts};
use winit::event_loop::ActiveEventLoop;
use winit::window::Window;

use crate::App;
use crate::events::UserEvent;
#[cfg(target_os = "macos")]
use crate::mac;
use super::ChromeTarget;

pub(crate) struct SettingsWin {
    pub(crate) window: Arc<Window>,
    pub(crate) renderer: WindowRenderer,
    pub(crate) ctx: egui::Context,
    pub(crate) state: egui_winit::State,
    pub(crate) egui: egui_wgpu::Renderer,
    pub(crate) chrome: Option<ChromeTarget>,
    pub(crate) ui: WindowUi,
    pub(crate) dirty: bool,
    pub(crate) next_repaint: Option<Instant>,
    pub(crate) last_ticket: u64,
    pub(crate) want_present: Arc<AtomicBool>,
    /// Events queued by menu-driven text-editing commands (⌘C/⌘X/⌘V/⌘A/⌘Z)
    /// while this window is key; drained into the next egui frame.
    pub(crate) injected: Vec<egui::Event>,
}



impl App {
    pub(crate) fn open_or_focus_settings_window(&mut self, event_loop: &ActiveEventLoop) {
        if let Some(sw) = self.settings_window.as_mut() {
            let mut ui_sync = std::mem::take(&mut sw.ui);
            self.sync_immich_settings_into_ui(&mut ui_sync);
            ui_sync.settings_open = true;
            if let Some(sw) = self.settings_window.as_mut() {
                sw.ui = ui_sync;
                sw.window.set_visible(true);
                sw.window.focus_window();
                sw.dirty = true;
            }
            return;
        }

        let Some(gpu) = self.gpu.clone() else { return };
        let prefs_w = 600.0_f64;
        let prefs_h = 560.0_f64;
        #[allow(unused_mut)]
        let mut attrs = Window::default_attributes()
            .with_title(self.tr.t("settings-title"))
            .with_inner_size(winit::dpi::LogicalSize::new(prefs_w, prefs_h))
            .with_min_inner_size(winit::dpi::LogicalSize::new(520.0, 440.0))
            .with_resizable(true)
            .with_visible(false);
        #[cfg(not(target_os = "macos"))]
        {
            if let Some((rgba, w, h)) = crate::decoded_app_icon()
                && let Ok(icon) = winit::window::Icon::from_rgba(rgba.clone(), w, h)
            {
                attrs = attrs.with_window_icon(Some(icon));
            }
        }
        // Center over the focused library window when available.
        if let Some(parent) = self
            .focused
            .and_then(|fid| self.windows.get(&fid))
            .or_else(|| self.order.first().and_then(|fid| self.windows.get(fid)))
            && let Ok(pos) = parent.window.outer_position()
        {
            let scale = parent.window.scale_factor().max(1.0);
            let psz = parent.window.outer_size();
            let px = pos.x as f64 / scale + (psz.width as f64 / scale - prefs_w) * 0.5;
            let py = pos.y as f64 / scale + (psz.height as f64 / scale - prefs_h) * 0.42;
            attrs = attrs.with_position(winit::dpi::LogicalPosition::new(px.max(20.0), py.max(40.0)));
        }

        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                eprintln!("mirume: cannot open settings window: {e}");
                return;
            }
        };
        window.set_theme(match self.settings.appearance {
            Appearance::System => None,
            Appearance::Light => Some(winit::window::Theme::Light),
            Appearance::Dark => Some(winit::window::Theme::Dark),
        });
        #[cfg(target_os = "macos")]
        mac::configure_preferences_window(&window);

        let surface = match gpu.create_surface(window.clone()) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("mirume: settings surface: {e}");
                return;
            }
        };
        let size = window.inner_size();
        let options = SurfaceOptions { hdr: false, present_mode: wgpu::PresentMode::Fifo };
        let renderer = match WindowRenderer::new(
            gpu.clone(),
            surface,
            (size.width.max(1), size.height.max(1)),
            options,
            |_, _, _| Box::new(mirume_gpu::EmptyLayer),
            "settings",
        ) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("mirume: settings renderer: {e}");
                return;
            }
        };

        let want_present = Arc::new(AtomicBool::new(false));
        {
            let proxy = self.proxy.clone();
            let want = want_present.clone();
            renderer.set_present_hook(move |_| {
                if want.swap(false, Ordering::AcqRel) {
                    let _ = proxy.send_event(UserEvent::Presented);
                }
            });
        }

        let ctx = egui::Context::default();
        theme::install_fonts(&ctx, SystemFonts { proportional: self.fonts.0.clone(), monospace: self.fonts.1.clone() });
        theme::apply(&ctx, &self.palette);
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        let mut state = egui_winit::State::new(
            ctx.clone(),
            egui::ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            None,
            Some(gpu.device.limits().max_texture_dimension_2d as usize),
        );
        state.init_accesskit(event_loop, &window, self.proxy.clone());
        let egui = egui_wgpu::Renderer::new(&gpu.device, CHROME_FORMAT, egui_wgpu::RendererOptions::default());

        let mut ui = WindowUi { settings_open: true, ..WindowUi::default() };
        self.sync_immich_settings_into_ui(&mut ui);
        if let Some(src) = self.focused.and_then(|fid| self.windows.get(&fid)) {
            ui.settings_tab = src.ui.settings_tab;
            ui.immich_settings.publish_edits = src.ui.immich_settings.publish_edits;
            ui.immich_settings.edits_root = src.ui.immich_settings.edits_root.clone();
        }
        window.set_visible(true);
        window.focus_window();

        self.settings_window = Some(SettingsWin {
            window,
            renderer,
            ctx,
            state,
            egui,
            chrome: None,
            ui,
            dirty: true,
            next_repaint: None,
            last_ticket: 0,
            want_present,
            injected: Vec::new(),
        });
    }


    pub(crate) fn close_settings_window(&mut self) {
        if let Some(mut sw) = self.settings_window.take() {
            sw.renderer.stop();
        }
    }


    pub(crate) fn render_settings_window(&mut self) -> Option<(u64, Vec<Action>, bool)> {
        let gpu = self.gpu.clone()?;
        let selected_count = self
            .focused
            .and_then(|fid| self.windows.get(&fid))
            .or_else(|| self.order.first().and_then(|fid| self.windows.get(fid)))
            .map_or(0, |w| w.selected_count_and_bytes().0);
        let cache_bytes = self.snapshot.cache_bytes;
        let team_status = &self.snapshot.team_status;
        let updater_state = self.updater.state();
        #[cfg(target_os = "macos")]
        let (reduce_transparency, reduce_motion) = (mac::reduce_transparency(), mac::reduce_motion());
        #[cfg(not(target_os = "macos"))]
        let (reduce_transparency, reduce_motion) = (false, false);

        let sw = self.settings_window.as_mut()?;
        sw.dirty = false;
        sw.next_repaint = None;

        sw.ui.extra.reduce_transparency = reduce_transparency;
        sw.ui.extra.reduce_motion = reduce_motion;
        sw.ui.extra.team_shared_roots = self.team_shared_roots.clone();
        sw.ui.extra.team_people = self.team_people.clone();
        sw.ui.extra.team_reviews = self.team_reviews.clone();
        sw.ui.immich_settings.connected = self.snapshot.immich_connected;
        sw.ui.immich_settings.asset_count = self.snapshot.immich_all_count;
        sw.ui.update_ui = updater_state.to_ui_state(false);

        let mut raw = sw.state.take_egui_input(&sw.window);
        raw.events.append(&mut sw.injected);
        let default_scope = SidebarScope::AllMedia;
        let default_filter = GridFilter::default();
        let empty_roots: &[PathBuf] = &[];
        let empty_tabs: &[chrome::TabHeader] = &[];
        let empty_items: &[SessionItem] = &[];
        let empty_headers: &[GridHeader] = &[];
        let empty_tiles: &[VisibleTile] = &[];
        let empty_bands: &[DayBand] = &[];
        let empty_filmstrip: HashMap<i64, egui::TextureId> = HashMap::new();
        let empty_filmstrip_sizes: HashMap<i64, [u32; 2]> = HashMap::new();
        let empty_styles: &[chrome::StyleEntry] = &[];
        let empty_history: &[String] = &[];

        let frame = chrome::Frame {
            tr: &self.tr,
            palette: &self.palette,
            roots: empty_roots,
            sidebar_data: &self.snapshot.sidebar_data,
            scope: &default_scope,
            filter: &default_filter,
            tabs: empty_tabs,
            items: empty_items,
            total_items: 0,
            selected_index: None,
            selected_count,
            selected_total_bytes: 0,
            selected_items: empty_items,
            selected_item: None,
            selected_exif: None,
            selected_note: None,
            selected_tags: &[],
            selected_snapshots: &[],
            selected_copies: &[],
            active_copy_id: None,
            styles: empty_styles,
            has_copied_recipe: false,
            history_entries: empty_history,
            history_cursor: 0,
            viewing: false,
            split_active: false,
            last_scan: None,
            progress: None,
            grid_headers: empty_headers,
            visible_tiles: empty_tiles,
            day_bands: empty_bands,
            grid_visible_fraction: 1.0,
            grid_tile: 180.0,
            grid_scroll_fraction: 0.0,
            grid_date_range: None,
            filmstrip_thumbs: &empty_filmstrip,
            filmstrip_thumb_sizes: &empty_filmstrip_sizes,
            viewer_zoom_pct: None,
            viewer_visible_rect: [0.0, 0.0, 1.0, 1.0],
            compare: CompareChoice::Off,
            surround_bg: self.settings.default_surround_bg,
            histogram: None,
            video_playing: None,
            video_time: None,
            video_muted: false,
            video_volume: 1.0,
            log_label: None,
            recipe: None,
            can_undo_edit: false,
            can_redo_edit: false,
            full_screen: false,
            mac: cfg!(target_os = "macos"),
            leading_inset: 0.0,
            surface: "",
            headroom: None,
            fps: None,
            cache_bytes,
            team_status: Some(team_status),
            updates_available: updater_state.available,
            app_version: &updater_state.version_description,
            settings: self.settings,
        };

        let mut output = chrome::Output::default();
        let full = sw.ctx.run_ui(raw, |ui| {
            output = mirume_ui::dialogs::settings_window_ui(ui, &mut sw.ui, &frame);
        });
        sw.state.handle_platform_output(&sw.window, full.platform_output);
        if let Some(vp) = full.viewport_output.get(&egui::ViewportId::ROOT) {
            if vp.repaint_delay.is_zero() {
                sw.dirty = true;
            } else if vp.repaint_delay < Duration::from_secs(3600) {
                sw.next_repaint = Some(Instant::now() + vp.repaint_delay);
            }
        }

        let size = sw.window.inner_size();
        let (w, h) = (size.width.max(1), size.height.max(1));
        if sw.chrome.as_ref().is_none_or(|c| c.size != (w, h)) {
            let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("settings-chrome"),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: CHROME_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let view = Arc::new(texture.create_view(&wgpu::TextureViewDescriptor::default()));
            sw.chrome = Some(ChromeTarget { _texture: texture, view, size: (w, h) });
        }
        let target = sw.chrome.as_ref()?.view.clone();
        let jobs = sw.ctx.tessellate(full.shapes, full.pixels_per_point);
        let screen = egui_wgpu::ScreenDescriptor { size_in_pixels: [w, h], pixels_per_point: full.pixels_per_point };
        for (tid, deltas) in &full.textures_delta.set {
            for delta in deltas {
                sw.egui.update_texture(&gpu.device, &gpu.queue, *tid, delta);
            }
        }
        let mut enc = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("settings-chrome") });
        let mut buffers = sw.egui.update_buffers(&gpu.device, &gpu.queue, &mut enc, &jobs, &screen);
        {
            let mut pass = enc
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("settings-chrome"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &target,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                    })],
                    ..Default::default()
                })
                .forget_lifetime();
            sw.egui.render(&mut pass, &jobs, &screen);
        }
        for tid in &full.textures_delta.free {
            sw.egui.free_texture(tid);
        }
        buffers.push(enc.finish());
        gpu.queue.submit(buffers);

        let ticket = sw
            .renderer
            .update(FrameUpdate { size: Some((w, h)), chrome: Some(target), content: None });
        sw.last_ticket = ticket;
        let wants_close = !sw.ui.settings_open;
        Some((ticket, output.actions, wants_close))
    }


    /// Routes a menu-driven text-editing command to the Settings window's
    /// focused egui text field. Non-editing commands are ignored there.
    pub(crate) fn dispatch_to_settings_window(&mut self, id: CommandId) {
        let Some(sw) = self.settings_window.as_mut() else { return };
        let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
        match id {
            catalog::EDIT_COPY => sw.injected.push(egui::Event::Copy),
            catalog::EDIT_CUT => sw.injected.push(egui::Event::Cut),
            catalog::EDIT_PASTE => {
                if let Some(text) = sw.state.clipboard_text() {
                    sw.injected.push(egui::Event::Paste(text));
                }
            }
            catalog::EDIT_SELECT_ALL => sw.injected.push(key(egui::Key::A, egui::Modifiers::COMMAND)),
            catalog::EDIT_UNDO => sw.injected.push(key(egui::Key::Z, egui::Modifiers::COMMAND)),
            catalog::EDIT_REDO => {
                sw.injected.push(key(egui::Key::Z, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT));
            }
            _ => return,
        }
        sw.dirty = true;
    }

}
