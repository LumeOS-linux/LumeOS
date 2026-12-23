// SPDX-License-Identifier: GPL-3.0-or-later
//! Software Update page: macOS/COSMIC-style native update center backed by
//! `lume_settings_core::updates`.
//!
//! Zero UI blocking on open: immediately loads the cached report and checks
//! privileged helper availability on a background thread. Live checks run
//! asynchronously, and privileged updates run detached via `systemd-run` inside
//! `/usr/lib/lumeos/lume-update-helper` while this page streams the log.

use std::sync::atomic::{AtomicBool, Ordering};

use cosmic::Element;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Border, Color, Length, Padding, Subscription, Task};
use cosmic::widget;
use lume_settings_core::shell_ipc;
use lume_settings_core::updates::{self, ApplyOptions, ApplyResult, UpdateItem, UpdateReport};
use lume_ui::symbol::{sym, symbol};
use lume_ui::text::{self, Style};

use super::Ctx;
use crate::look::Look;
use crate::widgets::{self, line_least, nevoa};
use crate::widgets::{
    RADIUS_CTL, RADIUS_GROUP, WEIGHT_ROW, WEIGHT_TITLE, accent_button, card, card_raw, fill, group,
    group_flush, page, row, small_button, switch_row,
};

static PENDING_CHECK: AtomicBool = AtomicBool::new(false);

/// Requests an immediate asynchronous check the next time the Updates page
/// is constructed or shown (used by `lume-settings updates/check`).
pub fn request_check() {
    PENDING_CHECK.store(true, Ordering::Relaxed);
}

fn take_pending_check() -> bool {
    PENDING_CHECK.swap(false, Ordering::Relaxed)
}

const COLLAPSE_THRESHOLD: usize = 6;
const LOG_PREVIEW_MAX_CHARS: usize = 12_000;

const READ_ONLY: &str =
    "Read-only mode — system installation of /usr/lib/lumeos/lume-update-helper is required to install updates from Settings.";
