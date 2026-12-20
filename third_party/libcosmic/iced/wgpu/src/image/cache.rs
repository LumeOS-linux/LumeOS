use crate::core::time::{Duration, Instant};
use crate::core::{self, Size};
use crate::graphics::Shell;
use crate::image::atlas::{self, Atlas};

#[cfg(all(feature = "image", not(target_arch = "wasm32")))]
use worker::Worker;

use rustc_hash::FxHashMap;
#[cfg(feature = "image")]
use std::collections::HashMap;

use std::sync::Arc;
#[cfg(all(feature = "image", not(target_arch = "wasm32")))]
use std::sync::atomic::{AtomicBool, Ordering};

/// How long an epoch of the cache lasts, at the least.
const EPOCH: Duration = Duration::from_secs(10);
/// Epochs an entry may go without being drawn before it is let go.
const KEEP_EPOCHS: u64 = 6;
/// Minimum longest side (px) routed to the dedicated thumbnail atlas so
/// transient window captures do not pin multi-layer storage behind bar icons.
#[cfg(feature = "image")]
const THUMB_MIN_SIDE: u32 = 160;
/// Release decoded `Memory::Host` originals above 4 MiB after target sizing
/// settles, while keeping smaller icons cached for animations/zoom.
#[cfg(feature = "image")]
const MAX_RETAINED_HOST_BYTES: usize = 4 * 1024 * 1024;
/// Drawn frames without needing a new resampled target before releasing a
/// large (`> 4 MiB`) `Memory::Host` original in `Cache::trim`.
#[cfg(feature = "image")]
const HOST_RELEASE_FRAMES: u64 = 32;
/// Wall time without needing a new resampled target before releasing a large
/// (`> 4 MiB`) `Memory::Host` original in `Cache::trim`.
#[cfg(feature = "image")]
const HOST_RELEASE_AFTER: Duration = Duration::from_millis(500);

#[cfg(feature = "image")]
fn pool_for(width: u32, height: u32) -> crate::image::raster::Pool {
    if width.max(height) >= THUMB_MIN_SIDE {
        crate::image::raster::Pool::Thumbs
    } else {
        crate::image::raster::Pool::Icons
    }
}

/// When an entry was last drawn, in epochs.
///
/// An epoch ends only with a frame: the cache is shared by every window, and
/// one drawn after a long rest must not throw out what the others still show
/// just because time went by.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Stamp(u64);

impl Stamp {
    pub(super) fn is_expired(self, now: Stamp) -> bool {
        now.0.saturating_sub(self.0) >= KEEP_EPOCHS
    }
}

#[derive(Debug)]
struct Clock {
    epoch: u64,
    since: Instant,
    /// Frames drawn, of any window.
    frame: u64,
}

impl Clock {
    fn new(now: Instant) -> Self {
        Self {
            epoch: 0,
            since: now,
            frame: 0,
        }
    }

    fn stamp(&self) -> Stamp {
        Stamp(self.epoch)
    }

    /// A frame was drawn. Returns whether an epoch ended with it.
    fn tick(&mut self, now: Instant) -> bool {
        self.frame += 1;

        let ended = now.saturating_duration_since(self.since) >= EPOCH;

        if ended {
            self.epoch += 1;
            self.since = now;
        }

        ended
    }
}

/// The sizes, in pixels, a picture is held in.
///
/// Every size is made on the CPU. While a picture grows or shrinks each frame
/// asks for another one, seen for that frame only: the nearest one held
/// stands in for it, and a size is made once a later frame asks for it again.
#[derive(Debug)]
pub(super) struct Sizes<K> {
    held: FxHashMap<K, Vec<(u32, u32)>>,
    wanted: FxHashMap<(K, u32, u32), u64>,
}

impl<K> Default for Sizes<K> {
    fn default() -> Self {
        Self {
            held: FxHashMap::default(),
            wanted: FxHashMap::default(),
        }
    }
}

impl<K: Copy + Eq + std::hash::Hash> Sizes<K> {
    /// Frames (of any window) within which the same size, asked for again,
    /// is there to stay.
    const SETTLED_WITHIN: u64 = 16;

    /// The size to draw `key` from at `frame` in place of `size`, which is
    /// not held. `None` when it is to be made.
    pub(super) fn stand_in(
        &mut self,
        key: K,
        size: (u32, u32),
        frame: u64,
    ) -> Option<(u32, u32)> {
        let near = |a: u32, b: u32| a <= b * 2 && b <= a * 2;

        let held = self
            .held
            .get(&key)?
            .iter()
            .copied()
            .filter(|held| near(held.0, size.0) && near(held.1, size.1))
            // Shrunk rather than stretched, of two as close.
            .min_by_key(|held| {
                (held.0.abs_diff(size.0), std::cmp::Reverse(held.0))
            })?;

        let wanted = (key, size.0, size.1);

        match self.wanted.get(&wanted) {
            Some(at) if *at < frame && frame - *at <= Self::SETTLED_WITHIN => {
                let _ = self.wanted.remove(&wanted);
                None
            }
            Some(at) if *at == frame => Some(held),
            _ => {
                let _ = self.wanted.insert(wanted, frame);
                Some(held)
            }
        }
    }

    /// The size to draw `key` from while it is on its way, its size a new one
    /// on every frame: one that is held, or else the one to make, which then
    /// does for all of the way.
    ///
    /// A size of its own for a frame of it was rasterized or resampled, and
    /// uploaded, to be seen once; and the one before and the one after it were
    /// each a little sharper or softer.
    pub(super) fn on_the_way(
        &self,
        key: K,
        size: (u32, u32),
    ) -> Result<(u32, u32), (u32, u32)> {
        // Stretched a little it is as good; shrunk by more than this the
        // sampler skips pixels.
        let does = |held: u32, wanted: u32| {
            held * 9 >= wanted * 8 && held <= wanted * 2 + 1
        };

        let held = self.held.get(&key).into_iter().flatten().copied();

        held.filter(|held| does(held.0, size.0) && does(held.1, size.1))
            .min_by_key(|held| (held.0 < size.0, held.0.abs_diff(size.0)))
            .ok_or_else(|| {
                let side = size.0.max(size.1).max(1);
                // With room to grow before the next one.
                let wide = (side * 5 / 4).next_multiple_of(16);
                let of = |length: u32| {
                    (u64::from(length) * u64::from(wide)
                        / u64::from(side))
                    .max(1) as u32
                };

                (of(size.0), of(size.1))
            })
    }

    pub(super) fn add(&mut self, key: K, size: (u32, u32)) {
        self.held.entry(key).or_default().push(size);
    }

    pub(super) fn remove(&mut self, key: K, size: (u32, u32)) {
        if let Some(held) = self.held.get_mut(&key) {
            held.retain(|s| *s != size);

            if held.is_empty() {
                let _ = self.held.remove(&key);
            }
        }
    }

    /// Forgets the sizes that were asked for and never came back.
    pub(super) fn sweep(&mut self) {
        self.wanted.clear();
    }

    /// Forgets all tracked sizes for `key`.
    pub(super) fn remove_key(&mut self, key: K) {
        let _ = self.held.remove(&key);
        self.wanted.retain(|(k, _, _), _| *k != key);
    }
}

