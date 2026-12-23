//! The Wi-Fi island (WifiIsland.qml + WifiView.qml + WifiNetworkRow.qml):
//! radio switch, connected network with live kernel signal, captive portal
//! sign-in row, nearby networks with honest manual scan, password modal, and
//! a link to Wi-Fi Settings.

use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::core::widget::Id as WidgetId;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::widget::{Stack, text_input};
use cosmic::iced::{
    Alignment, Background, Border, Color, Event, Length, Padding, Shadow, Subscription, Vector, event, keyboard, mouse,
};
use cosmic::widget::{self, container, mouse_area, svg, text};
use lume_settings_core::wifi_connect::{Failure, Why};
use lume_shell_core::{captive, net, shell};
use lume_ui::palette;
use lume_ui::shell::button::{Kind, Size, button};
use lume_ui::shell::{fast_wheel, field, row, switch};
use lume_ui::text::{Style as TextStyle, styled};

use crate::{Look, glyphs};

use super::bluetooth::{answers, asking, at_least, panel_column};
use super::kit::{self, PAD};
use super::{Cx, Screen, Shared, Surface, run};

/// Maximum viewport height of the scrollable network list (`WifiView.qml`: `maxListH`).
const MAX_LIST_H: f32 = 300.0;
/// Minimum card height while the password modal is shown (`WifiView.qml`: 240).
const MODAL_MIN_H: f32 = 240.0;
/// Silent auto-scan cooldown on open (`WifiView.qml`: `autoScanCooldownMs`).
const AUTO_SCAN_COOLDOWN: Duration = Duration::from_secs(120);
/// Give-up window for the empty-list "Searching for networks…" state after radio-on.
const SCAN_WAIT_TIMEOUT: Duration = Duration::from_secs(12);
/// Spinner step interval matching `Spinner.qml` (8 spokes × 80 ms = 0.64 s/lap).
const SPIN_STEP: Duration = Duration::from_millis(80);
/// How long NetworkManager has to say whether a network is known, while the panel holds the
/// keyboard: then it is asked for its password, as an unknown one.
const KNOWN_TIMEOUT: Duration = Duration::from_secs(3);
const PW_INPUT_ID: &str = "wifi-password-input";

/// A password as typed, which `Debug` does not show.
#[derive(Clone)]
pub struct Typed(String);

impl std::fmt::Debug for Typed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

#[derive(Debug, Clone)]
pub enum Msg {
    /// New AP list from `net::watch_aps()` (or post-scan refresh).
    Aps(Vec<net::Ap>),
    /// Radio switch toggled in the header.
    ToggleWifi(bool),
    /// User pressed "Scan".
    ScanClick,
    /// Periodic retry while waiting for the first scan after radio-on.
    ScanRetry,
    /// `net::request_scan()` finished.
    ScanDone(Result<(), String>),
    /// 12 s give-up timer for `scan_wait` fired.
    ScanWaitTimeout(u64),
    /// Network row clicked `(ssid, secure)`.
    RowClick(String, bool),
    /// D-Bus lookup of whether a clicked secured SSID is already saved.
    KnownChecked(String, bool),
    /// Password text input changed.
    PasswordChanged(Typed),
    /// The password's field was clicked: the keyboard is on it.
    PasswordClicked,
    /// Submit password (Enter or Join button).
    SubmitPassword,
    /// Dismiss password modal (Cancel, backdrop click, or Escape).
    CancelPassword,
    /// `net::connect()` completed.
    ConnectDone {
        ssid: String,
        used_password: bool,
        result: Result<(), Failure>,
    },
    /// One-shot `captive::probe()` result on open.
    CaptiveResult(Option<String>),
    /// User pressed "Sign in to network…".
    OpenPortal,
    /// Scroll position update for top/bottom edge fade covers.
    Scrolled(fast_wheel::Viewport),
    /// 80 ms animation step for any visible spinner.
    SpinTick,
    /// User pressed "Wi-Fi Settings…".
    OpenSettings,
    /// Absorbs clicks inside the password dialog card.
    Noop,
}

pub struct Wifi {
    aps: Vec<net::Ap>,
    /// Optimistic `(desired, before)` radio state until NM catches up.
    wifi_override: Option<(bool, bool)>,
    /// True while a `net::request_scan()` future is in flight (kept across
    /// close/reopen so a second scan cannot pile on top of the live one).
    scanning: bool,
    /// Spinner shows only for a user-initiated scan (silent auto-scan hides it;
    /// clicking Scan mid-silent-scan adopts it).
    manual_scan: bool,
    last_scan: Option<Instant>,
    /// Radio just turned on and the AP cache is still empty.
    scan_wait: bool,
    scan_wait_epoch: u64,
    /// Password modal target SSID (`None` = modal closed).
    pending_ssid: Option<String>,
    /// The prompt came up long after the click, and has no keyboard until its field is clicked:
    /// the field says so, and shows no cursor.
    unclicked: bool,
    /// The network clicked, while NetworkManager is asked whether it is known.
    checking: Option<String>,
    password: String,
    connecting_ssid: Option<String>,
    connect_error: Option<Why>,
    /// The network that did not connect and that no password would help, and why: its row says it
    /// until the next attempt.
    failed: Option<(String, Why)>,
    /// Captive portal URL discovered by the one-shot probe on open.
    portal_url: Option<String>,
    scroll_vp: Option<fast_wheel::Viewport>,
    spin_phase: u8,
    animations: bool,
}

impl Default for Wifi {
    fn default() -> Self {
        Self {
            aps: Vec::new(),
            wifi_override: None,
            scanning: false,
            manual_scan: false,
            last_scan: None,
            scan_wait: false,
            scan_wait_epoch: 0,
            pending_ssid: None,
            unclicked: false,
            checking: None,
            password: String::new(),
            connecting_ssid: None,
            connect_error: None,
            failed: None,
            portal_url: None,
            scroll_vp: None,
            spin_phase: 0,
            animations: true,
        }
    }
}