const MAY_DIFFER: &str = "Package versions are synchronized when installing and may differ from the preview list.";
const SNAPPER: &str =
    "Btrfs Snapper protection active (config: root) — upgrades abort automatically if the pre-snapshot fails.";

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum ApplyJobKind {
    Start { include_firmware: bool },
    Attach,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ApplyJob {
    epoch: u64,
    kind: ApplyJobKind,
}

#[derive(Debug, Clone)]
pub struct InitialState {
    report: Option<UpdateReport>,
    can_apply: bool,
    unit_active: bool,
}

pub struct Page {
    report: UpdateReport,
    cache_loaded: bool,
    /// True only when `/usr/lib/lumeos/lume-update-helper` exists with safe
    /// root ownership and permissions. When false, "Update All" is hidden.
    can_apply: bool,
    checking: bool,
    apply_epoch: u64,
    active_job: Option<ApplyJob>,
    /// The shell was asked for its card, and has not said yet whether it opens it.
    asking: bool,
    confirm_reboot: bool,
    rebooting: bool,
    include_firmware: bool,
    system_expanded: bool,
    flatpak_expanded: bool,
    log_expanded: bool,
    /// Pre-truncated log preview updated only when lines arrive or apply completes
    /// so `view()` performs zero per-frame allocations.
    log_preview: String,
    last_line: String,
    last_apply: Option<ApplyResult>,
    error: Option<String>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    StateLoaded(Box<InitialState>),
    CheckNow,
    CheckDone(Box<UpdateReport>, bool),
    UpdateAll,
    ApplyLine(String),
    ApplyDone(Box<ApplyResult>),
    ToggleSystem,
    ToggleFlatpak,
    ToggleLog,
    ToggleIncludeFirmware(bool),
    AskRestart,
    /// Whether the shell asks: with its card, which says what is unsaved. It may say so late, after
    /// the page asked.
    ShellAsks(bool),
    CancelRestart,
    ConfirmRestart,
    RestartResult(Result<(), String>),
}

fn load_state_task() -> Task<Msg> {
    Task::future(async {
        let state = tokio::task::spawn_blocking(|| InitialState {
            report: updates::load_cached_report(),
            can_apply: updates::privileged_helper_available(),
            unit_active: updates::is_update_unit_active(),
        })
        .await
        .unwrap_or(InitialState {
            report: None,
            can_apply: false,
            unit_active: false,
        });
        Msg::StateLoaded(Box::new(state))
    })
}

fn check_updates_task() -> Task<Msg> {
    Task::future(async {
        let (report, can_apply) = tokio::task::spawn_blocking(|| {
            (updates::check_updates(), updates::privileged_helper_available())
        })
        .await
        .unwrap_or_else(|_| (UpdateReport::default(), false));
        Msg::CheckDone(Box::new(report), can_apply)
    })
}

fn apply_stream(kind: ApplyJobKind) -> impl cosmic::iced::futures::Stream<Item = Msg> {
    cosmic::iced::stream::channel(32, async move |mut out| {
        use cosmic::iced::futures::SinkExt;
        enum Ev {
            Line(String),
            Done(ApplyResult),
        }
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Ev>();
        std::thread::spawn(move || {
            let res = match kind {
                ApplyJobKind::Start { include_firmware } => {
                    updates::apply_updates_streaming(ApplyOptions { include_firmware }, |line| {
                        let _ = tx.send(Ev::Line(line.to_string()));
                    })
                }
                ApplyJobKind::Attach => updates::attach_active_update_streaming(|line| {
                    let _ = tx.send(Ev::Line(line.to_string()));
                }),
            };
            let _ = tx.send(Ev::Done(res));
        });
        while let Some(ev) = rx.recv().await {
            let msg = match ev {
                Ev::Line(l) => Msg::ApplyLine(l),
                Ev::Done(r) => Msg::ApplyDone(Box::new(r)),
            };
            if out.send(msg).await.is_err() {
                break;
            }
        }
        std::future::pending().await
    })
}

fn ask_restart_task() -> Task<Msg> {
    use cosmic::iced::futures::{StreamExt, channel::mpsc, stream};
    let asked = stream::once(async {
        let (tx, rx) = mpsc::unbounded();
        std::thread::spawn(move || {
            shell_ipc::ask_restart(|asks| {
                let _ = tx.unbounded_send(Msg::ShellAsks(asks));
            })
        });
        rx
    });
    Task::stream(asked.flatten())
}

fn reboot_task() -> Task<Msg> {
    Task::future(async {
        let res = tokio::task::spawn_blocking(updates::reboot_system)
            .await
            .unwrap_or_else(|e| Err(format!("Restart task failed: {e}")));
        Msg::RestartResult(res)
    })
}

/// What is asked before a restart.
const RESTART_NOW: (&str, &str) = ("Restart now?", "Open apps will close and any unsaved work may be lost.");

impl Page {
    pub fn new(_ctx: &Ctx) -> (Page, Task<Msg>) {
        let start_check = take_pending_check();
        let page = Page {
            report: UpdateReport::default(),
            cache_loaded: false,
            can_apply: false,
            checking: start_check,
            apply_epoch: 0,
            active_job: None,
            asking: false,
            confirm_reboot: false,
            rebooting: false,
            include_firmware: false,
            system_expanded: false,
            flatpak_expanded: false,
            log_expanded: false,
            log_preview: String::new(),
            last_line: String::new(),
            last_apply: None,
            error: None,
        };
        let task = if start_check {
            Task::batch([load_state_task(), check_updates_task()])
        } else {
            load_state_task()
        };
        (page, task)
    }

    pub fn shown(&mut self, _ctx: &Ctx) -> Task<Msg> {
        self.confirm_reboot = false;
        if take_pending_check() && !self.checking && self.active_job.is_none() {
            self.checking = true;
            self.error = None;
            return check_updates_task();
        }
        if !self.checking && self.active_job.is_none() {
            return load_state_task();
        }
        Task::none()
    }

    fn applying(&self) -> bool {
        self.active_job.is_some()
    }

    pub fn update(&mut self, msg: Msg, _ctx: &mut Ctx) -> Task<Msg> {
        match msg {
            Msg::StateLoaded(state) => {
                self.cache_loaded = true;
                self.can_apply = state.can_apply;
                if let Some(r) = state.report {
                    if !self.report.has_checked() || r.checked_at >= self.report.checked_at {
                        self.system_expanded = r.system.len() <= COLLAPSE_THRESHOLD;
                        self.flatpak_expanded = r.flatpak.len() <= COLLAPSE_THRESHOLD;
                        self.report = r;
                    }
                }
                if state.unit_active && self.active_job.is_none() {
                    self.apply_epoch = self.apply_epoch.wrapping_add(1);
                    self.log_preview.clear();
                    self.last_line = "Attaching to running background update…".to_string();
                    self.last_apply = None;
                    self.active_job = Some(ApplyJob {
                        epoch: self.apply_epoch,
                        kind: ApplyJobKind::Attach,
                    });
                }
            }
            Msg::CheckNow => {
                if self.checking || self.applying() {
                    return Task::none();
                }
                self.checking = true;
                self.confirm_reboot = false;
                self.error = None;
                return check_updates_task();
            }
            Msg::CheckDone(report, can_apply) => {
                self.checking = false;
                self.cache_loaded = true;
                self.can_apply = can_apply;
                self.system_expanded = report.system.len() <= COLLAPSE_THRESHOLD;
                self.flatpak_expanded = report.flatpak.len() <= COLLAPSE_THRESHOLD;
                self.report = *report;
            }
            Msg::UpdateAll => {
                if !self.can_apply || self.checking || self.applying() || self.report.total_count() == 0 {
                    return Task::none();
                }
                self.confirm_reboot = false;
                self.error = None;
                self.last_apply = None;
                self.log_expanded = false;
                self.log_preview.clear();
                self.last_line.clear();
                self.apply_epoch = self.apply_epoch.wrapping_add(1);
                let include_firmware = self.include_firmware && !self.report.firmware.is_empty();
                self.active_job = Some(ApplyJob {
                    epoch: self.apply_epoch,
                    kind: ApplyJobKind::Start { include_firmware },
                });
            }
            Msg::ApplyLine(line) => {
                if !line.starts_with("LUME_") && !line.trim().is_empty() {
                    self.last_line = line.clone();
                }
                append_log_preview(&mut self.log_preview, &line);
            }
            Msg::ApplyDone(res) => {
                self.active_job = None;
                let res = *res;
                self.log_preview = truncate_log(&res.log);
                if let Some(ref fresh) = res.report {
                    self.system_expanded = fresh.system.len() <= COLLAPSE_THRESHOLD;
                    self.flatpak_expanded = fresh.flatpak.len() <= COLLAPSE_THRESHOLD;
                    self.report = fresh.clone();
                }
                if !res.success {
                    self.log_expanded = true;
                }
                self.last_apply = Some(res);
            }
            Msg::ToggleSystem => self.system_expanded = !self.system_expanded,
            Msg::ToggleFlatpak => self.flatpak_expanded = !self.flatpak_expanded,
            Msg::ToggleLog => self.log_expanded = !self.log_expanded,
            Msg::ToggleIncludeFirmware(v) => self.include_firmware = v,
            Msg::AskRestart => {
                if !self.asking && !self.rebooting && !self.applying() {
                    self.asking = true;
                    return ask_restart_task();
                }
            }
            Msg::ShellAsks(asks) => {
                // A «no» counts only while it is waited for: with two requests to a bar that hung, the
                // late «yes» to the first has the card open by the time the second gives up.
                if asks {
                    self.confirm_reboot = false;
                } else if self.asking {
                    self.confirm_reboot = !self.rebooting && !self.applying();
                }
                self.asking = false;
            }
            Msg::CancelRestart => {
                self.confirm_reboot = false;
            }
            Msg::ConfirmRestart => {
                if self.rebooting || self.applying() {
                    return Task::none();
                }
                self.confirm_reboot = false;
                self.rebooting = true;
                self.error = None;
                return reboot_task();
            }
            Msg::RestartResult(res) => {
                self.rebooting = false;
                if let Err(e) = res {
                    self.error = Some(e);
                }
            }
        }
        Task::none()
    }

    pub fn view<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;
        let mut blocks: Vec<Element<'a, Msg>> = Vec::with_capacity(8);

        blocks.push(self.status_card(look));

        if self.report.reboot_required {
            blocks.push(self.reboot_banner(look));
        }

        if let Some(err) = &self.error {
            blocks.push(self.notice_card("Action failed", err.as_str(), true, look));
        }

        if !self.report.warnings.is_empty() {
            let joined = self.report.warnings.join("\n");
            blocks.push(self.notice_card("Check notes", joined, false, look));
        }

        if self.applying() || self.last_apply.is_some() {
            blocks.push(self.apply_feedback_card(look));
        }

        let mut first_group = true;
        if !self.report.lumeos.is_empty() {
            blocks.push(self.category_section(
                first_group,
                "LumeOS",
                &self.report.lumeos,
                true,
                None,
                look,
            ));
            first_group = false;
        }

        if !self.report.system.is_empty() {
            blocks.push(self.category_section(
                first_group,
                "System",
                &self.report.system,
                self.system_expanded,
                Some(Msg::ToggleSystem),
                look,
            ));
            first_group = false;
        }

        if !self.report.flatpak.is_empty() {
            blocks.push(self.category_section(
                first_group,
                "Apps (Flatpak)",
                &self.report.flatpak,
                self.flatpak_expanded,
                Some(Msg::ToggleFlatpak),
                look,
            ));
            first_group = false;
        }

        if !self.report.firmware.is_empty() {
            blocks.push(self.firmware_section(first_group, look));
        }

        blocks.push(widget::Space::new().height(Length::Fixed(8.0)).into());
        page(blocks)
    }

    pub fn subscription(&self) -> Subscription<Msg> {
        match &self.active_job {
            Some(job) => Subscription::run_with(job.clone(), |j| apply_stream(j.kind.clone())),
            None => Subscription::none(),
        }
    }

    fn status_card<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let total = self.report.total_count();
        let applying = self.applying();
        let busy = self.checking || applying;
        let incomplete_zero = self.report.check_incomplete && total == 0;

        let (badge_sym, badge_bg, badge_fg) = if busy {
            (sym::ARROW_CLOCKWISE, look.palette.glyph_bg, look.accent)
        } else if incomplete_zero {
            (
                sym::EXCLAMATIONMARK_TRIANGLE,
                Color { a: 0.14, ..look.palette.danger },
                look.palette.danger,
            )
        } else if total > 0 {
            (sym::ARROW_DOWN_CIRCLE, look.palette.accent_soft, look.accent)
        } else if self.report.is_up_to_date() {
            (
                sym::CHECKMARK,
                Color { a: 0.16, ..look.palette.success },
                look.palette.success,
            )
        } else {
            (sym::ARROW_DOWN_CIRCLE, look.palette.glyph_bg, look.fg_subtle)
        };
        let (badge_bg, badge_fg) = if nevoa() {
            let (p, c) = (&look.palette, &look.palette.control);
            if busy {
                (c.fill, p.on_soft_icon(p.accent, c.fill))
            } else if incomplete_zero {
                (c.danger_soft, p.on_soft_icon(p.danger, c.danger_soft))
            } else if total > 0 {
                (c.chosen, p.on_soft_icon(p.accent, c.chosen))
            } else if self.report.is_up_to_date() {
                (c.success_soft, p.on_soft_icon(p.success, c.success_soft))
            } else {
                (c.fill, p.fg_subtle)
            }
        } else {
            (badge_bg, badge_fg)
        };
        let badge_radius = if nevoa() { RADIUS_CTL } else { 12.0 };

        let badge = widget::container(
            symbol(badge_sym, 21.0, WEIGHT_TITLE).class(cosmic::style::Text::Color(badge_fg)),
        )
        .width(Length::Fixed(44.0))
        .height(Length::Fixed(44.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(badge_bg)),
                border: Border { radius: badge_radius.into(), ..Default::default() },
                ..Default::default()
            }
        })));

        let headline = if applying {
            "Installing updates…".to_string()
        } else if self.checking {
            "Checking for updates…".to_string()
        } else if !self.report.has_checked() {
            if self.cache_loaded {
                "Software Update".to_string()
            } else {
                "Loading update status…".to_string()
            }
        } else if incomplete_zero {
            if self.report.failed_backends.iter().any(|b| b == "system") {
                "Couldn't check system packages".to_string()
            } else {
                "Update check incomplete".to_string()
            }
        } else if total == 0 {
            "Your system is up to date".to_string()
        } else if total == 1 {
            "1 update available".to_string()
        } else {
            format!("{total} updates available")
        };

        let subtitle = if applying {
            "Updates run in a detached system service; closing Settings will not interrupt installation.".to_string()
        } else if self.checking {
            "Scanning system packages, Flatpak apps, and firmware (read-only).".to_string()
        } else if !self.report.has_checked() {
            "Check for LumeOS, system, Flatpak, and firmware updates.".to_string()
        } else {
            let rel = updates::format_checked_relative(&self.report.checked_at, updates::now_unix_secs());
            if self.report.check_incomplete {
                format!("Last checked: {rel} · Some update sources failed to respond")
            } else if !self.report.backend.is_empty() && self.report.backend != "unknown" {
                format!("Last checked: {rel} · {}", self.report.backend)
            } else {
                format!("Last checked: {rel}")
            }
        };

        let copy = widget::column::with_children(vec![
            text::emphasized(headline, Style::Title3)
                .class(cosmic::style::Text::Color(look.fg))
                .into(),
            text::callout(subtitle)
                .class(cosmic::style::Text::Color(look.fg_subtle))
                .into(),
        ])
        .spacing(3)
        .width(Length::Fill);

        let mut action_btns: Vec<Element<'a, Msg>> = vec![small_button(
            if self.checking { "Checking…" } else { "Check Now" },
            (!busy).then_some(Msg::CheckNow),
            look,
        )];
        // S1: Hide "Update All" completely unless the root-owned fixed system
        // helper `/usr/lib/lumeos/lume-update-helper` is installed.
        if self.can_apply {
            action_btns.push(accent_button(
                if applying { "Updating…" } else { "Update All" },
                (!busy && total > 0).then_some(Msg::UpdateAll),
                look,
            ));
        }

        let actions = widget::row::with_children(action_btns)
            .spacing(8)
            .align_y(Alignment::Center);

        let header = widget::row::with_children(vec![badge.into(), widgets::words(copy), actions.into()])
            .spacing(14)
            .align_y(Alignment::Center)
            .width(Length::Fill);

        if nevoa() {
            return self.status_lines(header.into(), total, look);
        }

        let mut col = widget::column::with_capacity(5).spacing(10).push(header);

        if self.cache_loaded && !self.can_apply {
            col = col.push(fill(look.row_divider, Length::Fill, 1));
            let info_icon = symbol(sym::INFO_CIRCLE, 13.0, WEIGHT_ROW)
                .class(cosmic::style::Text::Color(look.fg_subtle));
            let note = text::subheadline(READ_ONLY)
            .class(cosmic::style::Text::Color(look.fg_subtle));
            col = col.push(
                widget::row::with_children(vec![info_icon.into(), note.into()])
                    .spacing(8)
                    .align_y(Alignment::Center),
            );
        } else if self.can_apply && total > 0 && !applying {
            col = col.push(fill(look.row_divider, Length::Fill, 1));
            let note = text::subheadline(MAY_DIFFER)
            .class(cosmic::style::Text::Color(look.fg_subtle));
            col = col.push(note);
        }

        if self.report.snapper_available {
            col = col.push(fill(look.row_divider, Length::Fill, 1));
            let shield = symbol(sym::LOCK_SHIELD, 13.0, WEIGHT_ROW)
                .class(cosmic::style::Text::Color(look.palette.success));
            let note = text::subheadline(SNAPPER)
            .class(cosmic::style::Text::Color(look.fg_subtle));
            col = col.push(
                widget::row::with_children(vec![shield.into(), note.into()])
                    .spacing(8)
                    .align_y(Alignment::Center),
            );
        }

        card_raw(
            widget::container(col)
                .padding(Padding { top: 14.0, bottom: 14.0, left: 0.0, right: 0.0 })
                .width(Length::Fill),
            look,
        )
    }

    /// The question of the restart over the page, in the new look.
    pub fn modal_overlay<'a>(&'a self, look: &'a Look) -> Option<Element<'a, Msg>> {
        use lume_ui::shell::button::Kind;
        if !self.modal_open() {
            return None;
        }
        let cancel = self.dismissal();
        let (title, words) = RESTART_NOW;
        let ask = widgets::question(crate::sections::Section::Updates, title, widgets::sheet_says(words, look), look)
            .action(widgets::sheet_button("Cancel", Kind::Neutral, cancel.clone(), look))
            .action(widgets::sheet_button(
                if self.rebooting { "Restarting…" } else { "Confirm Restart" },
                Kind::Primary,
                cancel.is_some().then_some(Msg::ConfirmRestart),
                look,
            ));
        Some(widgets::sheet(ask, cancel, 1.0, look))
    }

    /// A sheet of the page as it is asked for, for a picture of it.
    #[cfg(test)]
    pub(crate) fn stage(&mut self, which: &str) {
        self.confirm_reboot = which == "reiniciar";
    }

    /// What Escape does: the same as Cancel, while it can.
    pub fn dismissal(&self) -> Option<Msg> {
        (!self.rebooting && !self.applying()).then_some(Msg::CancelRestart)
    }

    /// The question is over the page, not in its card.
    pub fn modal_open(&self) -> bool {
        widgets::nevoa() && self.confirm_reboot
    }

    /// What the state's card has, line by line, in the new look.
    fn status_lines<'a>(&'a self, header: Element<'a, Msg>, total: usize, look: &Look) -> Element<'a, Msg> {
        let mut lines = vec![line_least(header, lume_ui::tokens::now().group.row_min_h)];
        if self.cache_loaded && !self.can_apply {
            lines.push(note_line(Some((sym::INFO_CIRCLE, look.fg_subtle)), READ_ONLY, look));
        } else if self.can_apply && total > 0 && !self.applying() {
            lines.push(note_line(None, MAY_DIFFER, look));
        }
        if self.report.snapper_available {
            lines.push(note_line(Some((sym::LOCK_SHIELD, look.palette.success)), SNAPPER, look));
        }
        widgets::card_lines(lines, look)
    }

    fn reboot_banner<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let asks = self.confirm_reboot && !self.modal_open();
        let tint = Color { a: 0.12, ..look.palette.danger };
        let edge = Color { a: 0.34, ..look.palette.danger };
        let icon = symbol(sym::EXCLAMATIONMARK_TRIANGLE, 18.0, WEIGHT_TITLE)
            .class(cosmic::style::Text::Color(look.palette.danger));

        let (title, desc) = if asks {
            RESTART_NOW
        } else {
            (
                "Restart required",
                "A kernel or core update was installed. Restart to boot into the updated system.",
            )
        };

        let copy = widget::column::with_children(vec![
            text::headline(title).class(cosmic::style::Text::Color(look.fg)).into(),
            text::callout(desc).class(cosmic::style::Text::Color(look.fg_subtle)).into(),
        ])
        .spacing(2)
        .width(Length::Fill);

        let busy = self.rebooting || self.applying();
        let controls: Element<'a, Msg> = if asks {
            widget::row::with_children(vec![
                small_button("Cancel", (!busy).then_some(Msg::CancelRestart), look),
                accent_button(
                    if self.rebooting { "Restarting…" } else { "Confirm Restart" },
                    (!busy).then_some(Msg::ConfirmRestart),
                    look,
                ),
            ])
            .spacing(8)
            .align_y(Alignment::Center)
            .into()
        } else {
            accent_button(
                if self.rebooting { "Restarting…" } else { "Restart Now" },
                (!busy && !self.asking).then_some(Msg::AskRestart),
                look,
            )
        };

        let content = widget::row::with_children(vec![icon.into(), copy.into(), controls])
            .spacing(12)
            .align_y(Alignment::Center)
            .width(Length::Fill);

        widget::container(content)
            .padding([12, 15])
            .width(Length::Fill)
            .class(cosmic::style::Container::Custom(Box::new(move |_| {
                cosmic::iced::widget::container::Style {
                    background: Some(Background::Color(tint)),
                    border: Border { radius: RADIUS_GROUP.into(), width: 1.0, color: edge },
                    ..Default::default()
                }
            })))
            .into()
    }

    fn notice_card<'a>(
        &'a self,
        title: &'a str,
        body: impl Into<std::borrow::Cow<'a, str>> + 'a,
        is_error: bool,
        look: &Look,
    ) -> Element<'a, Msg> {
        let color = if is_error { look.palette.danger } else { look.fg_subtle };
        let icon = symbol(
            if is_error { sym::EXCLAMATIONMARK_TRIANGLE } else { sym::INFO_CIRCLE },
            sign_size(),
            WEIGHT_ROW,
        )
        .class(cosmic::style::Text::Color(color));
        let copy = widget::column::with_children(vec![
            text::headline(title).class(cosmic::style::Text::Color(look.fg)).into(),
            text::callout(body).class(cosmic::style::Text::Color(look.fg_subtle)).into(),
        ])
        .spacing(2)
        .width(Length::Fill);
        if nevoa() {
            return told(vec![icon.into(), widgets::words(copy)], None, look);
        }
        let content = widget::row::with_children(vec![icon.into(), copy.into()])
            .spacing(10)
            .align_y(Alignment::Start);
        card_raw(
            widget::container(content)
                .padding(Padding { top: 12.0, bottom: 12.0, left: 0.0, right: 0.0 })
                .width(Length::Fill),
            look,
        )
    }

    fn apply_feedback_card<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        if self.applying() {
            // In the new look the sign is seen in any accent.
            let ink = if nevoa() { crate::widgets::chosen_ink(look) } else { look.accent };
            let icon = symbol(sym::ARROW_CLOCKWISE, sign_size(), WEIGHT_ROW)
                .class(cosmic::style::Text::Color(ink));
            let sub = if self.last_line.is_empty() {
                "Waiting for administrator authentication and starting detached upgrade service."
            } else {
                self.last_line.as_str()
            };
            let toggle_btn = small_button(
                if self.log_expanded { "Hide Log" } else { "Show Log" },
                (!self.log_preview.is_empty()).then_some(Msg::ToggleLog),
                look,
            );
            let parts: Vec<Element<'a, Msg>> = vec![
                icon.into(),
                widgets::words(widget::column::with_children(vec![
                    text::headline("Applying updates…")
                        .class(cosmic::style::Text::Color(look.fg))
                        .into(),
                    text::callout(sub).class(cosmic::style::Text::Color(look.fg_subtle)).into(),
                ])
                .spacing(2)
                .width(Length::Fill)),
                toggle_btn,
            ];
            if nevoa() {
                return told(parts, self.shown_log(), look);
            }
            let head = widget::row::with_children(parts)
                .spacing(10)
                .align_y(Alignment::Center)
                .width(Length::Fill);

            let mut col = widget::column::with_capacity(3).spacing(10).push(head);
            if self.log_expanded && !self.log_preview.is_empty() {
                col = col.push(fill(look.row_divider, Length::Fill, 1));
                col = col.push(log_container(self.log_preview.as_str(), look));
            }
            return card_raw(
                widget::container(col)
                    .padding(Padding { top: 12.0, bottom: 12.0, left: 0.0, right: 0.0 })
                    .width(Length::Fill),
                look,
            );
        }

        let Some(res) = &self.last_apply else {
            return widget::Space::new().height(0).into();
        };

        let status_color = if res.success { look.palette.success } else { look.palette.danger };
        let status_sym = if res.success { sym::CHECKMARK } else { sym::EXCLAMATIONMARK_TRIANGLE };
        let (title, mut sub) = if res.success {
            (
                "Updates installed".to_string(),
                "All requested updates finished cleanly.".to_string(),
            )
        } else {
            updates::classify_apply_failure(res)
        };

        if let (Some(pre), Some(post)) = (&res.snapshot_pre, &res.snapshot_post) {
            sub.push_str(&format!(" Snapper snapshots: #{pre} → #{post}."));
        } else if let Some(pre) = &res.snapshot_pre {
            if res.snapshot_post_failed {
                sub.push_str(&format!(" Snapper pre-snapshot #{pre} created; post-snapshot failed."));
            } else {
                sub.push_str(&format!(" Snapper pre-snapshot: #{pre}."));
            }
        }

        let toggle_btn = small_button(
            if self.log_expanded { "Hide Log" } else { "Show Log" },
            (!self.log_preview.is_empty()).then_some(Msg::ToggleLog),
            look,
        );

        let parts: Vec<Element<'a, Msg>> = vec![
            symbol(status_sym, sign_size(), WEIGHT_TITLE)
                .class(cosmic::style::Text::Color(status_color))
                .into(),
            widgets::words(widget::column::with_children(vec![
                text::headline(title).class(cosmic::style::Text::Color(look.fg)).into(),
                text::callout(sub).class(cosmic::style::Text::Color(look.fg_subtle)).into(),
            ])
            .spacing(2)
            .width(Length::Fill)),
            toggle_btn,
        ];
        if nevoa() {
            return told(parts, self.shown_log(), look);
        }
        let head = widget::row::with_children(parts)
            .spacing(10)
            .align_y(Alignment::Center)
            .width(Length::Fill);

        let mut col = widget::column::with_capacity(3).spacing(10).push(head);

        if self.log_expanded && !self.log_preview.is_empty() {
            col = col.push(fill(look.row_divider, Length::Fill, 1));
            col = col.push(log_container(self.log_preview.as_str(), look));
        }

        card_raw(
            widget::container(col)
                .padding(Padding { top: 12.0, bottom: 12.0, left: 0.0, right: 0.0 })
                .width(Length::Fill),
            look,
        )
    }

    /// The log, while it is open and has something.
    fn shown_log(&self) -> Option<&str> {
        (self.log_expanded && !self.log_preview.is_empty()).then_some(self.log_preview.as_str())
    }

    fn category_section<'a>(
        &'a self,
        first: bool,
        title: &'a str,
        items: &'a [UpdateItem],
        expanded: bool,
        toggle_msg: Option<Msg>,
        look: &Look,
    ) -> Element<'a, Msg> {
        let mut rows: Vec<Element<'a, Msg>> = Vec::new();
        if let Some(msg) = toggle_msg {
            let count_label = if items.len() == 1 {
                "1 package available".to_string()
            } else {
                format!("{} packages available", items.len())
            };
            let btn = small_button(
                if expanded { "Hide list" } else { "Show list" },
                Some(msg),
                look,
            );
            rows.push(row(count_label, None, btn, look));
        }

        if expanded {
            for item in items {
                rows.push(update_item_row(item, look));
            }
        }

        let content = card(rows, look);
        if first {
            group_flush(title, content, look)
        } else {
            group(title, content, look)
        }
    }

    fn firmware_section<'a>(&'a self, first: bool, look: &Look) -> Element<'a, Msg> {
        let mut rows: Vec<Element<'a, Msg>> = Vec::with_capacity(self.report.firmware.len() + 1);
        if self.can_apply {
            rows.push(switch_row(
                "Include firmware in Update All",
                Some("Runs fwupdmgr update --no-reboot-check during installation.".into()),
                self.include_firmware,
                Msg::ToggleIncludeFirmware,
                look,
            ));
        }
        for item in &self.report.firmware {
            rows.push(update_item_row(item, look));
        }
        let content = card(rows, look);
        if first {
            group_flush("Firmware", content, look)
        } else {
            group("Firmware", content, look)
        }
    }
}

