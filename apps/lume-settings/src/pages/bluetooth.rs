//! Bluetooth (BluetoothPage.qml + Bluetooth.qml + BluetoothView.qml):
//! adapter power/alias/discoverable, paired ("My Devices") and discovered
//! ("Nearby Devices") lists, scoped scanning, per-device actions with busy
//! and error states, forget confirmation, and interactive pairing prompts.
//!
//! Device watching, power, discovery, connect (with audio STEAL + rescue
//! reconnect), disconnect and forget reuse `lume_shell_core::bluetooth`.
//! Adapter details and the per-pairing `org.bluez.Agent1` live in
//! `lume_settings_core::bluetooth`. Every watcher, active scan and pairing
//! session runs inside `subscription()` so leaving the page or closing the
//! window stops all background work immediately.

use std::sync::LazyLock;
use std::time::Duration;

use cosmic::Element;
use cosmic::iced::alignment::Horizontal;
use cosmic::iced::font::{Family, Weight};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Border, Color, Font, Length, Padding, Subscription, Task, mouse};
use cosmic::widget;

use lume_settings_core::bluetooth::{
    self as core_bt, AdapterInfo, AgentReply, DeviceIconKind, PairEvent, PairPrompt, PairResponder, PromptKind,
};
use lume_shell_core::bluetooth::{self as shell_bt, Known};
use lume_ui::shell::button::Kind;
use lume_ui::text::Style;

use super::Ctx;
use crate::look::{Look, mix};
use crate::sections::Section;
use crate::widgets::{self, RADIUS_CTL, RADIUS_GROUP, card, card_pad, group, label, page, small_button, switch, switch_row, text};

/// Upper bound waiting for BlueZ properties to reflect a completed action (Bluetooth.qml `settleWatchdog`).
const SETTLE_TIMEOUT: Duration = Duration::from_secs(6);
/// Duration a row keeps its error visible (Bluetooth.qml `errorClearTimer`).
const ERROR_CLEAR: Duration = Duration::from_secs(6);
/// Discovery window mirrored from `lume_shell_core::bluetooth` (120 s).
const SCAN_TIMEOUT: Duration = Duration::from_secs(120);

static PROMPT_INPUT_ID: LazyLock<widget::Id> = LazyLock::new(|| widget::Id::new("bt-pair-prompt-input"));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionKind {
    Connect,
    Disconnect,
    Pair,
    Forget,
}

impl ActionKind {
    fn busy_label(self) -> &'static str {
        match self {
            ActionKind::Connect => "Connecting…",
            ActionKind::Disconnect => "Disconnecting…",
            ActionKind::Pair => "Pairing…",
            ActionKind::Forget => "Removing…",
        }
    }

    fn key(self) -> &'static str {
        match self {
            ActionKind::Connect => "connect",
            ActionKind::Disconnect => "disconnect",
            ActionKind::Pair => "pair",
            ActionKind::Forget => "unpair",
        }
    }
}

struct Busy {
    epoch: u64,
    mac: String,
    kind: ActionKind,
    settling: bool,
}

struct RowError {
    epoch: u64,
    mac: String,
    message: String,
}

struct ForgetTarget {
    mac: String,
    name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ScanKey(u64);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct PairJob {
    epoch: u64,
    mac: String,
    name: String,
}

struct PairError {
    mac: String,
    name: String,
    message: String,
}

pub struct Page {
    adapter: AdapterInfo,
    devices: Vec<Known>,
    /// Current text in the adapter Name input.
    name_input: String,
    /// Last adapter alias read from BlueZ (tracks external renames without clobbering edits).
    last_adapter_alias: String,
    power_pending: Option<bool>,
    discoverable_pending: Option<bool>,
    scanning: bool,
    spin_step: u8,
    scan_epoch: u64,
    busy: Option<Busy>,
    action_epoch: u64,
    row_error: Option<RowError>,
    hovered: Option<String>,
    forget_target: Option<ForgetTarget>,
    pair_job: Option<PairJob>,
    pair_epoch: u64,
    pair_responder: Option<PairResponder>,
    pending_prompt: Option<PairPrompt>,
    prompt_input: String,
    pair_error: Option<PairError>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Adapter(AdapterInfo),
    Devices(Vec<Known>),
    TogglePower(bool),
    PowerDone,
    NameInput(String),
    NameSubmit,
    AliasDone(Result<(), String>),
    ToggleDiscoverable(bool),
    DiscoverableDone(Result<(), String>),
    ToggleScan,
    SpinTick,
    ScanFailed(u64, String),
    ScanExpired(u64),
    ActionClicked(String),
    CancelAction,
    ActionDone { epoch: u64, mac: String, kind: ActionKind, result: Result<(), String> },
    SettleTimeout(u64),
    ClearError(u64),
    HoverEnter(String),
    HoverExit(String),
    AskForget { mac: String, name: String },
    ConfirmForget,
    CancelForget,
    PairEvent(u64, PairEvent),
    PromptInput(String),
    PromptSubmit,
    PromptCancel,
    PromptDismiss,
    RetryPair,
    ClearPairError,
}

fn read_adapter_task() -> Task<Msg> {
    Task::future(async { Msg::Adapter(core_bt::read_adapter().await) })
}

fn devices_stream() -> impl cosmic::iced::futures::Stream<Item = Msg> {
    use cosmic::iced::futures::StreamExt;
    shell_bt::watch_devices().map(Msg::Devices)
}

fn adapter_stream() -> impl cosmic::iced::futures::Stream<Item = Msg> {
    use cosmic::iced::futures::StreamExt;
    core_bt::watch_adapter().map(Msg::Adapter)
}

/// Discovery guard: dropping the scan subscription (clicking Stop, switching
/// Settings pages, turning Bluetooth off or closing the window) stops
/// discovery immediately.
struct DiscoveryGuard;

impl Drop for DiscoveryGuard {
    fn drop(&mut self) {
        shell_bt::cancel_discovery();
    }
}

fn scan_stream(epoch: u64) -> impl cosmic::iced::futures::Stream<Item = Msg> {
    cosmic::iced::stream::channel(2, async move |mut out| {
        use cosmic::iced::futures::SinkExt;
        let _guard = DiscoveryGuard;
        if let Err(err) = shell_bt::start_discovery().await {
            let _ = out.send(Msg::ScanFailed(epoch, err)).await;
            return;
        }
        tokio::time::sleep(SCAN_TIMEOUT).await;
        let _ = out.send(Msg::ScanExpired(epoch)).await;
    })
}

fn pair_stream(epoch: u64, mac: String) -> impl cosmic::iced::futures::Stream<Item = Msg> {
    cosmic::iced::stream::channel(8, async move |mut out| {
        use cosmic::iced::futures::{SinkExt, StreamExt};
        let mut events = core_bt::pair_with_agent(mac);
        while let Some(ev) = events.next().await {
            if out.send(Msg::PairEvent(epoch, ev)).await.is_err() {
                break;
            }
        }
        std::future::pending().await
    })
}

/// The QML's deviceIcon() through SymbolicIcon: Framework7 where its mac
/// map has the name, Material Symbols otherwise.
fn device_glyph(icon: &str) -> &'static str {
    match core_bt::device_icon_kind(icon) {
        DeviceIconKind::Keyboard => "keyboard",
        DeviceIconKind::Mouse => "mouse",
        DeviceIconKind::Audio => "headphones",
        DeviceIconKind::Phone => "device_phone_portrait",
        DeviceIconKind::Computer => "laptop",
        DeviceIconKind::Generic => "bluetooth",
    }
}