pub struct Cache {
    device: wgpu::Device,
    atlas: Atlas,
    #[cfg(feature = "image")]
    thumbs: Atlas,
    #[cfg(feature = "image")]
    raster: Raster,
    #[cfg(feature = "svg")]
    vector: crate::image::vector::Cache,
    #[cfg(all(feature = "image", not(target_arch = "wasm32")))]
    worker: Worker,
    clock: Clock,
    /// Something was drawn from another size, or not at all, since the last
    /// [`Cache::take_provisional`].
    provisional: bool,
}

impl Cache {
    pub fn new(
        device: &wgpu::Device,
        _queue: &wgpu::Queue,
        backend: wgpu::Backend,
        layout: wgpu::BindGroupLayout,
        _shell: &Shell,
    ) -> Self {
        #[cfg(all(feature = "image", not(target_arch = "wasm32")))]
        let worker =
            Worker::new(device, _queue, backend, layout.clone(), _shell);

        #[cfg(feature = "image")]
        let thumbs = Atlas::new(device, backend, layout.clone());

        Self {
            device: device.clone(),
            atlas: Atlas::new(device, backend, layout),
            #[cfg(feature = "image")]
            thumbs,
            #[cfg(feature = "image")]
            raster: Raster {
                cache: crate::image::raster::Cache::default(),
                pending: HashMap::new(),
                resampled: FxHashMap::default(),
                sizes: Sizes::default(),
                large_hosts: FxHashMap::default(),
                belt: wgpu::util::StagingBelt::new(
                    device.clone(),
                    2 * 1024 * 1024,
                ),
            },
            #[cfg(feature = "svg")]
            vector: crate::image::vector::Cache::default(),
            #[cfg(all(feature = "image", not(target_arch = "wasm32")))]
            worker,
            clock: Clock::new(Instant::now()),
            provisional: false,
        }
    }

    fn now(&self) -> Stamp {
        self.clock.stamp()
    }

    /// The stamp entries drawn now get.
    pub(super) fn stamp(&self) -> Stamp {
        self.now()
    }

    /// Whether what was drawn since the last call is yet to get its final
    /// looks, and one more frame is wanted for it.
    pub(super) fn take_provisional(&mut self) -> bool {
        std::mem::take(&mut self.provisional)
    }

    /// Whether the image is being loaded, and drawn as nothing until then.
    #[cfg(feature = "image")]
    pub(super) fn is_pending(&self, handle: &core::image::Handle) -> bool {
        self.raster.pending.contains_key(&handle.id())
    }

    /// Counts an image as drawn, without drawing it.
    #[cfg(feature = "image")]
    pub(super) fn keep_raster(
        &mut self,
        handle: &core::image::Handle,
        bounds: Size<f32>,
    ) {
        use crate::graphics::image::downsample_target;

        let now = self.now();

        let Some(memory) = self.raster.cache.get_mut(handle, now) else {
            return;
        };

        if let Some(target) = downsample_target(memory.dimensions(), bounds)
            && let Some(resampled) = self.raster.resampled.get_mut(&(
                handle.id(),
                target.width,
                target.height,
            ))
        {
            resampled.last_used = now;
        }
    }

    /// Counts a vector image as drawn, without drawing it.
    #[cfg(feature = "svg")]
    pub(super) fn keep_vector(
        &mut self,
        handle: &core::svg::Handle,
        color: Option<core::Color>,
        size: Size,
        scale: f32,
    ) {
        let now = self.now();
        self.vector.keep(handle, color, size, scale, now);
    }

    #[cfg(feature = "image")]
    pub fn allocate_image(
        &mut self,
        handle: &core::image::Handle,
        callback: impl FnOnce(Result<core::image::Allocation, core::image::Error>)
        + Send
        + 'static,
    ) {
        use crate::image::raster::Memory;

        let now = self.now();
        let callback = Box::new(callback);

        if let Some(pending) = self.raster.pending.get_mut(&handle.id()) {
            pending.callbacks.push(callback);
            return;
        }

        if let Some(Memory::Device {
            allocation, entry, ..
        }) = self.raster.cache.get_mut(handle, now)
        {
            if let Some(allocation) = allocation
                .as_ref()
                .and_then(core::image::Allocation::upgrade)
            {
                callback(Ok(allocation));
                return;
            }

            #[allow(unsafe_code)]
            let new = unsafe { core::image::allocate(handle, entry.size()) };
            *allocation = Some(new.downgrade());
            callback(Ok(new));

            return;
        }

        #[cfg(not(target_arch = "wasm32"))]
        let cancelled = Arc::new(AtomicBool::new(false));
        let _ = self.raster.pending.insert(
            handle.id(),
            PendingUpload {
                callbacks: vec![callback],
                #[cfg(not(target_arch = "wasm32"))]
                cancelled: cancelled.clone(),
            },
        );

        #[cfg(not(target_arch = "wasm32"))]
        self.worker.load(handle, cancelled);
    }

    #[cfg(feature = "image")]
    pub fn evict(&mut self, ids: &[core::image::Id]) {
        if ids.is_empty() {
            return;
        }

        let now = self.now();
        self.receive(now);

        for &id in ids {
            if let Some(_pending) = self.raster.pending.remove(&id) {
                #[cfg(not(target_arch = "wasm32"))]
                _pending.cancelled.store(true, Ordering::Release);
            }

            if let Some(_bind_group) =
                self.raster.cache.evict(id, &mut self.atlas, &mut self.thumbs)
            {
                #[cfg(not(target_arch = "wasm32"))]
                self.worker.drop(_bind_group);
            }

            let icons = &mut self.atlas;
            let thumbs = &mut self.thumbs;
            self.raster.resampled.retain(|(entry_id, _, _), resampled| {
                if *entry_id == id {
                    match resampled.pool {
                        crate::image::raster::Pool::Icons => {
                            icons.remove(&resampled.entry);
                        }
                        crate::image::raster::Pool::Thumbs => {
                            thumbs.remove(&resampled.entry);
                        }
                    }
                    false
                } else {
                    true
                }
            });
            self.raster.sizes.remove_key(id);
            let _ = self.raster.large_hosts.remove(&id);
        }

        let shrunk = self.atlas.shrink_if_empty() | self.thumbs.drop_if_empty();
        if shrunk {
            let _ = self.device.poll(wgpu::PollType::Poll);
        }
    }

    #[cfg(feature = "image")]
    pub fn load_image(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        handle: &core::image::Handle,
    ) -> Result<core::image::Allocation, core::image::Error> {
        use crate::image::raster::Memory;

        let now = self.now();

        if matches!(
            self.raster.cache.get_mut(handle, now),
            None | Some(Memory::Released { .. })
        ) {
            self.raster.cache.insert(handle, Memory::load(handle), now);
        }

        match self.raster.cache.get_mut(handle, now).unwrap() {
            Memory::Host(image) => {
                let mut encoder = device.create_command_encoder(
                    &wgpu::CommandEncoderDescriptor {
                        label: Some("raster image upload"),
                    },
                );

                let pool = pool_for(image.width(), image.height());
                let atlas = match pool {
                    crate::image::raster::Pool::Icons => &mut self.atlas,
                    crate::image::raster::Pool::Thumbs => &mut self.thumbs,
                };

                let entry = atlas.upload(
                    device,
                    &mut encoder,
                    &mut self.raster.belt,
                    image.width(),
                    image.height(),
                    image,
                );

                self.raster.belt.finish();
                let submission = queue.submit([encoder.finish()]);
                self.raster.belt.recall();

                let Some(entry) = entry else {
                    return Err(core::image::Error::OutOfMemory);
                };

                let _ = device.poll(wgpu::PollType::Wait {
                    submission_index: Some(submission),
                    timeout: None,
                });

                #[allow(unsafe_code)]
                let allocation = unsafe {
                    core::image::allocate(
                        handle,
                        Size::new(image.width(), image.height()),
                    )
                };

                self.raster.cache.insert(
                    handle,
                    Memory::Device {
                        entry,
                        pool,
                        bind_group: None,
                        allocation: Some(allocation.downgrade()),
                    },
                    now,
                );
                let _ = self.raster.large_hosts.remove(&handle.id());

                Ok(allocation)
            }
            Memory::Device {
                entry, allocation, ..
            } => {
                if let Some(allocation) = allocation
                    .as_ref()
                    .and_then(core::image::Allocation::upgrade)
                {
                    return Ok(allocation);
                }

                #[allow(unsafe_code)]
                let new =
                    unsafe { core::image::allocate(handle, entry.size()) };

                *allocation = Some(new.downgrade());

                Ok(new)
            }
            Memory::Error(error) => Err(error.clone()),
            Memory::Released { .. } => unreachable!("reloaded above"),
        }
    }

