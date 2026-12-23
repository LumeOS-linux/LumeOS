// SPDX-License-Identifier: GPL-3.0-only
//! File operations on COSMIC Files' `compio` backend: dedicated runtime thread,
//! progress bar footer with cancel, transient error banners (single one-shot
//! sleep, zero periodic timers), and confirmation / conflict / new-folder
//! dialogs.
//!
//! The footer comes in growing from nothing and leaves shrinking back
//! (`Reveal`); the operation that just finished stays in it, full, while
//! it leaves, so it does not vanish blank.

use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cosmic::app::Task;
use cosmic::iced::futures::{SinkExt, StreamExt, channel::mpsc as futures_mpsc};
use cosmic::iced::{Alignment, Background, Border, Color, Length};
use cosmic::widget;
use cosmic::{Element, theme};
use cosmic_files::app::{DialogPage as BackendDialogPage, Message as BackendMessage};
use cosmic_files::item::Item;
use cosmic_files::mounter::MounterAuth;
use cosmic_files::location::Location;
use cosmic_files::operation::recursive::{Context as CopyContext, Method as CopyMethod};
use cosmic_files::operation::{Controller, Operation, OperationSelection, ReplaceResult};
use cosmic_files::trash::TrashItem;
use tokio::sync::mpsc;

use crate::Message;
use crate::anim::{self, Tween};
use crate::float;

/// How long an error banner stays visible before auto-dismissing.
const ERROR_TIMEOUT: Duration = Duration::from_secs(6);
/// Interval for sampling `Controller::progress()` while an operation is actively running.
const PROGRESS_SAMPLE: Duration = Duration::from_millis(100);

type CompioJob = Pin<Box<dyn Future<Output = ()> + Send>>;

/// Directories and special locations touched by a finished operation.
#[derive(Clone, Debug, Default)]
pub struct Affected {
    pub trash: bool,
    pub recents: bool,
    pub dirs: std::collections::HashSet<PathBuf>,
}

impl Affected {
    pub fn matches(&self, location: &Location) -> bool {
        match location {
            Location::Trash => self.trash,
            Location::Recents => self.recents,
            other => other.path_opt().is_some_and(|dir| self.contains_dir(dir)),
        }
    }

    pub fn contains_dir(&self, dir: &Path) -> bool {
        self.dirs.contains(&normalize_dir(dir))
    }

    fn push_dir(&mut self, dir: PathBuf) {
        self.dirs.insert(normalize_dir(&dir));
    }

    fn push_parent(&mut self, path: &Path) {
        if let Some(parent) = path.parent() {
            self.push_dir(parent.to_path_buf());
        }
    }
}

pub fn normalize_dir(path: &Path) -> PathBuf {
    path.components().collect()
}

pub fn same_dir(a: &Path, b: &Path) -> bool {
    a.components().eq(b.components())
}

/// Prompt raised by `Operation::Copy` / `Operation::Move` on a name conflict.
#[derive(Clone, Debug)]
pub struct ReplacePrompt {
    pub from: Box<Item>,
    pub to: Box<Item>,
    pub from_modified: String,
    pub to_modified: String,
    pub multiple: bool,
    pub apply_to_all: bool,
    pub conflict_count: usize,
    pub tx: mpsc::Sender<ReplaceResult>,
}

/// Result returned by [`Ops::update`] whenever a background operation finishes
/// (successfully, cancelled, or with an error).
pub struct CompletedOp {
    pub affected: Affected,
    pub selection: OperationSelection,
    pub began: Instant,
    /// `true` when the operation failed with a real error (not user cancel).
    pub errored: bool,
}

/// Returns `true` for long-running or destructive file operations that must
/// prompt before closing the window (copy, move, compress, extract, delete,
/// trash purge, empty trash, restore).
pub fn is_close_blocking_op(op: &Operation) -> bool {
    matches!(
        op,
        Operation::Copy { .. }
            | Operation::Move { .. }
            | Operation::Compress { .. }
            | Operation::Extract { .. }
            | Operation::Delete { .. }
            | Operation::PermanentlyDelete { .. }
            | Operation::DeleteTrash { .. }
            | Operation::EmptyTrash
            | Operation::Restore { .. }
    )
}

/// Honest status line for a running operation:
/// - `"Finishing…"` ONLY once the operation has entered `ControllerState::Finishing`
///   (past the point of no return — never mid-copy during periodic `Syncing`!).
/// - `"Restoring files…"` during `ControllerPhase::RollingBack`.
/// - Normal operation text (with percentage and source/destination names) during
///   both `Transfer` and `Syncing` (while the 60 s slow-phase stall ceiling stays active).
pub fn pending_op_text(op: &Operation, progress: f32, controller: &Controller) -> String {
    op.pending_text_for(progress, controller)
}

const CANCELLING_REFUSAL_NOTICE: &str = "Window is closing — cannot start a new operation";

/// Footer status shown when a deferred close is waiting on active operations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CloseNotice {
    #[default]
    None,
    /// User chose "Close When Finished".
    WaitForFinish { stalled: bool },
    /// User chose "Cancel & Close"; waiting for rollback/cleanup to finish.
    Cancelling { stalled: bool },
}

/// Modal dialogs owned by the operations subsystem.
#[derive(Debug)]
pub enum Dialog {
    NewFolder {
        parent: PathBuf,
        name: String,
        input_id: widget::Id,
    },
    PermanentlyDelete {
        paths: Box<[PathBuf]>,
    },
    DeleteTrash {
        items: Vec<TrashItem>,
    },
    EmptyTrash,
    Replace(ReplacePrompt),
    Properties(Box<crate::properties::Properties>),
    /// Confirmation when the user tries to close the window/last tab/app while
    /// a file operation is still running.
    CloseWhileBusy,
    /// A network place asks who connects (gvfs's ask-password): the answer
    /// goes back on `tx`; dropping it unanswered cancels the connection.
    NetworkAuth {
        uri: String,
        auth: MounterAuth,
        tx: mpsc::Sender<MounterAuth>,
        input_id: widget::Id,
    },
}

/// A field of the network sign-in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthField {
    User,
    Domain,
    Password,
}

#[derive(Clone, Debug)]
pub enum Event {
    Progress(u64, f32),
    /// Non-visual forward activity (e.g. synced file, rollback step, removed entry).
    Activity(u64),
    Complete(u64, OperationSelection),
    /// `(op_id, message, persistent)` — `persistent` is set from the typed
    /// `OperationError::is_incomplete()` flag so incomplete rollback/cleanup
    /// errors stay visible regardless of message wording or translation.
    Error(u64, String, bool),
    Cancel(u64),
    DismissError(u64),
    ReplacePrompt(ReplacePrompt),
    ReplaceApplyToAll(bool),
    ReplaceAnswer(ReplaceResult),
    DialogCancel,
    DialogConfirm,
    NewFolderInput(String),
    AuthInput(AuthField, String),
    AuthRemember(bool),
    /// The sign-in's Connect Anonymously.
    AuthAnonymous,
}

struct PendingOp {
    began: Instant,
    operation: Operation,
    controller: Controller,
    progress: f32,
    /// Set when this operation was cancelled as part of `Cancel & Close`, so
    /// even a 2nd/3rd operation failing after the 1st error cleared `close_notice`
    /// keeps its error banner persistent until dismissed by the user.
    persist_error: bool,
}

pub struct Ops {
    compio_tx: mpsc::Sender<CompioJob>,
    next_op_id: u64,
    pending: BTreeMap<u64, PendingOp>,
    next_error_id: u64,
    errors: Vec<(u64, String)>,
    dialogs: VecDeque<Dialog>,
    reveal: Reveal,
    /// Dialogs taken off the front so far: the front's place in the order
    /// they were raised, to tell a new front from the same one.
    popped: u64,
    /// The front dialog's opening, and which front it belongs to.
    pop: Option<(u64, anim::Pop)>,
    /// The dialog just dismissed, drawn while it fades out.
    leaving: Option<(Dialog, anim::Pop)>,
    /// Footer status while waiting for operations to finish or unwind before exit.
    close_notice: CloseNotice,
}

/// The footer's entrance and exit: its height as a share of its own.
#[derive(Default)]
struct Reveal {
    /// Whether the footer had rows at the last change.
    shown: bool,
    tween: Option<Tween>,
    /// The last operation's line, full, while the footer leaves.
    ghost: Option<String>,
}

/// Estimated footer heights (px), only to animate towards: past the
/// animation the footer takes its own height. Rounded up, so the content
/// is never cut while it grows.
const PANEL_CHROME_H: f32 = 1.0 + 16.0;
const PROGRESS_ROW_H: f32 = 32.0;
const ERROR_ROW_H: f32 = 26.0;
const ROW_GAP: f32 = 8.0;

impl Ops {
    /// Spawns the dedicated `compio` runtime thread used by `cosmic_files::operation`.
    pub fn new() -> Self {
        let (compio_tx, mut compio_rx) = mpsc::channel::<CompioJob>(16);
        let tokio_handle = tokio::runtime::Handle::try_current().ok();
        if let Err(err) = std::thread::Builder::new()
            .name("lume-files-compio".into())
            .spawn(move || {
                let _tokio = tokio_handle.as_ref().map(|h| h.enter());
                match compio::runtime::RuntimeBuilder::new().build() {
                    Ok(rt) => rt.block_on(async move {
                        while let Some(job) = compio_rx.recv().await {
                            compio::runtime::spawn(job).detach();
                        }
                    }),
                    Err(err) => log::error!("failed to create compio runtime: {err}"),
                }
            })
        {
            log::error!("failed to spawn compio thread: {err}");
        }
        Self {
            compio_tx,
            next_op_id: 0,
            pending: BTreeMap::new(),
            next_error_id: 0,
            errors: Vec::new(),
            dialogs: VecDeque::new(),
            reveal: Reveal::default(),
            popped: 0,
            pop: None,
            leaving: None,
            close_notice: CloseNotice::None,
        }
    }

    fn pop_front(&mut self) -> Option<Dialog> {
        let dialog = self.dialogs.pop_front();
        if dialog.is_some() {
            self.popped += 1;
        }
        dialog
    }

