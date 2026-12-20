//! Copy-on-write 256² tiled image and mask buffers (Design Rule 4).
//!
//! - Every image and mask is stored as a grid of immutable `Arc<Tile>` blocks
//!   of at most `256 × 256` pixels.
//! - Cloning a [`TileImage`] or [`TileMask`] for undo, autosave, or branching
//!   is O(tiles) pointer bumps with zero pixel copies.
//! - Writing to one tile calls `Arc::make_mut` so only touched tiles allocate.
//! - Naturally supports arbitrary resolutions beyond GPU `16384²` texture limits.

use std::sync::Arc;

use rayon::prelude::*;

/// Tile edge length in pixels (Design Rule 4: 256² copy-on-write tiles).
pub const TILE_SIZE: u32 = 256;

/// Pixel bounding rectangle of one tile inside its parent image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileRect {
    pub tx: u32,
    pub ty: u32,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// One 256² (or edge-clipped) RGBA linear-float tile.
#[derive(Clone, Debug, PartialEq)]
pub struct RgbaTile {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<[f32; 4]>,
}

impl RgbaTile {
    pub fn filled(width: u32, height: u32, pixel: [f32; 4]) -> Self {
        Self { width, height, pixels: vec![pixel; width as usize * height as usize] }
    }

    #[inline]
    pub fn get(&self, lx: u32, ly: u32) -> [f32; 4] {
        self.pixels[ly as usize * self.width as usize + lx as usize]
    }

    #[inline]
    pub fn set(&mut self, lx: u32, ly: u32, px: [f32; 4]) {
        self.pixels[ly as usize * self.width as usize + lx as usize] = px;
    }
}

/// Scene-linear RGBA float image backed by copy-on-write 256² tiles.
#[derive(Clone, Debug)]
pub struct TileImage {
    width: u32,
    height: u32,
    tiles_x: u32,
    tiles_y: u32,
    tiles: Vec<Arc<RgbaTile>>,
}

impl TileImage {
    /// Creates an empty black (`[0, 0, 0, 1]`) tiled image.
    pub fn new(width: u32, height: u32) -> Self {
        Self::filled(width, height, [0.0, 0.0, 0.0, 1.0])
    }

    /// Creates a tiled image filled with `pixel` (all interior tiles share one `Arc`).
    pub fn filled(width: u32, height: u32, pixel: [f32; 4]) -> Self {
        let tiles_x = width.div_ceil(TILE_SIZE);
        let tiles_y = height.div_ceil(TILE_SIZE);
        let mut tiles = Vec::with_capacity(tiles_x as usize * tiles_y as usize);
        let full_tile = (width >= TILE_SIZE && height >= TILE_SIZE)
            .then(|| Arc::new(RgbaTile::filled(TILE_SIZE, TILE_SIZE, pixel)));
        for ty in 0..tiles_y {
            let th = (height - ty * TILE_SIZE).min(TILE_SIZE);
            for tx in 0..tiles_x {
                let tw = (width - tx * TILE_SIZE).min(TILE_SIZE);
                if tw == TILE_SIZE && th == TILE_SIZE
                    && let Some(ft) = &full_tile
                {
                    tiles.push(Arc::clone(ft));
                    continue;
                }
                tiles.push(Arc::new(RgbaTile::filled(tw, th, pixel)));
            }
        }
        Self { width, height, tiles_x, tiles_y, tiles }
    }