    #[cfg(feature = "image")]
    pub fn measure_image(
        &mut self,
        handle: &core::image::Handle,
    ) -> Option<Size<u32>> {
        let now = self.now();
        self.receive(now);

        let image = load_image(
            &mut self.raster.cache,
            &mut self.raster.pending,
            #[cfg(not(target_arch = "wasm32"))]
            &mut self.worker,
            handle,
            None,
            now,
        )?;

        Some(image.dimensions())
    }

    #[cfg(feature = "svg")]
    pub fn measure_svg(&mut self, handle: &core::svg::Handle) -> Size<u32> {
        // TODO: Concurrency
        let now = self.now();
        self.vector.load(handle, now).viewport_dimensions()
    }

    #[cfg(feature = "image")]
    pub fn upload_raster(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        belt: &mut wgpu::util::StagingBelt,
        handle: &core::image::Handle,
        bounds: Size<f32>,
        rests: bool,
    ) -> Option<(&atlas::Entry, &Arc<wgpu::BindGroup>)> {
        use crate::graphics::image::{downsample, downsample_target, load};
        use crate::image::raster::Memory;

        let now = self.now();
        self.receive(now);

        let memory = load_image(
            &mut self.raster.cache,
            &mut self.raster.pending,
            #[cfg(not(target_arch = "wasm32"))]
            &mut self.worker,
            handle,
            None,
            now,
        )?;

        let native = memory.dimensions();
        let mut target = downsample_target(native, bounds);

        if !rests && let Some(exact) = target {
            let (width, height) = match self
                .raster
                .sizes
                .on_the_way(handle.id(), (exact.width, exact.height))
            {
                Ok(size) | Err(size) => size,
            };

            // As large as the image itself: that one, then.
            target = (width < native.width && height < native.height)
                .then_some(Size::new(width, height));
        }

        if let Some(target) = target {
            let mut key = (handle.id(), target.width, target.height);

            if rests
                && !self.raster.resampled.contains_key(&key)
                && let Some((width, height)) = self.raster.sizes.stand_in(
                    handle.id(),
                    (target.width, target.height),
                    self.clock.frame,
                )
            {
                key = (handle.id(), width, height);
                self.provisional = true;
            }

            if !self.raster.resampled.contains_key(&key) {
                let image = memory.host().or_else(|| load(handle).ok())?;
                let host_bytes = image.len();
                let image = downsample(&image, target);
                let pool = pool_for(target.width, target.height);
                let atlas = match pool {
                    crate::image::raster::Pool::Icons => &mut self.atlas,
                    crate::image::raster::Pool::Thumbs => &mut self.thumbs,
                };

                let entry = atlas.upload(
                    device,
                    encoder,
                    belt,
                    target.width,
                    target.height,
                    &image,
                )?;

                let _ = self.raster.resampled.insert(
                    key,
                    ResampledEntry {
                        entry,
                        pool,
                        last_used: now,
                    },
                );
                self.raster
                    .sizes
                    .add(handle.id(), (target.width, target.height));

                if host_bytes > MAX_RETAINED_HOST_BYTES
                    && matches!(memory, Memory::Host(_))
                {
                    let _ = self
                        .raster
                        .large_hosts
                        .insert(handle.id(), (self.clock.frame, Instant::now()));
                }
            } else if let Some(resampled) = self.raster.resampled.get_mut(&key)
            {
                resampled.last_used = now;
            }

            let resampled = self.raster.resampled.get(&key)?;
            let bind_group = match resampled.pool {
                crate::image::raster::Pool::Icons => self.atlas.bind_group(),
                crate::image::raster::Pool::Thumbs => self.thumbs.bind_group(),
            };
            return Some((&resampled.entry, bind_group));
        }

        if let Memory::Device {
            entry,
            pool,
            bind_group,
            ..
        } = memory
        {
            return Some((
                entry,
                bind_group.as_ref().unwrap_or_else(|| match pool {
                    crate::image::raster::Pool::Icons => self.atlas.bind_group(),
                    crate::image::raster::Pool::Thumbs => {
                        self.thumbs.bind_group()
                    }
                }),
            ));
        }

        let image = match memory {
            Memory::Host(image) => image.clone(),
            Memory::Released { .. } => load(handle).ok()?,
            Memory::Device { .. } | Memory::Error(_) => return None,
        };
        let _ = self.raster.large_hosts.remove(&handle.id());

        const MAX_SYNC_SIZE: usize = 2 * 1024 * 1024;

        // TODO: Concurrent Wasm support
        if image.len() < MAX_SYNC_SIZE || cfg!(target_arch = "wasm32") {
            let pool = pool_for(image.width(), image.height());
            let atlas = match pool {
                crate::image::raster::Pool::Icons => &mut self.atlas,
                crate::image::raster::Pool::Thumbs => &mut self.thumbs,
            };
            let entry = atlas.upload(
                device,
                encoder,
                belt,
                image.width(),
                image.height(),
                &image,
            )?;

            *memory = Memory::Device {
                entry,
                pool,
                bind_group: None,
                allocation: None,
            };

            if let Memory::Device { entry, pool, .. } = memory {
                let bind_group = match pool {
                    crate::image::raster::Pool::Icons => {
                        self.atlas.bind_group()
                    }
                    crate::image::raster::Pool::Thumbs => {
                        self.thumbs.bind_group()
                    }
                };
                return Some((entry, bind_group));
            }
        }

        if !self.raster.pending.contains_key(&handle.id()) {
            #[cfg(not(target_arch = "wasm32"))]
            let cancelled = Arc::new(AtomicBool::new(false));
            let _ = self.raster.pending.insert(
                handle.id(),
                PendingUpload {
                    callbacks: Vec::new(),
                    #[cfg(not(target_arch = "wasm32"))]
                    cancelled: cancelled.clone(),
                },
            );

            #[cfg(not(target_arch = "wasm32"))]
            self.worker.upload(handle, image, cancelled);
        }

        None
    }

    #[cfg(feature = "svg")]
    pub fn upload_vector(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        belt: &mut wgpu::util::StagingBelt,
        handle: &core::svg::Handle,
        color: Option<core::Color>,
        size: Size,
        scale: f32,
        rests: bool,
    ) -> Option<(&atlas::Entry, &Arc<wgpu::BindGroup>, bool)> {
        // TODO: Concurrency
        let now = self.now();
        let (entry, exact) = self.vector.upload(
            device,
            encoder,
            belt,
            handle,
            color,
            size,
            scale,
            &mut self.atlas,
            now,
            self.clock.frame,
            rests,
        )?;

        self.provisional |= rests && !exact;

        Some((entry, self.atlas.bind_group(), exact))
    }