/// The key to type now, of the code a keyboard is paired with: its plate, and
/// its ink.
fn next_key(look: &Look) -> (Color, Color) {
    let plate = mix(look.accent, look.card_bg, 0.16);
    (plate, written(look, plate))
}

/// The ring of that key: the accent where it is seen on the sheet, and what is
/// where it is not. In the dark it is alone too close to the sheet: the key's ink.
fn next_ring(look: &Look) -> Color {
    match widgets::nevoa() {
        true if look.dark => next_key(look).1,
        true => look.palette.focus_ink(),
        false => look.accent,
    }
}

/// The accent as an ink on `plate`: in the new look, as it is read there.
fn written(look: &Look, plate: Color) -> Color {
    if widgets::nevoa() { look.palette.on_soft(look.accent, plate) } else { look.accent }
}

fn mono_font(weight: Weight) -> Font {
    // In the new look the theme's, digits all of one width; today's as it was.
    if widgets::nevoa() {
        return lume_ui::text::code_font(weight);
    }
    Font { family: Family::Monospace, weight, ..cosmic::font::default() }
}

impl Page {
    pub fn new(_ctx: &Ctx) -> (Page, Task<Msg>) {
        let page = Page {
            adapter: AdapterInfo::default(),
            devices: Vec::new(),
            name_input: String::new(),
            last_adapter_alias: String::new(),
            power_pending: None,
            discoverable_pending: None,
            scanning: false,
            spin_step: 0,
            scan_epoch: 0,
            busy: None,
            action_epoch: 0,
            row_error: None,
            hovered: None,
            forget_target: None,
            pair_job: None,
            pair_epoch: 0,
            pair_responder: None,
            pending_prompt: None,
            prompt_input: String::new(),
            pair_error: None,
        };
        (page, read_adapter_task())
    }

    pub fn shown(&mut self, _ctx: &Ctx) -> Task<Msg> {
        // Leaving the page dropped the scan/pairing subscriptions; do not auto-resume on return.
        self.scanning = false;
        self.hovered = None;
        if self.pair_job.take().is_some() {
            self.pair_responder = None;
            self.pending_prompt = None;
            self.prompt_input.clear();
            if self.busy.as_ref().is_some_and(|b| b.kind == ActionKind::Pair) {
                self.busy = None;
            }
        }
        self.name_input = self.adapter.alias.clone();
        read_adapter_task()
    }

    /// A sheet of the page as it is asked for, for a picture of it.
    #[cfg(test)]
    pub(crate) fn stage(&mut self, which: &str) {
        self.power_pending = Some(true);
        let mac = "00:11:22:33:44:55".to_string();
        self.forget_target = (which == "esquecer").then(|| ForgetTarget { mac: mac.clone(), name: "Travel Keyboard".into() });
        let kind = match which {
            "parear-pin" => Some(PromptKind::Pin),
            "parear-mostra" => Some(PromptKind::DisplayPasskey { passkey: "123456".into(), entered: 2 }),
            "parear-confirma" => Some(PromptKind::Confirm { passkey: "123456".into() }),
            _ => None,
        };
        self.devices = vec![Known { mac: mac.clone(), name: "Travel Keyboard".into(), icon: "input-keyboard".into(), paired: false, connected: false, battery: None, charging: false, rssi: None }];
        self.pending_prompt = kind.map(|kind| PairPrompt { id: Some(1), device_mac: mac, kind });
    }

    fn powered(&self) -> bool {
        self.power_pending.unwrap_or(self.adapter.powered)
    }

    fn discoverable(&self) -> bool {
        self.discoverable_pending.unwrap_or(self.adapter.discoverable)
    }

    fn device_name(&self, mac: &str) -> String {
        self.devices
            .iter()
            .find(|d| d.mac.eq_ignore_ascii_case(mac))
            .map(|d| d.name.clone())
            .unwrap_or_else(|| mac.to_string())
    }

    fn reached_target(&self, mac: &str, kind: ActionKind) -> bool {
        let dev = self.devices.iter().find(|d| d.mac == mac);
        match kind {
            ActionKind::Connect => dev.is_some_and(|d| d.connected),
            ActionKind::Disconnect => dev.is_none_or(|d| !d.connected),
            ActionKind::Pair => dev.is_some_and(|d| d.paired),
            // A forgotten device that is still advertising may remain listed as unpaired.
            ActionKind::Forget => dev.is_none_or(|d| !d.paired),
        }
    }

    fn start_action(&mut self, mac: String, kind: ActionKind) -> Task<Msg> {
        if self.busy.is_some() {
            return Task::none();
        }
        self.action_epoch += 1;
        let epoch = self.action_epoch;
        self.busy = Some(Busy { epoch, mac: mac.clone(), kind, settling: false });
        if self.row_error.as_ref().is_some_and(|e| e.mac == mac) {
            self.row_error = None;
        }
        if kind == ActionKind::Pair {
            self.pair_error = None;
            self.pending_prompt = None;
            self.prompt_input.clear();
            self.pair_responder = None;
            self.pair_epoch += 1;
            let name = self.device_name(&mac);
            self.pair_job = Some(PairJob { epoch: self.pair_epoch, mac, name });
            return Task::none();
        }
        Task::future(async move {
            let result = match kind {
                ActionKind::Connect => shell_bt::connect(&mac).await,
                ActionKind::Disconnect => shell_bt::disconnect(&mac).await,
                ActionKind::Forget => shell_bt::forget(&mac).await,
                ActionKind::Pair => unreachable!(),
            };
            Msg::ActionDone { epoch, mac, kind, result }
        })
    }

    /// Off screen: the scan and the pairing ran on the page's subscription,
    /// which stops, so they end here as with Stop and Cancel (the agent's
    /// prompts rejected, not left to `shown`, which only forgets the job on
    /// return); a Forget asked goes unanswered.
    pub fn left(&mut self) {
        self.scanning = false;
        self.stop_pairing();
        self.forget_target = None;
    }

    fn stop_pairing(&mut self) {
        if let Some(resp) = self.pair_responder.take() {
            resp.reject_all();
        }
        self.pair_job = None;
        self.pending_prompt = None;
        self.prompt_input.clear();
        self.pair_error = None;
        if self.busy.as_ref().is_some_and(|b| b.kind == ActionKind::Pair) {
            self.busy = None;
            self.action_epoch += 1;
        }
    }

