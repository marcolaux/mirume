//! Composite content layer on a window's render thread: switches between
//! Empty, `GridLayer`, `ViewerLayer`, and `TestPattern` without rebuilding
//! the window's render thread or swapchain.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use mirume_fsio::SourceFs;
use mirume_gpu::test_pattern::TestPattern;
use mirume_gpu::{FrameInfo, GpuContext, Layer, wgpu};
use mirume_grid::{
    Decoder, GridLayer, GridRenderer, RenderOptions, SourceError, SqliteThumbnails, ThumbnailReader, ThumbnailSource,
    ViewSlot as GridViewSlot,
};
use mirume_media::ThumbnailStore;
use mirume_viewer::{
    FsPreviewProvider, SandboxedRawProvider, ViewSlot as ViewerViewSlot, ViewerLayer, ViewerOptions,
    ViewerRenderer,
};

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActiveMode {
    Empty = 0,
    Grid = 1,
    Viewer = 2,
    TestPattern = 3,
}

impl ActiveMode {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Grid,
            2 => Self::Viewer,
            3 => Self::TestPattern,
            _ => Self::Empty,
        }
    }
}

/// Lock-free control handle kept by the main thread to steer [`ContentLayer`]
/// on the render thread.
#[derive(Clone)]
pub struct LayerHandle {
    mode: Arc<AtomicU8>,
    refresh_thumbs: Arc<AtomicBool>,
}

impl LayerHandle {
    pub fn new(initial: ActiveMode) -> Self {
        Self { mode: Arc::new(AtomicU8::new(initial as u8)), refresh_thumbs: Arc::new(AtomicBool::new(false)) }
    }

    pub fn mode(&self) -> ActiveMode {
        ActiveMode::from_u8(self.mode.load(Ordering::Acquire))
    }

    pub fn set_mode(&self, mode: ActiveMode) {
        self.mode.store(mode as u8, Ordering::Release);
    }

    pub fn refresh_thumbnails(&self) {
        self.refresh_thumbs.store(true, Ordering::Release);
    }
}

/// `ThumbnailSource` adapter backed by an in-memory [`ThumbnailStore`] for
/// `--memory` / benchmark runs when `thumbs.sqlite` is not on disk.
struct StoreThumbSource(Arc<ThumbnailStore>);

impl ThumbnailSource for StoreThumbSource {
    fn open_reader(&self) -> Result<Box<dyn ThumbnailReader>, SourceError> {
        Ok(Box::new(StoreThumbReader(Arc::clone(&self.0))))
    }
}

struct StoreThumbReader(Arc<ThumbnailStore>);

impl ThumbnailReader for StoreThumbReader {
    fn read(&mut self, id: i64, out: &mut Vec<u8>) -> Result<bool, SourceError> {
        out.clear();
        match self.0.get(id).map_err(|e| SourceError(e.to_string()))? {
            Some(bytes) => {
                out.extend_from_slice(&bytes);
                Ok(true)
            }
            None => Ok(false),
        }
    }
}

pub struct ContentLayer {
    handle: LayerHandle,
    grid_cfg: Option<GridInit>,
    viewer_cfg: Option<ViewerInit>,
    grid: Option<GridLayer>,
    viewer: Option<ViewerLayer>,
    test_pattern: Option<TestPattern>,
}

struct GridInit {
    slot: GridViewSlot,
    thumbs: Arc<ThumbnailStore>,
    thumbs_path: Option<std::path::PathBuf>,
}

struct ViewerInit {
    slot: ViewerViewSlot,
    fs: Arc<dyn SourceFs>,
}

pub struct ContentConfig {
    pub handle: LayerHandle,
    pub grid_slot: GridViewSlot,
    pub viewer_slot: ViewerViewSlot,
    pub fs: Arc<dyn SourceFs>,
    pub thumbs: Arc<ThumbnailStore>,
    pub thumbs_path: Option<std::path::PathBuf>,
    pub test_pattern: Option<((u32, u32), bool)>,
}