    /// `dialog` just left the front: draw it fading out from where its
    /// opening got to.
    fn retire(&mut self, dialog: Dialog) {
        let now = Instant::now();
        let mut pop = self.pop.take().map_or_else(anim::Pop::open, |(_, p)| p);
        pop.close(now);
        self.leaving = Some((dialog, pop));
    }

    /// After every update: a new front dialog starts its opening.
    pub fn sync_pop(&mut self) {
        let front = (!self.dialogs.is_empty()).then_some(self.popped);
        if front != self.pop.map(|(id, _)| id) {
            self.pop = front.map(|id| (id, anim::Pop::open()));
        }
    }

    pub fn has_dialog(&self) -> bool {
        !self.dialogs.is_empty()
    }

    pub fn close_blocking_count(&self) -> usize {
        self.pending
            .values()
            .filter(|op| is_close_blocking_op(&op.operation))
            .count()
    }

    /// Is `path` on its way to the trash, or being deleted for good?
    pub fn is_deleting(&self, path: &Path) -> bool {
        self.pending.values().any(|op| match &op.operation {
            Operation::Delete { paths } => paths.iter().any(|p| p == path),
            Operation::PermanentlyDelete { paths } => paths.iter().any(|p| p == path),
            _ => false,
        })
    }

    pub fn has_close_blocking_operations(&self) -> bool {
        self.close_blocking_count() > 0
    }

    /// Returns `true` when at least one close-blocking operation is running and
    /// every active close-blocking operation has entered the non-cancellable
    /// finishing phase (e.g. post-commit source cleanup).
    pub fn all_close_blocking_finishing(&self) -> bool {
        let mut any = false;
        for op in self.pending.values() {
            if is_close_blocking_op(&op.operation) {
                any = true;
                if !op.controller.is_finishing() {
                    return false;
                }
            }
        }
        any
    }

    pub fn has_slow_phase_operation(&self) -> bool {
        self.pending
            .values()
            .any(|op| is_close_blocking_op(&op.operation) && op.controller.is_slow_phase())
    }

    pub fn is_cancelling_to_close(&self) -> bool {
        matches!(self.close_notice, CloseNotice::Cancelling { .. })
    }

    pub fn front_is_close_while_busy(&self) -> bool {
        matches!(self.dialogs.front(), Some(Dialog::CloseWhileBusy))
    }

    pub fn set_close_notice(&mut self, notice: CloseNotice) {
        if self.close_notice != notice {
            let leaving_cancelling = matches!(self.close_notice, CloseNotice::Cancelling { .. })
                && !matches!(notice, CloseNotice::Cancelling { .. });
            self.close_notice = notice;
            if leaving_cancelling {
                self.errors.retain(|(_, msg)| msg != CANCELLING_REFUSAL_NOTICE);
            }
            self.sync_reveal(None);
        }
    }

    /// Returns `true` when an interactive prompt (e.g. Replace conflict or
    /// network sign-in) is open and legitimately pausing worker progress.
    pub fn has_blocking_prompt(&self) -> bool {
        self.dialogs
            .iter()
            .any(|d| matches!(d, Dialog::Replace(_) | Dialog::NetworkAuth { .. }))
    }

    /// Exact progress & activity fingerprint `(op_id, progress_bits, activity, phase)`
    /// of every active close-blocking operation, detecting forward work during
    /// disk `sync`, rollback, cleanup, and directory deletion even when the
    /// coarse progress bar is static.
    pub fn close_blocking_progress_signature(&self) -> Vec<(u64, u32, u64, u8)> {
        self.pending
            .iter()
            .filter(|(_, op)| is_close_blocking_op(&op.operation))
            .map(|(&id, op)| {
                (
                    id,
                    op.controller.progress().to_bits(),
                    op.controller.activity(),
                    op.controller.phase().into(),
                )
            })
            .collect()
    }

    /// Raises the close-confirmation dialog at the front without duplicating it.
    pub fn open_close_while_busy(&mut self) {
        if self.front_is_close_while_busy() {
            return;
        }
        self.dialogs.retain(|d| !matches!(d, Dialog::CloseWhileBusy));
        self.dialogs.push_front(Dialog::CloseWhileBusy);
        self.popped += 1;
    }

    /// Dismisses the close-confirmation dialog if present (fading out smoothly
    /// when it was at the front).
    pub fn dismiss_close_while_busy(&mut self) {
        if self.front_is_close_while_busy() {
            if let Some(dialog) = self.pop_front() {
                self.retire(dialog);
            }
        } else {
            self.dialogs.retain(|d| !matches!(d, Dialog::CloseWhileBusy));
        }
    }

    /// Signals cancellation to every running operation and cancels any queued
    /// Replace conflict prompts so workers can unwind cleanly before exit.
    pub fn cancel_all_operations(&mut self) -> Task<Message> {
        for op in self.pending.values_mut() {
            op.persist_error = true;
            op.controller.cancel();
        }
        self.dismiss_close_while_busy();
        let mut tasks = Vec::new();
        let mut kept = VecDeque::with_capacity(self.dialogs.len());
        while let Some(dialog) = self.dialogs.pop_front() {
            match dialog {
                Dialog::Replace(prompt) => {
                    self.popped += 1;
                    tasks.push(send_replace_result(prompt.tx, ReplaceResult::Cancel));
                }
                other => kept.push_back(other),
            }
        }
        self.dialogs = kept;
        Task::batch(tasks)
    }

    #[allow(dead_code)]
    pub fn open_new_folder(&mut self, parent: PathBuf) -> Task<Message> {
        let input_id = widget::Id::unique();
        let name = "Untitled Folder".to_string();
        self.dialogs.push_back(Dialog::NewFolder {
            parent,
            name,
            input_id: input_id.clone(),
        });
        Task::batch([
            widget::text_input::focus(input_id.clone()),
            widget::text_input::select_all(input_id),
        ])
    }

    /// The network sign-in, its first field focused.
    pub fn open_network_auth(&mut self, uri: String, auth: MounterAuth, tx: mpsc::Sender<MounterAuth>) -> Task<Message> {
        let input_id = widget::Id::unique();
        self.dialogs.push_back(Dialog::NetworkAuth { uri, auth, tx, input_id: input_id.clone() });
        widget::text_input::focus(input_id)
    }

    /// The sign-in at the front answered with its fields (anonymously
    /// when `anonymous`).
    fn answer_network_auth(&mut self, anonymous: bool) -> Task<Message> {
        if !matches!(self.dialogs.front(), Some(Dialog::NetworkAuth { .. })) {
            return Task::none();
        }
        let Some(Dialog::NetworkAuth { uri, mut auth, tx, input_id }) = self.pop_front() else {
            return Task::none();
        };
        if anonymous {
            auth.anonymous_opt = Some(true);
        }
        let answer = auth.clone();
        let sender = tx.clone();
        // Fading out, the card shows no password.
        auth.password_opt = auth.password_opt.map(|_| String::new());
        self.retire(Dialog::NetworkAuth { uri, auth, tx, input_id });
        cosmic::task::future(async move {
            let _ = sender.send(answer).await;
            Message::None
        })
    }

    pub fn open_permanently_delete(&mut self, paths: Box<[PathBuf]>) -> Task<Message> {
        if paths.is_empty() {
            return Task::none();
        }
        if self.is_cancelling_to_close() {
            return self.refuse_while_cancelling();
        }
        self.dialogs.push_back(Dialog::PermanentlyDelete { paths });
        Task::none()
    }

    pub fn open_delete_trash(&mut self, items: Vec<TrashItem>) -> Task<Message> {
        if items.is_empty() {
            return Task::none();
        }
        if self.is_cancelling_to_close() {
            return self.refuse_while_cancelling();
        }
        self.dialogs.push_back(Dialog::DeleteTrash { items });
        Task::none()
    }

    pub fn open_empty_trash(&mut self) -> Task<Message> {
        if self.is_cancelling_to_close() {
            return self.refuse_while_cancelling();
        }
        self.dialogs.push_back(Dialog::EmptyTrash);
        Task::none()
    }

    /// Opens the modal Properties dialog, replacing any previous Properties
    /// dialog (cancelling its background size calculation).
    pub fn open_properties(&mut self, props: crate::properties::Properties) {
        for dialog in &mut self.dialogs {
            if let Dialog::Properties(existing) = dialog {
                existing.cancel();
            }
        }
        self.dialogs.retain(|d| !matches!(d, Dialog::Properties(_)));
        self.dialogs.push_back(Dialog::Properties(Box::new(props)));
    }

    pub fn properties_mut(&mut self) -> Option<&mut crate::properties::Properties> {
        self.dialogs.iter_mut().find_map(|d| match d {
            Dialog::Properties(props) => Some(props.as_mut()),
            _ => None,
        })
    }

    /// Dismisses the front-most dialog (cancelling any pending Replace channel
    /// or Properties recursive size walk).
    pub fn cancel_dialog(&mut self) -> Task<Message> {
        let Some(dialog) = self.pop_front() else {
            return Task::none();
        };
        match dialog {
            Dialog::Replace(prompt) => {
                let tx = prompt.tx.clone();
                self.retire(Dialog::Replace(prompt));
                send_replace_result(tx, ReplaceResult::Cancel)
            }
            Dialog::Properties(mut props) => {
                props.cancel();
                self.retire(Dialog::Properties(props));
                Task::none()
            }
            other => {
                self.retire(other);
                Task::none()
            }
        }
    }

    /// Shows a transient error banner that clears itself after a single sleep.
    pub fn show_error(&mut self, text: String) -> Task<Message> {
        let id = self.next_error_id;
        self.next_error_id += 1;
        self.errors.push((id, text));
        self.sync_reveal(None);
        cosmic::task::future(async move {
            tokio::time::sleep(ERROR_TIMEOUT).await;
            Message::Op(Event::DismissError(id))
        })
    }

    /// Shows an error banner that stays visible until dismissed by the user
    /// (used when an operation error aborts a deferred close so the user can
    /// always read why the window stayed open and where backups live).
    pub fn show_persistent_error(&mut self, text: String) {
        let id = self.next_error_id;
        self.next_error_id += 1;
        self.errors.push((id, text));
        self.sync_reveal(None);
    }

