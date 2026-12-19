use crate::core::Size;
use crate::core::image;
use crate::graphics;
use crate::image::atlas::{self, Atlas};
use crate::image::cache::Stamp;

use rustc_hash::FxHashMap;
use std::sync::{Arc, Weak};

pub type Image = graphics::image::Buffer;

/// Entry in cache corresponding to an image handle
#[derive(Debug)]
pub enum Memory {
    /// Image data on host
    Host(Image),
    /// Storage entry
    Device {
        entry: atlas::Entry,
        bind_group: Option<Arc<wgpu::BindGroup>>,
        allocation: Option<Weak<image::Memory>>,
    },
    Error(image::Error),
}

impl Memory {
    pub fn load(handle: &image::Handle) -> Self {
        match graphics::image::load(handle) {
            Ok(image) => Self::Host(image),
            Err(error) => Self::Error(error),
        }
    }

    pub fn dimensions(&self) -> Size<u32> {
        match self {
            Memory::Host(image) => {
                let (width, height) = image.dimensions();

                Size::new(width, height)
            }
            Memory::Device { entry, .. } => entry.size(),
            Memory::Error(_) => Size::new(1, 1),
        }
    }

    pub fn host(&self) -> Option<Image> {
        match self {
            Memory::Host(image) => Some(image.clone()),
            Memory::Device { .. } | Memory::Error(_) => None,
        }
    }
}

#[derive(Debug)]
struct Entry {
    memory: Memory,
    last_used: Stamp,
}

#[derive(Debug, Default)]
pub struct Cache {
    map: FxHashMap<image::Id, Entry>,
}

impl Cache {
    pub fn get_mut(
        &mut self,
        handle: &image::Handle,
        now: Stamp,
    ) -> Option<&mut Memory> {
        let entry = self.map.get_mut(&handle.id())?;
        entry.last_used = now;
        Some(&mut entry.memory)
    }

    pub fn insert(
        &mut self,
        handle: &image::Handle,
        memory: Memory,
        now: Stamp,
    ) {
        let _ = self.map.insert(
            handle.id(),
            Entry {
                memory,
                last_used: now,
            },
        );
    }

    pub fn contains(&self, handle: &image::Handle) -> bool {
        self.map.contains_key(&handle.id())
    }

    pub fn evict(
        &mut self,
        id: image::Id,
        atlas: &mut Atlas,
    ) -> Option<Arc<wgpu::BindGroup>> {
        let entry = self.map.remove(&id)?;

        log::debug!("Evicting image allocation: {id:?}");

        if let Memory::Device {
            entry,
            mut bind_group,
            ..
        } = entry.memory
        {
            if let Some(bind_group) = bind_group.take() {
                return Some(bind_group);
            }

            atlas.remove(&entry);
        }

        None
    }

    pub fn trim(
        &mut self,
        atlas: &mut Atlas,
        now: Stamp,
        on_drop: impl Fn(Arc<wgpu::BindGroup>),
    ) {
        self.map.retain(|id, entry| {
            // Retain active allocations
            if let Memory::Device { allocation, .. } = &entry.memory
                && allocation
                    .as_ref()
                    .is_some_and(|allocation| allocation.strong_count() > 0)
            {
                return true;
            }

            let retain = !entry.last_used.is_expired(now);

            if !retain {
                log::debug!("Dropping image allocation: {id:?}");

                if let Memory::Device {
                    entry, bind_group, ..
                } = &mut entry.memory
                {
                    if let Some(bind_group) = bind_group.take() {
                        on_drop(bind_group);
                    } else {
                        atlas.remove(entry);
                    }
                }
            }

            retain
        });
    }
}