    fn finish_action_ok(&mut self, epoch: u64, mac: &str, kind: ActionKind) -> Task<Msg> {
        if self.reached_target(mac, kind) {
            self.busy = None;
            return Task::none();
        }
        if let Some(b) = &mut self.busy {
            b.settling = true;
            return Task::future(async move {
                tokio::time::sleep(SETTLE_TIMEOUT).await;
                Msg::SettleTimeout(epoch)
            });
        }
        Task::none()
    }

    pub fn update(&mut self, msg: Msg, _ctx: &mut Ctx) -> Task<Msg> {
        match msg {
            Msg::Adapter(info) => {
                if info.alias != self.last_adapter_alias {
                    self.last_adapter_alias = info.alias.clone();
                    self.name_input = info.alias.clone();
                }
                if !info.powered && self.power_pending.is_none() {
                    self.scanning = false;
                    self.forget_target = None;
                    self.stop_pairing();
                }
                self.adapter = info;
            }
            Msg::Devices(list) => {
                self.devices = list;
                if let Some(ref hovered) = self.hovered
                    && !self.devices.iter().any(|d| d.mac == *hovered)
                {
                    self.hovered = None;
                }
                if let Some(ref b) = self.busy
                    && b.settling
                    && self.reached_target(&b.mac, b.kind)
                {
                    self.busy = None;
                }
            }
            Msg::TogglePower(on) => {
                self.power_pending = Some(on);
                if !on {
                    self.scanning = false;
                    self.forget_target = None;
                    self.stop_pairing();
                }
                return Task::future(async move {
                    shell_bt::set_powered(on).await;
                    Msg::PowerDone
                });
            }
            Msg::PowerDone => {
                self.power_pending = None;
                return read_adapter_task();
            }
            Msg::NameInput(s) => self.name_input = s,
            Msg::NameSubmit => {
                let next = self.name_input.trim().to_string();
                if next.is_empty() {
                    self.name_input = self.adapter.alias.clone();
                    return Task::none();
                }
                if next == self.adapter.alias {
                    self.name_input = next;
                    return Task::none();
                }
                self.adapter.alias = next.clone();
                self.last_adapter_alias = next.clone();
                self.name_input = next.clone();
                return Task::future(async move { Msg::AliasDone(core_bt::set_alias(&next).await) });
            }
            Msg::AliasDone(res) => {
                if let Err(err) = res {
                    log::warn!("bluetooth set_alias failed: {err}");
                    return read_adapter_task();
                }
            }
            Msg::ToggleDiscoverable(on) => {
                self.discoverable_pending = Some(on);
                return Task::future(async move { Msg::DiscoverableDone(core_bt::set_discoverable(on).await) });
            }
            Msg::DiscoverableDone(res) => {
                if let Err(err) = res {
                    log::warn!("bluetooth set_discoverable failed: {err}");
                }
                self.discoverable_pending = None;
                return read_adapter_task();
            }
            Msg::SpinTick => self.spin_step = self.spin_step.wrapping_add(1),
            Msg::ToggleScan => {
                if self.scanning {
                    self.scanning = false;
                } else if self.powered() {
                    self.scan_epoch += 1;
                    self.scanning = true;
                }
            }
            Msg::ScanFailed(epoch, err) => {
                if epoch == self.scan_epoch {
                    log::warn!("bluetooth scan failed: {err}");
                    self.scanning = false;
                }
            }
            Msg::ScanExpired(epoch) => {
                if epoch == self.scan_epoch {
                    self.scanning = false;
                }
            }
            Msg::ActionClicked(mac) => {
                if self.busy.as_ref().is_some_and(|b| b.mac == mac) {
                    return self.update(Msg::CancelAction, _ctx);
                }
                if self.busy.is_some() {
                    return Task::none();
                }
                let Some(dev) = self.devices.iter().find(|d| d.mac == mac) else {
                    return Task::none();
                };
                let kind = if dev.connected {
                    ActionKind::Disconnect
                } else if dev.paired {
                    ActionKind::Connect
                } else {
                    ActionKind::Pair
                };
                return self.start_action(mac, kind);
            }
            Msg::CancelAction => {
                let Some(prev) = self.busy.take() else {
                    return Task::none();
                };
                self.action_epoch += 1;
                if self.row_error.as_ref().is_some_and(|e| e.mac == prev.mac) {
                    self.row_error = None;
                }
                if prev.kind == ActionKind::Pair {
                    self.stop_pairing();
                }
            }
            Msg::ActionDone { epoch, mac, kind, result } => {
                if self.busy.as_ref().is_none_or(|b| b.epoch != epoch) {
                    return Task::none();
                }
                match result {
                    Ok(()) => return self.finish_action_ok(epoch, &mac, kind),
                    Err(err) => {
                        log::warn!("bluetooth {kind:?} ({mac}) failed: {err}");
                        self.busy = None;
                        self.row_error = Some(RowError {
                            epoch,
                            mac,
                            message: core_bt::classify_action_error(kind.key(), &err),
                        });
                        return Task::future(async move {
                            tokio::time::sleep(ERROR_CLEAR).await;
                            Msg::ClearError(epoch)
                        });
                    }
                }
            }
            Msg::SettleTimeout(epoch) => {
                if self.busy.as_ref().is_some_and(|b| b.epoch == epoch && b.settling) {
                    self.busy = None;
                }
            }
            Msg::ClearError(epoch) => {
                if self.row_error.as_ref().is_some_and(|e| e.epoch == epoch) {
                    self.row_error = None;
                }
            }
            Msg::HoverEnter(mac) => self.hovered = Some(mac),
            Msg::HoverExit(mac) => {
                if self.hovered.as_deref() == Some(mac.as_str()) {
                    self.hovered = None;
                }
            }
            Msg::AskForget { mac, name } => {
                if self.busy.is_some() {
                    return Task::none();
                }
                self.forget_target = Some(ForgetTarget { mac, name });
            }
            Msg::ConfirmForget => {
                if let Some(target) = self.forget_target.take() {
                    return self.start_action(target.mac, ActionKind::Forget);
                }
            }
            Msg::CancelForget => self.forget_target = None,
            Msg::PairEvent(epoch, ev) => {
                if self.pair_job.as_ref().is_none_or(|j| j.epoch != epoch) {
                    return Task::none();
                }
                match ev {
                    PairEvent::Ready(responder) => {
                        self.pair_responder = Some(responder);
                    }
                    PairEvent::Prompt(prompt) => {
                        let needs_focus = matches!(prompt.kind, PromptKind::Pin | PromptKind::Passkey);
                        if needs_focus {
                            self.prompt_input.clear();
                        }
                        self.pending_prompt = Some(prompt);
                        if needs_focus {
                            return widget::text_input::focus(PROMPT_INPUT_ID.clone());
                        }
                    }
                    PairEvent::Cancel => {
                        self.pending_prompt = None;
                        self.prompt_input.clear();
                    }
                    PairEvent::Finished(result) => {
                        let job = self.pair_job.take();
                        self.pair_responder = None;
                        self.pending_prompt = None;
                        self.prompt_input.clear();
                        match result {
                            Ok(()) => {
                                self.pair_error = None;
                                if let Some(b) = &self.busy
                                    && b.kind == ActionKind::Pair
                                {
                                    let action_epoch = b.epoch;
                                    let mac = b.mac.clone();
                                    return self.finish_action_ok(action_epoch, &mac, ActionKind::Pair);
                                }
                            }
                            Err(err) => {
                                log::warn!("bluetooth pair failed: {err}");
                                if self.busy.as_ref().is_some_and(|b| b.kind == ActionKind::Pair) {
                                    self.busy = None;
                                }
                                if let Some(j) = job {
                                    self.pair_error = Some(PairError {
                                        mac: j.mac,
                                        name: j.name,
                                        message: core_bt::classify_pair_error(&err),
                                    });
                                }
                            }
                        }
                    }
                }
            }
            Msg::PromptInput(s) => {
                if matches!(self.pending_prompt.as_ref().map(|p| &p.kind), Some(PromptKind::Passkey)) {
                    self.prompt_input = s.chars().filter(|c| c.is_ascii_digit()).take(6).collect();
                } else {
                    self.prompt_input = s;
                }
            }
            Msg::PromptSubmit => {
                let Some(prompt) = self.pending_prompt.clone() else {
                    return Task::none();
                };
                let Some(id) = prompt.id else {
                    return Task::none();
                };
                let reply = match prompt.kind {
                    PromptKind::Pin => {
                        if self.prompt_input.is_empty() {
                            return Task::none();
                        }
                        AgentReply::Pin(self.prompt_input.clone())
                    }
                    PromptKind::Passkey => {
                        let Ok(code) = core_bt::parse_passkey(&self.prompt_input) else {
                            return Task::none();
                        };
                        AgentReply::Passkey(code)
                    }
                    PromptKind::Confirm { .. } | PromptKind::Authorize => AgentReply::Accept,
                    PromptKind::DisplayPin { .. } | PromptKind::DisplayPasskey { .. } => return Task::none(),
                };
                if let Some(resp) = &self.pair_responder {
                    resp.respond(id, reply);
                }
                self.pending_prompt = None;
                self.prompt_input.clear();
            }
            Msg::PromptCancel => {
                self.stop_pairing();
            }
            Msg::PromptDismiss => {
                self.pending_prompt = None;
                self.prompt_input.clear();
            }
            Msg::RetryPair => {
                if let Some(err) = self.pair_error.take() {
                    return self.start_action(err.mac, ActionKind::Pair);
                }
            }
            Msg::ClearPairError => self.pair_error = None,
        }
        Task::none()
    }

