use atomic_float::AtomicF32;
use num_enum::{IntoPrimitive, TryFromPrimitive};
use std::sync::Arc;
use std::sync::atomic::{self, AtomicU8, AtomicU16, AtomicU64};
use tokio::sync::Notify;

#[derive(Clone, Copy, Debug, PartialEq, Eq, IntoPrimitive, TryFromPrimitive)]
#[repr(u16)]
pub enum ControllerState {
    Cancelled,
    Failed,
    Paused,
    Running,
    Finishing,
}

/// Execution phase of a file operation, used by UIs to choose honest status
/// text ("Finishing…") and an appropriate stall ceiling (longer during disk
/// flush/sync, rollback, and post-commit cleanup than during active streaming).
#[derive(Clone, Copy, Debug, PartialEq, Eq, IntoPrimitive, TryFromPrimitive)]
#[repr(u8)]
pub enum ControllerPhase {
    Transfer = 0,
    Syncing = 1,
    RollingBack = 2,
    Finishing = 3,
}

#[derive(Debug)]
struct ControllerInner {
    state: AtomicU16,
    phase: AtomicU8,
    progress: AtomicF32,
    activity: AtomicU64,
    notify: Notify,
}

#[derive(Debug)]
pub struct Controller {
    primary: bool,
    inner: Arc<ControllerInner>,
}

impl Default for Controller {
    fn default() -> Self {
        Self {
            primary: true,
            inner: Arc::new(ControllerInner {
                state: AtomicU16::new(ControllerState::Running.into()),
                phase: AtomicU8::new(ControllerPhase::Transfer.into()),
                progress: AtomicF32::new(0.0),
                activity: AtomicU64::new(0),
                notify: Notify::new(),
            }),
        }
    }
}

impl Controller {
    pub async fn check(&self) -> Result<(), ControllerState> {
        loop {
            match self.state() {
                ControllerState::Cancelled => return Err(ControllerState::Cancelled),
                ControllerState::Failed => return Err(ControllerState::Failed),
                ControllerState::Paused => (),
                ControllerState::Running | ControllerState::Finishing => return Ok(()),
            }

            self.inner.notify.notified().await;
        }
    }

    pub fn progress(&self) -> f32 {
        self.inner.progress.load(atomic::Ordering::Relaxed)
    }

    pub fn set_progress(&self, progress: f32) {
        self.inner
            .progress
            .swap(progress, atomic::Ordering::Relaxed);
    }

    pub fn state(&self) -> ControllerState {
        ControllerState::try_from(self.inner.state.load(atomic::Ordering::Relaxed))
            .unwrap_or(ControllerState::Failed)
    }

    pub fn set_state(&self, state: ControllerState) {
        self.inner
            .state
            .store(state.into(), atomic::Ordering::Relaxed);
        self.inner.notify.notify_waiters();
    }

    pub fn activity(&self) -> u64 {
        self.inner.activity.load(atomic::Ordering::Relaxed)
    }

    /// Records forward work that may not move the coarse progress bar (e.g. a
    /// file synced to disk, a rollback step, or an entry removed).
    pub fn bump_activity(&self) {
        self.inner.activity.fetch_add(1, atomic::Ordering::Relaxed);
    }

    pub fn phase(&self) -> ControllerPhase {
        ControllerPhase::try_from(self.inner.phase.load(atomic::Ordering::Relaxed))
            .unwrap_or(ControllerPhase::Transfer)
    }

    pub fn set_phase(&self, phase: ControllerPhase) {
        self.inner.phase.store(phase.into(), atomic::Ordering::Relaxed);
        self.bump_activity();
    }

    /// Returns `true` during `Syncing`, `RollingBack`, or `Finishing` phases
    /// where individual filesystem calls can legitimately take many seconds on
    /// slow removable media (e.g. `fsync` of a large file on a 10 MB/s USB stick).
    pub fn is_slow_phase(&self) -> bool {
        matches!(
            self.phase(),
            ControllerPhase::Syncing | ControllerPhase::RollingBack | ControllerPhase::Finishing
        )
    }

    pub fn is_finishing(&self) -> bool {
        matches!(self.state(), ControllerState::Finishing)
    }

    /// Enters the non-cancellable finishing phase (e.g. post-commit source
    /// cleanup after destination files are safely synced). Subsequent cancel
    /// and pause requests become no-ops.
    pub fn set_finishing(&self) {
        self.set_phase(ControllerPhase::Finishing);
        self.set_state(ControllerState::Finishing);
    }

    pub fn is_cancelled(&self) -> bool {
        matches!(self.state(), ControllerState::Cancelled)
    }

    pub fn cancel(&self) {
        if !self.is_finishing() {
            self.set_state(ControllerState::Cancelled);
        }
    }

    pub fn is_failed(&self) -> bool {
        matches!(self.state(), ControllerState::Failed)
    }

    pub fn is_paused(&self) -> bool {
        matches!(self.state(), ControllerState::Paused)
    }

    pub fn pause(&self) {
        if !self.is_finishing() {
            self.set_state(ControllerState::Paused);
        }
    }

    /// Returns when the state is paused.
    ///
    /// Use this to pause futures.
    pub async fn until_paused(&self) {
        loop {
            if matches!(self.state(), ControllerState::Paused) {
                return;
            }

            self.inner.notify.notified().await;
        }
    }

    /// Returns when state is neither paused, cancelled, nor failed.
    ///
    /// Use this to resume futures.
    pub async fn until_unpaused(&self) {
        loop {
            if !matches!(
                self.state(),
                ControllerState::Paused | ControllerState::Cancelled | ControllerState::Failed
            ) {
                return;
            }

            self.inner.notify.notified().await;
        }
    }

    pub fn unpause(&self) {
        if self.is_paused() {
            self.set_state(ControllerState::Running);
        }
    }
}

impl Clone for Controller {
    fn clone(&self) -> Self {
        Self {
            primary: false,
            inner: self.inner.clone(),
        }
    }
}

impl Drop for Controller {
    fn drop(&mut self) {
        // Cancel operations if primary controller is dropped and controller is still running
        if self.primary && self.state() != ControllerState::Failed {
            self.cancel();
        }
    }
}