/// The sign of a card that says what happened.
fn sign_size() -> f32 {
    if nevoa() { 16.0 } else { 15.0 }
}

/// A line of small print under the state, with what it is of before it.
fn note_line<'a>(icon: Option<(lume_ui::symbol::Symbol, Color)>, note: &'static str, look: &Look) -> Element<'a, Msg> {
    let t = &lume_ui::tokens::now().group;
    let words = text::subheadline(note).class(cosmic::style::Text::Color(look.fg_subtle)).width(Length::Fill);
    let mut row = widget::row::with_capacity(2).spacing(t.row_gap).align_y(Alignment::Center);
    if let Some((sign, ink)) = icon {
        row = row.push(symbol(sign, Style::Body.size(), WEIGHT_ROW).class(cosmic::style::Text::Color(ink)));
    }
    line_least(row.push(widgets::words(words)), t.row_min_h)
}

/// A card that says what happened, in the new look: its sign, its words and
/// its button on a line, and the log under it.
fn told<'a>(parts: Vec<Element<'a, Msg>>, log: Option<&'a str>, look: &Look) -> Element<'a, Msg> {
    let t = &lume_ui::tokens::now().group;
    let head = widget::row::with_children(parts).spacing(t.row_gap).align_y(Alignment::Center).width(Length::Fill);
    let mut lines = vec![line_least(head, t.row_min_h)];
    lines.extend(log.map(|log| line_least(log_container(log, look), 0.0)));
    widgets::card_lines(lines, look)
}