    pub fn view<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;
        let powered = self.powered();
        let mut blocks: Vec<Element<'a, Msg>> = Vec::new();

        // Layout.topMargin: 6 over the page's own 18.
        let new = widgets::nevoa();
        let top = if new { 0.0 } else { 6.0 };
        blocks.push(widget::container(self.hero_card(powered, look)).padding(Padding { top, ..Padding::ZERO }).into());

        if powered {
            if let Some(target) = self.forget_target.as_ref().filter(|_| !widgets::nevoa()) {
                blocks.push(self.forget_card(target, look));
            }

            let paired: Vec<&Known> = self.devices.iter().filter(|d| d.paired).collect();
            let my_card = self.device_list_card(&paired, "No paired devices.", look);
            blocks.push(group("My Devices", my_card, look));

            if let Some(err) = &self.pair_error {
                blocks.push(self.pair_error_card(err, look));
            } else if let Some(prompt) = self.pending_prompt.as_ref().filter(|_| !widgets::nevoa()) {
                blocks.push(self.pair_prompt_card(prompt, look));
            }

            let nearby: Vec<&Known> = self.devices.iter().filter(|d| !d.paired).collect();
            let nearby_empty = if self.scanning {
                "Searching for devices…"
            } else {
                "Press Scan to look for devices nearby."
            };
            // The title row: 4 px in and down, the compact Scan/Stop at its
            // right end, 10 px over the card.
            let (title, padding) = if new {
                let left = lume_ui::tokens::now().group.title_pad[1];
                (widgets::styled::<Msg>("Nearby Devices", Style::Subheadline, true, look.fg_subtle), Padding { left, ..Padding::ZERO })
            } else {
                (text::<Msg>("Nearby Devices", 13.0, look.fg, Weight::Semibold), Padding { top: 4.0, left: 4.0, ..Padding::ZERO })
            };
            let mut nearby_header = widget::row::with_capacity(4).spacing(8).align_y(Alignment::Center).padding(padding).push(title);
            if self.scanning {
                nearby_header = nearby_header
                    .push(crate::widgets::spinner(14.0, self.spin_step, look.accent))
                    .push(label("Scanning…", 11.0, look.fg_subtle));
            }
            nearby_header = nearby_header.push(widget::Space::new().width(Length::Fill)).push(
                crate::widgets::text_button(if self.scanning { "Stop" } else { "Scan" })
                    .compact()
                    .surface(look.content_bg)
                    .view(Some(Msg::ToggleScan), look),
            );

            let nearby_card = self.device_list_card(&nearby, nearby_empty, look);
            blocks.push(
                widget::column::with_children(vec![nearby_header.into(), nearby_card])
                    .spacing(if new { 8 } else { 10 })
                    .width(Length::Fill)
                    .into(),
            );
        }

