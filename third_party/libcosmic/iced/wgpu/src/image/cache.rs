use crate::core::{self, Size};
use crate::graphics::Shell;
use crate::image::atlas::{self, Atlas};

#[cfg(all(feature = "image", not(target_arch = "wasm32")))]
use worker::Worker;

#[cfg(feature = "image")]
use rustc_hash::FxHashMap;
#[cfg(feature = "image")]
use std::collections::HashMap;

use std::sync::Arc;

#[cfg(not(target_arch = "wasm32"))]
const EVICT_AFTER: std::time::Duration = std::time::Duration::from_secs(10);
#[cfg(not(target_arch = "wasm32"))]
const MIN_SWEEP_INTERVAL: std::time::Duration =
    std::time::Duration::from_secs(2);

#[cfg(target_arch = "wasm32")]
const EVICT_AFTER_TRIMS: u64 = 60;
#[cfg(target_arch = "wasm32")]
const MIN_SWEEP_TRIMS: u64 = 10;

/// Monotonic timestamp (or trim-epoch tick on Wasm) used to age out unused
/// entries from the shared `image::Cache` without cross-window thrashing.
#[derive(Debug, Clone, Copy)]
pub(super) struct Stamp {
    #[cfg(not(target_arch = "wasm32"))]
    at: std::time::Instant,
    #[cfg(target_arch = "wasm32")]
    tick: u64,
}

impl Stamp {
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn now() -> Self {
        Self {
            at: std::time::Instant::now(),
        }
    }

    #[cfg(target_arch = "wasm32")]
    pub(super) fn from_tick(tick: u64) -> Self {
        Self { tick }
    }

    pub(super) fn is_expired(self, now: Stamp) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            now.at.saturating_duration_since(self.at) >= EVICT_AFTER
        }
        #[cfg(target_arch = "wasm32")]
        {
            now.tick.saturating_sub(self.tick) >= EVICT_AFTER_TRIMS
        }
    }

    fn sweep_interval_elapsed(self, now: Stamp) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            now.at.saturating_duration_since(self.at) >= MIN_SWEEP_INTERVAL
        }
        #[cfg(target_arch = "wasm32")]
        {
            now.tick.saturating_sub(self.tick) >= MIN_SWEEP_TRIMS
        }
    }
}

/// Throttles cache sweeps and keeps sweeping after insertions until the grace
/// window has elapsed, so transient entries are reclaimed while concurrent
/// windows/surfaces never evict each other's active icons.
#[derive(Debug, Default)]
pub(super) struct TrimGate {
    last_insert: Option<Stamp>,
    last_sweep: Option<Stamp>,
}

impl TrimGate {
    pub(super) fn mark_inserted(&mut self, now: Stamp) {
        self.last_insert = Some(now);
    }

    pub(super) fn should_sweep(&mut self, now: Stamp) -> bool {
        let Some(last_insert) = self.last_insert else {
            return false;
        };

        if let Some(last_sweep) = self.last_sweep
            && !last_sweep.sweep_interval_elapsed(now)
        {
            return false;
        }

        self.last_sweep = Some(now);

        if last_insert.is_expired(now) {
            self.last_insert = None;
        }

        true
    }
}

pub struct Cache {
    atlas: Atlas,
    #[cfg(feature = "image")]
    raster: Raster,
    #[cfg(feature = "svg")]
    vector: crate::image::vector::Cache,
    #[cfg(all(feature = "image", not(target_arch = "wasm32")))]
    worker: Worker,
    #[cfg(target_arch = "wasm32")]
    trim_tick: u64,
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