impl Wifi {
    fn wifi_enabled(&self, net_enabled: bool) -> bool {
        match self.wifi_override {
            Some((desired, before)) if net_enabled == before => desired,
            _ => net_enabled,
        }
    }

    fn show_scanning(&self) -> bool {
        self.scanning && self.manual_scan
    }

    fn any_spinner_visible(&self) -> bool {
        self.show_scanning()
            || self.connecting_ssid.is_some()
            || (self.scan_wait && self.aps.is_empty())
    }

    fn start_scan(&mut self, manual: bool) -> Task<Msg> {
        if self.scanning {
            // Clicking Scan while a silent auto-scan is already running adopts it.
            if manual {
                self.manual_scan = true;
            }
            return Task::none();
        }
        if !manual && self.last_scan.is_some_and(|t| t.elapsed() < AUTO_SCAN_COOLDOWN) {
            return Task::none();
        }
        self.scanning = true;
        self.manual_scan = manual;
        cosmic::task::future(async { Msg::ScanDone(net::request_scan().await) })
    }

    fn start_connect(&mut self, ssid: String, password: Option<String>) -> Task<Msg> {
        let used_password = password.is_some();
        self.connecting_ssid = Some(ssid.clone());
        self.connect_error = None;
        self.failed = None;
        cosmic::task::future(async move {
            let result = net::connect(ssid.clone(), password).await;
            Msg::ConnectDone { ssid, used_password, result }
        })
    }

    /// Whether a failure brings up the prompt for `ssid`. One of a password whose prompt was
    /// cancelled meanwhile does not.
    fn asks_again(&self, ssid: &str, used_password: bool) -> bool {
        !used_password || self.pending_ssid.as_deref() == Some(ssid)
    }

    /// Whether the panel is to have the keyboard: with the prompt, and from the click that may
    /// bring it up. lume-comp gives it only for a click just made, and the answer in between has
    /// no time limit.
    fn wants_keys(&self) -> bool {
        self.pending_ssid.is_some() || self.checking.is_some()
    }

    /// The answer about `ssid`: whether it is still the one asked about.
    fn checked(&mut self, ssid: &str) -> bool {
        self.checking.take_if(|asked| asked == ssid).is_some()
    }

    /// The prompt for `ssid` after a failure: the one that is up, or, for a saved network, one
    /// that nobody clicked for just now.
    fn ask_again(&mut self, ssid: String, used_password: bool, why: Why) {
        self.unclicked = !used_password;
        self.pending_ssid = Some(ssid);
        // The saved one it is not: nobody typed it, and the prompt already asks for another.
        self.connect_error = Some(why).filter(|why| used_password || *why != Why::WrongPassword);
    }

    /// What the empty field says. Today's look has no word of the click: there it says so until
    /// something is typed.
    fn field_hint(&self) -> &'static str {
        if self.unclicked { "Click to type the password" } else { "Password" }
    }

    /// What the row of `ap` says of the last attempt, when it is not for the prompt to say.
    fn failed_words(&self, ap: &net::Ap) -> Option<&'static str> {
        self.failed.as_ref().filter(|(ssid, _)| *ssid == ap.ssid).map(|(_, why)| why.words())
    }

    fn cancel_password(&mut self) {
        self.pending_ssid = None;
        self.unclicked = false;
        self.checking = None;
        self.password.clear();
        self.connect_error = None;
    }

    fn height_signature(&self) -> (usize, usize, bool, bool) {
        let current = self.aps.iter().filter(|a| a.in_use).count();
        (self.aps.len(), current, self.scan_wait, self.portal_url.is_some())
    }
}