fn log_container<'a>(text_slice: &'a str, look: &Look) -> Element<'a, Msg> {
    let log_bg = look.search_bg;
    widget::container(
        text::mono(text_slice, Style::Subheadline).class(cosmic::style::Text::Color(look.fg_subtle)),
    )
    .width(Length::Fill)
    .padding([10, 12])
    .class(cosmic::style::Container::Custom(Box::new(move |_| {
        cosmic::iced::widget::container::Style {
            background: Some(Background::Color(log_bg)),
            border: Border { radius: RADIUS_CTL.into(), ..Default::default() },
            ..Default::default()
        }
    })))
    .into()
}

fn update_item_row<'a>(item: &'a UpdateItem, look: &Look) -> Element<'a, Msg> {
    let ver = item.version_display();
    let version_el: Element<'a, Msg> = if ver.is_empty() {
        widget::Space::new().width(0).into()
    } else {
        text::mono(ver, Style::Subheadline)
            .class(cosmic::style::Text::Color(look.fg_subtle))
            .wrapping(Wrapping::None)
            .into()
    };

    if nevoa() {
        let summary = (!item.summary.is_empty()).then(|| item.summary.as_str().into());
        return row(item.name.as_str(), summary, version_el, look);
    }

    let mut left = widget::column::with_capacity(2)
        .spacing(2)
        .push(text::body(item.name.as_str()).class(cosmic::style::Text::Color(look.fg)));
    if !item.summary.is_empty() {
        left = left.push(
            text::subheadline(item.summary.as_str()).class(cosmic::style::Text::Color(look.fg_subtle)),
        );
    }

    widget::row::with_children(vec![
        widget::container(left).width(Length::Fill).into(),
        version_el,
    ])
    .spacing(12)
    .align_y(Alignment::Center)
    .into()
}