        Self {
            atlas: Atlas::new(device, backend, layout),
            #[cfg(feature = "image")]
            raster: Raster {
                cache: crate::image::raster::Cache::default(),
                pending: HashMap::new(),
                resampled: FxHashMap::default(),
                resampled_trim: TrimGate::default(),
                belt: wgpu::util::StagingBelt::new(
                    device.clone(),
                    2 * 1024 * 1024,
                ),
            },
            #[cfg(feature = "svg")]
            vector: crate::image::vector::Cache::default(),
            #[cfg(all(feature = "image", not(target_arch = "wasm32")))]
            worker,
            #[cfg(target_arch = "wasm32")]
            trim_tick: 0,
        }
    }

    fn now(&self) -> Stamp {
        #[cfg(not(target_arch = "wasm32"))]
        {
            Stamp::now()
        }
        #[cfg(target_arch = "wasm32")]
        {
            Stamp::from_tick(self.trim_tick)
        }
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

        if let Some(callbacks) = self.raster.pending.get_mut(&handle.id()) {
            callbacks.push(callback);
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

        let _ = self.raster.pending.insert(handle.id(), vec![callback]);

        #[cfg(not(target_arch = "wasm32"))]
        self.worker.load(handle);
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

        if !self.raster.cache.contains(handle) {
            self.raster.cache.insert(handle, Memory::load(handle), now);
        }

        match self.raster.cache.get_mut(handle, now).unwrap() {
            Memory::Host(image) => {
                let mut encoder = device.create_command_encoder(
                    &wgpu::CommandEncoderDescriptor {
                        label: Some("raster image upload"),
                    },
                );

                let entry = self.atlas.upload(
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
                        bind_group: None,
                        allocation: Some(allocation.downgrade()),
                    },
                    now,
                );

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

        if let Some(target) = downsample_target(memory.dimensions(), bounds) {
            let key = (handle.id(), target.width, target.height);

            if !self.raster.resampled.contains_key(&key) {
                let image = memory.host().or_else(|| load(handle).ok())?;
                let image = downsample(&image, target);

                let entry = self.atlas.upload(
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
                        last_used: now,
                    },
                );
                self.raster.resampled_trim.mark_inserted(now);
            } else if let Some(resampled) = self.raster.resampled.get_mut(&key) {
                resampled.last_used = now;
            }

            return Some((
                &self.raster.resampled.get(&key)?.entry,
                self.atlas.bind_group(),
            ));
        }

        if let Memory::Device {
            entry, bind_group, ..
        } = memory
        {
            return Some((
                entry,
                bind_group
                    .as_ref()
                    .unwrap_or_else(|| self.atlas.bind_group()),
            ));
        }

        let image = memory.host()?;

        const MAX_SYNC_SIZE: usize = 2 * 1024 * 1024;

        // TODO: Concurrent Wasm support
        if image.len() < MAX_SYNC_SIZE || cfg!(target_arch = "wasm32") {
            let entry = self.atlas.upload(
                device,
                encoder,
                belt,
                image.width(),
                image.height(),
                &image,
            )?;

            *memory = Memory::Device {
                entry,
                bind_group: None,
                allocation: None,
            };

            if let Memory::Device { entry, .. } = memory {
                return Some((entry, self.atlas.bind_group()));
            }
        }

        if !self.raster.pending.contains_key(&handle.id()) {
            let _ = self.raster.pending.insert(handle.id(), Vec::new());

            #[cfg(not(target_arch = "wasm32"))]
            self.worker.upload(handle, image);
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
    ) -> Option<(&atlas::Entry, &Arc<wgpu::BindGroup>)> {
        // TODO: Concurrency
        let now = self.now();
        self.vector
            .upload(
                device,
                encoder,
                belt,
                handle,
                color,
                size,
                scale,
                &mut self.atlas,
                now,
            )
            .map(|entry| (entry, self.atlas.bind_group()))
    }

    pub fn trim(&mut self) {
        #[cfg(target_arch = "wasm32")]
        {
            self.trim_tick = self.trim_tick.wrapping_add(1);
        }

        let now = self.now();

        #[cfg(feature = "image")]
        {
            self.receive(now);
            self.raster.cache.trim(&mut self.atlas, now, |_bind_group| {
                #[cfg(not(target_arch = "wasm32"))]
                self.worker.drop(_bind_group);
            });

            if self.raster.resampled_trim.should_sweep(now) {
                let atlas = &mut self.atlas;

                self.raster.resampled.retain(|_, resampled| {
                    let retain = !resampled.last_used.is_expired(now);

                    if !retain {
                        atlas.remove(&resampled.entry);
                    }

                    retain
                });
            }
        }

        #[cfg(feature = "svg")]
        self.vector.trim(&mut self.atlas, now); // TODO: Concurrency

        self.atlas.shrink_if_empty();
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
                    let callbacks = self.raster.pending.remove(&handle.id());

                    let allocation = if let Some(callbacks) = callbacks {
                        #[allow(unsafe_code)]
                        let allocation = unsafe {
                            core::image::allocate(&handle, entry.size())
                        };

                        let reference = allocation.downgrade();

                        for callback in callbacks {
                            callback(Ok(allocation.clone()));
                        }

                        Some(reference)
                    } else {
                        None
                    };

                    self.raster.cache.insert(
                        &handle,
                        Memory::Device {
                            entry,
                            bind_group: Some(bind_group),
                            allocation,
                        },
                        now,
                    );
                }
                worker::Work::Error { handle, error } => {
                    let callbacks = self.raster.pending.remove(&handle.id());

                    if let Some(callbacks) = callbacks {
                        for callback in callbacks {
                            callback(Err(error.clone()));
                        }
                    }

                    self.raster.cache.insert(&handle, Memory::Error(error), now);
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
    last_used: Stamp,
}

#[cfg(feature = "image")]
struct Raster {
    cache: crate::image::raster::Cache,
    pending: HashMap<core::image::Id, Vec<Callback>>,
    resampled: FxHashMap<(core::image::Id, u32, u32), ResampledEntry>,
    resampled_trim: TrimGate,
    belt: wgpu::util::StagingBelt,
}

#[cfg(feature = "image")]
type Callback =
    Box<dyn FnOnce(Result<core::image::Allocation, core::image::Error>) + Send>;

#[cfg(feature = "image")]
fn load_image<'a>(
    cache: &'a mut crate::image::raster::Cache,
    pending: &mut HashMap<core::image::Id, Vec<Callback>>,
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
                let _ = pending.insert(handle.id(), Vec::from_iter(callback));

                #[cfg(not(target_arch = "wasm32"))]
                worker.load(handle);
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
    use std::sync::mpsc;
    use std::thread;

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
                        4 * 1024 * 1024,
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

        pub fn load(&mut self, handle: &image::Handle) {
            let _ = self.ensure_running().jobs.send(Job::Load(handle.clone()));
        }

        pub fn upload(&mut self, handle: &image::Handle, image: raster::Image) {
            let _ = self.ensure_running().jobs.send(Job::Upload {
                handle: handle.clone(),
                width: image.width(),
                height: image.height(),
                rgba: image.into_raw(),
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
        Load(image::Handle),
        Upload {
            handle: image::Handle,
            rgba: Bytes,
            width: u32,
            height: u32,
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
                    Job::Load(handle) => {
                        match crate::graphics::image::load(&handle) {
                            Ok(image) => self.upload(
                                handle,
                                image.width(),
                                image.height(),
                                image.into_raw(),
                                Shell::invalidate_layout,
                            ),
                            Err(error) => {
                                let _ = self
                                    .output
                                    .send(Work::Error { handle, error });
                            }
                        }
                    }
                    Job::Upload {
                        handle,
                        rgba,
                        width,
                        height,
                    } => {
                        self.upload(
                            handle,
                            width,
                            height,
                            rgba,
                            Shell::request_redraw,
                        );
                    }
                    Job::Drop(bind_group) => {
                        drop(bind_group);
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
        ) {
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

            let Some(entry) = atlas.upload(
                &self.device,
                &mut encoder,
                &mut self.belt,
                width,
                height,
                &rgba,
            ) else {
                return;
            };

            let output = self.output.clone();
            let shell = self.shell.clone();

            self.belt.finish();
            let submission = self.queue.submit([encoder.finish()]);
            self.belt.recall();

            let bind_group = atlas.bind_group().clone();

            self.queue.on_submitted_work_done(move || {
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
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn trim_gate_prevents_cross_window_thrashing_and_reclaims_after_grace() {
        let t0 = Instant::now();
        let stamp = |secs: u64| Stamp {
            at: t0 + Duration::from_secs(secs),
        };

        let mut gate = TrimGate::default();
        assert!(!gate.should_sweep(stamp(0)));

        // Window A inserts icon A at t=0, Window B inserts icon B at t=1.
        let icon_a = stamp(0);
        gate.mark_inserted(icon_a);
        // First sweep at t=0 runs, but icon A is not expired.
        assert!(gate.should_sweep(stamp(0)));
        assert!(!icon_a.is_expired(stamp(0)));

        // Window B inserts at t=1: throttled (< MIN_SWEEP_INTERVAL) and icon A is still fresh.
        let icon_b = stamp(1);
        gate.mark_inserted(icon_b);
        assert!(!gate.should_sweep(stamp(1)));
        assert!(!icon_a.is_expired(stamp(1)));

        // At t=3: sweep runs again, neither icon is expired yet.
        assert!(gate.should_sweep(stamp(3)));
        assert!(!icon_a.is_expired(stamp(3)));
        assert!(!icon_b.is_expired(stamp(3)));

        // At t=10: icon A (unused since t=0) is expired; icon B (t=1) is not yet.
        assert!(gate.should_sweep(stamp(10)));
        assert!(icon_a.is_expired(stamp(10)));
        assert!(!icon_b.is_expired(stamp(10)));

        // At t=12: both expired; since last_insert (t=1) is now >= EVICT_AFTER old,
        // gate clears back to idle.
        assert!(gate.should_sweep(stamp(12)));
        assert!(icon_b.is_expired(stamp(12)));

        // Steady state: no further sweeps until a new insert arrives.
        assert!(!gate.should_sweep(stamp(20)));
    }
}