impl Surface for Wifi {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_wifi_island";
    const WIDTH: f32 = 300.0;
    const SERVICES: &'static [&'static str] = &["net"];

    fn on_warm(&mut self, shared: &Shared) -> Task<Msg> {
        if !shared.sv.net.wifi_enabled {
            return Task::none();
        }
        // One-shot read of NetworkManager's cached AP list (no active radio scan).
        cosmic::task::future(async { Msg::Aps(net::access_points().await) })
    }

    fn on_open(&mut self, shared: &Shared, _: &Screen) -> Task<Msg> {
        self.animations = shared.animations;
        self.wifi_override = None;
        self.cancel_password();
        self.portal_url = None;
        self.scroll_vp = None;
        if !shared.sv.net.wifi_enabled || !self.aps.is_empty() {
            self.scan_wait = false;
        }
        let probe = if shared.sv.net.wifi_connected {
            cosmic::task::future(async { Msg::CaptiveResult(captive::probe().await) })
        } else {
            Task::none()
        };
        let auto_scan = if shared.sv.net.wifi_enabled {
            self.start_scan(false)
        } else {
            Task::none()
        };
        Task::batch([probe, auto_scan])
    }

    fn on_close(&mut self) {
        self.cancel_password();
        self.failed = None;
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        // The keyboard only for the password prompt (WifiIsland.qml switches
        // keyboardFocus to OnDemand on `pendingSsid`), so an open island
        // never takes typing away from the window under it.
        let had = self.wants_keys();
        let task = self.handle(msg, cx);
        if self.wants_keys() != had {
            cx.keyboard(self.wants_keys());
        }
        task
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let look = &shared.look;
        let net_state = &shared.sv.net;
        let wifi_on = self.wifi_enabled(net_state.wifi_enabled);
        let busy = self.connecting_ssid.is_some();
        if kit::nevoa() {
            return self.panel(shared, wifi_on, busy);
        }

        let mut col: Vec<Element<'a, Msg>> = Vec::new();

        // Header: bold "Wi-Fi" title + compact switch.
        col.push(
            container(
                widget::row::with_children(vec![
                    container(kit::title("Wi-Fi", look.fg)).width(Length::Fill).into(),
                    switch::switch(wifi_on, Msg::ToggleWifi, *look)
                        .compact()
                        .animated(shared.animations)
                        .view(),
                ])
                .align_y(Alignment::Center),
            )
            .padding([0, PAD as u16])
            .height(24)
            .align_y(Alignment::Center)
            .into(),
        );
        col.push(kit::gap(8.0));

        if wifi_on {
            col.push(section_divider(look));

            if self.scan_wait && self.aps.is_empty() {
                col.push(
                    container(
                        widget::row::with_children(vec![
                            spinner_svg(13.0, look.fg_subtle, self.spin_phase),
                            text("Searching for networks…")
                                .size(lume_ui::text::px(11.0))
                                .wrapping(Wrapping::None)
                                .class(cosmic::style::Text::Color(look.fg_subtle))
                                .into(),
                        ])
                        .spacing(8)
                        .align_y(Alignment::Center),
                    )
                    .padding([0, PAD as u16])
                    .height(32)
                    .align_y(Alignment::Center)
                    .into(),
                );
            } else {
                let current_nets: Vec<&net::Ap> = self.aps.iter().filter(|a| a.in_use).collect();
                let other_nets: Vec<&net::Ap> = self.aps.iter().filter(|a| !a.in_use).collect();

                let mut list_items: Vec<Element<'a, Msg>> = Vec::new();

                // Connected row takes the live kernel signal from the bar service
                // so the pill and popup never disagree (WifiView.qml).
                for ap in &current_nets {
                    let sig = if net_state.wifi_connected { net_state.signal } else { ap.signal };
                    let connecting = self.connecting_ssid.as_deref() == Some(ap.ssid.as_str());
                    list_items.push(network_row(look, ap, sig, connecting, self.failed_words(ap), !busy, self.spin_phase));
                }

                // Captive portal sign-in row (shown when one-shot probe detected a portal).
                if self.portal_url.is_some() {
                    list_items.push(
                        row::row("Sign in to network…", *look)
                            .icon(kit::icon("login", 16.0, look.fg))
                            .on_press(Msg::OpenPortal)
                            .view(),
                    );
                }

                if !current_nets.is_empty() {
                    list_items.push(kit::gap(6.0));
                }

                // Section header + Scan control (or spinner while a manual scan runs).
                let heading = if current_nets.is_empty() { "Networks" } else { "Other Networks" };
                let scan_ctrl: Element<'a, Msg> = if self.show_scanning() {
                    spinner_svg(11.0, look.fg_subtle, self.spin_phase)
                } else {
                    mouse_area(
                        container(
                            text("Scan")
                                .size(lume_ui::text::px(11.0))
                                .font(cosmic::font::semibold())
                                .wrapping(Wrapping::None)
                                .class(cosmic::style::Text::Color(look.accent_text())),
                        )
                        .padding([3, 4]),
                    )
                    .interaction(mouse::Interaction::Pointer)
                    .on_press(Msg::ScanClick)
                    .into()
                };
                list_items.push(
                    container(
                        widget::row::with_children(vec![
                            container(
                                text(heading)
                                    .size(lume_ui::text::px(11.0))
                                    .font(cosmic::font::semibold())
                                    .wrapping(Wrapping::None)
                                    .class(cosmic::style::Text::Color(look.fg_subtle)),
                            )
                            .width(Length::Fill)
                            .into(),
                            scan_ctrl,
                        ])
                        .align_y(Alignment::Center),
                    )
                    .padding([0, PAD as u16])
                    .height(22)
                    .align_y(Alignment::Center)
                    .into(),
                );

                if other_nets.is_empty() {
                    let muted = palette::over(look.card.bg, look.fg_subtle, 0.8);
                    list_items.push(
                        container(
                            text(if self.show_scanning() { "Searching…" } else { "No other networks" })
                                .size(lume_ui::text::px(11.0))
                                .wrapping(Wrapping::None)
                                .class(cosmic::style::Text::Color(muted)),
                        )
                        .padding([0, PAD as u16])
                        .height(24)
                        .align_y(Alignment::Center)
                        .into(),
                    );
                } else {
                    for ap in &other_nets {
                        let connecting = self.connecting_ssid.as_deref() == Some(ap.ssid.as_str());
                        list_items.push(network_row(look, ap, ap.signal, connecting, self.failed_words(ap), !busy, self.spin_phase));
                    }
                }

                let scrolled = fast_wheel::fast_wheel(widget::column::with_children(list_items))
                    .width(Length::Fill)
                    .height(Length::Shrink)
                    .step(80.0)
                    .animations(shared.animations)
                    .on_scroll(Msg::Scrolled);
                let list_box = container(scrolled).width(Length::Fill).max_height(MAX_LIST_H);
                col.push(row::hover_gate(list_box));
            }
        }

        // Footer: hairline divider + "Wi-Fi Settings…".
        col.push(kit::gap(4.0));
        col.push(section_divider(look));
        col.push(kit::gap(2.0));
        col.push(kit::row_item(look, None, "Wi-Fi Settings…".into(), false, true, Msg::OpenSettings));
        col.push(kit::gap(6.0));

        let main_col = widget::column::with_children(col)
            .padding(Padding { top: PAD, bottom: 0.0, left: 0.0, right: 0.0 })
            .width(Length::Fill);

        let Some(ssid) = &self.pending_ssid else {
            return main_col.into();
        };

        // Ensure room for the centered password modal even when the list is short.
        let base = at_least(MODAL_MIN_H, container(main_col).width(Length::Fill).into());

        let modal = self.password_modal(look, ssid, busy);
        Stack::new().push(base).push(modal).width(Length::Fill).into()
    }

    fn subscription(&self, open: bool) -> Subscription<Msg> {
        if !open {
            return Subscription::none();
        }
        let mut subs = vec![Subscription::run(aps_stream)];
        if self.pending_ssid.is_some() {
            subs.push(event::listen_with(|ev, _, _| match ev {
                Event::Keyboard(keyboard::Event::KeyPressed {
                    key: keyboard::Key::Named(keyboard::key::Named::Escape),
                    ..
                }) => Some(Msg::CancelPassword),
                _ => None,
            }));
        }
        if self.animations && self.any_spinner_visible() {
            subs.push(Subscription::run(spinner_stream));
        }
        if self.scan_wait && self.aps.is_empty() {
            subs.push(Subscription::run(scan_retry_stream));
        }
        Subscription::batch(subs)
    }
}