impl ContentLayer {
    pub fn new(gpu: &GpuContext, format: wgpu::TextureFormat, cfg: ContentConfig) -> Self {
        if let Some((size, animate)) = cfg.test_pattern {
            return Self {
                handle: cfg.handle,
                grid_cfg: None,
                viewer_cfg: None,
                grid: None,
                viewer: None,
                test_pattern: Some(TestPattern::new(gpu, format, size, animate)),
            };
        }

        // Defer allocating the 256 MB GPU thumbnail cache and spawning worker
        // threads until the first frame that actually enters Grid or Viewer
        // mode (keeps window startup fast and an empty window lightweight).
        Self {
            handle: cfg.handle,
            grid_cfg: Some(GridInit { slot: cfg.grid_slot, thumbs: cfg.thumbs, thumbs_path: cfg.thumbs_path }),
            viewer_cfg: Some(ViewerInit { slot: cfg.viewer_slot, fs: cfg.fs }),
            grid: None,
            viewer: None,
            test_pattern: None,
        }
    }

    fn ensure_grid(&mut self, frame: &FrameInfo<'_>) {
        if self.grid.is_some() {
            return;
        }
        let Some(init) = self.grid_cfg.take() else { return };
        #[cfg(feature = "turbojpeg")]
        let decoder = Decoder::Turbo;
        #[cfg(not(feature = "turbojpeg"))]
        let decoder = Decoder::Zune;

        let options = RenderOptions { decoder, ..RenderOptions::default() };
        let grid_renderer = match init.thumbs_path.as_deref().and_then(|p| SqliteThumbnails::open(p).ok()) {
            Some(sqlite) => GridRenderer::new(&frame.gpu.device, &frame.gpu.queue, frame.format, &sqlite, options),
            None => {
                let fallback = StoreThumbSource(init.thumbs);
                GridRenderer::new(&frame.gpu.device, &frame.gpu.queue, frame.format, &fallback, options)
            }
        }
        .ok();
        self.grid = grid_renderer.map(|r| GridLayer::new(r, init.slot));
    }

    fn ensure_viewer(&mut self, frame: &FrameInfo<'_>) {
        if self.viewer.is_some() {
            return;
        }
        let Some(init) = self.viewer_cfg.take() else { return };
        let provider = Arc::new(FsPreviewProvider::new(Arc::clone(&init.fs)));
        let raw_provider = Arc::new(SandboxedRawProvider::new(init.fs));
        self.viewer = Some(ViewerLayer::new(
            ViewerRenderer::new_with_raw(
                &frame.gpu.device,
                &frame.gpu.queue,
                frame.format,
                provider,
                Some(raw_provider),
                ViewerOptions::default(),
            ),
            init.slot,
        ));
    }
}

impl Layer for ContentLayer {
    fn prepare(&mut self, frame: &FrameInfo<'_>) {
        if self.handle.refresh_thumbs.swap(false, Ordering::AcqRel)
            && let Some(grid) = self.grid.as_mut()
        {
            grid.renderer_mut().refresh_thumbnails();
        }
        match self.handle.mode() {
            ActiveMode::Empty => {}
            ActiveMode::Grid => {
                self.ensure_grid(frame);
                if let Some(grid) = self.grid.as_mut() {
                    grid.prepare(frame);
                }
            }
            ActiveMode::Viewer => {
                self.ensure_viewer(frame);
                if let Some(viewer) = self.viewer.as_mut() {
                    viewer.prepare(frame);
                }
            }
            ActiveMode::TestPattern => {
                if let Some(tp) = self.test_pattern.as_mut() {
                    tp.prepare(frame);
                }
            }
        }
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        match self.handle.mode() {
            ActiveMode::Empty => {}
            ActiveMode::Grid => {
                if let Some(grid) = self.grid.as_ref() {
                    grid.draw(pass);
                }
            }
            ActiveMode::Viewer => {
                if let Some(viewer) = self.viewer.as_ref() {
                    viewer.draw(pass);
                }
            }
            ActiveMode::TestPattern => {
                if let Some(tp) = self.test_pattern.as_ref() {
                    tp.draw(pass);
                }
            }
        }
    }

    fn animating(&self) -> bool {
        if self.handle.refresh_thumbs.load(Ordering::Acquire) {
            return true;
        }
        match self.handle.mode() {
            ActiveMode::Empty => false,
            ActiveMode::Grid => self.grid.as_ref().is_some_and(Layer::animating),
            ActiveMode::Viewer => self.viewer.as_ref().is_some_and(Layer::animating),
            ActiveMode::TestPattern => self.test_pattern.as_ref().is_some_and(Layer::animating),
        }
    }

    fn set_animating(&mut self, on: bool) {
        if let Some(tp) = self.test_pattern.as_mut() {
            tp.set_animating(on);
        }
    }
}