    /// Packs a flat row-major linear `Rgba32Float` buffer into 256² CoW tiles.
    pub fn from_rgba_f32(width: u32, height: u32, src: &[[f32; 4]]) -> Self {
        assert_eq!(src.len(), width as usize * height as usize, "pixel count mismatch");
        let tiles_x = width.div_ceil(TILE_SIZE);
        let tiles_y = height.div_ceil(TILE_SIZE);
        let total = tiles_x as usize * tiles_y as usize;
        let build_tile = |idx: usize| -> Arc<RgbaTile> {
            let ty = (idx as u32) / tiles_x;
            let tx = (idx as u32) % tiles_x;
            let y0 = ty * TILE_SIZE;
            let th = (height - y0).min(TILE_SIZE);
            let x0 = tx * TILE_SIZE;
            let tw = (width - x0).min(TILE_SIZE);
            let mut pixels = Vec::with_capacity(tw as usize * th as usize);
            for ly in 0..th {
                let row = (y0 + ly) as usize * width as usize + x0 as usize;
                pixels.extend_from_slice(&src[row..row + tw as usize]);
            }
            Arc::new(RgbaTile { width: tw, height: th, pixels })
        };
        let tiles = if total >= 4 {
            (0..total).into_par_iter().map(build_tile).collect()
        } else {
            (0..total).map(build_tile).collect()
        };
        Self { width, height, tiles_x, tiles_y, tiles }
    }