impl Wifi {
    /// The approved panel: the network in use, the others, and the settings.
    fn panel<'a>(&'a self, shared: &Shared<'a>, on: bool, busy: bool) -> Element<'a, Msg> {
        let (look, net_state) = (&shared.look, &shared.sv.net);
        let radio = switch::switch(on, Msg::ToggleWifi, *look).animated(shared.animations).view();
        let mut col = vec![kit::head(look, "Wi-Fi", Some(radio))];
        if on {
            col.push(kit::rule(look));
        }
        if on && self.scan_wait && self.aps.is_empty() {
            let words = styled("Searching for networks…", TextStyle::Subheadline, false).class(cosmic::style::Text::Color(look.fg_subtle));
            let line = vec![spinner_svg(13.0, look.fg_subtle, self.spin_phase), words.into()];
            let line = widget::row::with_children(line).spacing(8).align_y(Alignment::Center);
            col.push(container(line).padding([0.0, PAD]).height(32).align_y(Alignment::Center).into());
        } else if on {
            let (current, others): (Vec<&net::Ap>, Vec<&net::Ap>) = self.aps.iter().partition(|a| a.in_use);
            let heading = if current.is_empty() { "Networks" } else { "Other Networks" };
            let has_current = !current.is_empty();
            let mut list: Vec<Element<'a, Msg>> = Vec::new();
            for ap in current {
                // The bar's own signal, so that its symbol and this one agree.
                let signal = if net_state.wifi_connected { net_state.signal } else { ap.signal };
                list.push(self.network(look, ap, signal, busy));
            }
            if self.portal_url.is_some() {
                list.push(kit::row_item(look, Some("login"), "Sign in to network…".into(), false, false, Msg::OpenPortal));
            }
            if has_current {
                list.push(kit::gap(6.0));
            }
            let scan = if self.show_scanning() {
                spinner_svg(11.0, look.fg_subtle, self.spin_phase)
            } else {
                button("Scan", *look).size(Size::Tiny).on_press(Msg::ScanClick).view()
            };
            list.push(kit::heading(look, heading.into(), Some(scan)));
            if others.is_empty() {
                let words = if self.show_scanning() { "Searching…" } else { "No other networks" };
                list.push(kit::note(look, words.into()));
            }
            list.extend(others.into_iter().map(|ap| self.network(look, ap, ap.signal, busy)));
            let scrolled = fast_wheel::fast_wheel(widget::column::with_children(list))
                .width(Length::Fill)
                .height(Length::Shrink)
                .step(80.0)
                .animations(shared.animations)
                .on_scroll(Msg::Scrolled);
            col.push(row::hover_gate(container(scrolled).width(Length::Fill).max_height(MAX_LIST_H)));
        }
        col.push(kit::rule(look));
        col.push(kit::row_item(look, None, "Wi-Fi Settings…".into(), false, true, Msg::OpenSettings));
        let Some(ssid) = &self.pending_ssid else { return panel_column(col) };

        let line = |s: &'a str, style, strong, color| -> Element<'a, Msg> {
            styled(s, style, strong).class(cosmic::style::Text::Color(color)).into()
        };
        let input = widget::text_input::text_input(self.field_hint(), self.password.as_str())
            .id(WidgetId::new(PW_INPUT_ID))
            .password()
            .on_input(|s| Msg::PasswordChanged(Typed(s)))
            .on_focus(Msg::PasswordClicked)
            .on_submit(|_| Msg::SubmitPassword)
            .width(Length::Fill);
        let name = styled(ssid.as_str(), TextStyle::Title3, true).wrapping(Wrapping::None).class(cosmic::style::Text::Color(look.fg));
        let mut ask: Vec<Element<'a, Msg>> = vec![
            line("Connect to", TextStyle::Callout, false, look.fg_subtle),
            container(name).width(Length::Fill).clip(true).into(),
            field::field(input, self.connect_error == Some(Why::WrongPassword), *look).into(),
        ];
        if let Some(why) = self.connect_error {
            ask.push(line(why.words(), TextStyle::Subheadline, false, look.danger));
        }
        let can_join = !self.password.is_empty() && !busy;
        let join = button(if busy { "…" } else { "Join" }, *look).strong().kind(Kind::Primary).width(92);
        let cancel = button("Cancel", *look).strong().width(92).on_press(Msg::CancelPassword);
        let answers = answers(10.0, cancel, join.on_press_maybe(can_join.then_some(Msg::SubmitPassword)));
        ask.push(container(answers).padding(Padding { top: 5.0, ..Padding::ZERO }).into());
        let ask = widget::column::with_children(ask).spacing(8);
        asking(panel_column(col), MODAL_MIN_H, kit::ask(look, Self::WIDTH - 30.0, ask, Msg::CancelPassword))
    }

    fn network<'a>(&'a self, look: &Look, ap: &net::Ap, signal: u8, busy: bool) -> Element<'a, Msg> {
        let connecting = self.connecting_ssid.as_deref() == Some(ap.ssid.as_str());
        let mark = svg(glyphs::wifi(signal, kit::disc_ink(look, ap.in_use))).width(15).height(15);
        let row = kit::disc_row(look, mark, ap.ssid.clone()).on(ap.in_use);
        let row = match self.failed_words(ap) {
            Some(words) => row.wrong(words).whole(),
            None => row.detail(state_of(ap, connecting)),
        };
        let row = row
            .on_press_maybe((!busy).then(|| Msg::RowClick(ap.ssid.clone(), ap.secure)));
        if connecting {
            return row.trailing(spinner_svg(13.0, look.fg_subtle, self.spin_phase)).view();
        }
        let mut end: Vec<Element<'a, Msg>> = Vec::new();
        if ap.secure {
            end.push(kit::icon("lock_fill", 13.0, look.fg_subtle));
        }
        if ap.in_use {
            end.push(kit::icon("checkmark_alt", 13.5, kit::check_ink(look, true)));
        }
        if end.is_empty() {
            return row.view();
        }
        row.trailing(widget::row::with_children(end).spacing(6).align_y(Alignment::Center)).view()
    }

    fn password_modal<'a>(&'a self, look: &Look, ssid: &'a str, busy: bool) -> Element<'a, Msg> {
        // Decision surface stays opaque (`Theme.modalBg`: solid pill tone). On the popups' material
        // the pill is a light veil, white once opaque: there the card's own gray, opaque.
        let modal_bg = if look.glass.is_some() { Color { a: 1.0, ..look.card.bg } } else { Color { a: 1.0, ..look.pill } };

        let pw_input = text_input(self.field_hint(), &self.password)
            .id(WidgetId::new(PW_INPUT_ID))
            .secure(true)
            .on_input(|s| Msg::PasswordChanged(Typed(s)))
            .on_submit(Msg::SubmitPassword)
            .size(lume_ui::text::px(13.0))
            .padding([7, 10])
            .width(Length::Fill);

        let mut dialog_items: Vec<Element<'a, Msg>> = vec![
            text("Connect to")
                .size(lume_ui::text::px(12.0))
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(look.fg_subtle))
                .into(),
            container(
                text(ssid)
                    .size(lume_ui::text::px(14.0))
                    .font(cosmic::font::semibold())
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(look.fg)),
            )
            .width(Length::Fill)
            .clip(true)
            .into(),
            pw_input.into(),
        ];

        if let Some(why) = self.connect_error {
            dialog_items.push(
                text(why.words())
                    .size(lume_ui::text::px(11.0))
                    .wrapping(Wrapping::Word)
                    .class(cosmic::style::Text::Color(look.danger))
                    .into(),
            );
        }

        let can_join = !self.password.is_empty() && !busy;
        let cancel_bg = palette::over(modal_bg, look.fg, if look.dark { 0.08 } else { 0.07 });
        let cancel_hover = look.hover;
        let cancel_pressed = palette::over(modal_bg, look.fg, if look.dark { 0.14 } else { 0.16 });
        let cancel_btn = modal_button(
            "Cancel",
            look.fg,
            cancel_bg,
            cancel_hover,
            cancel_pressed,
            Some(Msg::CancelPassword),
        );

        let join_label = if busy { "…" } else { "Join" };
        let join_bg = if can_join {
            look.accent
        } else {
            palette::over(modal_bg, look.accent, 0.5)
        };
        let join_hover = palette::over(look.accent, look.fg_on_accent, 0.08);
        // A press darkens the accent in both modes.
        let join_pressed = palette::over(look.accent, Color::BLACK, 0.16);
        let join_fg = if can_join {
            look.fg_on_accent
        } else {
            palette::over(join_bg, look.fg_on_accent, 0.7)
        };
        let join_btn = modal_button(
            join_label,
            join_fg,
            join_bg,
            join_hover,
            join_pressed,
            can_join.then_some(Msg::SubmitPassword),
        );

        dialog_items.push(
            container(
                widget::row::with_children(vec![
                    widget::Space::new().width(Length::Fill).into(),
                    cancel_btn,
                    join_btn,
                ])
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .padding(Padding { top: 5.0, bottom: 0.0, left: 0.0, right: 0.0 })
            .width(Length::Fill)
            .into(),
        );

        let shadow_color = Color { a: if look.dark { 0.50 } else { 0.18 }, ..look.card.shadow };
        let edge = look.card.edge;
        let card = mouse_area(
            container(widget::column::with_children(dialog_items).spacing(8).width(Length::Fill))
                .width(Self::WIDTH - 30.0)
                .padding([14, 15])
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(modal_bg.into()),
                    border: Border {
                        radius: lume_ui::tokens::RADIUS_DIALOG.into(),
                        width: 1.0,
                        color: edge,
                    },
                    shadow: Shadow {
                        color: shadow_color,
                        offset: Vector::new(0.0, 8.0),
                        blur_radius: 32.0,
                    },
                    ..Default::default()
                }))),
        )
        .on_press(Msg::Noop);

        // Transparent click-outside backdrop (no dim veil, matching WifiView.qml).
        mouse_area(
            container(card)
                .width(Length::Fill)
                .height(Length::Fill)
                .center_x(Length::Fill)
                .center_y(Length::Fill),
        )
        .on_press(Msg::CancelPassword)
        .into()
    }
}