        blocks.push(widget::Space::new().height(Length::Fixed(8.0)).into());
        page(blocks)
    }

    fn hero_card<'a>(&'a self, powered: bool, look: &Look) -> Element<'a, Msg> {
        let discoverable = self.discoverable();
        let alias = if self.adapter.alias.is_empty() { "…" } else { self.adapter.alias.as_str() };
        let status = if !powered {
            "Off".to_string()
        } else if discoverable {
            format!("This computer is discoverable as \u{201C}{alias}\u{201D}.")
        } else {
            format!("Visible only to paired devices, as \u{201C}{alias}\u{201D}.")
        };

        let accent = look.accent;
        let top = crate::look::mix(Color::WHITE, accent, 0.14);
        let to_rgb = |c: Color| {
            (((c.r * 255.0).round() as u32) << 16)
                | (((c.g * 255.0).round() as u32) << 8)
                | ((c.b * 255.0).round() as u32)
        };
        let new = widgets::nevoa();
        let tile = if new {
            // The section's own, as in the sidebar.
            widgets::tile(crate::sections::Section::Bluetooth.info(), 24.0, 0.0, look.dark)
        } else {
            crate::widgets::squircle_gradient(
                to_rgb(top),
                to_rgb(accent),
                34.0,
                crate::icons::glyph("bluetooth", 19.0, Color::WHITE).into(),
            )
        };

        let titles = widget::column::with_children(vec![
            text::<Msg>("Bluetooth", 13.0, look.fg, Weight::Semibold).into(),
            text::<Msg>(status, 11.0, look.fg_subtle, Weight::Normal).wrapping(Wrapping::None).into(),
        ])
        .spacing(if new { lume_ui::tokens::now().group.detail_gap } else { 1.0 });

        let hero_row: Element<'a, Msg> = widget::row::with_children(vec![
            tile.into(),
            widgets::words(widget::container(titles).width(Length::Fill).clip(true)),
            lume_ui::told::of(|| "Bluetooth".into(), switch(powered, Msg::TogglePower, look)),
        ])
        .spacing(12)
        .align_y(Alignment::Center)
        .into();

        let mut rows = vec![hero_row];
        if powered {
            let name_input = widget::text_input("", self.name_input.as_str())
                .on_input(Msg::NameInput)
                .on_submit(|_| Msg::NameSubmit)
                .width(Length::Fill);
            let name_row: Element<'a, Msg> = widget::row::with_children(vec![
                label("Name", 13.0, look.fg),
                lume_ui::told::of(|| "Name".into(), crate::widgets::text_field(name_input, 13.0, crate::widgets::FieldEdge::Plain, look)),
            ])
            // A RowLayout's default spacing.
            .spacing(if new { lume_ui::tokens::now().group.row_gap } else { 5.0 })
            .align_y(Alignment::Center)
            .into();
            rows.push(name_row);
            rows.push(switch_row("Discoverable", None, discoverable, Msg::ToggleDiscoverable, look));
        }

        card(rows, look)
    }

    fn device_list_card<'a>(&'a self, items: &[&'a Known], empty_label: &'a str, look: &Look) -> Element<'a, Msg> {
        if widgets::nevoa() {
            if items.is_empty() {
                let why = widgets::styled::<Msg>(empty_label, Style::Callout, false, look.fg_subtle).wrapping(Wrapping::None);
                let why = widget::container(why).center_x(Length::Fill);
                return card(vec![why.into()], look);
            }
            let n = items.len();
            let rows = items.iter().enumerate().map(|(i, dev)| self.device_row(dev, widgets::line_corners(i, n), look));
            return widgets::card_lines(rows.collect(), look);
        }
        // contentMargins 2; the empty line 10 px above and below.
        if items.is_empty() {
            return card_pad(
                widget::container(label(empty_label, 12.0, look.fg_subtle)).center_x(Length::Fill).padding([10, 0]),
                2.0,
                look,
            );
        }
        let mut col = widget::column::with_capacity(items.len());
        for (i, dev) in items.iter().enumerate() {
            let row = self.device_row(dev, 9.0.into(), look);
            // The divider lies ON the row's top edge (it adds no height),
            // 52 px in on the left (past the icon) and 12 on the right.
            col = col.push(if i == 0 {
                row
            } else {
                crate::widgets::top_divider(row, 52.0, 12.0, look.row_divider)
            });
        }
        card_pad(col.width(Length::Fill), 2.0, look)
    }

    /// `corners`: of what lights under the pointer.
    fn device_row<'a>(&'a self, dev: &'a Known, corners: cosmic::iced::border::Radius, look: &Look) -> Element<'a, Msg> {
        let new = widgets::nevoa();
        let busy_kind = self.busy.as_ref().filter(|b| b.mac == dev.mac).map(|b| b.kind);
        let is_busy = busy_kind.is_some();
        let other_busy = self.busy.is_some() && !is_busy;
        let err_msg = if is_busy {
            None
        } else {
            self.row_error.as_ref().filter(|e| e.mac == dev.mac).map(|e| e.message.as_str())
        };
        let is_failed = err_msg.is_some();
        let hovered = self.hovered.as_deref() == Some(dev.mac.as_str());
        let show_actions = hovered || is_busy || is_failed;

        let (disc_bg, disc_radius) =
            if new { (look.palette.control.fill, lume_ui::tokens::now().control.radius) } else { (look.control_bg, 15.0) };
        let disc = widget::container(crate::icons::glyph(device_glyph(&dev.icon), 16.0, look.fg))
            .width(30)
            .height(30)
            .center_x(30)
            .center_y(30)
            .class(cosmic::style::Container::Custom(Box::new(move |_| {
                cosmic::iced::widget::container::Style {
                    background: Some(Background::Color(disc_bg)),
                    border: Border { radius: disc_radius.into(), ..Default::default() },
                    ..Default::default()
                }
            })));

        let status_text = if let Some(kind) = busy_kind {
            kind.busy_label().to_string()
        } else if let Some(msg) = err_msg {
            msg.to_string()
        } else if dev.connected {
            let mut s = "Connected".to_string();
            if let Some(bat) = dev.battery
                && bat > 0
            {
                s.push_str(&format!(" \u{00B7} {bat}%{}", if dev.charging { " charging" } else { "" }));
            }
            s
        } else if dev.paired {
            "Not Connected".to_string()
        } else {
            String::new()
        };

        let low_battery = !dev.charging && dev.connected && dev.battery.is_some_and(|b| b > 0 && b <= 20);
        let status_color = match is_failed || low_battery {
            true if new => look.palette.on_row(look.palette.danger, lume_ui::palette::READS),
            true => look.palette.danger,
            false => look.fg_subtle,
        };

        let status_empty = status_text.is_empty();
        let name_of = || text::<Msg>(dev.name.as_str(), crate::widgets::FONT_ROW, look.fg, crate::widgets::WEIGHT_ROW);
        let mut text_col = widget::column::with_capacity(2)
            .spacing(if new { lume_ui::tokens::now().group.detail_gap } else { 2.0 })
            .push(widgets::on_a_line(name_of()));
        if !status_text.is_empty() {
            text_col = text_col.push(text::<Msg>(status_text, crate::widgets::FONT_SUB, status_color, crate::widgets::WEIGHT_BODY).wrapping(Wrapping::None));
        }

        let mut row_items: Vec<Element<'a, Msg>> = vec![
            disc.into(),
            crate::names::in_lines(
                widgets::words(widget::container(text_col).width(Length::Fill).clip(true)),
                vec![(dev.name.as_str().into(), name_of())],
                look,
            ),
        ];

        if show_actions {
            let action_label = if let Some(kind) = busy_kind {
                kind.busy_label()
            } else if is_failed {
                "Failed"
            } else if dev.connected {
                "Disconnect"
            } else if dev.paired {
                "Connect"
            } else {
                "Pair"
            };

            let on_action = (!other_busy).then(|| Msg::ActionClicked(dev.mac.clone()));
            // A compact TextButton on the group's surface: a stop square
            // while busy, the label in red after a failure.
            let mut btn = crate::widgets::text_button(action_label).compact().surface(look.card_bg).danger(is_failed);
            if is_busy {
                btn = btn.glyph("stop_fill");
            }
            let btn: Element<'a, Msg> = if new {
                use lume_ui::shell::button::{Kind, Size, button};
                let kind = if is_failed { Kind::Stop } else { Kind::Neutral };
                // Its row is lit with it: the pointer is there, or was.
                let palette = lume_ui::palette::Palette { danger: failed_ink(look), ..look.palette };
                let btn = button(action_label, palette).size(Size::Small).kind(kind).on_press_maybe(on_action);
                // What pressing it does now, after what it says.
                if is_busy { btn.trailing(crate::icons::glyph_handle("stop_fill")).into() } else { btn.into() }
            } else {
                btn.view(on_action, look)
            };
            let gap = if new { lume_ui::tokens::now().group.row_gap } else { 10.0 };
            let mut actions = widget::row::with_capacity(2).spacing(gap).align_y(Alignment::Center).push(btn);

            // X = forget the pairing (asks first).
            if dev.paired && !is_busy {
                let on_forget = (!other_busy).then(|| Msg::AskForget { mac: dev.mac.clone(), name: dev.name.clone() });
                let close_glyph = crate::icons::glyph::<Msg>("xmark", if new { 12.0 } else { 14.0 }, look.fg_subtle);
                let forget_btn: Element<'a, Msg> = match on_forget {
                    on_forget if new => {
                        widgets::ghost_button(close_glyph, lume_ui::tokens::now().control.height_small, "Forget", on_forget, look)
                    }
                    Some(msg) => {
                        lume_ui::told::called("Forget", widget::mouse_area(close_glyph).interaction(mouse::Interaction::Pointer).on_press(msg))
                    }
                    None => close_glyph,
                };
                actions = actions.push(forget_btn);
            }

            row_items.push(actions.into());
        }

        // Theme.rowHoverBg; 50 px with a status line, 42 without; the icon
        // and the actions 12 px in from the sides.
        let hover_bg = crate::widgets::row_hover_color(look);
        let height = match status_empty {
            _ if new => Length::Shrink,
            true => Length::Fixed(42.0),
            false => Length::Fixed(50.0),
        };
        let (gap, pad) = if new { (lume_ui::tokens::now().group.row_gap, lume_ui::tokens::now().group.row_pad[1]) } else { (10.0, 12.0) };
        let mut row = widget::row::with_children(row_items).spacing(gap).align_y(Alignment::Center);
        if new {
            // As tall as the rows of one line at least.
            row = widget::row::with_children(vec![widgets::row_strut(), row.width(Length::Fill).into()]).align_y(Alignment::Center);
        }
        let inner = widget::container(row)
        .width(Length::Fill)
        .padding([if new { lume_ui::tokens::now().group.control_pad } else { 0.0 }, pad])
        .height(height)
        .align_y(Alignment::Center)
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            cosmic::iced::widget::container::Style {
                background: hovered.then_some(Background::Color(hover_bg)),
                border: Border { radius: corners, ..Default::default() },
                ..Default::default()
            }
        })));

        widget::mouse_area(inner)
            .on_enter(Msg::HoverEnter(dev.mac.clone()))
            .on_exit(Msg::HoverExit(dev.mac.clone()))
            .into()
    }

    fn forget_card<'a>(&'a self, target: &'a ForgetTarget, look: &Look) -> Element<'a, Msg> {
        let message = forget_words(target);
        let buttons = widget::row::with_children(vec![
            widget::Space::new().width(Length::Fill).into(),
            small_button("Cancel", Some(Msg::CancelForget), look),
            danger_button("Forget", Some(Msg::ConfirmForget), look),
        ])
        .spacing(8)
        .align_y(Alignment::Center);

        let body = widget::column::with_children(vec![
            text::<Msg>("Forget this device?", 13.0, look.fg, Weight::Semibold).into(),
            text::<Msg>(message, 12.0, look.fg_subtle, Weight::Normal).into(),
            widget::container(buttons).padding(Padding { top: 4.0, right: 0.0, bottom: 0.0, left: 0.0 }).into(),
        ])
        .spacing(6)
        .width(Length::Fill);

        highlighted_card(body, look.palette.danger, look)
    }

    /// What is asked of the user, or shown to be typed on the device.
    fn prompt_content<'a>(
        &'a self,
        mut col: widget::Column<'a, Msg, cosmic::Theme>,
        prompt: &'a PairPrompt,
        look: &Look,
    ) -> widget::Column<'a, Msg, cosmic::Theme> {
        match &prompt.kind {
            PromptKind::DisplayPin { pincode } => {
                col = col.push(
                    widget::container(
                        widget::text(pincode.as_str())
                            .size(28.0)
                            .font(mono_font(Weight::Semibold))
                            .class(cosmic::style::Text::Color(look.fg))
                            .align_x(Horizontal::Center),
                    )
                    .center_x(Length::Fill)
                    .padding([6, 0]),
                );
            }
            PromptKind::Confirm { passkey } => {
                col = col.push(
                    widget::container(
                        widget::text(passkey.as_str())
                            .size(28.0)
                            .font(mono_font(Weight::Semibold))
                            .class(cosmic::style::Text::Color(look.fg))
                            .align_x(Horizontal::Center),
                    )
                    .center_x(Length::Fill)
                    .padding([6, 0]),
                );
            }
            PromptKind::DisplayPasskey { passkey, entered } => {
                let entered = usize::from(*entered);
                let total = passkey.chars().count();
                let cells: Vec<Element<'a, Msg>> = passkey
                    .chars()
                    .enumerate()
                    .map(|(idx, ch)| {
                        let done = idx < entered;
                        let is_next = idx == entered;
                        let (next_bg, next_fg) = next_key(look);
                        let bg = if is_next { next_bg } else { look.control_bg };
                        let border_color = if is_next { next_ring(look) } else { look.card_edge };
                        let border_width = if is_next { 2.0 } else { 1.0 };
                        let fg = if is_next {
                            next_fg
                        } else if done {
                            look.fg_subtle
                        } else {
                            look.fg
                        };
                        widget::container(
                            widget::text(ch.to_string())
                                .size(22.0)
                                .font(mono_font(Weight::Semibold))
                                .class(cosmic::style::Text::Color(fg)),
                        )
                        .width(32)
                        .height(42)
                        .center_x(32)
                        .center_y(42)
                        .class(cosmic::style::Container::Custom(Box::new(move |_| {
                            cosmic::iced::widget::container::Style {
                                background: Some(Background::Color(bg)),
                                border: Border { radius: RADIUS_CTL.into(), width: border_width, color: border_color },
                                ..Default::default()
                            }
                        })))
                        .into()
                    })
                    .collect();
                col = col.push(
                    // Read with how many are left, in one go, and not key by key.
                    lume_ui::told::drawing(widget::container(widget::row::with_children(cells).spacing(8))
                        .center_x(Length::Fill)
                        .padding([6, 0])),
                );

                let left = total.saturating_sub(entered);
                let caption = if entered == 0 {
                    "Type this code on the keyboard, then Enter".to_string()
                } else if left == 0 {
                    "All keys entered — now press Enter".to_string()
                } else if left == 1 {
                    "1 key left".to_string()
                } else {
                    format!("{left} keys left")
                };
                let keys = passkey.chars().map(String::from).collect::<Vec<_>>().join(" ");
                let said = format!("{keys}. {caption}");
                let cap_color = if entered > 0 && left == 0 { written(look, look.card_bg) } else { look.fg_subtle };
                col = col.push(
                    widget::container(lume_ui::told::read_as(|| said, text::<Msg>(caption, 11.0, cap_color, Weight::Semibold)))
                        .center_x(Length::Fill),
                );
            }
            PromptKind::Pin | PromptKind::Passkey => {
                let placeholder = if matches!(prompt.kind, PromptKind::Pin) { "PIN" } else { "Number" };
                let input = widget::text_input(placeholder, self.prompt_input.as_str())
                    .id(PROMPT_INPUT_ID.clone())
                    .on_input(Msg::PromptInput)
                    .on_submit(|_| Msg::PromptSubmit)
                    .width(Length::Fill);
                col = col.push(crate::widgets::text_field(input, 12.0, crate::widgets::FieldEdge::Filled, look));
            }
            PromptKind::Authorize => {}
        }
        col
    }

    /// Whether what there is can be sent, and what the button that does says.
    fn prompt_answer(&self, prompt: &PairPrompt) -> (bool, &'static str) {
        let can_submit = match prompt.kind {
            PromptKind::Pin => !self.prompt_input.is_empty(),
            PromptKind::Passkey => core_bt::parse_passkey(&self.prompt_input).is_ok(),
            PromptKind::Confirm { .. } | PromptKind::Authorize => true,
            _ => false,
        };
        let asks = matches!(prompt.kind, PromptKind::Confirm { .. } | PromptKind::Authorize);
        (can_submit, if asks { "Confirm" } else { "OK" })
    }

    /// The questions over the page, in the new look.
    pub fn modal_overlay<'a>(&'a self, look: &'a Look) -> Option<Element<'a, Msg>> {
        if !self.modal_open() {
            return None;
        }
        match self.prompt_shown() {
            Some(prompt) => Some(self.pair_sheet(prompt, look)),
            None => self.forget_target.as_ref().map(|target| forget_sheet(target, look)),
        }
    }

    pub fn modal_open(&self) -> bool {
        widgets::nevoa() && self.powered() && (self.prompt_shown().is_some() || self.forget_target.is_some())
    }

    /// What Escape does: the same as the button that says no.
    pub fn dismissal(&self) -> Option<Msg> {
        match self.prompt_shown().map(|p| &p.kind) {
            Some(PromptKind::DisplayPin { .. } | PromptKind::DisplayPasskey { .. }) => Some(Msg::PromptDismiss),
            Some(_) => Some(Msg::PromptCancel),
            None => self.forget_target.as_ref().map(|_| Msg::CancelForget),
        }
    }

    /// A failure is said in its card, before any question.
    fn prompt_shown(&self) -> Option<&PairPrompt> {
        self.pending_prompt.as_ref().filter(|_| self.pair_error.is_none())
    }

    /// A press outside it answers nothing: the device is waiting.
    fn pair_sheet<'a>(&'a self, prompt: &'a PairPrompt, look: &Look) -> Element<'a, Msg> {
        let name = widgets::styled::<Msg>(self.device_name(&prompt.device_mac), Style::Callout, false, look.fg_subtle);
        let col = widget::column::with_capacity(4).spacing(10).width(Length::Fill).push(name);
        let ask = widgets::question(Section::Bluetooth, prompt_heading(&prompt.kind), self.prompt_content(col, prompt, look), look);
        let ask = if matches!(prompt.kind, PromptKind::DisplayPin { .. } | PromptKind::DisplayPasskey { .. }) {
            ask.action(widgets::sheet_button("Close", Kind::Neutral, Some(Msg::PromptDismiss), look))
        } else {
            let (can_submit, ok) = self.prompt_answer(prompt);
            ask.action(widgets::sheet_button("Cancel", Kind::Neutral, Some(Msg::PromptCancel), look))
                .action(widgets::sheet_button(ok, Kind::Primary, can_submit.then_some(Msg::PromptSubmit), look))
        };
        widgets::sheet(ask, None, 1.0, look)
    }

    fn pair_prompt_card<'a>(&'a self, prompt: &'a PairPrompt, look: &Look) -> Element<'a, Msg> {
        let heading = prompt_heading(&prompt.kind);
        let device_title = self.device_name(&prompt.device_mac);

        let mut col = widget::column::with_capacity(6)
            .spacing(8)
            .width(Length::Fill)
            .push(text::<Msg>(heading, 12.0, look.fg_subtle, Weight::Normal))
            .push(text::<Msg>(device_title, 14.0, look.fg, Weight::Semibold).wrapping(Wrapping::None));

        col = self.prompt_content(col, prompt, look);

        let is_display = matches!(prompt.kind, PromptKind::DisplayPin { .. } | PromptKind::DisplayPasskey { .. });
        let mut buttons = widget::row::with_capacity(3)
            .spacing(8)
            .align_y(Alignment::Center)
            .push(widget::Space::new().width(Length::Fill));

        if is_display {
            buttons = buttons.push(small_button("Close", Some(Msg::PromptDismiss), look));
        } else {
            let (can_submit, ok_label) = self.prompt_answer(prompt);
            buttons = buttons
                .push(small_button("Cancel", Some(Msg::PromptCancel), look))
                .push(accent_button(ok_label, can_submit.then_some(Msg::PromptSubmit), look));
        }

        col = col.push(widget::container(buttons).padding(Padding { top: 4.0, right: 0.0, bottom: 0.0, left: 0.0 }));
        highlighted_card(col, look.accent, look)
    }

    fn pair_error_card<'a>(&'a self, err: &'a PairError, look: &Look) -> Element<'a, Msg> {
        let error_row = widget::row::with_children(vec![
            symbolic_icon("status/symbolic/dialog-error-symbolic.svg", 20, look.palette.danger),
            text::<Msg>(err.message.as_str(), 13.0, look.palette.danger, Weight::Semibold).into(),
        ])
        .spacing(10)
        .align_y(Alignment::Center);

        let buttons = widget::row::with_children(vec![
            widget::Space::new().width(Length::Fill).into(),
            small_button("Close", Some(Msg::ClearPairError), look),
            accent_button("Try again", Some(Msg::RetryPair), look),
        ])
        .spacing(8)
        .align_y(Alignment::Center);

        let body = widget::column::with_children(vec![
            text::<Msg>("Pairing failed", 12.0, look.palette.danger, Weight::Semibold).into(),
            text::<Msg>(err.name.as_str(), 14.0, look.fg, Weight::Semibold).wrapping(Wrapping::None).into(),
            widget::container(error_row).padding([4, 0]).into(),
            widget::container(buttons).padding(Padding { top: 4.0, right: 0.0, bottom: 0.0, left: 0.0 }).into(),
        ])
        .spacing(6)
        .width(Length::Fill);

        highlighted_card(body, look.palette.danger, look)
    }

    pub fn subscription(&self) -> Subscription<Msg> {
        let mut subs = vec![
            Subscription::run(devices_stream),
            Subscription::run(adapter_stream),
        ];
        if self.scanning {
            subs.push(Subscription::run_with(ScanKey(self.scan_epoch), |k| scan_stream(k.0)));
            subs.push(cosmic::iced::time::every(Duration::from_millis(85)).map(|_| Msg::SpinTick));
        }
        if let Some(job) = &self.pair_job {
            subs.push(Subscription::run_with(job.clone(), |j| pair_stream(j.epoch, j.mac.clone())));
        }
        Subscription::batch(subs)
    }
}