    pub fn trim(&mut self) {
        let now_instant = Instant::now();
        let ended = self.clock.tick(now_instant);
        let now = self.now();

        #[cfg(feature = "image")]
        {
            self.receive(now);
            self.release_settled_large_hosts(now_instant);
        }

        if !ended {
            return;
        }

        #[cfg(feature = "image")]
        {
            self.raster.cache.trim(
                &mut self.atlas,
                &mut self.thumbs,
                now,
                |_bind_group| {
                    #[cfg(not(target_arch = "wasm32"))]
                    self.worker.drop(_bind_group);
                },
            );
            let raster_cache = &self.raster.cache;
            self.raster
                .large_hosts
                .retain(|id, _| raster_cache.contains_id(*id));

            let icons = &mut self.atlas;
            let thumbs = &mut self.thumbs;
            let sizes = &mut self.raster.sizes;

            self.raster
                .resampled
                .retain(|(id, width, height), resampled| {
                    let retain = !resampled.last_used.is_expired(now);

                    if !retain {
                        match resampled.pool {
                            crate::image::raster::Pool::Icons => {
                                icons.remove(&resampled.entry);
                            }
                            crate::image::raster::Pool::Thumbs => {
                                thumbs.remove(&resampled.entry);
                            }
                        }
                        sizes.remove(*id, (*width, *height));
                    }

                    retain
                });

            sizes.sweep();
        }

        #[cfg(feature = "svg")]
        self.vector.trim(&mut self.atlas, now); // TODO: Concurrency

        let mut shrunk = self.atlas.shrink_if_empty();
        #[cfg(feature = "image")]
        {
            shrunk |= self.thumbs.drop_if_empty();
        }
        if shrunk {
            let _ = self.device.poll(wgpu::PollType::Poll);
        }
    }

    #[cfg(feature = "image")]
    fn release_settled_large_hosts(&mut self, now: Instant) {
        if self.raster.large_hosts.is_empty() {
            return;
        }

        let current_frame = self.clock.frame;
        let cache = &mut self.raster.cache;

        self.raster
            .large_hosts
            .retain(|&id, &mut (last_frame, last_at)| {
                let frame_delta = current_frame.saturating_sub(last_frame);
                let settled = frame_delta >= HOST_RELEASE_FRAMES
                    || (frame_delta >= 2
                        && now.saturating_duration_since(last_at)
                            >= HOST_RELEASE_AFTER);

                if settled {
                    cache.release_host(id);
                    false
                } else {
                    true
                }
            });
    }

    #[cfg(feature = "image")]
    fn receive(&mut self, now: Stamp) {
        #[cfg(not(target_arch = "wasm32"))]
        while let Ok(work) = self.worker.try_recv() {
            use crate::image::raster::Memory;

            match work {
                worker::Work::Upload {
                    handle,
                    entry,
                    bind_group,
                } => {
                    let Some(pending) =
                        self.raster.pending.remove(&handle.id())
                    else {
                        // Evicted while the upload was finishing: drop the
                        // texture on the worker instead of caching it.
                        self.worker.drop(bind_group);
                        continue;
                    };

                    #[allow(unsafe_code)]
                    let allocation = unsafe {
                        core::image::allocate(&handle, entry.size())
                    };

                    let reference = allocation.downgrade();

                    for callback in pending.callbacks {
                        callback(Ok(allocation.clone()));
                    }

                    self.raster.cache.insert(
                        &handle,
                        Memory::Device {
                            entry,
                            pool: crate::image::raster::Pool::Icons,
                            bind_group: Some(bind_group),
                            allocation: Some(reference),
                        },
                        now,
                    );
                }
                worker::Work::Error { handle, error } => {
                    let Some(pending) =
                        self.raster.pending.remove(&handle.id())
                    else {
                        continue;
                    };

                    for callback in pending.callbacks {
                        callback(Err(error.clone()));
                    }

                    self.raster.cache.insert(
                        &handle,
                        Memory::Error(error),
                        now,
                    );
                }
            }
        }
    }
}

#[cfg(all(feature = "image", not(target_arch = "wasm32")))]
impl Drop for Cache {
    fn drop(&mut self) {
        self.worker.quit();
    }
}

#[cfg(feature = "image")]
struct ResampledEntry {
    entry: atlas::Entry,
    pool: crate::image::raster::Pool,
    last_used: Stamp,
}

#[cfg(feature = "image")]
struct PendingUpload {
    callbacks: Vec<Callback>,
    #[cfg(not(target_arch = "wasm32"))]
    cancelled: Arc<AtomicBool>,
}

#[cfg(feature = "image")]
struct Raster {
    cache: crate::image::raster::Cache,
    pending: HashMap<core::image::Id, PendingUpload>,
    resampled: FxHashMap<(core::image::Id, u32, u32), ResampledEntry>,
    sizes: Sizes<core::image::Id>,
    /// Large (`> 4 MiB`) `Memory::Host` originals that already produced a
    /// downsampled copy, storing `(frame, instant)` of the last new target
    /// size generated from the original so animated resizes never re-decode.
    large_hosts: FxHashMap<core::image::Id, (u64, Instant)>,
    belt: wgpu::util::StagingBelt,
}

#[cfg(feature = "image")]
type Callback =
    Box<dyn FnOnce(Result<core::image::Allocation, core::image::Error>) + Send>;

#[cfg(feature = "image")]
fn load_image<'a>(
    cache: &'a mut crate::image::raster::Cache,
    pending: &mut HashMap<core::image::Id, PendingUpload>,
    #[cfg(not(target_arch = "wasm32"))] worker: &mut Worker,
    handle: &core::image::Handle,
    callback: Option<Callback>,
    now: Stamp,
) -> Option<&'a mut crate::image::raster::Memory> {
    use crate::image::raster::Memory;

    if !cache.contains(handle) {
        if cfg!(target_arch = "wasm32") {
            // TODO: Concurrent support for Wasm
            cache.insert(handle, Memory::load(handle), now);
        } else if let core::image::Handle::Rgba { .. } = handle {
            // Load RGBA handles synchronously, since it's very cheap
            cache.insert(handle, Memory::load(handle), now);
        } else if !pending.contains_key(&handle.id()) {
            if callback.is_some() {
                #[cfg(not(target_arch = "wasm32"))]
                let cancelled = Arc::new(AtomicBool::new(false));
                let _ = pending.insert(
                    handle.id(),
                    PendingUpload {
                        callbacks: Vec::from_iter(callback),
                        #[cfg(not(target_arch = "wasm32"))]
                        cancelled: cancelled.clone(),
                    },
                );

                #[cfg(not(target_arch = "wasm32"))]
                worker.load(handle, cancelled);
            } else {
                // Synchronous fallback when no callback is provided,
                // needed for one-shot renders like drag icon screenshots
                cache.insert(handle, Memory::load(handle), now);
            }
        }
    }

    cache.get_mut(handle, now)
}

#[cfg(all(feature = "image", not(target_arch = "wasm32")))]
mod worker {
    use crate::core::Bytes;
    use crate::core::image;
    use crate::graphics::Shell;
    use crate::image::atlas::{self, Atlas};
    use crate::image::raster;

    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::thread;