    /// Shows a one-line refusal notice when the user attempts to start a new
    /// operation while the window is in `Cancel & Close` mode (deduplicated).
    pub fn refuse_while_cancelling(&mut self) -> Task<Message> {
        if self.errors.iter().any(|(_, msg)| msg == CANCELLING_REFUSAL_NOTICE) {
            return Task::none();
        }
        self.show_error(CANCELLING_REFUSAL_NOTICE.to_string())
    }

    #[cfg(test)]
    pub(crate) fn insert_test_op(
        &mut self,
        id: u64,
        operation: Operation,
        controller: Controller,
        progress: f32,
    ) {
        self.pending.insert(
            id,
            PendingOp {
                began: Instant::now(),
                operation,
                controller,
                progress,
                persist_error: false,
            },
        );
    }

    #[cfg(test)]
    pub(crate) fn error_messages(&self) -> Vec<&str> {
        self.errors.iter().map(|(_, s)| s.as_str()).collect()
    }

    /// Dispatches `operation` to the compio thread and streams progress,
    /// conflict prompts, and completion back to the UI.
    /// Refuses starting new operations once the window is in `Cancelling` mode.
    pub fn start(&mut self, operation: Operation) -> Task<Message> {
        if self.is_cancelling_to_close() {
            return self.refuse_while_cancelling();
        }
        let id = self.next_op_id;
        self.next_op_id += 1;

        let controller = Controller::default();
        let show_progress = operation.show_progress_notification();
        let compio_tx = self.compio_tx.clone();
        let ctrl_compio = controller.clone();
        let ctrl_stream = controller.clone();
        let op_compio = operation.clone();

        self.pending.insert(
            id,
            PendingOp {
                began: Instant::now(),
                operation,
                controller,
                progress: 0.0,
                persist_error: false,
            },
        );
        self.sync_reveal(None);

        cosmic::Task::stream(cosmic::iced::stream::channel(
            8,
            move |mut out_tx: futures_mpsc::Sender<Message>| async move {
            let (backend_tx, mut backend_rx) = futures_mpsc::channel::<BackendMessage>(8);
            let (done_tx, mut done_rx) = tokio::sync::oneshot::channel();
            let backend_tx = Arc::new(tokio::sync::Mutex::new(backend_tx));

            if compio_tx
                .send(Box::pin(async move {
                    let result = op_compio.perform(&backend_tx, ctrl_compio).await;
                    let _ = done_tx.send(result);
                }))
                .await
                .is_err()
            {
                let _ = out_tx
                    .send(Message::Op(Event::Error(
                        id,
                        "File operation worker is unavailable".into(),
                        false,
                    )))
                    .await;
                return;
            }

            // `cosmic_files` 1.12 updates progress atomically on `Controller` rather than
            // emitting a channel message; sample it only while this operation is active.
            let mut last_progress = -1.0_f32;
            let mut last_phase = ctrl_stream.phase();
            let mut last_activity = ctrl_stream.activity();
            let mut activity_ticks: u8 = 0;
            let mut backend_open = true;
            let tick = tokio::time::sleep(PROGRESS_SAMPLE);
            tokio::pin!(tick);

            loop {
                tokio::select! {
                    biased;
                    msg = backend_rx.next(), if backend_open => match msg {
                        Some(BackendMessage::DialogPush(
                            BackendDialogPage::Replace {
                                from,
                                to,
                                multiple,
                                apply_to_all,
                                conflict_count,
                                tx,
                            },
                            _,
                        )) => {
                            let from_modified = format_item_modified(&from);
                            let to_modified = format_item_modified(&to);
                            let _ = out_tx
                                .send(Message::Op(Event::ReplacePrompt(ReplacePrompt {
                                    from,
                                    to,
                                    from_modified,
                                    to_modified,
                                    multiple,
                                    apply_to_all,
                                    conflict_count,
                                    tx,
                                })))
                                .await;
                        }
                        Some(other) => {
                            log::debug!("ignoring backend operation message: {other:?}");
                        }
                        None => backend_open = false,
                    },
                    res = &mut done_rx => {
                        let event = match res {
                            Ok(Ok(selection)) => Event::Complete(id, selection),
                            Ok(Err(err)) => Event::Error(id, err.to_string(), err.is_incomplete()),
                            Err(_) => Event::Error(id, "Operation stopped unexpectedly".into(), false),
                        };
                        let _ = out_tx.send(Message::Op(event)).await;
                        break;
                    }
                    () = &mut tick, if show_progress => {
                        let progress = ctrl_stream.progress();
                        let phase = ctrl_stream.phase();
                        let activity = ctrl_stream.activity();
                        if (progress - last_progress).abs() >= 0.005 || phase != last_phase {
                            last_progress = progress;
                            last_phase = phase;
                            last_activity = activity;
                            activity_ticks = 0;
                            let _ = out_tx.send(Message::Op(Event::Progress(id, progress))).await;
                        } else if activity != last_activity {
                            activity_ticks = activity_ticks.saturating_add(1);
                            if activity_ticks >= 5 {
                                last_activity = activity;
                                activity_ticks = 0;
                                let _ = out_tx.send(Message::Op(Event::Activity(id))).await;
                            }
                        }
                        tick.as_mut().reset(tokio::time::Instant::now() + PROGRESS_SAMPLE);
                    }
                }
            }
        }))
        .map(cosmic::Action::App)
    }

    /// Creates a new document in `dir` by copying `template` through the
    /// backend copy engine without overwriting (`"Name (2).ext"` on conflict).
    /// Returns the chosen destination path and the async operation task.
    pub fn start_template_copy(
        &mut self,
        template: PathBuf,
        dir: PathBuf,
    ) -> Option<(PathBuf, Task<Message>)> {
        if self.is_cancelling_to_close() {
            return None;
        }
        let file_name = template.file_name()?;
        let direct = dir.join(file_name);
        let dest = unique_template_path(&dir, &template)?;
        let is_symlink = template
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_symlink());
        let same_parent = template.parent().is_some_and(|p| same_dir(p, &dir));

        // When no rename is needed, not copying into ~/Templates itself, and
        // not dereferencing a symlink, run `Operation::Copy` directly.
        if dest == direct && !same_parent && !is_symlink {
            let task = self.start(Operation::Copy { paths: vec![template], to: dir });
            return Some((dest, task));
        }