fn focus_password() -> Task<Msg> {
    widget::text_input::focus(WidgetId::new(PW_INPUT_ID))
}

fn select_password() -> Task<Msg> {
    widget::text_input::select_all(WidgetId::new(PW_INPUT_ID))
}

/// Hairline divider with 4 px vertical air above and below (QML height 9).
fn section_divider<'a>(look: &Look) -> Element<'a, Msg> {
    container(kit::divider(look)).padding([4, 0]).width(Length::Fill).into()
}

/// One Wi-Fi network row (`WifiNetworkRow.qml`): signal gauge inside a 26 px
/// disc (accent when connected), SSID with its state under it, and trailing
/// lock / checkmark or spinner.
fn network_row<'a>(
    look: &Look,
    ap: &net::Ap,
    signal: u8,
    connecting: bool,
    failed: Option<&'static str>,
    enabled: bool,
    spin_phase: u8,
) -> Element<'a, Msg> {
    let disc_bg = if ap.in_use {
        look.accent
    } else if look.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.11)
    } else {
        Color::from_rgba(0.0, 0.0, 0.0, 0.08)
    };
    let sig_color = if ap.in_use { Color::WHITE } else { look.fg };
    let glass = look.glass.is_some();
    let disc = container(svg(glyphs::wifi(signal, sig_color)).width(15).height(15))
        .width(28)
        .height(28)
        .center_x(28)
        .center_y(28)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            // On the popups' glass the disc's relief is under it.
            background: (!glass).then(|| disc_bg.into()),
            border: Border { radius: 14.0.into(), ..Default::default() },
            ..Default::default()
        })));
    let disc = kit::disc(look, 14.0, ap.in_use.then_some(look.accent), disc);

    let sub = failed.unwrap_or_else(|| state_of(ap, connecting));
    let sub_color = match failed {
        Some(_) => look.danger,
        // The current network sits on a bubble on the glass (R-F70b M2).
        None if ap.in_use => look.subtle_on_bubble(),
        None => look.fg_subtle,
    };
    let label_lines: Vec<Element<'a, Msg>> = vec![
        text(ap.ssid.clone())
            .size(lume_ui::text::px(13.0))
            .font(cosmic::font::Font { weight: cosmic::iced::font::Weight::Medium, ..cosmic::font::default() })
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(look.fg))
            .into(),
        text(sub)
            .size(lume_ui::text::px(11.0))
            .wrapping(if failed.is_some() { Wrapping::Word } else { Wrapping::None })
            .class(cosmic::style::Text::Color(sub_color))
            .into(),
    ];
    let ssid_label = container(widget::column::with_children(label_lines).spacing(1))
        .width(Length::Fill)
        .clip(true);

    let mut trail: Vec<Element<'a, Msg>> = Vec::new();
    if connecting {
        trail.push(spinner_svg(13.0, look.fg_subtle, spin_phase));
    } else {
        if ap.secure {
            trail.push(kit::icon("lock_fill", 13.0, look.fg_subtle));
        }
        if ap.in_use {
            trail.push(kit::icon("checkmark_alt", 13.5, look.accent));
        }
    }

    let mut row_items: Vec<Element<'a, Msg>> = vec![disc, ssid_label.into()];
    if !trail.is_empty() {
        row_items.push(widget::row::with_children(trail).spacing(6).align_y(Alignment::Center).into());
    }
    let content = widget::row::with_children(row_items).spacing(10).align_y(Alignment::Center);

    let on_press = enabled.then(|| Msg::RowClick(ap.ssid.clone(), ap.secure));
    // On the popups' glass the rows round to 18, and the current network sits
    // in a bubble of the glass, a little taller (the approved preview).
    let radius = if glass { kit::GLASS_ROW_RADIUS } else { 10.0 };
    let height = if glass && ap.in_use { 48 } else { 44 };
    let content = container(content).align_y(Alignment::Center);
    // All of what went wrong, on the lines it takes.
    let content = if failed.is_some() { content.padding([6, 8]) } else { content.padding([0, 8]).height(height) };
    let button = widget::button::custom(content)
        .width(Length::Fill)
        .padding(0)
        .class(kit::bare_button(look.fg, radius))
        .on_press_maybe(on_press);
    let row = kit::row_veil(look, button, radius).enabled(enabled);
    let row: Element<'a, Msg> = if glass && ap.in_use { kit::bubble(look, radius, row) } else { row.into() };
    container(row).padding([0, 6]).into()
}