fn prompt_heading(kind: &PromptKind) -> &'static str {
    match kind {
        PromptKind::Pin => "Enter PIN",
        PromptKind::Passkey => "Enter passkey",
        PromptKind::DisplayPin { .. } | PromptKind::DisplayPasskey { .. } => "Enter on device",
        PromptKind::Confirm { .. } => "Confirm passkey",
        PromptKind::Authorize => "Authorize pairing",
    }
}

/// The words of the bar's own question.
fn forget_sheet<'a>(target: &'a ForgetTarget, look: &Look) -> Element<'a, Msg> {
    let words = forget_words(target);
    let ask = widgets::question(Section::Bluetooth, "Forget this device?", widgets::sheet_says(words, look), look)
        .action(widgets::sheet_button("Cancel", Kind::Neutral, Some(Msg::CancelForget), look))
        .action(widgets::sheet_button("Forget", Kind::Danger, Some(Msg::ConfirmForget), look));
    widgets::sheet(ask, Some(Msg::CancelForget), 1.0, look)
}

fn forget_words(target: &ForgetTarget) -> String {
    format!("\"{}\" will be unpaired. You'll have to pair it again to use it.", target.name)
}

fn symbolic_icon<'a>(path: &'static str, size: u16, color: Color) -> Element<'a, Msg> {
    if crate::widgets::nevoa() {
        return crate::icons::glyph(crate::icons::own_glyph(path), f32::from(size), color);
    }
    widget::icon::icon(crate::icons::whitesur(path))
        .size(size)
        .class(cosmic::theme::Svg::custom(move |_| cosmic::iced::widget::svg::Style { color: Some(color) }))
        .into()
}