        let src = if is_symlink {
            std::fs::canonicalize(&template).unwrap_or(template.clone())
        } else {
            template.clone()
        };
        let task = self.copy_as(vec![(src, dest.clone())], Operation::Copy { paths: vec![template], to: dir });
        Some((dest, task))
    }

    /// Copies each `(from, to)` to exactly `to` (a name of the caller's,
    /// as a template's or a duplicate's), shown as `operation`.
    pub fn copy_as(&mut self, pairs: Vec<(PathBuf, PathBuf)>, operation: Operation) -> Task<Message> {
        if self.is_cancelling_to_close() {
            return self.refuse_while_cancelling();
        }
        let id = self.next_op_id;
        self.next_op_id += 1;

        let controller = Controller::default();
        let compio_tx = self.compio_tx.clone();
        let ctrl_compio = controller.clone();
        let ctrl_stream = controller.clone();
        let selected: Vec<PathBuf> = pairs.iter().map(|(_, to)| to.clone()).collect();

        self.pending.insert(
            id,
            PendingOp {
                began: Instant::now(),
                operation,
                controller,
                progress: 0.0,
                persist_error: false,
            },
        );
        self.sync_reveal(None);

        cosmic::Task::stream(cosmic::iced::stream::channel(
            8,
            move |mut out_tx: futures_mpsc::Sender<Message>| async move {
                let (done_tx, mut done_rx) = tokio::sync::oneshot::channel();

                if compio_tx
                    .send(Box::pin(async move {
                        let result = compio::runtime::spawn(async move {
                            let mut ctx = CopyContext::new(ctrl_compio.clone());
                            let ctrl_prog = ctrl_compio.clone();
                            ctx = ctx
                                .on_progress(move |_op, progress| {
                                    let item_progress = match progress.total_bytes {
                                        Some(0) => 1.0,
                                        Some(total) => progress.current_bytes as f32 / total as f32,
                                        None => 0.0,
                                    };
                                    let total = (item_progress + progress.current_ops as f32)
                                        / progress.total_ops.max(1) as f32;
                                    ctrl_prog.set_progress(total);
                                })
                                .on_replace(|_op, _count| Box::pin(async { ReplaceResult::KeepBoth }));
                            ctx.recursive_copy_or_move(pairs, CopyMethod::Copy).await?;
                            Ok::<OperationSelection, cosmic_files::operation::OperationError>(
                                OperationSelection { ignored: Vec::new(), selected },
                            )
                        })
                        .await;
                        let flattened = match result {
                            Ok(inner) => inner,
                            Err(err) => Err(cosmic_files::operation::OperationError::from_msg(
                                format!("Copy task failed: {err:?}"),
                            )),
                        };
                        let _ = done_tx.send(flattened);
                    }))
                    .await
                    .is_err()
                {
                    let _ = out_tx
                        .send(Message::Op(Event::Error(
                            id,
                            "File operation worker is unavailable".into(),
                            false,
                        )))
                        .await;
                    return;
                }

                let mut last_progress = -1.0_f32;
                let mut last_phase = ctrl_stream.phase();
                let mut last_activity = ctrl_stream.activity();
                let mut activity_ticks: u8 = 0;
                let tick = tokio::time::sleep(PROGRESS_SAMPLE);
                tokio::pin!(tick);

                loop {
                    tokio::select! {
                        biased;
                        res = &mut done_rx => {
                            let event = match res {
                                Ok(Ok(selection)) => Event::Complete(id, selection),
                                Ok(Err(err)) => Event::Error(id, err.to_string(), err.is_incomplete()),
                                Err(_) => Event::Error(id, "Operation stopped unexpectedly".into(), false),
                            };
                            let _ = out_tx.send(Message::Op(event)).await;
                            break;
                        }
                        () = &mut tick => {
                            let progress = ctrl_stream.progress();
                            let phase = ctrl_stream.phase();
                            let activity = ctrl_stream.activity();
                            if (progress - last_progress).abs() >= 0.005 || phase != last_phase {
                                last_progress = progress;
                                last_phase = phase;
                                last_activity = activity;
                                activity_ticks = 0;
                                let _ = out_tx.send(Message::Op(Event::Progress(id, progress))).await;
                            } else if activity != last_activity {
                                activity_ticks = activity_ticks.saturating_add(1);
                                if activity_ticks >= 5 {
                                    last_activity = activity;
                                    activity_ticks = 0;
                                    let _ = out_tx.send(Message::Op(Event::Activity(id))).await;
                                }
                            }
                            tick.as_mut().reset(tokio::time::Instant::now() + PROGRESS_SAMPLE);
                        }
                    }
                }
            },
        ))
        .map(cosmic::Action::App)
    }

    /// Processes an operation event, returning a follow-up task and, when an
    /// operation ends, the folders to rescan, items to select, and whether it
    /// failed with a real error.
    pub fn update(&mut self, event: Event) -> (Task<Message>, Option<CompletedOp>) {
        match event {
            Event::Progress(id, progress) => {
                if let Some(op) = self.pending.get_mut(&id) {
                    op.progress = progress.clamp(0.0, 1.0);
                }
            }
            Event::Activity(_) => {}
            Event::Complete(id, selection) => {
                if let Some(op) = self.pending.remove(&id) {
                    let ghost = op.operation.show_progress_notification().then(|| op.operation.completed_text());
                    self.sync_reveal(ghost);
                    let affected = affected_by(&op.operation, &selection);
                    return (
                        Task::none(),
                        Some(CompletedOp { affected, selection, began: op.began, errored: false }),
                    );
                }
            }
            Event::Error(id, err, persistent) => {
                if let Some(op) = self.pending.remove(&id) {
                    self.sync_reveal(None);
                    let affected = affected_by(&op.operation, &OperationSelection::default());
                    let errored = !op.controller.is_cancelled();
                    let task = if errored {
                        if self.close_notice != CloseNotice::None
                            || op.persist_error
                            || persistent
                        {
                            // Error aborted a deferred close, belonged to a
                            // `Cancel & Close` batch, or carried the typed
                            // `OperationErrorType::Incomplete` flag: never
                            // auto-dismiss so the user can read the exact paths.
                            self.show_persistent_error(err);
                            Task::none()
                        } else {
                            self.show_error(err)
                        }
                    } else {
                        Task::none()
                    };
                    return (
                        task,
                        Some(CompletedOp {
                            affected,
                            selection: OperationSelection::default(),
                            began: op.began,
                            errored,
                        }),
                    );
                }
            }
            Event::Cancel(id) => {
                if let Some(op) = self.pending.get(&id) {
                    op.controller.cancel();
                }
            }
            Event::DismissError(id) => {
                self.errors.retain(|(err_id, _)| *err_id != id);
                self.sync_reveal(None);
            }
            Event::ReplacePrompt(prompt) => {
                self.dialogs.push_back(Dialog::Replace(prompt));
            }
            Event::ReplaceApplyToAll(value) => {
                if let Some(Dialog::Replace(prompt)) = self.dialogs.front_mut() {
                    prompt.apply_to_all = value;
                }
            }
            Event::ReplaceAnswer(result) => {
                if matches!(self.dialogs.front(), Some(Dialog::Replace(_)))
                    && let Some(Dialog::Replace(prompt)) = self.pop_front()
                {
                    let tx = prompt.tx.clone();
                    self.retire(Dialog::Replace(prompt));
                    return (send_replace_result(tx, result), None);
                }
            }
            Event::NewFolderInput(text) => {
                if let Some(Dialog::NewFolder { name, .. }) = self.dialogs.front_mut() {
                    *name = text;
                }
            }
            Event::AuthInput(field, text) => {
                if let Some(Dialog::NetworkAuth { auth, .. }) = self.dialogs.front_mut() {
                    let slot = match field {
                        AuthField::User => &mut auth.username_opt,
                        AuthField::Domain => &mut auth.domain_opt,
                        AuthField::Password => &mut auth.password_opt,
                    };
                    *slot = Some(text);
                }
            }
            Event::AuthRemember(on) => {
                if let Some(Dialog::NetworkAuth { auth, .. }) = self.dialogs.front_mut() {
                    auth.remember_opt = Some(on);
                }
            }
            Event::AuthAnonymous => return (self.answer_network_auth(true), None),
            Event::DialogCancel => {
                return (self.cancel_dialog(), None);
            }
            Event::DialogConfirm => {
                let Some(dialog) = self.dialogs.front() else {
                    return (Task::none(), None);
                };
                match dialog {
                    Dialog::NewFolder { parent, name, .. } => {
                        let Ok(path) = validate_folder_name(parent, name) else {
                            return (Task::none(), None);
                        };
                        if let Some(dialog) = self.pop_front() {
                            self.retire(dialog);
                        }
                        return (self.start(Operation::NewFolder { path }), None);
                    }
                    Dialog::PermanentlyDelete { .. } => {
                        if let Some(Dialog::PermanentlyDelete { paths }) = self.pop_front() {
                            self.retire(Dialog::PermanentlyDelete { paths: paths.clone() });
                            return (self.start(Operation::PermanentlyDelete { paths }), None);
                        }
                    }
                    Dialog::DeleteTrash { .. } => {
                        if let Some(Dialog::DeleteTrash { items }) = self.pop_front() {
                            self.retire(Dialog::DeleteTrash { items: items.clone() });
                            return (self.start(Operation::DeleteTrash { items }), None);
                        }
                    }
                    Dialog::EmptyTrash => {
                        if let Some(dialog) = self.pop_front() {
                            self.retire(dialog);
                        }
                        return (self.start(Operation::EmptyTrash), None);
                    }
                    Dialog::NetworkAuth { .. } => return (self.answer_network_auth(false), None),
                    Dialog::Replace(_) | Dialog::Properties(_) | Dialog::CloseWhileBusy => {}
                }
            }
        }
        (Task::none(), None)
    }

    fn visible_rows(&self) -> (usize, usize) {
        let progress = self.pending.values().filter(|op| op.operation.show_progress_notification()).count();
        let notice = if self.has_close_blocking_operations() {
            match self.close_notice {
                CloseNotice::None => 0,
                CloseNotice::WaitForFinish { stalled: false }
                | CloseNotice::Cancelling { stalled: false } => 1,
                CloseNotice::WaitForFinish { stalled: true }
                | CloseNotice::Cancelling { stalled: true } => 2,
            }
        } else {
            0
        };
        (progress, self.errors.len() + notice)
    }

    fn natural_h(&self) -> f32 {
        let (progress, errors) = self.visible_rows();
        let (progress, errors) = if progress + errors == 0 { (1, 0) } else { (progress, errors) };
        let rows = progress + errors;
        PANEL_CHROME_H + progress as f32 * PROGRESS_ROW_H + errors as f32 * ERROR_ROW_H + (rows - 1) as f32 * ROW_GAP
    }

    /// The footer just gained its first row or lost its last: start its
    /// entrance or exit, from wherever a running one got to.
    fn sync_reveal(&mut self, ghost: Option<String>) {
        let (progress, errors) = self.visible_rows();
        let shown = progress + errors > 0;
        if shown == self.reveal.shown {
            return;
        }
        self.reveal.shown = shown;
        let now = Instant::now();
        let from = self.reveal.tween.as_ref().map_or(if shown { 0.0 } else { 1.0 }, |t| t.value(now));
        self.reveal.tween = Some(if shown {
            self.reveal.ghost = None;
            Tween::new(from, 1.0, anim::BASE, anim::ease::out_cubic)
        } else {
            self.reveal.ghost = ghost;
            Tween::new(from, 0.0, anim::EXIT, anim::ease::in_quad)
        });
    }

    /// Is the footer coming in or leaving?
    pub fn animating(&self, now: Instant) -> bool {
        self.reveal.tween.as_ref().is_some_and(|t| !t.done(now))
            || self.pop.is_some_and(|(_, p)| p.running(now))
            || self.leaving.is_some()
    }

    pub fn prune(&mut self, now: Instant) {
        if self.leaving.as_ref().is_some_and(|(_, p)| p.gone(now)) {
            self.leaving = None;
        }
        if self.reveal.tween.as_ref().is_some_and(|t| t.done(now)) {
            self.reveal.tween = None;
            self.reveal.ghost = None;
        }
    }

    /// Progress and error footer above the status bar; `None` when idle.
    pub fn panel(&self) -> Option<Element<'_, Message>> {
        let now = Instant::now();
        let reveal = self.reveal.tween.as_ref().filter(|t| !t.done(now)).map(|t| t.value(now));
        let panel = self.panel_body()?;
        Some(match reveal {
            // Growing or shrinking: cut to its share of the height, the
            // top line first (the list above gives way as it grows).
            Some(v) => widget::container(panel)
                .max_height((self.natural_h() * v).max(0.0))
                .clip(true)
                .into(),
            None => panel,
        })
    }

    fn panel_body(&self) -> Option<Element<'_, Message>> {
        let mut rows: Vec<Element<'_, Message>> = Vec::new();
        for (&id, op) in &self.pending {
            if !op.operation.show_progress_notification() {
                continue;
            }
            let finishing = op.controller.is_finishing();
            let text = pending_op_text(&op.operation, op.progress, &op.controller);
            let mut top = widget::row::with_capacity(2)
                .push(lume_ui::text::subheadline(text).width(Length::Fill))
                .spacing(8)
                .align_y(Alignment::Center);
            if !finishing {
                top = top.push(
                    widget::button::custom(widget::icon::from_name("window-close-symbolic").size(14))
                        .padding(4)
                        .class(lume_ui::flat_class(0.0, lume_ui::tokens::RADIUS_CTL))
                        .on_press(Message::Op(Event::Cancel(id))),
                );
            }
            let bar = cosmic::iced::widget::progress_bar(0.0..=1.0, op.progress).girth(4.0);
            rows.push(widget::column::with_capacity(2).push(top).push(bar).spacing(4).into());
        }
        for (id, err) in &self.errors {
            let id = *id;
            let icon = widget::container(widget::icon::from_name("dialog-error-symbolic").size(16))
                .class(cosmic::style::Container::Custom(Box::new(|t: &cosmic::Theme| {
                    cosmic::iced::widget::container::Style {
                        icon_color: Some(t.cosmic().destructive_color().into()),
                        ..Default::default()
                    }
                })));
            let row = widget::row::with_capacity(3)
                .push(icon)
                .push(lume_ui::text::subheadline(err.as_str()).width(Length::Fill))
                .push(
                    widget::button::custom(widget::icon::from_name("window-close-symbolic").size(14))
                        .padding(4)
                        .class(lume_ui::flat_class(0.0, lume_ui::tokens::RADIUS_CTL))
                        .on_press(Message::Op(Event::DismissError(id))),
                )
                .spacing(8)
                .align_y(Alignment::Center);
            rows.push(row.into());
        }
        if self.has_close_blocking_operations() {
            let stalled = match self.close_notice {
                CloseNotice::None => false,
                CloseNotice::WaitForFinish { stalled } => {
                    let notice = widget::row::with_capacity(2)
                        .push(
                            lume_ui::text::subheadline("Closing when finished…")
                                .class(cosmic::style::Text::Custom(lume_ui::dim))
                                .width(Length::Fill),
                        )
                        .push(
                            widget::button::text("Keep Open")
                                .on_press(Message::ClosePromptDismiss),
                        )
                        .spacing(8)
                        .align_y(Alignment::Center);
                    rows.push(notice.into());
                    stalled
                }
                CloseNotice::Cancelling { stalled } => {
                    let label = if self.all_close_blocking_finishing() {
                        "Finishing…"
                    } else {
                        "Cancelling and restoring files…"
                    };
                    let notice = widget::row::with_capacity(1)
                        .push(
                            lume_ui::text::subheadline(label)
                                .class(cosmic::style::Text::Custom(lume_ui::dim))
                                .width(Length::Fill),
                        )
                        .align_y(Alignment::Center);
                    rows.push(notice.into());
                    stalled
                }
            };
            if stalled {
                let force_row = widget::row::with_capacity(2)
                    .push(
                        lume_ui::text::subheadline(
                            "No progress — force closing may leave partial files.",
                        )
                        .class(cosmic::style::Text::Custom(lume_ui::dim))
                        .width(Length::Fill),
                    )
                    .push(
                        widget::button::destructive("Close Anyway")
                            .on_press(Message::CloseForceExit),
                    )
                    .spacing(8)
                    .align_y(Alignment::Center);
                rows.push(force_row.into());
            }
        }
        if rows.is_empty() {
            // Leaving: the finished operation's line, full.
            let ghost = self.reveal.ghost.as_deref().filter(|_| self.reveal.tween.is_some())?;
            let bar = cosmic::iced::widget::progress_bar(0.0..=1.0, 1.0).girth(4.0);
            let top = widget::container(lume_ui::text::subheadline(ghost)).height(22.0).center_y(22.0);
            rows.push(widget::column::with_capacity(2).push(top).push(bar).spacing(4).into());
        }
        let body = widget::container(widget::column::with_children(rows).spacing(8))
            .padding([8, 12])
            .width(Length::Fill)
            .class(cosmic::style::Container::Custom(Box::new(|t: &cosmic::Theme| {
                let c = t.cosmic();
                cosmic::iced::widget::container::Style {
                    // Opaque: the window's transparency is Hyprland's, not ours.
                    background: Some(Background::Color(Color { a: 1.0, ..c.primary(t.transparent).base.into() })),
                    text_color: Some(c.on_bg_color().into()),
                    icon_color: Some(c.on_bg_color().into()),
                    ..Default::default()
                }
            })));
        Some(
            widget::column::with_capacity(2)
                .push(widget::divider::horizontal::light())
                .push(body)
                .width(Length::Fill)
                .into(),
        )
    }

    /// Current modal dialog, if any (rendered via `Application::dialog`).
    /// The front dialog at its opening, or the one just dismissed fading out.
    pub fn dialog(&self) -> Option<Element<'_, Message>> {
        if let Some(dialog) = self.dialogs.front() {
            return Some(float::dialog(self.card_of(dialog), lume_ui::tokens::RADIUS_DIALOG, self.pop.map(|(_, p)| p)));
        }
        let (dialog, pop) = self.leaving.as_ref()?;
        Some(float::deaf(float::dialog(self.card_of(dialog), lume_ui::tokens::RADIUS_DIALOG, Some(*pop))))
    }

    fn card_of<'a>(&'a self, dialog: &'a Dialog) -> Element<'a, Message> {
        let space = theme::spacing();
        let (width, content): (f32, Element<'_, Message>) = match dialog {
            Dialog::NewFolder {
                parent,
                name,
                input_id,
            } => {
                let validation = validate_folder_name(parent, name);
                let can_create = validation.is_ok();
                let mut input = widget::text_input("Folder name", name.as_str())
                    .id(input_id.clone())
                    .on_input(|s| Message::Op(Event::NewFolderInput(s)))
                    .width(Length::Fill);
                if can_create {
                    input = input.on_submit(|_| Message::Op(Event::DialogConfirm));
                }
                let mut col = widget::column::with_capacity(4)
                    .push(lume_ui::text::headline("New Folder"))
                    .push(input)
                    .spacing(space.space_s);
                if let Err(reason) = validation
                    && !reason.is_empty()
                {
                    col = col.push(
                        lume_ui::text::subheadline(reason)
                            .class(cosmic::style::Text::Custom(lume_ui::dim)),
                    );
                }
                let actions = widget::row::with_capacity(3)
                    .push(widget::space::horizontal())
                    .push(
                        widget::button::standard("Cancel")
                            .on_press(Message::Op(Event::DialogCancel)),
                    )
                    .push(
                        widget::button::suggested("Create")
                            .on_press_maybe(can_create.then_some(Message::Op(Event::DialogConfirm))),
                    )
                    .spacing(space.space_xs)
                    .align_y(Alignment::Center);
                (400.0, col.push(actions).into())
            }
            Dialog::NetworkAuth { uri, auth, input_id, .. } => (420.0, network_auth_card(uri, auth, input_id)),
            Dialog::PermanentlyDelete { paths } => {
                let body = if paths.len() == 1 {
                    let name = paths[0]
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| paths[0].display().to_string());
                    format!("\"{name}\" will be permanently deleted. This cannot be undone.")
                } else {
                    format!(
                        "{} selected items will be permanently deleted. This cannot be undone.",
                        paths.len()
                    )
                };
                (
                    420.0,
                    confirm_card(
                        "Permanently Delete?",
                        body,
                        "Delete",
                        Message::Op(Event::DialogConfirm),
                    ),
                )
            }
            Dialog::DeleteTrash { items } => {
                let body = if items.len() == 1 {
                    let name = items[0].name.to_string_lossy();
                    format!("\"{name}\" will be permanently deleted from Trash. This cannot be undone.")
                } else {
                    format!(
                        "{} selected items will be permanently deleted from Trash. This cannot be undone.",
                        items.len()
                    )
                };
                (
                    420.0,
                    confirm_card(
                        "Permanently Delete?",
                        body,
                        "Delete",
                        Message::Op(Event::DialogConfirm),
                    ),
                )
            }
            Dialog::EmptyTrash => (
                420.0,
                confirm_card(
                    "Empty Trash?",
                    "All items in Trash will be permanently deleted. This cannot be undone.".into(),
                    "Empty Trash",
                    Message::Op(Event::DialogConfirm),
                ),
            ),
            Dialog::Replace(prompt) => {
                let apply = prompt.apply_to_all;
                let mut col = widget::column::with_capacity(6)
                    .push(lume_ui::text::headline(format!("Replace \"{}\"?", prompt.to.name)))
                    .push(
                        lume_ui::text::body(
                            "An item with the same name already exists in this location.",
                        )
                        .class(cosmic::style::Text::Custom(lume_ui::dim)),
                    )
                    .push(item_summary(
                        if prompt.to.metadata.is_dir() { "Existing folder" } else { "Existing file" },
                        &prompt.to,
                        &prompt.to_modified,
                    ))
                    .push(item_summary(
                        if prompt.from.metadata.is_dir() { "New folder" } else { "New file" },
                        &prompt.from,
                        &prompt.from_modified,
                    ))
                    .spacing(space.space_s);
                if prompt.multiple {
                    let label = if prompt.conflict_count > 1 {
                        format!("Apply to all ({})", prompt.conflict_count)
                    } else {
                        "Apply to all".to_string()
                    };
                    col = col.push(
                        widget::checkbox(apply)
                            .label(label)
                            .on_toggle(|v| Message::Op(Event::ReplaceApplyToAll(v))),
                    );
                }
                let actions = widget::row::with_capacity(5)
                    .push(
                        widget::button::standard("Cancel")
                            .on_press(Message::Op(Event::ReplaceAnswer(ReplaceResult::Cancel))),
                    )
                    .push(widget::space::horizontal())
                    .push(
                        widget::button::standard("Skip")
                            .on_press(Message::Op(Event::ReplaceAnswer(ReplaceResult::Skip(apply)))),
                    )
                    .push(
                        widget::button::standard("Keep Both")
                            .on_press(Message::Op(Event::ReplaceAnswer(ReplaceResult::KeepBoth))),
                    )
                    .push(
                        widget::button::suggested("Replace").on_press(Message::Op(
                            Event::ReplaceAnswer(ReplaceResult::Replace(apply)),
                        )),
                    )
                    .spacing(space.space_xs)
                    .align_y(Alignment::Center);
                (500.0, col.push(actions).into())
            }
            Dialog::Properties(props) => (crate::properties::DIALOG_WIDTH, props.view()),
            Dialog::CloseWhileBusy => {
                let summaries: Vec<String> = self
                    .pending
                    .values()
                    .filter(|op| is_close_blocking_op(&op.operation))
                    .map(|op| pending_op_text(&op.operation, op.progress, &op.controller))
                    .collect();
                let all_finishing = self.all_close_blocking_finishing();
                let count = summaries.len();
                let title = if all_finishing {
                    if count <= 1 {
                        "Finishing File Operation"
                    } else {
                        "Finishing File Operations"
                    }
                } else if count <= 1 {
                    "File Operation in Progress"
                } else {
                    "File Operations in Progress"
                };
                let body = if all_finishing {
                    if count <= 1 {
                        "This operation is finishing up and can no longer be cancelled. Wait for it to finish before closing?"
                    } else {
                        "These operations are finishing up and can no longer be cancelled. Wait for them to finish before closing?"
                    }
                } else if count <= 1 {
                    "Closing now will cancel the running operation. Wait for it to finish before closing, or cancel and close now?"
                } else {
                    "Closing now will cancel the running operations. Wait for them to finish before closing, or cancel and close now?"
                };
                let mut col = widget::column::with_capacity(5)
                    .push(lume_ui::text::headline(title))
                    .push(
                        lume_ui::text::body(body)
                            .class(cosmic::style::Text::Custom(lume_ui::dim)),
                    )
                    .spacing(space.space_s);
                if !summaries.is_empty() {
                    let extra = summaries.len().saturating_sub(3);
                    let mut list = widget::column::with_capacity(4).spacing(4);
                    for line in summaries.into_iter().take(3) {
                        list = list.push(lume_ui::text::subheadline(line));
                    }
                    if extra > 0 {
                        list = list.push(
                            lume_ui::text::subheadline(format!("+{extra} more"))
                                .class(cosmic::style::Text::Custom(lume_ui::dim)),
                        );
                    }
                    col = col.push(
                        widget::container(list)
                            .padding([8, 10])
                            .width(Length::Fill)
                            .class(cosmic::style::Container::Custom(Box::new(|t: &cosmic::Theme| {
                                let c = t.cosmic();
                                cosmic::iced::widget::container::Style {
                                    background: Some(Background::Color(
                                        c.primary(t.transparent).base.into(),
                                    )),
                                    border: Border {
                                        radius: lume_ui::tokens::RADIUS_GROUP.into(),
                                        width: 1.0,
                                        color: c.bg_divider().into(),
                                    },
                                    ..Default::default()
                                }
                            }))),
                    );
                }
                let mut actions = widget::row::with_capacity(4)
                    .push(
                        widget::button::standard("Cancel")
                            .on_press(Message::ClosePromptDismiss),
                    )
                    .push(widget::space::horizontal());
                if !all_finishing {
                    actions = actions.push(
                        widget::button::destructive("Cancel & Close")
                            .on_press(Message::CloseCancelAndExit),
                    );
                }
                actions = actions
                    .push(
                        widget::button::suggested("Close When Finished")
                            .on_press(Message::CloseWaitForFinish),
                    )
                    .spacing(space.space_xs)
                    .align_y(Alignment::Center);
                (500.0, col.push(actions).into())
            }
        };
        dialog_card(content, width)
    }
}