/// What a network's row says under its name.
fn state_of(ap: &net::Ap, connecting: bool) -> &'static str {
    match () {
        () if connecting => "Connecting…",
        () if ap.in_use => "Connected",
        () if ap.secure => "Secured",
        () => "Open network",
    }
}

/// 92 × 32 px modal action button (`WifiView.qml` `cancelBtn` / `connectBtn`).
fn modal_button<'a>(
    label: &'static str,
    fg: Color,
    bg: Color,
    hover: Color,
    pressed: Color,
    on_press: Option<Msg>,
) -> Element<'a, Msg> {
    let style = move |fill: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(fill));
        s.border_radius = 10.0.into();
        s.text_color = Some(fg);
        s.icon_color = Some(fg);
        s
    };
    widget::button::custom(
        container(text(label).size(lume_ui::text::px(12.0)).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(fg)))
            .width(92)
            .height(32)
            .center_x(92)
            .center_y(32),
    )
    .padding(0)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| style(bg)),
        disabled: Box::new(move |_| style(bg)),
        hovered: Box::new(move |_, _| style(hover)),
        pressed: Box::new(move |_, _| style(pressed)),
    })
    .on_press_maybe(on_press)
    .into()
}

/// 8-spoke vector activity spinner (`Spinner.qml`), crisp at any scale.
fn spinner_svg<'a>(size: f32, color: Color, phase: u8) -> Element<'a, Msg> {
    let [r, g, b, _] = color.into_rgba8();
    let hex = format!("#{r:02x}{g:02x}{b:02x}");
    let w = (size * 0.15).max(2.0);
    let h = size * 0.31;
    let rx = w / 2.0;
    let x = (size - w) / 2.0;
    let y = size * 0.02;
    let half = size / 2.0;
    let mut body = String::with_capacity(512);
    for i in 0..8u8 {
        let lag = (phase + 8 - i) % 8;
        let opacity = (1.0 - f32::from(lag) * (0.8 / 7.0)) * color.a;
        let deg = u16::from(i) * 45;
        body.push_str(&format!(
            r#"<rect x="{x:.2}" y="{y:.2}" width="{w:.2}" height="{h:.2}" rx="{rx:.2}" fill="{hex}" fill-opacity="{opacity:.3}" transform="rotate({deg} {half:.2} {half:.2})"/>"#,
        ));
    }
    let doc = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{size}" height="{size}" viewBox="0 0 {size} {size}">{body}</svg>"#
    );
    svg(svg::Handle::from_memory(doc.into_bytes())).width(size).height(size).into()
}