    /// Threshold above which the worker uses a one-shot `StagingBelt` dropped
    /// right after `device.poll(Wait)`, so multi-megabyte uploads (screenshots)
    /// do not leave tens of MiB pinned in `StagingBelt::free_chunks`.
    const BELT_CHUNK_SIZE: u64 = 4 * 1024 * 1024;

    pub(super) fn uses_one_shot_belt(width: u32, height: u32) -> bool {
        let padded_row = (4u64 * (u64::from(width) + 2))
            .next_multiple_of(u64::from(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT));
        let staging_bytes = padded_row * (u64::from(height) + 2);
        staging_bytes > BELT_CHUNK_SIZE
    }

    struct WorkerConfig {
        device: wgpu::Device,
        queue: wgpu::Queue,
        backend: wgpu::Backend,
        texture_layout: wgpu::BindGroupLayout,
        shell: Shell,
    }

    struct RunningWorker {
        jobs: mpsc::SyncSender<Job>,
        quit: mpsc::SyncSender<()>,
        work: mpsc::Receiver<Work>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    pub struct Worker {
        config: WorkerConfig,
        running: Option<RunningWorker>,
    }

    impl Worker {
        pub fn new(
            device: &wgpu::Device,
            queue: &wgpu::Queue,
            backend: wgpu::Backend,
            texture_layout: wgpu::BindGroupLayout,
            shell: &Shell,
        ) -> Self {
            // Lazily spawn the OS thread and 4 MB staging belt on first async
            // image load/upload, so apps that only render SVGs/small icons/text
            // never pay for an idle worker thread.
            Self {
                config: WorkerConfig {
                    device: device.clone(),
                    queue: queue.clone(),
                    backend,
                    texture_layout,
                    shell: shell.clone(),
                },
                running: None,
            }
        }

        fn ensure_running(&mut self) -> &RunningWorker {
            let config = &self.config;

            self.running.get_or_insert_with(|| {
                let (jobs_sender, jobs_receiver) = mpsc::sync_channel(1_000);
                let (quit_sender, quit_receiver) = mpsc::sync_channel(1);
                let (work_sender, work_receiver) = mpsc::sync_channel(1_000);

                let instance = Instance {
                    device: config.device.clone(),
                    queue: config.queue.clone(),
                    backend: config.backend,
                    texture_layout: config.texture_layout.clone(),
                    shell: config.shell.clone(),
                    belt: wgpu::util::StagingBelt::new(
                        config.device.clone(),
                        BELT_CHUNK_SIZE,
                    ),
                    jobs: jobs_receiver,
                    output: work_sender,
                    quit: quit_receiver,
                };

                let handle = thread::spawn(move || instance.run());

                RunningWorker {
                    jobs: jobs_sender,
                    quit: quit_sender,
                    work: work_receiver,
                    handle: Some(handle),
                }
            })
        }

        pub fn load(
            &mut self,
            handle: &image::Handle,
            cancelled: Arc<AtomicBool>,
        ) {
            let _ = self.ensure_running().jobs.send(Job::Load {
                handle: handle.clone(),
                cancelled,
            });
        }

        pub fn upload(
            &mut self,
            handle: &image::Handle,
            image: raster::Image,
            cancelled: Arc<AtomicBool>,
        ) {
            let _ = self.ensure_running().jobs.send(Job::Upload {
                handle: handle.clone(),
                width: image.width(),
                height: image.height(),
                rgba: image.into_raw(),
                cancelled,
            });
        }

        pub fn drop(&self, bind_group: Arc<wgpu::BindGroup>) {
            if let Some(running) = &self.running {
                let _ = running.jobs.send(Job::Drop(bind_group));
            }
        }

        pub fn try_recv(&self) -> Result<Work, mpsc::TryRecvError> {
            match &self.running {
                Some(running) => running.work.try_recv(),
                None => Err(mpsc::TryRecvError::Empty),
            }
        }

        pub fn quit(&mut self) {
            if let Some(mut running) = self.running.take() {
                let _ = running.quit.try_send(());
                let _ = running.jobs.send(Job::Quit);
                let _ = running.handle.take().map(thread::JoinHandle::join);
            }
        }
    }

    pub struct Instance {
        device: wgpu::Device,
        queue: wgpu::Queue,
        backend: wgpu::Backend,
        texture_layout: wgpu::BindGroupLayout,
        shell: Shell,
        belt: wgpu::util::StagingBelt,
        jobs: mpsc::Receiver<Job>,
        output: mpsc::SyncSender<Work>,
        quit: mpsc::Receiver<()>,
    }

    #[derive(Debug)]
    enum Job {
        Load {
            handle: image::Handle,
            cancelled: Arc<AtomicBool>,
        },
        Upload {
            handle: image::Handle,
            rgba: Bytes,
            width: u32,
            height: u32,
            cancelled: Arc<AtomicBool>,
        },
        Drop(Arc<wgpu::BindGroup>),
        Quit,
    }

    pub enum Work {
        Upload {
            handle: image::Handle,
            entry: atlas::Entry,
            bind_group: Arc<wgpu::BindGroup>,
        },
        Error {
            handle: image::Handle,
            error: image::Error,
        },
    }

    impl Instance {
        fn run(mut self) {
            loop {
                if self.quit.try_recv().is_ok() {
                    return;
                }

                let Ok(job) = self.jobs.recv() else {
                    return;
                };

                match job {
                    Job::Load { handle, cancelled } => {
                        if cancelled.load(Ordering::Acquire) {
                            continue;
                        }
                        match crate::graphics::image::load(&handle) {
                            Ok(image) => self.upload(
                                handle,
                                image.width(),
                                image.height(),
                                image.into_raw(),
                                Shell::invalidate_layout,
                                cancelled,
                            ),
                            Err(error) => {
                                if !cancelled.load(Ordering::Acquire) {
                                    let _ = self
                                        .output
                                        .send(Work::Error { handle, error });
                                }
                            }
                        }
                    }
                    Job::Upload {
                        handle,
                        rgba,
                        width,
                        height,
                        cancelled,
                    } => {
                        self.upload(
                            handle,
                            width,
                            height,
                            rgba,
                            Shell::request_redraw,
                            cancelled,
                        );
                    }
                    Job::Drop(bind_group) => {
                        drop(bind_group);
                        // Wait for any in-flight GPU work referencing the
                        // texture so wgpu releases it right away without
                        // waiting for another frame on the UI thread.
                        let _ =
                            self.device.poll(wgpu::PollType::wait_indefinitely());
                    }
                    Job::Quit => return,
                }
            }
        }