fn send_replace_result(tx: mpsc::Sender<ReplaceResult>, result: ReplaceResult) -> Task<Message> {
    cosmic::task::future(async move {
        let _ = tx.send(result).await;
        Message::None
    })
}

fn validate_folder_name(parent: &Path, name: &str) -> Result<PathBuf, &'static str> {
    if name.is_empty() {
        return Err("");
    }
    if name == "." || name == ".." {
        return Err("Invalid folder name");
    }
    if name.contains('/') {
        return Err("Folder name cannot contain '/'");
    }
    let path = parent.join(name);
    if path.symlink_metadata().is_ok() {
        return Err("An item with that name already exists");
    }
    Ok(path)
}

fn format_item_modified(item: &Item) -> String {
    let Some(modified) = item.metadata.modified() else {
        return String::new();
    };
    let date_time = cosmic_files::format_time::date_time_formatter(false);
    let time = cosmic_files::format_time::time_formatter(false);
    cosmic_files::format_time::format_time(modified, &date_time, &time).to_string()
}

fn item_summary<'a>(heading: &'a str, item: &'a Item, modified: &'a str) -> Element<'a, Message> {
    let size = if item.metadata.is_dir() {
        match item.metadata.children_count() {
            Some(1) => "1 item".into(),
            Some(n) => format!("{n} items"),
            None => String::new(),
        }
    } else {
        item.metadata
            .file_size()
            .map(cosmic_files::format_size)
            .unwrap_or_default()
    };
    let meta = match (size.is_empty(), modified.is_empty()) {
        (false, false) => format!("{size}  •  {modified}"),
        (false, true) => size,
        (true, false) => modified.to_string(),
        (true, true) => String::new(),
    };
    let mut details = widget::column::with_capacity(2)
        .push(lume_ui::text::emphasized(heading, lume_ui::text::Style::Body))
        .spacing(2);
    if !meta.is_empty() {
        details = details.push(
            lume_ui::text::subheadline(meta).class(cosmic::style::Text::Custom(lume_ui::dim)),
        );
    }
    widget::container(
        widget::row::with_capacity(2)
            .push(widget::icon::icon(item.icon_handle_list.clone()).size(32))
            .push(details)
            .spacing(12)
            .align_y(Alignment::Center),
    )
    .padding([8, 10])
    .width(Length::Fill)
    .class(cosmic::style::Container::Custom(Box::new(|t: &cosmic::Theme| {
        let c = t.cosmic();
        cosmic::iced::widget::container::Style {
            background: Some(Background::Color(c.primary(t.transparent).base.into())),
            border: Border {
                radius: lume_ui::tokens::RADIUS_GROUP.into(),
                width: 1.0,
                color: c.bg_divider().into(),
            },
            ..Default::default()
        }
    })))
    .into()
}