fn highlighted_card<'a>(content: impl Into<Element<'a, Msg>>, border_color: Color, look: &Look) -> Element<'a, Msg> {
    let bg = look.card_bg;
    widget::container(widget::container(content).padding([12, 14]).width(Length::Fill))
        .width(Length::Fill)
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(bg)),
                border: Border { radius: RADIUS_GROUP.into(), width: 1.0, color: border_color },
                ..Default::default()
            }
        })))
        .into()
}

fn filled_button<'a>(label: &'a str, bg: Color, on_press: Option<Msg>) -> Element<'a, Msg> {
    let hover = mix(Color::WHITE, bg, 0.08);
    let pressed = mix(Color::BLACK, bg, 0.14);
    let make = move |fill: Color, alpha: f32| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(Color { a: alpha, ..fill }));
        s.border_radius = RADIUS_CTL.into();
        s.text_color = Some(Color { a: alpha, ..Color::WHITE });
        s
    };
    widget::button::custom(text::<Msg>(label, 12.0, Color::WHITE, Weight::Semibold).wrapping(Wrapping::None))
        .padding([6, 14])
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| make(bg, 1.0)),
            disabled: Box::new(move |_| make(bg, 0.45)),
            hovered: Box::new(move |_, _| make(hover, 1.0)),
            pressed: Box::new(move |_, _| make(pressed, 1.0)),
        })
        .on_press_maybe(on_press)
        .into()
}