fn append_log_preview(buf: &mut String, line: &str) {
    if !buf.is_empty() {
        buf.push('\n');
    }
    buf.push_str(line);
    if buf.len() > LOG_PREVIEW_MAX_CHARS {
        *buf = truncate_log(buf);
    }
}

fn truncate_log(log: &str) -> String {
    if log.len() <= LOG_PREVIEW_MAX_CHARS {
        return log.to_string();
    }
    let tail_start = log.len().saturating_sub(LOG_PREVIEW_MAX_CHARS);
    let mut idx = tail_start;
    while idx < log.len() && !log.is_char_boundary(idx) {
        idx += 1;
    }
    format!("… (earlier output truncated)\n{}", &log[idx..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_asks_only_while_the_shell_does_not() {
        let store = lume_settings_core::store::Store::open(std::env::temp_dir().join("lume-updates-none/settings.json"));
        let look = Look::new(true, Color::WHITE);
        let mut ctx = Ctx { store, look, goto: None, page_scroll: Default::default() };
        let (mut page, _) = Page::new(&ctx);
        let _ = page.update(Msg::AskRestart, &mut ctx);
        assert!(page.asking && !page.confirm_reboot);
        let _ = page.update(Msg::ShellAsks(true), &mut ctx);
        assert!(!page.asking && !page.confirm_reboot);

        let _ = page.update(Msg::AskRestart, &mut ctx);
        let _ = page.update(Msg::ShellAsks(false), &mut ctx);
        assert!(!page.asking && page.confirm_reboot);
        // The bar was late: one card is enough.
        let _ = page.update(Msg::ShellAsks(true), &mut ctx);
        assert!(!page.confirm_reboot);

        // Late to the first request, while the second waits.
        for msg in [Msg::AskRestart, Msg::ShellAsks(false), Msg::CancelRestart, Msg::AskRestart, Msg::ShellAsks(true)] {
            let _ = page.update(msg, &mut ctx);
        }
        let _ = page.update(Msg::ShellAsks(false), &mut ctx);
        assert!(!page.confirm_reboot, "over the shell's card");
    }
}