fn confirm_card<'a>(
    title: &'a str,
    body: String,
    confirm_label: &'a str,
    on_confirm: Message,
) -> Element<'a, Message> {
    let space = theme::spacing();
    let actions = widget::row::with_capacity(3)
        .push(widget::space::horizontal())
        .push(widget::button::standard("Cancel").on_press(Message::Op(Event::DialogCancel)))
        .push(widget::button::destructive(confirm_label).on_press(on_confirm))
        .spacing(space.space_xs)
        .align_y(Alignment::Center);
    widget::column::with_capacity(3)
        .push(lume_ui::text::headline(title))
        .push(lume_ui::text::body(body).class(cosmic::style::Text::Custom(lume_ui::dim)))
        .push(actions)
        .spacing(space.space_m)
        .into()
}

/// The network sign-in: what gvfs asks (its message's first line as the
/// title, the rest under it), each field it wants, Remember Password and
/// Connect Anonymously when it offers them. Enter in a field connects.
fn network_auth_card<'a>(uri: &'a str, auth: &'a MounterAuth, input_id: &widget::Id) -> Element<'a, Message> {
    let space = theme::spacing();
    let mut parts = auth.message.splitn(2, '\n');
    let title = parts.next().filter(|t| !t.trim().is_empty()).unwrap_or("Sign In");
    let body = parts.next().map(str::trim).filter(|b| !b.is_empty()).unwrap_or(uri);
    let mut col = widget::column::with_capacity(8)
        .push(lume_ui::text::headline(title))
        .push(lume_ui::text::subheadline(body).class(cosmic::style::Text::Custom(lume_ui::dim)))
        .spacing(space.space_s);
    let confirm = || Message::Op(Event::DialogConfirm);
    let fields = [
        ("Username", auth.username_opt.as_deref(), AuthField::User),
        ("Domain", auth.domain_opt.as_deref(), AuthField::Domain),
        ("Password", auth.password_opt.as_deref(), AuthField::Password),
    ];
    let mut first = true;
    for (label, value, which) in fields {
        let Some(value) = value else { continue };
        let input = if which == AuthField::Password {
            widget::secure_input(label, value, None, true)
        } else {
            widget::text_input(label, value)
        };
        let mut input = input
            .on_input(move |s| Message::Op(Event::AuthInput(which, s)))
            .on_submit(move |_| confirm())
            .width(Length::Fill);
        if std::mem::take(&mut first) {
            input = input.id(input_id.clone());
        }
        col = col.push(input);
    }
    if let Some(remember) = auth.remember_opt {
        col = col.push(
            widget::checkbox(remember)
                .label("Remember password")
                .on_toggle(|on| Message::Op(Event::AuthRemember(on))),
        );
    }
    let mut actions = widget::row::with_capacity(4).spacing(space.space_xs).align_y(Alignment::Center);
    if auth.anonymous_opt.is_some() {
        actions = actions.push(widget::button::text("Connect Anonymously").on_press(Message::Op(Event::AuthAnonymous)));
    }
    actions = actions
        .push(widget::space::horizontal())
        .push(widget::button::standard("Cancel").on_press(Message::Op(Event::DialogCancel)))
        .push(widget::button::suggested("Connect").on_press(confirm()));
    col.push(actions).into()
}

/// A dialog's card without inner padding (the content brings its own
/// header bar and margins, as an AdwDialog's).
pub fn dialog_card_bare<'a>(content: Element<'a, Message>, width: f32) -> Element<'a, Message> {
    card(content, width, 0.0)
}

/// Standard padded dialog card for modal confirmations (e.g. chooser overwrite).
pub fn dialog_card_public<'a>(content: Element<'a, Message>, width: f32) -> Element<'a, Message> {
    card(content, width, 20.0)
}

fn dialog_card<'a>(content: Element<'a, Message>, width: f32) -> Element<'a, Message> {
    card(content, width, 20.0)
}

fn card<'a>(content: Element<'a, Message>, width: f32, padding: f32) -> Element<'a, Message> {
    widget::container(content)
        .padding(padding)
        .width(Length::Fixed(width))
        .class(cosmic::style::Container::Custom(Box::new(|t: &cosmic::Theme| {
            let c = t.cosmic();
            let dark = c.is_dark;
            // 100% opaque macOS Tahoe inspector/dialog surface (zero text bleed-through).
            let bg = if dark {
                Color::from_rgb8(0x23, 0x26, 0x2E)
            } else {
                Color::from_rgb8(0xFA, 0xFB, 0xFD)
            };
            let edge = if dark {
                Color::from_rgba(1.0, 1.0, 1.0, 0.16)
            } else {
                Color::from_rgba(0.059, 0.090, 0.165, 0.14)
            };
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(bg)),
                text_color: Some(c.on_bg_color().into()),
                icon_color: Some(c.on_bg_color().into()),
                border: Border {
                    radius: lume_ui::tokens::RADIUS_DIALOG.into(),
                    width: 1.0,
                    color: edge,
                },
                // The shadow is the popups' (float::shadowed), around the card.
                ..Default::default()
            }
        })))
        .into()
}