fn aps_stream() -> impl cosmic::iced::futures::Stream<Item = Msg> {
    cosmic::iced::stream::channel(4, async |mut out| {
        use cosmic::iced::futures::{SinkExt, StreamExt};
        let mut stream = net::watch_aps();
        while let Some(aps) = stream.next().await {
            if out.send(Msg::Aps(aps)).await.is_err() {
                return;
            }
        }
    })
}

fn spinner_stream() -> impl cosmic::iced::futures::Stream<Item = Msg> {
    cosmic::iced::stream::channel(1, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        loop {
            tokio::time::sleep(SPIN_STEP).await;
            if out.send(Msg::SpinTick).await.is_err() {
                return;
            }
        }
    })
}

fn scan_retry_stream() -> impl cosmic::iced::futures::Stream<Item = Msg> {
    cosmic::iced::stream::channel(1, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            if out.send(Msg::ScanRetry).await.is_err() {
                return;
            }
        }
    })
}

impl Wifi {
    fn handle(&mut self, msg: Msg, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        match msg {
            Msg::Aps(aps) => {
                let before = self.height_signature();
                self.aps = aps;
                if !self.aps.is_empty() {
                    self.scan_wait = false;
                }
                if self.height_signature() != before {
                    cx.remeasure();
                }
            }
            Msg::ToggleWifi(on) => {
                let current_net = cx.shared.sv.net.wifi_enabled;
                self.wifi_override = Some((on, current_net));
                self.portal_url = None;
                self.scan_wait_epoch = self.scan_wait_epoch.wrapping_add(1);
                let epoch = self.scan_wait_epoch;
                let timeout = if on {
                    self.scan_wait = true;
                    cosmic::task::future(async move {
                        tokio::time::sleep(SCAN_WAIT_TIMEOUT).await;
                        Msg::ScanWaitTimeout(epoch)
                    })
                } else {
                    self.scan_wait = false;
                    self.cancel_password();
                    Task::none()
                };
                cx.remeasure();
                return Task::batch([run(net::set_wifi(on)), timeout]);
            }
            Msg::ScanClick => {
                return self.start_scan(true);
            }
            Msg::ScanRetry => {
                if self.scan_wait && self.aps.is_empty() && self.wifi_enabled(cx.shared.sv.net.wifi_enabled) {
                    return self.start_scan(true);
                }
            }
            Msg::ScanDone(res) => {
                if let Err(err) = &res {
                    log::debug!("wifi scan: {err}");
                }
                self.scanning = false;
                self.manual_scan = false;
                self.last_scan = Some(Instant::now());
                if res.is_ok() {
                    return cosmic::task::future(async { Msg::Aps(net::access_points().await) });
                }
            }
            Msg::ScanWaitTimeout(epoch) => {
                if epoch == self.scan_wait_epoch && self.scan_wait {
                    self.scan_wait = false;
                    cx.remeasure();
                }
            }
            Msg::RowClick(ssid, secure) => {
                if self.connecting_ssid.is_some() {
                    return Task::none();
                }
                if !secure {
                    self.checking = None;
                    return self.start_connect(ssid, None);
                }
                self.checking = Some(ssid.clone());
                return cosmic::task::future(async move {
                    let known = tokio::time::timeout(KNOWN_TIMEOUT, net::is_known_ssid(&ssid)).await.unwrap_or(false);
                    Msg::KnownChecked(ssid, known)
                });
            }
            Msg::KnownChecked(ssid, known) => {
                // Closed, turned off or another one clicked meanwhile.
                if !self.checked(&ssid) || self.connecting_ssid.is_some() || self.pending_ssid.is_some() {
                    return Task::none();
                }
                if known {
                    return self.start_connect(ssid, None);
                }
                self.pending_ssid = Some(ssid);
                self.password.clear();
                self.connect_error = None;
                cx.remeasure();
                return focus_password();
            }
            Msg::PasswordChanged(pw) => {
                self.unclicked = false;
                self.password = pw.0;
            }
            Msg::PasswordClicked => self.unclicked = false,
            Msg::SubmitPassword => {
                if self.password.is_empty() || self.connecting_ssid.is_some() {
                    return Task::none();
                }
                let Some(ssid) = self.pending_ssid.clone() else { return Task::none() };
                let pw = self.password.clone();
                return self.start_connect(ssid, Some(pw));
            }
            Msg::CancelPassword => {
                if self.pending_ssid.is_some() {
                    self.cancel_password();
                    cx.remeasure();
                }
            }
            Msg::ConnectDone { ssid, used_password, result } => {
                if self.connecting_ssid.as_deref() == Some(ssid.as_str()) {
                    self.connecting_ssid = None;
                }
                match result {
                    Ok(()) => {
                        self.cancel_password();
                        cx.remeasure();
                        return cosmic::task::future(async { Msg::Aps(net::access_points().await) });
                    }
                    Err(err) => {
                        log::warn!("wifi connect to {ssid:?} failed: {err}");
                        if !used_password && !err.asks {
                            self.failed = Some((ssid, err.why));
                            cx.remeasure();
                            return Task::none();
                        }
                        if !self.asks_again(&ssid, used_password) {
                            return Task::none();
                        }
                        self.ask_again(ssid, used_password, err.why);
                        cx.remeasure();
                        return match err.why {
                            _ if self.unclicked => Task::none(),
                            // To type over it.
                            Why::WrongPassword => Task::batch([focus_password(), select_password()]),
                            _ => focus_password(),
                        };
                    }
                }
            }
            Msg::CaptiveResult(url) => {
                if self.portal_url != url {
                    self.portal_url = url;
                    cx.remeasure();
                }
            }
            Msg::OpenPortal => {
                if let Some(url) = &self.portal_url {
                    captive::open(url);
                    cx.close();
                }
            }
            Msg::Scrolled(vp) => {
                self.scroll_vp = Some(vp);
            }
            Msg::SpinTick => {
                self.spin_phase = (self.spin_phase + 1) % 8;
            }
            Msg::OpenSettings => {
                cx.close();
                shell::open_settings("wifi");
            }
            Msg::Noop => {}
        }
        Task::none()
    }

}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::surfaces::bluetooth::tests::heights;

    /// With one network the panel is shorter than what it asks: the buttons were cut off.
    #[test]
    fn the_prompt_has_its_room_over_a_short_list() {
        let home = net::Ap { ssid: "Home".into(), signal: 80, secure: true, in_use: false, path: String::new() };
        let on = Some((true, super::super::Services::default().net.wifi_enabled));
        let mut wifi = Wifi { aps: vec![home], wifi_override: on, ..Wifi::default() };
        let short = heights(&wifi).0;
        assert!(short < MODAL_MIN_H, "{short}");
        wifi.pending_ssid = Some("Home".into());
        for why in [None, Some(Why::WrongPassword), Some(Why::NotAllowed), Some(Why::Other)] {
            wifi.connect_error = why;
            let (panel, prompt) = heights(&wifi);
            assert_eq!(panel, MODAL_MIN_H);
            assert!(prompt > 100.0 && prompt < panel, "{why:?}: {prompt} in {panel}");
        }
    }

    #[test]
    fn what_no_password_helps_is_said_whole_in_its_row() {
        let home = net::Ap { ssid: "Home".into(), signal: 80, secure: true, in_use: false, path: String::new() };
        let on = Some((true, super::super::Services::default().net.wifi_enabled));
        let mut wifi = Wifi { aps: vec![home], wifi_override: on, ..Wifi::default() };
        let before = heights(&wifi).0;
        wifi.failed = Some(("Home".into(), Why::NotAllowed));
        // Two lines at least, and no prompt.
        assert!(heights(&wifi).0 > before + 8.0, "{} over {before}", heights(&wifi).0);
        assert!(wifi.pending_ssid.is_none() && !wifi.wants_keys());
        assert_eq!(wifi.failed_words(&wifi.aps[0]), Some(Why::NotAllowed.words()));
        // Until the next attempt, or until it is closed.
        let _ = wifi.start_connect("Home".into(), None);
        assert!(wifi.failed.is_none());
        wifi.failed = Some(("Home".into(), Why::Other));
        assert_eq!(wifi.failed_words(&wifi.aps[0]), Some(Why::Other.words()));
        wifi.on_close();
        assert!(wifi.failed.is_none());
    }

    #[test]
    fn a_cancelled_password_does_not_bring_the_prompt_back() {
        let mut wifi = Wifi { pending_ssid: Some("Home".into()), ..Wifi::default() };
        assert!(wifi.asks_again("Home", true));
        wifi.cancel_password();
        assert!(!wifi.asks_again("Home", true));
        // A saved network whose password no longer works asks for one.
        assert!(wifi.asks_again("Home", false));
    }

    #[test]
    fn the_keyboard_is_asked_for_from_the_click_on_a_network() {
        let mut wifi = Wifi::default();
        assert!(!wifi.wants_keys());
        wifi.checking = Some("Home".into());
        assert!(wifi.wants_keys(), "before the answer, which may be slow");
        // An answer about another network is late: this one's is still to come.
        assert!(!wifi.checked("Cafe") && wifi.wants_keys());
        // Known: it connects, and the keyboard goes back.
        assert!(wifi.checked("Home") && !wifi.wants_keys());
        // Closed before the answer: it brings nothing up.
        wifi.checking = Some("Home".into());
        wifi.on_close();
        assert!(!wifi.wants_keys() && !wifi.checked("Home"));
    }

    #[test]
    fn a_prompt_nobody_clicked_for_asks_for_the_click() {
        // A saved network whose password no longer works: seconds after the click.
        let mut wifi = Wifi::default();
        wifi.ask_again("Home".into(), false, Why::WrongPassword);
        assert!(wifi.unclicked && wifi.connect_error.is_none() && wifi.wants_keys());
        assert_eq!(wifi.field_hint(), "Click to type the password");
        // A wrong password typed in the prompt that is up: it has the keyboard already.
        wifi.ask_again("Home".into(), true, Why::WrongPassword);
        assert!(!wifi.unclicked && wifi.connect_error == Some(Why::WrongPassword));
        assert_eq!(wifi.field_hint(), "Password");
        // It may not be the password: that is said of a saved network too.
        wifi.ask_again("Home".into(), false, Why::Other);
        assert!(wifi.unclicked && wifi.connect_error == Some(Why::Other));
        // Closed, the next one starts anew.
        wifi.on_close();
        assert!(!wifi.unclicked && wifi.connect_error.is_none());
    }

    #[test]
    fn a_typed_password_is_not_in_debug() {
        assert_eq!(format!("{:?}", Msg::PasswordChanged(Typed("hunter2-f96".into()))), "PasswordChanged(<redacted>)");
    }
}