        fn upload(
            &mut self,
            handle: image::Handle,
            width: u32,
            height: u32,
            rgba: Bytes,
            callback: fn(&Shell),
            cancelled: Arc<AtomicBool>,
        ) {
            if cancelled.load(Ordering::Acquire) {
                return;
            }

            let mut encoder = self.device.create_command_encoder(
                &wgpu::CommandEncoderDescriptor {
                    label: Some("raster image upload"),
                },
            );

            let mut atlas = Atlas::with_size(
                &self.device,
                self.backend,
                self.texture_layout.clone(),
                width.max(height),
            );

            let mut one_shot = uses_one_shot_belt(width, height).then(|| {
                // Smaller chunk size keeps residual edge tiles (e.g. 2048x112
                // + 1792x112 on 4K) compact, while fragments > 2 MiB allocate
                // exact-size buffers that are freed immediately after Wait.
                wgpu::util::StagingBelt::new(
                    self.device.clone(),
                    2 * 1024 * 1024,
                )
            });

            let belt = one_shot.as_mut().unwrap_or(&mut self.belt);

            let Some(entry) = atlas.upload(
                &self.device,
                &mut encoder,
                belt,
                width,
                height,
                &rgba,
            ) else {
                return;
            };

            let output = self.output.clone();
            let shell = self.shell.clone();

            belt.finish();
            let submission = self.queue.submit([encoder.finish()]);
            if one_shot.is_none() {
                self.belt.recall();
            }

            let bind_group = atlas.bind_group().clone();
            let cancelled_cb = cancelled.clone();

            self.queue.on_submitted_work_done(move || {
                if cancelled_cb.load(Ordering::Acquire) {
                    drop(bind_group);
                    return;
                }

                let _ = output.send(Work::Upload {
                    handle,
                    entry,
                    bind_group,
                });

                callback(&shell);
            });

            let _ = self.device.poll(wgpu::PollType::Wait {
                submission_index: Some(submission),
                timeout: None,
            });

            // Drop the one-shot staging belt after Wait so wgpu destroys its
            // staging buffers immediately instead of caching them forever.
            drop(one_shot);
        }

        #[cfg(test)]
        pub(super) fn new_for_test(
            device: wgpu::Device,
            queue: wgpu::Queue,
            backend: wgpu::Backend,
            texture_layout: wgpu::BindGroupLayout,
        ) -> (Self, mpsc::Receiver<Work>) {
            let (_jobs_tx, jobs_rx) = mpsc::sync_channel(1);
            let (out_tx, out_rx) = mpsc::sync_channel(8);
            let (_quit_tx, quit_rx) = mpsc::sync_channel(1);

            let instance = Self {
                belt: wgpu::util::StagingBelt::new(
                    device.clone(),
                    BELT_CHUNK_SIZE,
                ),
                device,
                queue,
                backend,
                texture_layout,
                shell: Shell::headless(),
                jobs: jobs_rx,
                output: out_tx,
                quit: quit_rx,
            };
            (instance, out_rx)
        }

        #[cfg(test)]
        pub(super) fn upload_for_test(
            &mut self,
            handle: image::Handle,
            width: u32,
            height: u32,
            rgba: Bytes,
        ) {
            self.upload(
                handle,
                width,
                height,
                rgba,
                Shell::request_redraw,
                Arc::new(AtomicBool::new(false)),
            );
        }

