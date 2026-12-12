//! The GPU thumbnail cache: one texture array, one layer per thumbnail.
//!
//! Shared behind a mutex so a loader thread can claim a slot and upload its
//! own thumbnail. The main thread then only stamps what it needs and draws
//! what is ready.

use std::collections::HashMap;

#[derive(Clone, Copy)]
pub(crate) struct Resident {
    pub slot: u32,
    pub w: u32,
    pub h: u32,
    /// False while the pixels are being written.
    pub ready: bool,
}

/// Stamp of a slot being written; never evicted.
const PENDING: u64 = u64::MAX;

pub(crate) struct Slots {
    pub size: u32,
    pub capacity: u32,
    /// Bumped whenever the array is replaced (slot size change).
    pub generation: u64,
    pub texture: wgpu::Texture,
    pub map: HashMap<i64, Resident>,
    owner: Vec<i64>,
    /// `frame * 4 + priority` when last needed; the smallest is evicted first.
    pub stamp: Vec<u64>,
    free: Vec<u32>,
}

impl Slots {
    pub fn new(device: &wgpu::Device, size: u32, budget_mb: u32, generation: u64) -> Slots {
        let per_slot = size as u64 * size as u64 * 4;
        let capacity = ((budget_mb as u64 * 1024 * 1024 / per_slot) as u32)
            .clamp(2, device.limits().max_texture_array_layers);
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("thumbnail slots"),
            size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: capacity },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            texture_binding_view_dimension: Some(wgpu::TextureViewDimension::D2Array),
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        Slots {
            size,
            capacity,
            generation,
            texture,
            map: HashMap::with_capacity(capacity as usize),
            owner: vec![-1; capacity as usize],
            stamp: vec![0; capacity as usize],
            free: (0..capacity).rev().collect(),
        }
    }

    pub fn bytes(&self) -> u64 {
        self.size as u64 * self.size as u64 * 4 * self.capacity as u64
    }

    /// Reserves a slot for `id`. Evicts the least recently needed slot, but
    /// never one needed at `stamp` or later, and never one being written.
    pub fn claim(&mut self, id: i64, stamp: u64) -> Option<u32> {
        let slot = match self.free.pop() {
            Some(s) => s,
            None => {
                let (victim, &oldest) = self.stamp.iter().enumerate().min_by_key(|(_, s)| **s)?;
                if oldest >= stamp {
                    return None;
                }
                let victim = victim as u32;
                self.map.remove(&self.owner[victim as usize]);
                victim
            }
        };
        self.owner[slot as usize] = id;
        self.stamp[slot as usize] = PENDING;
        self.map.insert(id, Resident { slot, w: 0, h: 0, ready: false });
        Some(slot)
    }

    /// Marks a claimed slot drawable. False if the cache was replaced meanwhile.
    pub fn finish(&mut self, id: i64, slot: u32, w: u32, h: u32, generation: u64, stamp: u64) -> bool {
        if generation != self.generation || self.owner.get(slot as usize) != Some(&id) {
            return false;
        }
        self.stamp[slot as usize] = stamp;
        self.map.insert(id, Resident { slot, w, h, ready: true });
        true
    }
}

pub(crate) fn write(queue: &wgpu::Queue, texture: &wgpu::Texture, slot: u32, w: u32, h: u32, rgba: &[u8]) {
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d { x: 0, y: 0, z: slot },
            aspect: wgpu::TextureAspect::All,
        },
        rgba,
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
}