fn affected_by(op: &Operation, selection: &OperationSelection) -> Affected {
    let mut affected = Affected::default();
    match op {
        Operation::Copy { to, .. }
        | Operation::Compress { to, .. }
        | Operation::Extract { to, .. } => {
            affected.push_dir(to.clone());
        }
        Operation::Move { paths, to, .. } => {
            affected.push_dir(to.clone());
            for path in paths {
                affected.push_parent(path);
            }
            affected.recents = true;
        }
        Operation::Delete { paths } => {
            affected.trash = true;
            affected.recents = true;
            for path in paths {
                affected.push_parent(path);
            }
        }
        Operation::PermanentlyDelete { paths } => {
            affected.recents = true;
            for path in paths {
                affected.push_parent(path);
            }
        }
        Operation::DeleteTrash { .. } | Operation::EmptyTrash => {
            affected.trash = true;
        }
        Operation::Restore { items } => {
            affected.trash = true;
            for item in items {
                affected.push_parent(&item.original_path);
            }
        }
        Operation::Rename { from, to } => {
            affected.push_parent(from);
            affected.push_parent(to);
            affected.recents = true;
        }
        Operation::NewFolder { path }
        | Operation::NewFile { path }
        | Operation::SetExecutableAndLaunch { path }
        | Operation::SetPermissions { path, .. } => {
            affected.push_parent(path);
        }
        Operation::RemoveFromRecents { .. } => {
            affected.recents = true;
        }
    }
    for path in &selection.selected {
        affected.push_parent(path);
    }
    affected
}

/// Computes a non-conflicting destination path for copying `template` into
/// `dir`: uses the template's file name if free, otherwise `"Name (2).ext"`,
/// `"Name (3).ext"`, and so on.
fn unique_template_path(dir: &Path, template: &Path) -> Option<PathBuf> {
    let file_name = template.file_name()?.to_string_lossy();
    let candidate = dir.join(file_name.as_ref());
    if candidate.symlink_metadata().is_err() {
        return Some(candidate);
    }

    const COMPOUND_EXTS: &[&str] = &[
        ".tar.gz",
        ".tar.bz2",
        ".tar.xz",
        ".tar.zst",
        ".tar.lz",
        ".tar.lzma",
    ];
    let (stem, ext) = COMPOUND_EXTS
        .iter()
        .find_map(|&suffix| {
            let s = file_name.strip_suffix(suffix)?;
            (!s.is_empty()).then_some((s, Some(&suffix[1..])))
        })
        .unwrap_or_else(|| match file_name.rsplit_once('.') {
            Some((s, e)) if !s.is_empty() && !e.is_empty() => (s, Some(e)),
            _ => (file_name.as_ref(), None),
        });

    for n in 2_u64.. {
        let name = match ext {
            Some(ext) => format!("{stem} ({n}).{ext}"),
            None => format!("{stem} ({n})"),
        };
        let path = dir.join(&name);
        if path.symlink_metadata().is_err() {
            return Some(path);
        }
    }
    None
}

/// Where the Finder's Duplicate puts a copy of `from`: beside it, as
/// "name copy.ext", then "name copy 2.ext"… (a folder's or an extensionless
/// name: "name copy"; the extension taken is the last one).
pub fn duplicate_path(from: &Path, exists: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    let dir = from.parent()?;
    let name = from.file_name()?.to_string_lossy().into_owned();
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !e.is_empty() && !from.is_dir() => (s.to_owned(), Some(e.to_owned())),
        _ => (name.clone(), None),
    };
    (1_u64..).map(|n| {
        let copy = if n == 1 { format!("{stem} copy") } else { format!("{stem} copy {n}") };
        dir.join(match &ext {
            Some(ext) => format!("{copy}.{ext}"),
            None => copy,
        })
    })
    .find(|p| !exists(p))
}

/// The Finder's Make Alias beside `from`: "name alias", then "name alias
/// 2"… (the whole name, extension and all, as the Finder names them).
pub fn alias_path(from: &Path, exists: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    let dir = from.parent()?;
    // The name as it is, bytes and all (not every name is UTF-8).
    let name = from.file_name()?;
    (1_u64..)
        .map(|n| {
            let mut alias = name.to_os_string();
            alias.push(if n == 1 { " alias".to_string() } else { format!(" alias {n}") });
            dir.join(alias)
        })
        .find(|p| !exists(p))
}

/// The Finder's archive for Compress, in `dir`: "name.zip" for one item
/// (its whole name, extension and all), "Archive.zip" for several; then
/// "… 2.zip", "… 3.zip"….
pub fn archive_path(dir: &Path, paths: &[PathBuf], exists: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    let base = match paths {
        [one] => one.file_name()?.to_string_lossy().into_owned(),
        [] => return None,
        _ => "Archive".to_owned(),
    };
    (1_u64..)
        .map(|n| dir.join(if n == 1 { format!("{base}.zip") } else { format!("{base} {n}.zip") }))
        .find(|p| !exists(p))
}

#[cfg(test)]
mod finder_names {
    use super::*;

    #[test]
    fn a_duplicate_is_named_as_the_finder_names_it() {
        let taken = |p: &Path| ["/d/Report copy.pdf"].iter().any(|t| Path::new(t) == p);
        assert_eq!(duplicate_path(Path::new("/d/Notes.txt"), |_| false), Some(PathBuf::from("/d/Notes copy.txt")));
        assert_eq!(duplicate_path(Path::new("/d/Report.pdf"), taken), Some(PathBuf::from("/d/Report copy 2.pdf")));
        assert_eq!(duplicate_path(Path::new("/d/Makefile"), |_| false), Some(PathBuf::from("/d/Makefile copy")));
        assert_eq!(duplicate_path(Path::new("/d/.bashrc"), |_| false), Some(PathBuf::from("/d/.bashrc copy")));
        assert_eq!(
            duplicate_path(Path::new("/d/a.tar.gz"), |_| false),
            Some(PathBuf::from("/d/a.tar copy.gz"))
        );
    }

    #[test]
    fn an_alias_is_named_as_the_finder_names_it() {
        let taken = |p: &Path| p == Path::new("/d/Notes.txt alias");
        assert_eq!(alias_path(Path::new("/d/Notes.txt"), |_| false), Some(PathBuf::from("/d/Notes.txt alias")));
        assert_eq!(alias_path(Path::new("/d/Notes.txt"), taken), Some(PathBuf::from("/d/Notes.txt alias 2")));
        // A name that is not UTF-8 keeps its bytes.
        use std::os::unix::ffi::OsStrExt;
        let odd = Path::new("/d").join(std::ffi::OsStr::from_bytes(b"caf\xe9"));
        let alias = alias_path(&odd, |_| false).unwrap();
        assert_eq!(alias.file_name().unwrap().as_bytes(), b"caf\xe9 alias");
    }

    #[test]
    fn an_archive_is_named_as_the_finder_names_it() {
        let dir = Path::new("/d");
        let one = [PathBuf::from("/d/Photo.jpg")];
        let many = [PathBuf::from("/d/a"), PathBuf::from("/d/b")];
        assert_eq!(archive_path(dir, &one, |_| false), Some(PathBuf::from("/d/Photo.jpg.zip")));
        assert_eq!(archive_path(dir, &many, |_| false), Some(PathBuf::from("/d/Archive.zip")));
        let taken = |p: &Path| p == Path::new("/d/Archive.zip");
        assert_eq!(archive_path(dir, &many, taken), Some(PathBuf::from("/d/Archive 2.zip")));
        assert_eq!(archive_path(dir, &[], |_| false), None);
    }

    #[test]
    fn close_blocking_op_classification_matches_transfer_and_delete_ops() {
        let p = PathBuf::from("/tmp/a");
        let d = PathBuf::from("/tmp/b");
        assert!(is_close_blocking_op(&Operation::Copy { paths: vec![p.clone()], to: d.clone() }));
        assert!(is_close_blocking_op(&Operation::Move {
            paths: vec![p.clone()],
            to: d.clone(),
            cross_device_copy: true,
        }));
        assert!(is_close_blocking_op(&Operation::Compress {
            paths: vec![p.clone()],
            to: d.clone(),
            archive_type: cosmic_files::app::ArchiveType::Zip,
            password: None,
        }));
        assert!(is_close_blocking_op(&Operation::Extract {
            paths: Box::new([p.clone()]),
            to: d.clone(),
            password: None,
        }));
        assert!(is_close_blocking_op(&Operation::Delete { paths: vec![p.clone()] }));
        assert!(is_close_blocking_op(&Operation::PermanentlyDelete { paths: Box::new([p.clone()]) }));
        assert!(is_close_blocking_op(&Operation::DeleteTrash { items: Vec::new() }));
        assert!(is_close_blocking_op(&Operation::EmptyTrash));
        assert!(is_close_blocking_op(&Operation::Restore { items: Vec::new() }));

        assert!(!is_close_blocking_op(&Operation::NewFolder { path: p.clone() }));
        assert!(!is_close_blocking_op(&Operation::NewFile { path: p.clone() }));
        assert!(!is_close_blocking_op(&Operation::Rename { from: p.clone(), to: d }));
        assert!(!is_close_blocking_op(&Operation::SetPermissions { path: p.clone(), mode: 0o644 }));
        assert!(!is_close_blocking_op(&Operation::RemoveFromRecents { paths: Box::new([p]) }));
    }