    /// Decodes an 8-bit sRGB RGBA buffer into scene-linear 256² CoW tiles.
    pub fn from_rgba8_srgb(width: u32, height: u32, rgba: &[u8]) -> Self {
        assert_eq!(rgba.len(), width as usize * height as usize * 4, "rgba8 byte count mismatch");
        let linear: Vec<[f32; 4]> = rgba
            .as_chunks::<4>()
            .0
            .par_iter()
            .map(|c| {
                [
                    srgb_to_linear(c[0] as f32 / 255.0),
                    srgb_to_linear(c[1] as f32 / 255.0),
                    srgb_to_linear(c[2] as f32 / 255.0),
                    c[3] as f32 / 255.0,
                ]
            })
            .collect();
        Self::from_rgba_f32(width, height, &linear)
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn tiles_x(&self) -> u32 {
        self.tiles_x
    }

    pub fn tiles_y(&self) -> u32 {
        self.tiles_y
    }

    pub fn tile_count(&self) -> usize {
        self.tiles.len()
    }

    pub fn tile_rect(&self, tx: u32, ty: u32) -> TileRect {
        let x = tx * TILE_SIZE;
        let y = ty * TILE_SIZE;
        TileRect {
            tx,
            ty,
            x,
            y,
            width: (self.width - x).min(TILE_SIZE),
            height: (self.height - y).min(TILE_SIZE),
        }
    }

    pub fn tile(&self, tx: u32, ty: u32) -> &RgbaTile {
        &self.tiles[ty as usize * self.tiles_x as usize + tx as usize]
    }

    /// Copy-on-write mutable access to tile `(tx, ty)`. Clones ONLY this tile
    /// if shared with another snapshot.
    pub fn tile_mut(&mut self, tx: u32, ty: u32) -> &mut RgbaTile {
        let idx = ty as usize * self.tiles_x as usize + tx as usize;
        Arc::make_mut(&mut self.tiles[idx])
    }

    pub fn replace_tile(&mut self, tx: u32, ty: u32, tile: Arc<RgbaTile>) {
        let rect = self.tile_rect(tx, ty);
        assert_eq!((tile.width, tile.height), (rect.width, rect.height));
        let idx = ty as usize * self.tiles_x as usize + tx as usize;
        self.tiles[idx] = tile;
    }

    #[inline]
    pub fn get_pixel(&self, x: u32, y: u32) -> [f32; 4] {
        let tx = x / TILE_SIZE;
        let ty = y / TILE_SIZE;
        self.tile(tx, ty).get(x % TILE_SIZE, y % TILE_SIZE)
    }

    #[inline]
    pub fn set_pixel(&mut self, x: u32, y: u32, px: [f32; 4]) {
        let tx = x / TILE_SIZE;
        let ty = y / TILE_SIZE;
        self.tile_mut(tx, ty).set(x % TILE_SIZE, y % TILE_SIZE, px);
    }

    /// Counts how many tiles share identical `Arc` allocations with `other`.
    pub fn shared_tile_count(&self, other: &Self) -> usize {
        if self.tiles.len() != other.tiles.len() {
            return 0;
        }
        self.tiles.iter().zip(&other.tiles).filter(|(a, b)| Arc::ptr_eq(a, b)).count()
    }

    /// Unpacks tiles into a flat row-major linear `Rgba32Float` buffer.
    pub fn to_rgba_f32(&self) -> Vec<[f32; 4]> {
        let w = self.width as usize;
        let h = self.height as usize;
        if w == 0 || h == 0 {
            return Vec::new();
        }
        let mut out = vec![[0.0f32; 4]; w * h];
        out.par_chunks_mut(w).enumerate().for_each(|(y, dst_row)| {
            let ty = (y as u32) / TILE_SIZE;
            let ly = (y as u32) % TILE_SIZE;
            for tx in 0..self.tiles_x {
                let x0 = (tx * TILE_SIZE) as usize;
                let tile = self.tile(tx, ty);
                let tw = tile.width as usize;
                let src_off = ly as usize * tw;
                dst_row[x0..x0 + tw].copy_from_slice(&tile.pixels[src_off..src_off + tw]);
            }
        });
        out
    }

    /// Encodes linear scene-referred pixels into clamped 8-bit sRGB RGBA.
    pub fn to_rgba8_srgb(&self) -> Vec<u8> {
        let w = self.width as usize;
        let h = self.height as usize;
        if w == 0 || h == 0 {
            return Vec::new();
        }
        let mut out = vec![0u8; w * h * 4];
        out.par_chunks_mut(w * 4).enumerate().for_each(|(y, dst_row)| {
            let ty = (y as u32) / TILE_SIZE;
            let ly = (y as u32) % TILE_SIZE;
            for tx in 0..self.tiles_x {
                let x0 = (tx * TILE_SIZE) as usize;
                let tile = self.tile(tx, ty);
                let tw = tile.width as usize;
                let src_off = ly as usize * tw;
                let src_slice = &tile.pixels[src_off..src_off + tw];
                let dst_slice = &mut dst_row[x0 * 4..(x0 + tw) * 4];
                for (px, dst) in src_slice.iter().zip(dst_slice.as_chunks_mut::<4>().0.iter_mut()) {
                    dst[0] = (linear_to_srgb(px[0]).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                    dst[1] = (linear_to_srgb(px[1]).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                    dst[2] = (linear_to_srgb(px[2]).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                    dst[3] = (px[3].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                }
            }
        });
        out
    }

    /// Encodes linear scene-referred pixels into 16-bit sRGB RGB (for 16-bit PNG/TIFF export).
    pub fn to_rgb16_srgb(&self) -> Vec<u16> {
        let w = self.width as usize;
        let h = self.height as usize;
        if w == 0 || h == 0 {
            return Vec::new();
        }
        let mut out = vec![0u16; w * h * 3];
        out.par_chunks_mut(w * 3).enumerate().for_each(|(y, dst_row)| {
            let ty = (y as u32) / TILE_SIZE;
            let ly = (y as u32) % TILE_SIZE;
            for tx in 0..self.tiles_x {
                let x0 = (tx * TILE_SIZE) as usize;
                let tile = self.tile(tx, ty);
                let tw = tile.width as usize;
                let src_off = ly as usize * tw;
                let src_slice = &tile.pixels[src_off..src_off + tw];
                let dst_slice = &mut dst_row[x0 * 3..(x0 + tw) * 3];
                for (px, dst) in src_slice.iter().zip(dst_slice.as_chunks_mut::<3>().0.iter_mut()) {
                    dst[0] = (linear_to_srgb(px[0]).clamp(0.0, 1.0) * 65535.0 + 0.5) as u16;
                    dst[1] = (linear_to_srgb(px[1]).clamp(0.0, 1.0) * 65535.0 + 0.5) as u16;
                    dst[2] = (linear_to_srgb(px[2]).clamp(0.0, 1.0) * 65535.0 + 0.5) as u16;
                }
            }
        });
        out
    }
}

/// One 256² (or edge-clipped) single-channel float mask tile.
#[derive(Clone, Debug, PartialEq)]
pub struct MaskTile {
    pub width: u32,
    pub height: u32,
    pub values: Vec<f32>,
}

/// Copy-on-write 256² tiled alpha mask (e.g. brush strokes / AI masks).
#[derive(Clone, Debug)]
pub struct TileMask {
    width: u32,
    height: u32,
    tiles_x: u32,
    tiles_y: u32,
    tiles: Vec<Arc<MaskTile>>,
}

impl TileMask {
    pub fn filled(width: u32, height: u32, value: f32) -> Self {
        let tiles_x = width.div_ceil(TILE_SIZE);
        let tiles_y = height.div_ceil(TILE_SIZE);
        let mut tiles = Vec::with_capacity(tiles_x as usize * tiles_y as usize);
        let full = (width >= TILE_SIZE && height >= TILE_SIZE)
            .then(|| Arc::new(MaskTile { width: TILE_SIZE, height: TILE_SIZE, values: vec![value; (TILE_SIZE * TILE_SIZE) as usize] }));
        for ty in 0..tiles_y {
            let th = (height - ty * TILE_SIZE).min(TILE_SIZE);
            for tx in 0..tiles_x {
                let tw = (width - tx * TILE_SIZE).min(TILE_SIZE);
                if tw == TILE_SIZE && th == TILE_SIZE
                    && let Some(ft) = &full
                {
                    tiles.push(Arc::clone(ft));
                    continue;
                }
                tiles.push(Arc::new(MaskTile { width: tw, height: th, values: vec![value; tw as usize * th as usize] }));
            }
        }
        Self { width, height, tiles_x, tiles_y, tiles }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn tiles_x(&self) -> u32 {
        self.tiles_x
    }

    pub fn tiles_y(&self) -> u32 {
        self.tiles_y
    }

    pub fn get(&self, x: u32, y: u32) -> f32 {
        let tx = x / TILE_SIZE;
        let ty = y / TILE_SIZE;
        let tile = &self.tiles[ty as usize * self.tiles_x as usize + tx as usize];
        tile.values[(y % TILE_SIZE) as usize * tile.width as usize + (x % TILE_SIZE) as usize]
    }

    pub fn set(&mut self, x: u32, y: u32, v: f32) {
        let tx = x / TILE_SIZE;
        let ty = y / TILE_SIZE;
        let tile = Arc::make_mut(&mut self.tiles[ty as usize * self.tiles_x as usize + tx as usize]);
        let w = tile.width as usize;
        tile.values[(y % TILE_SIZE) as usize * w + (x % TILE_SIZE) as usize] = v;
    }

    pub fn shared_tile_count(&self, other: &Self) -> usize {
        if self.tiles.len() != other.tiles.len() {
            return 0;
        }
        self.tiles.iter().zip(&other.tiles).filter(|(a, b)| Arc::ptr_eq(a, b)).count()
    }
}

#[inline]
pub fn srgb_to_linear(v: f32) -> f32 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

#[inline]
pub fn linear_to_srgb(v: f32) -> f32 {
    let v = v.max(0.0);
    if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cow_tiles_share_untouched_blocks_on_clone_and_edit() {
        let mut a = TileImage::filled(600, 520, [0.18, 0.18, 0.18, 1.0]);
        assert_eq!(a.tiles_x(), 3);
        assert_eq!(a.tiles_y(), 3);
        assert_eq!(a.tile_count(), 9);

        let b = a.clone();
        assert_eq!(a.shared_tile_count(&b), 9);

        // Mutate one pixel in tile (0, 0): 8 of 9 tiles stay shared!
        a.set_pixel(10, 20, [0.5, 0.2, 0.1, 1.0]);
        assert_eq!(a.shared_tile_count(&b), 8);
        assert_eq!(a.get_pixel(10, 20), [0.5, 0.2, 0.1, 1.0]);
        assert_eq!(b.get_pixel(10, 20), [0.18, 0.18, 0.18, 1.0]);
    }

    #[test]
    fn cow_mask_shares_untouched_blocks() {
        let mut m = TileMask::filled(512, 512, 0.0);
        let snap = m.clone();
        assert_eq!(m.shared_tile_count(&snap), 4);
        m.set(300, 300, 1.0);
        assert_eq!(m.shared_tile_count(&snap), 3);
        assert_eq!(m.get(300, 300), 1.0);
        assert_eq!(snap.get(300, 300), 0.0);
    }
}