fn accent_button<'a>(label: &'a str, on_press: Option<Msg>, look: &Look) -> Element<'a, Msg> {
    filled_button(label, look.accent, on_press)
}

fn danger_button<'a>(label: &'a str, on_press: Option<Msg>, look: &Look) -> Element<'a, Msg> {
    filled_button(label, look.palette.danger, on_press)
}

/// What is under the word of a button that failed, on a row that is lit: its
/// plate at rest and under the pointer.
fn under_failed(look: &Look) -> [Color; 2] {
    use lume_ui::palette::over;
    let p = &look.palette;
    let card = over(p.sheet.solid, p.sheet.card_solid, p.sheet.card_solid.a);
    let row = over(card, p.card.row_hover, p.card.row_hover.a);
    let plate = lume_ui::shell::button::Look::new(Kind::Stop, p);
    [plate.rest[0], plate.hover[0]].map(|c| over(row, c, c.a))
}

/// The red of that word: as near to the token's as reads there.
fn failed_ink(look: &Look) -> Color {
    lume_ui::palette::toward(look.palette.danger, look.palette.fg, &under_failed(look), lume_ui::palette::READS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_failed_is_read_on_a_row_that_is_lit() {
        if !widgets::nevoa() {
            return;
        }
        // The page is as solid at any opacity the user picks: so it stays.
        for (dark, opacity) in [true, false].into_iter().flat_map(|dark| [0.5, 0.7, 0.92, 1.0].map(|o| (dark, o))) {
            for accent in ["#006ECE", "#FF9500", "#5E5CE6", "#8E8E93", "#FFF3A0", "#222222"] {
                let look = Look::of_palette(lume_ui::palette::Palette::new(dark, crate::look::parse_hex(accent).unwrap(), opacity));
                for under in under_failed(&look) {
                    let is = lume_ui::palette::contrast(failed_ink(&look), under);
                    assert!(is >= 4.5, "{accent}, dark {dark}, at {opacity}: {is:.2}");
                }
            }
        }
    }

    #[test]
    fn the_key_to_type_is_read_in_the_new_look() {
        for dark in [true, false] {
            for accent in ["#006ECE", "#FF9500", "#5E5CE6", "#8E8E93", "#FFF3A0"] {
                let look = Look::new(dark, crate::look::parse_hex(accent).unwrap());
                let (plate, ink) = next_key(&look);
                if widgets::nevoa() {
                    let read = lume_ui::palette::contrast(ink, plate);
                    assert!(read >= 4.5, "{accent}, dark {dark}: {read:.2}");
                    let (ring, sheet) = (next_ring(&look), look.palette.sheet.solid);
                    let seen = lume_ui::palette::contrast(ring, sheet);
                    assert!(seen >= 3.0, "{accent}, dark {dark}: the ring is {seen:.2} on the sheet");
                    // Where it is seen it is the accent itself.
                    assert!(dark || accent != "#006ECE" || ring == look.accent, "{ring:?}");
                } else {
                    assert_eq!((ink, next_ring(&look)), (look.accent, look.accent));
                }
            }
        }
    }
}