    #[test]
    fn close_while_busy_dialog_deduplicates_and_cancel_all_cancels_pending_controllers() {
        let mut ops = Ops::new();
        assert!(!ops.has_close_blocking_operations());

        let ctrl_copy = Controller::default();
        let ctrl_mkdir = Controller::default();
        ops.insert_test_op(
            1,
            Operation::Copy {
                paths: vec![PathBuf::from("/tmp/src")],
                to: PathBuf::from("/tmp/dst"),
            },
            ctrl_copy.clone(),
            0.4,
        );
        ops.insert_test_op(
            2,
            Operation::NewFolder { path: PathBuf::from("/tmp/new") },
            ctrl_mkdir.clone(),
            0.0,
        );
        assert_eq!(ops.close_blocking_count(), 1);
        assert!(ops.has_close_blocking_operations());

        ops.open_close_while_busy();
        ops.open_close_while_busy();
        assert!(ops.front_is_close_while_busy());
        assert_eq!(ops.dialogs.len(), 1);

        let _ = ops.cancel_all_operations();
        assert!(ctrl_copy.is_cancelled());
        assert!(ctrl_mkdir.is_cancelled());
        assert!(!ops.front_is_close_while_busy());

        // Completing a cancelled op must report `errored: false`.
        let (_, done) = ops.update(Event::Error(1, "Cancelled".into(), false));
        let done = done.expect("completion info");
        assert!(!done.errored);
        assert!(!ops.has_close_blocking_operations());
    }

    #[test]
    fn close_notice_rows_and_progress_signature_track_cancelling_wait_and_stall() {
        use cosmic_files::operation::ControllerPhase;

        let mut ops = Ops::new();
        let ctrl = Controller::default();
        ops.insert_test_op(
            7,
            Operation::Move {
                paths: vec![PathBuf::from("/tmp/src/photo.jpg")],
                to: PathBuf::from("/tmp/usb"),
                cross_device_copy: false,
            },
            ctrl.clone(),
            0.40,
        );

        assert_eq!(ops.visible_rows(), (1, 0));
        let sig0 = ops.close_blocking_progress_signature();
        assert_eq!(sig0, vec![(7, 0.0_f32.to_bits(), 0, 0)]);

        // Tiny progress increment (< 0.005 UI bar delta) still changes signature.
        ctrl.set_progress(0.0001);
        let sig1 = ops.close_blocking_progress_signature();
        assert_ne!(sig0, sig1);

        // Controller activity bump (e.g. synced file or rollback step) changes
        // signature even while the progress bar is completely static.
        ctrl.bump_activity();
        let sig2 = ops.close_blocking_progress_signature();
        assert_ne!(sig1, sig2);

        // Defect 2: `Syncing` enables the 60 s slow-phase threshold while
        // keeping the normal text with percentage & folder names (never "Finishing…"
        // mid-copy at 40%); `RollingBack` displays "Restoring files…"; only
        // `ControllerState::Finishing` displays "Finishing…".
        assert!(!ops.has_slow_phase_operation());
        ctrl.set_phase(ControllerPhase::Syncing);
        assert!(ops.has_slow_phase_operation());
        let op_ref = &ops.pending.get(&7).unwrap().operation;
        let sync_text = pending_op_text(op_ref, 0.40, &ctrl);
        let sync_plain = sync_text.replace(['\u{2068}', '\u{2069}'], "");
        assert_ne!(sync_text, "Finishing…", "Syncing at 40% must NOT say Finishing…");
        assert_eq!(sync_text, op_ref.pending_text(0.40, ctrl.state()));
        assert!(sync_plain.contains("40%"), "Syncing must keep percentage, got: {sync_plain}");
        assert!(sync_plain.contains("src") && sync_plain.contains("usb"), "Syncing must keep names, got: {sync_plain}");

        ctrl.set_phase(ControllerPhase::RollingBack);
        assert!(ops.has_slow_phase_operation());
        assert_eq!(pending_op_text(op_ref, 0.40, &ctrl), "Restoring files…");

        ops.set_close_notice(CloseNotice::Cancelling { stalled: false });
        assert_eq!(ops.visible_rows(), (1, 1));

        // Defect 3: while cancelling to close, starting new operations is refused
        // with a deduplicated one-line notice (never silent).
        let _ = ops.start(Operation::Copy {
            paths: vec![PathBuf::from("/tmp/new_src")],
            to: PathBuf::from("/tmp/new_dst"),
        });
        let _ = ops.start(Operation::Copy {
            paths: vec![PathBuf::from("/tmp/new_src2")],
            to: PathBuf::from("/tmp/new_dst2"),
        });
        assert_eq!(ops.pending.len(), 1, "new op must be refused during CancellingToClose");
        assert_eq!(ops.errors.len(), 1, "refusal notice should appear once (deduplicated)");
        assert_eq!(ops.errors[0].1, CANCELLING_REFUSAL_NOTICE);
        ops.errors.clear();

        ops.set_close_notice(CloseNotice::Cancelling { stalled: true });
        assert_eq!(ops.visible_rows(), (1, 2));

        ops.set_close_notice(CloseNotice::WaitForFinish { stalled: false });
        assert_eq!(ops.visible_rows(), (1, 1));

        ops.set_close_notice(CloseNotice::WaitForFinish { stalled: true });
        assert_eq!(ops.visible_rows(), (1, 2));

        // Defect 2 (round 2): a real error aborting a deferred close produces a
        // persistent error banner (Task::none — no 6 s auto-dismiss timer).
        let (err_task, done) = ops.update(Event::Error(7, "rollback incomplete".into(), true));
        assert!(done.unwrap().errored);
        assert_eq!(ops.errors.len(), 1);
        assert_eq!(ops.errors[0].1, "rollback incomplete");
        assert_eq!(err_task.units(), 0, "error aborting deferred close must not auto-expire");
        assert!(ops.close_blocking_progress_signature().is_empty());

        // Leaving Cancelling mode clears any lingering refusal notice.
        ops.set_close_notice(CloseNotice::Cancelling { stalled: false });
        let _ = ops.refuse_while_cancelling();
        assert!(ops.error_messages().contains(&CANCELLING_REFUSAL_NOTICE));
        ops.set_close_notice(CloseNotice::None);
        assert!(
            !ops.error_messages().contains(&CANCELLING_REFUSAL_NOTICE),
            "refusal notice must clear once Cancelling mode ends"
        );
    }

    #[test]
    fn finishing_phase_reports_finishing_text_ignores_cancel_and_tracks_all_finishing() {
        let mut ops = Ops::new();
        let ctrl1 = Controller::default();
        let ctrl2 = Controller::default();
        let op1 = Operation::Move {
            paths: vec![PathBuf::from("/tmp/src/a")],
            to: PathBuf::from("/tmp/dst"),
            cross_device_copy: false,
        };
        let op2 = Operation::Copy {
            paths: vec![PathBuf::from("/tmp/src/b")],
            to: PathBuf::from("/tmp/dst"),
        };
        ops.insert_test_op(1, op1.clone(), ctrl1.clone(), 0.55);
        ops.insert_test_op(2, op2, ctrl2.clone(), 0.20);

        assert!(!ops.all_close_blocking_finishing());

        ctrl1.set_finishing();
        ctrl1.cancel();
        ctrl1.pause();
        assert!(ctrl1.is_finishing());
        assert!(!ctrl1.is_cancelled());
        assert!(!ctrl1.is_paused());
        assert_eq!(pending_op_text(&op1, 0.55, &ctrl1), "Finishing…");
        assert!(!ops.all_close_blocking_finishing());

        ctrl2.set_finishing();
        assert!(ops.all_close_blocking_finishing());
    }

    #[test]
    fn incomplete_rollback_and_second_cancel_close_errors_stay_persistent() {
        let mut ops = Ops::new();
        let ctrl1 = Controller::default();
        let ctrl2 = Controller::default();
        let op = Operation::Move {
            paths: vec![PathBuf::from("/tmp/src/a.txt")],
            to: PathBuf::from("/tmp/dst"),
            cross_device_copy: false,
        };
        ops.insert_test_op(1, op.clone(), ctrl1, 0.4);
        ops.insert_test_op(2, op.clone(), ctrl2, 0.6);

        // CloseNotice is None (user just clicked Cancel in the progress panel):
        // typed `persistent = true` (from `OperationErrorType::Incomplete`) stays
        // persistent regardless of message text or translation!
        let (task_rb, done_rb) = ops.update(Event::Error(
            1,
            "Operação incompleta — mensagem traduzida sem frases em inglês".into(),
            true,
        ));
        assert!(done_rb.unwrap().errored);
        assert_eq!(task_rb.units(), 0, "typed incomplete error must stay persistent regardless of text");

        // Regular transient error (`persistent = false`) schedules auto-dismiss
        // even if its text happens to mention English words from old matchers.
        let (task_normal, done_normal) = ops.update(Event::Error(
            2,
            "could not be restored (ordinary non-typed error)".into(),
            false,
        ));
        assert!(done_normal.unwrap().errored);
        assert_eq!(
            task_normal.units(),
            1,
            "persistence must be decided by type, not string matching"
        );

        // Defect 4: TWO operations failing after `Cancel & Close`: the first error
        // clears `close_notice` to None, yet the SECOND error from the same
        // `Cancel & Close` batch must ALSO stay persistent (never auto-dismiss in 6 s).
        let ctrl3 = Controller::default();
        let ctrl4 = Controller::default();
        ops.insert_test_op(3, op.clone(), ctrl3.clone(), 0.3);
        ops.insert_test_op(4, op, ctrl4.clone(), 0.5);
        ops.set_close_notice(CloseNotice::Cancelling { stalled: false });
        let _ = ops.cancel_all_operations();
        // Both ops fail with real errors (OperationError::from_err sets Failed).
        ctrl3.set_state(cosmic_files::operation::ControllerState::Failed);
        ctrl4.set_state(cosmic_files::operation::ControllerState::Failed);

        let (t1, d1) = ops.update(Event::Error(3, "Permission denied".into(), false));
        assert!(d1.unwrap().errored);
        assert_eq!(t1.units(), 0, "first error in Cancel & Close must be persistent");
        // App resets close_notice to None after the first error aborts closing.
        ops.set_close_notice(CloseNotice::None);

        let (t2, d2) = ops.update(Event::Error(4, "No space left on device".into(), false));
        assert!(d2.unwrap().errored);
        assert_eq!(
            t2.units(),
            0,
            "Defect 4: second error from the same Cancel & Close batch must ALSO be persistent"
        );
    }
}