        #[cfg(test)]
        pub(super) fn recall_and_debug_belt(&mut self) -> String {
            self.belt.recall();
            format!("{:?}", self.belt)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rest_expires_nothing() {
        let start = Instant::now();
        let mut clock = Clock::new(start);
        let dock_icon = clock.stamp();

        // An hour without a frame, then the bar is drawn before the dock.
        assert!(clock.tick(start + Duration::from_secs(3600)));
        assert!(!dock_icon.is_expired(clock.stamp()));
    }

    #[test]
    fn what_is_drawn_no_more_is_let_go() {
        let start = Instant::now();
        let mut clock = Clock::new(start);
        let toast_icon = clock.stamp();

        for second in 1..=(EPOCH.as_secs() * KEEP_EPOCHS) {
            assert!(!toast_icon.is_expired(clock.stamp()));
            let _ = clock.tick(start + Duration::from_secs(second));
        }

        assert!(toast_icon.is_expired(clock.stamp()));
    }

    #[test]
    fn a_growing_picture_is_made_once_it_settles() {
        let mut sizes = Sizes::default();

        // Nothing to stand in for the first one.
        assert_eq!(sizes.stand_in(1, (38, 38), 0), None);
        sizes.add(1, (38, 38));

        for (frame, size) in (1..).zip([41, 44, 46, 47]) {
            assert_eq!(sizes.stand_in(1, (size, size), frame), Some((38, 38)));
        }

        // Twice in one frame is not twice in a row.
        assert_eq!(sizes.stand_in(1, (48, 48), 5), Some((38, 38)));
        assert_eq!(sizes.stand_in(1, (48, 48), 5), Some((38, 38)));
        assert_eq!(sizes.stand_in(1, (48, 48), 6), None);
        sizes.add(1, (48, 48));

        // The nearest one, and none that is too far off.
        assert_eq!(sizes.stand_in(1, (45, 45), 7), Some((48, 48)));
        assert_eq!(sizes.stand_in(1, (200, 200), 7), None);
        assert_eq!(sizes.stand_in(2, (48, 48), 7), None);
    }

    #[test]
    fn one_size_does_for_all_of_the_way() {
        let mut sizes = Sizes::default();
        sizes.add(1, (48, 48));

        // A hover's little growth is drawn from the size at rest.
        for side in 44..=54 {
            assert_eq!(sizes.on_the_way(1, (side, side)), Ok((48, 48)));
        }

        // Magnified, one larger is made, once for the way up and back.
        let Err(made) = sizes.on_the_way(1, (55, 55)) else {
            panic!("a size this small would show")
        };
        sizes.add(1, made);

        for side in (55..=88).chain((44..88).rev()) {
            assert!(sizes.on_the_way(1, (side, side)).is_ok(), "{side}");
        }

        // Its shape is kept, and none is made of nothing.
        let Err((width, height)) = sizes.on_the_way(2, (100, 50)) else {
            panic!("nothing is held")
        };
        assert!(width.abs_diff(height * 2) <= 1 && width >= 100);
        assert!(matches!(sizes.on_the_way(2, (1, 1)), Err((w, _)) if w > 0));
    }

    #[test]
    fn two_new_sizes_at_once_both_settle() {
        let mut sizes = Sizes::default();
        sizes.add(1, (20, 20));

        assert!(sizes.stand_in(1, (18, 18), 0).is_some());
        assert!(sizes.stand_in(1, (24, 24), 0).is_some());
        assert_eq!(sizes.stand_in(1, (18, 18), 1), None);
        assert_eq!(sizes.stand_in(1, (24, 24), 1), None);
    }

    #[test]
    fn a_size_let_go_stands_in_no_more() {
        let mut sizes = Sizes::default();
        sizes.add(1, (20, 20));
        sizes.remove(1, (20, 20));
        assert_eq!(sizes.stand_in(1, (22, 22), 0), None);
    }

    #[cfg(all(feature = "image", not(target_arch = "wasm32")))]
    fn headless_test_device()
    -> Option<(wgpu::Device, wgpu::Queue, wgpu::Backend, wgpu::BindGroupLayout)>
    {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN | wgpu::Backends::GL,
            flags: wgpu::InstanceFlags::empty(),
            ..Default::default()
        });
        let adapter = futures::executor::block_on(instance.request_adapter(
            &wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                force_fallback_adapter: false,
                compatible_surface: None,
            },
        ))
        .ok()
        .or_else(|| {
            futures::executor::block_on(instance.request_adapter(
                &wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::LowPower,
                    force_fallback_adapter: true,
                    compatible_surface: None,
                },
            ))
            .ok()
        })?;
        let backend = adapter.get_info().backend;
        let (device, queue) = futures::executor::block_on(
            adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("cache_test"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits {
                    max_bind_groups: 2,
                    ..wgpu::Limits::default()
                },
                memory_hints: crate::device_memory_hints(),
                trace: wgpu::Trace::Off,
                experimental_features: wgpu::ExperimentalFeatures::disabled(),
            }),
        )
        .ok()?;
        let layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("cache_test_layout"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float {
                            filterable: true,
                        },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                }],
            });
        Some((device, queue, backend, layout))
    }

    #[cfg(all(feature = "image", not(target_arch = "wasm32")))]
    fn headless_test_cache() -> Option<(wgpu::Device, wgpu::Queue, Cache)> {
        let (device, queue, backend, layout) = headless_test_device()?;
        let cache =
            Cache::new(&device, &queue, backend, layout, &Shell::headless());
        Some((device, queue, cache))
    }

    #[cfg(all(feature = "image", not(target_arch = "wasm32")))]
    #[test]
    fn evict_releases_worker_texture_without_waiting_six_epochs() {
        let Some((device, _queue, mut cache)) = headless_test_cache() else {
            return;
        };
        let mut belt = wgpu::util::StagingBelt::new(device.clone(), 512 * 1024);
        let handle = core::image::Handle::from_rgba(
            1280,
            800,
            vec![0x7fu8; 1280 * 800 * 4],
        );

        let mut enc = device.create_command_encoder(&Default::default());
        assert!(
            cache
                .upload_raster(
                    &device,
                    &mut enc,
                    &mut belt,
                    &handle,
                    Size::new(1280.0, 800.0),
                    true,
                )
                .is_none()
        );

        let start = Instant::now();
        let mut weak = None;
        while weak.is_none() && start.elapsed() < Duration::from_secs(10) {
            let mut enc = device.create_command_encoder(&Default::default());
            if let Some((_, bg)) = cache.upload_raster(
                &device,
                &mut enc,
                &mut belt,
                &handle,
                Size::new(1280.0, 800.0),
                true,
            ) {
                weak = Some(Arc::downgrade(bg));
            } else {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let weak = weak.expect("worker upload should complete");
        assert_eq!(weak.strong_count(), 1);

        // Evict immediately (same epoch) and confirm the bind_group drops.
        cache.evict(&[handle.id()]);
        assert!(!cache.raster.cache.contains(&handle));

        let drop_start = Instant::now();
        while weak.strong_count() > 0
            && drop_start.elapsed() < Duration::from_secs(5)
        {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            weak.strong_count(),
            0,
            "evicted worker bind_group should be dropped immediately"
        );
    }

    #[cfg(all(feature = "image", not(target_arch = "wasm32")))]
    #[test]
    fn evict_while_in_flight_prevents_receive_from_caching_late_upload() {
        let Some((device, _queue, mut cache)) = headless_test_cache() else {
            return;
        };
        let mut belt = wgpu::util::StagingBelt::new(device.clone(), 512 * 1024);
        let handle = core::image::Handle::from_rgba(
            1280,
            800,
            vec![0x55u8; 1280 * 800 * 4],
        );

        let mut enc = device.create_command_encoder(&Default::default());
        assert!(
            cache
                .upload_raster(
                    &device,
                    &mut enc,
                    &mut belt,
                    &handle,
                    Size::new(1280.0, 800.0),
                    true,
                )
                .is_none()
        );
        assert!(cache.raster.pending.contains_key(&handle.id()));

        // Cancel/evict before the worker upload lands.
        cache.evict(&[handle.id()]);
        assert!(!cache.raster.pending.contains_key(&handle.id()));
        assert!(!cache.raster.cache.contains(&handle));

        // Give the worker time to finish any in-flight work, then receive.
        std::thread::sleep(Duration::from_millis(250));
        let now = cache.now();
        cache.receive(now);

        assert!(
            !cache.raster.cache.contains(&handle),
            "late worker upload must not re-enter cache after evict"
        );
        assert!(cache.raster.pending.is_empty());

        // Also test the late-arrival branch directly when a Work::Upload
        // already landed in the channel before evict ran: receive must drop it.
        let late_handle = core::image::Handle::from_rgba(
            1280,
            800,
            vec![0x33u8; 1280 * 800 * 4],
        );
        let mut enc = device.create_command_encoder(&Default::default());
        assert!(
            cache
                .upload_raster(
                    &device,
                    &mut enc,
                    &mut belt,
                    &late_handle,
                    Size::new(1280.0, 800.0),
                    true,
                )
                .is_none()
        );
        // Wait for worker to finish pushing Work::Upload, WITHOUT calling receive().
        std::thread::sleep(Duration::from_millis(300));
        // Simulate evict removing pending before receive drains the channel:
        let _ = cache.raster.pending.remove(&late_handle.id());
        let _ = cache.raster.cache.evict(
            late_handle.id(),
            &mut cache.atlas,
            &mut cache.thumbs,
        );
        let now = cache.now();
        cache.receive(now);
        assert!(
            !cache.raster.cache.contains(&late_handle),
            "receive must discard Work::Upload whose id is no longer pending"
        );
    }

    #[cfg(all(feature = "image", not(target_arch = "wasm32")))]
    #[test]
    fn evict_removes_resampled_copies_and_sizes() {
        let Some((device, _queue, mut cache)) = headless_test_cache() else {
            return;
        };
        let mut belt = wgpu::util::StagingBelt::new(device.clone(), 512 * 1024);
        let handle = core::image::Handle::from_rgba(
            128,
            128,
            vec![0xffu8; 128 * 128 * 4],
        );
        let mut enc = device.create_command_encoder(&Default::default());
        assert!(
            cache
                .upload_raster(
                    &device,
                    &mut enc,
                    &mut belt,
                    &handle,
                    Size::new(32.0, 32.0),
                    true,
                )
                .is_some()
        );
        assert!(!cache.raster.resampled.is_empty());
        assert!(cache.raster.sizes.stand_in(handle.id(), (34, 34), 1).is_some());

        cache.evict(&[handle.id()]);
        assert!(!cache.raster.cache.contains(&handle));
        assert!(cache.raster.resampled.is_empty());
        assert_eq!(cache.raster.sizes.stand_in(handle.id(), (34, 34), 2), None);
    }

    #[cfg(all(feature = "image", not(target_arch = "wasm32")))]
    #[test]
    fn large_worker_upload_uses_one_shot_staging_belt() {
        assert!(worker::uses_one_shot_belt(3840, 2160));
        assert!(worker::uses_one_shot_belt(1920, 1200));
        assert!(worker::uses_one_shot_belt(1280, 800));
        assert!(!worker::uses_one_shot_belt(800, 600));

        let Some((device, queue, backend, layout)) = headless_test_device()
        else {
            return;
        };

        let (mut instance, rx) =
            worker::Instance::new_for_test(device.clone(), queue, backend, layout);

        let handle = core::image::Handle::from_rgba(
            3840,
            2160,
            vec![0x42u8; 3840 * 2160 * 4],
        );
        let rgba = match &handle {
            core::image::Handle::Rgba { pixels, .. } => pixels.clone(),
            _ => unreachable!(),
        };
        instance.upload_for_test(handle, 3840, 2160, rgba);
        assert!(rx.try_recv().is_ok(), "upload should produce Work::Upload");

        let debug = instance.recall_and_debug_belt();
        assert!(
            debug.contains("active_chunks: 0")
                && debug.contains("closed_chunks: 0")
                && debug.contains("free_chunks: 0"),
            "large (> 4 MiB) upload must not retain chunks in worker's persistent StagingBelt: {debug}"
        );

        // Smaller upload (<= 4 MiB) still reuses the persistent belt.
        let small = core::image::Handle::from_rgba(
            800,
            600,
            vec![0x11u8; 800 * 600 * 4],
        );
        let small_rgba = match &small {
            core::image::Handle::Rgba { pixels, .. } => pixels.clone(),
            _ => unreachable!(),
        };
        instance.upload_for_test(small, 800, 600, small_rgba);
        assert!(rx.try_recv().is_ok());
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let small_debug = instance.recall_and_debug_belt();
        assert!(
            small_debug.contains("free_chunks: 1"),
            "small upload should reuse worker's persistent belt: {small_debug}"
        );
    }

    #[cfg(all(feature = "image", not(target_arch = "wasm32")))]
    #[test]
    fn thumbnails_use_dedicated_atlas_and_release_storage_while_icons_stay() {
        let Some((device, _queue, mut cache)) = headless_test_cache() else {
            return;
        };
        let mut belt =
            wgpu::util::StagingBelt::new(device.clone(), 2 * 1024 * 1024);
        let min_layers = cache.atlas.min_layers();

        // Keep one bar icon permanently alive in the main icon atlas.
        let icon = core::image::Handle::from_rgba(
            48,
            48,
            vec![0xaau8; 48 * 48 * 4],
        );
        {
            let mut enc = device.create_command_encoder(&Default::default());
            assert!(
                cache
                    .upload_raster(
                        &device,
                        &mut enc,
                        &mut belt,
                        &icon,
                        Size::new(48.0, 48.0),
                        true,
                    )
                    .is_some()
            );
        }
        assert!(cache.atlas.has_storage());
        assert!(!cache.thumbs.has_storage());

        // Upload 10 window thumbnails (512x300, matching Overview/Alt+Tab cap).
        let thumbs: Vec<core::image::Handle> = (0..10)
            .map(|i| {
                core::image::Handle::from_rgba(
                    512,
                    300,
                    vec![i as u8; 512 * 300 * 4],
                )
            })
            .collect();
        for handle in &thumbs {
            let mut enc = device.create_command_encoder(&Default::default());
            assert!(
                cache
                    .upload_raster(
                        &device,
                        &mut enc,
                        &mut belt,
                        handle,
                        Size::new(512.0, 300.0),
                        true,
                    )
                    .is_some()
            );
        }

        // Main icon atlas never grew; thumbnail atlas absorbed all 10 captures.
        assert_eq!(
            cache.atlas.layer_count(),
            min_layers,
            "bar icon atlas must not grow when thumbnails are uploaded"
        );
        assert!(cache.thumbs.has_storage());
        assert!(
            cache.thumbs.layer_count() > min_layers,
            "10 thumbnails of 512x300 should span multiple layers in thumbs atlas"
        );

        // Evict all thumbnails while keeping the bar icon alive.
        let ids: Vec<_> = thumbs.iter().map(core::image::Handle::id).collect();
        cache.evict(&ids);

        assert!(cache.raster.cache.contains(&icon));
        assert!(cache.atlas.has_storage());
        assert_eq!(cache.thumbs.layer_count(), min_layers);
        assert!(
            !cache.thumbs.has_storage(),
            "thumbnail atlas must drop GPU storage once empty even while bar icons stay live"
        );
    }

    #[cfg(feature = "image")]
    #[test]
    fn large_downsampled_host_original_survives_20_resizes_then_releases_in_trim()
    {
        let Some((device, _queue, mut cache)) = headless_test_cache() else {
            return;
        };
        let mut belt = wgpu::util::StagingBelt::new(device.clone(), 1024 * 1024);

        // Write a real 1600x1000 PPM (6.4 MiB RGBA > 4 MiB) so Handle::from_path
        // actually decodes from disk. Deleting it after frame 0 proves that none
        // of the next 20 animated target sizes ever calls load(handle) again.
        let path = std::env::temp_dir().join(format!(
            "iced_wgpu_host_release_{}.ppm",
            std::process::id()
        ));
        let mut ppm = Vec::with_capacity(32 + 1600 * 1000 * 3);
        ppm.extend_from_slice(b"P6\n1600 1000\n255\n");
        ppm.resize(ppm.len() + 1600 * 1000 * 3, 0x55);
        std::fs::write(&path, &ppm).expect("write test ppm");
        let large = core::image::Handle::from_path(path.clone());

        // Frame 0: initial decode from disk + first downsampled upload.
        {
            let mut enc = device.create_command_encoder(&Default::default());
            assert!(
                cache
                    .upload_raster(
                        &device,
                        &mut enc,
                        &mut belt,
                        &large,
                        Size::new(100.0, 62.5),
                        false,
                    )
                    .is_some()
            );
        }
        // Delete source file immediately: any subsequent re-decode would fail.
        let _ = std::fs::remove_file(&path);

        // 20 different downsampled targets (all <= 262,144 px Lanczos limit)
        // across 20 consecutive frames must decode only once.
        let mut last_size = Size::new(100.0, 62.5);
        for step in 1..=20 {
            cache.trim();
            let w = 100.0 + (step as f32) * 24.0;
            let h = w * 0.625;
            last_size = Size::new(w, h);
            let mut enc = device.create_command_encoder(&Default::default());
            assert!(
                cache
                    .upload_raster(
                        &device,
                        &mut enc,
                        &mut belt,
                        &large,
                        last_size,
                        false,
                    )
                    .is_some(),
                "frame {step} ({w}x{h}) must resample from cached Memory::Host without re-decoding"
            );
        }

        let now = cache.now();
        assert!(
            cache.raster.resampled.len() >= 5,
            "animated resize across 20 targets should have produced multiple resampled sizes"
        );
        assert!(
            matches!(
                cache.raster.cache.get_mut(&large, now),
                Some(crate::image::raster::Memory::Host(_))
            ),
            "Memory::Host must stay alive while targets keep changing"
        );

        // Once resizing stops, HOST_RELEASE_FRAMES trims release the > 4 MiB original.
        for _ in 0..HOST_RELEASE_FRAMES {
            cache.trim();
        }
        let now = cache.now();
        let large_mem = cache
            .raster
            .cache
            .get_mut(&large, now)
            .expect("large image entry should remain with dimensions");
        assert!(
            matches!(
                large_mem,
                crate::image::raster::Memory::Released {
                    size: Size {
                        width: 1600,
                        height: 1000
                    }
                }
            ),
            "decoded host buffer > 4 MiB must release in trim once settled, got {large_mem:?}"
        );
        assert!(cache.raster.large_hosts.is_empty());

        // Settled target still renders from resampled even with file gone and host released.
        {
            let mut enc = device.create_command_encoder(&Default::default());
            assert!(
                cache
                    .upload_raster(
                        &device,
                        &mut enc,
                        &mut belt,
                        &large,
                        last_size,
                        false,
                    )
                    .is_some()
            );
        }

        // Small image (256x256 = 256 KiB <= 4 MiB) stays Memory::Host even after trim.
        let small = core::image::Handle::from_rgba(
            256,
            256,
            vec![0x33u8; 256 * 256 * 4],
        );
        {
            let mut enc = device.create_command_encoder(&Default::default());
            assert!(
                cache
                    .upload_raster(
                        &device,
                        &mut enc,
                        &mut belt,
                        &small,
                        Size::new(48.0, 48.0),
                        true,
                    )
                    .is_some()
            );
        }
        for _ in 0..(HOST_RELEASE_FRAMES + 4) {
            cache.trim();
        }
        let now = cache.now();
        let small_mem = cache
            .raster
            .cache
            .get_mut(&small, now)
            .expect("small image entry should stay cached");
        assert!(
            matches!(small_mem, crate::image::raster::Memory::Host(_)),
            "decoded host buffer <= 4 MiB must remain cached for icon resizing, got {small_mem:?}"
        );
    }
}
