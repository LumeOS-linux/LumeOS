//! Mouse & Touchpad (MousePage.qml): pointer sensitivity, acceleration profile,
//! left-handed mode, and touchpad toggles (shown when a touchpad is present).
//!
//! State is read from Hyprland's socket (`j/getoption`) and
//! `/proc/bus/input/devices` once per visit (`new`/`shown`). Changes apply
//! live via Hyprland `eval` and, as in the QML, are not written to the
//! Hyprland config.

use std::time::Duration;

use cosmic::Element;
use cosmic::iced::font::Weight;
use cosmic::iced::{Alignment, Length, Subscription, Task, mouse};
use cosmic::widget;
use serde_json::json;

use super::Ctx;
use super::decorations::{Unread, shown};
use super::free_pointer::FreeTuning;
use crate::look::Look;
use crate::widgets::{
    RADIUS_GROUP, card, card_flush, card_pad_h, group, hover_bg, page, row,
    row_hover_color, slider, switch_row, text,
};
use lume_settings_core::hypr_input::{self as hi, ACCEL_PROFILES, ACCEL_PROFILE_LABELS, MouseState};
use lume_settings_core::hypr_studio::FocusConfig;
use lume_shell_core::hypr;

pub struct Page {
    state: MouseState,
    accel_profiles: Vec<String>,
    /// Debounce counter so dragging the sensitivity slider writes once.
    sens_gen: u64,
    sens_dirty: bool,
    /// Keyboard pointer (Super+Alt+H), written to tuning.toml when a slider is let go.
    free: FreeTuning,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Read(MouseState),
    Sensitivity(f32),
    SensitivityDone,
    SaveSensitivity(u64),
    AccelProfile(usize),
    LeftHanded(bool),
    TapToClick(bool),
    NaturalScroll(bool),
    DisableWhileTyping(bool),
    OpenWindowFocus,
    FreeSpeed(f32),
    FreeSlow(f32),
    FreeMultiplier(f32),
    FreeRamp(f32),
    FreeSave,
    Done,
}

fn read(stored: Option<serde_json::Map<String, serde_json::Value>>) -> Task<Msg> {
    Task::future(async move {
        if hypr::is_lume_comp() {
            let has_touchpad = tokio::task::spawn_blocking(hi::detect_touchpad).await.unwrap_or(false);
            let mut st = MouseState { has_touchpad, ..MouseState::default() };
            if let Some(map) = stored {
                if let Some(sens) = map.get("sensitivity").and_then(serde_json::Value::as_f64) {
                    st.sensitivity = hi::round_sensitivity(sens);
                }
                if let Some(prof) = map
                    .get("accelProfile")
                    .and_then(serde_json::Value::as_str)
                    .and_then(hi::normalize_accel_profile)
                {
                    st.accel_profile = prof.to_string();
                }
                if let Some(v) = map.get("leftHanded").and_then(serde_json::Value::as_bool) {
                    st.left_handed = v;
                }
                if let Some(v) = map.get("tapToClick").and_then(serde_json::Value::as_bool) {
                    st.tap_to_click = v;
                }
                if let Some(v) = map.get("naturalScroll").and_then(serde_json::Value::as_bool) {
                    st.natural_scroll = v;
                }
                if let Some(v) = map.get("disableWhileTyping").and_then(serde_json::Value::as_bool) {
                    st.disable_while_typing = v;
                }
            }
            return Msg::Read(st);
        }
        let (sens, accel, left, tap, natural, dwt, touchpad) = tokio::join!(
            hypr::request("j/getoption input:sensitivity"),
            hypr::request("j/getoption input:accel_profile"),
            hypr::request("j/getoption input:left_handed"),
            hypr::request("j/getoption input:touchpad:tap_to_click"),
            hypr::request("j/getoption input:touchpad:natural_scroll"),
            hypr::request("j/getoption input:touchpad:disable_while_typing"),
            tokio::task::spawn_blocking(hi::detect_touchpad),
        );
        let float = |r: std::io::Result<String>| r.ok().and_then(|j| hi::parse_option_float(&j));
        let boolean = |r: std::io::Result<String>| r.ok().and_then(|j| hi::parse_option_bool(&j)).unwrap_or(false);
        Msg::Read(MouseState {
            sensitivity: float(sens).map(hi::round_sensitivity).unwrap_or(0.0),
            accel_profile: accel
                .ok()
                .and_then(|j| hi::parse_option_str(&j))
                .as_deref()
                .and_then(hi::normalize_accel_profile)
                .unwrap_or(ACCEL_PROFILES[0])
                .to_string(),
            left_handed: boolean(left),
            has_touchpad: touchpad.unwrap_or(false),
            tap_to_click: boolean(tap),
            natural_scroll: boolean(natural),
            disable_while_typing: boolean(dwt),
        })
    })
}

fn apply_kv(path: &'static [&'static str], key: &'static str, literal: String) -> Task<Msg> {
    if hypr::is_lume_comp() {
        let Some(action) = hi::set_input_action_from_kv(path, key, &literal) else {
            return Task::none();
        };
        return Task::future(async move {
            if let Err(err) = hi::send_lume_comp_input_async(action).await {
                log::warn!("lume-comp set_input ({key}): {err}");
            }
            Msg::Done
        });
    }
    let request = hi::eval_request(path, key, &literal);
    Task::future(async move {
        match hypr::request(&request).await {
            Ok(resp) => {
                let r = resp.trim();
                if !r.is_empty() && r != "ok" {
                    log::warn!("hyprland `{request}`: {r}");
                }
            }
            Err(e) => log::warn!("hyprland eval: {e}"),
        }
        Msg::Done
    })
}

impl Page {
    pub fn new(ctx: &Ctx) -> (Page, Task<Msg>) {
        let page = Page {
            state: MouseState::default(),
            accel_profiles: ACCEL_PROFILE_LABELS.iter().map(|p| p.to_string()).collect(),
            sens_gen: 0,
            sens_dirty: false,
            free: FreeTuning::load(),
        };
        let stored = ctx.store.object(hi::SETTINGS_KEY).cloned();
        (page, read(stored))
    }

    pub fn shown(&mut self, ctx: &Ctx) -> Task<Msg> {
        self.free = FreeTuning::load();
        read(ctx.store.object(hi::SETTINGS_KEY).cloned())
    }

    pub fn update(&mut self, msg: Msg, ctx: &mut Ctx) -> Task<Msg> {
        match msg {
            Msg::Read(state) => self.state = state,
            Msg::Sensitivity(v) => {
                let s = hi::round_sensitivity(v as f64);
                if (s - self.state.sensitivity).abs() > 1e-6 {
                    self.state.sensitivity = s;
                    self.sens_dirty = true;
                    self.sens_gen += 1;
                    let generation = self.sens_gen;
                    return Task::batch([
                        apply_kv(&["input"], "sensitivity", hi::format_sensitivity(s)),
                        Task::future(async move {
                            tokio::time::sleep(Duration::from_millis(150)).await;
                            Msg::SaveSensitivity(generation)
                        }),
                    ]);
                }
            }
            Msg::SensitivityDone => {
                if self.sens_dirty {
                    self.sens_dirty = false;
                    self.sens_gen += 1;
                    ctx.set_in_object(hi::SETTINGS_KEY, "sensitivity", json!(self.state.sensitivity));
                }
            }
            Msg::SaveSensitivity(generation) => {
                if generation == self.sens_gen && self.sens_dirty {
                    self.sens_dirty = false;
                    ctx.set_in_object(hi::SETTINGS_KEY, "sensitivity", json!(self.state.sensitivity));
                }
            }
            Msg::AccelProfile(i) => {
                if let Some(&profile) = ACCEL_PROFILES.get(i)
                    && profile != self.state.accel_profile
                {
                    self.state.accel_profile = profile.to_string();
                    ctx.set_in_object(hi::SETTINGS_KEY, "accelProfile", json!(profile));
                    return apply_kv(&["input"], "accel_profile", hi::lua_string(profile));
                }
            }
            Msg::LeftHanded(on) => {
                self.state.left_handed = on;
                ctx.set_in_object(hi::SETTINGS_KEY, "leftHanded", json!(on));
                return apply_kv(&["input"], "left_handed", hi::lua_bool(on).into());
            }
            Msg::TapToClick(on) => {
                self.state.tap_to_click = on;
                ctx.set_in_object(hi::SETTINGS_KEY, "tapToClick", json!(on));
                return apply_kv(&["input", "touchpad"], "tap_to_click", hi::lua_bool(on).into());
            }
            Msg::NaturalScroll(on) => {
                self.state.natural_scroll = on;
                ctx.set_in_object(hi::SETTINGS_KEY, "naturalScroll", json!(on));
                return apply_kv(&["input", "touchpad"], "natural_scroll", hi::lua_bool(on).into());
            }
            Msg::DisableWhileTyping(on) => {
                self.state.disable_while_typing = on;
                ctx.set_in_object(hi::SETTINGS_KEY, "disableWhileTyping", json!(on));
                return apply_kv(&["input", "touchpad"], "disable_while_typing", hi::lua_bool(on).into());
            }
            Msg::OpenWindowFocus => {
                ctx.goto = Some(crate::sections::Section::Decorations);
            }
            Msg::FreeSpeed(v) => self.free.speed = (v / 50.0).round() as f64 * 50.0,
            Msg::FreeSlow(v) => self.free.slow = (v as f64 * 100.0).round() / 100.0,
            Msg::FreeMultiplier(v) => self.free.multiplier = (v as f64 * 10.0).round() / 10.0,
            Msg::FreeRamp(v) => self.free.ramp_ms = (v / 10.0).round() as f64 * 10.0,
            Msg::FreeSave => {
                let free = self.free;
                return Task::future(async move {
                    if let Err(err) = tokio::task::spawn_blocking(move || free.save())
                        .await
                        .unwrap_or_else(|e| Err(std::io::Error::other(e)))
                    {
                        log::warn!("tuning.toml [hints.free]: {err}");
                    }
                    Msg::Done
                });
            }
            Msg::Done => {}
        }
        Task::none()
    }

    pub fn view<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;

        let accel_select: Element<'a, Msg> = crate::widgets::select(
            &self.accel_profiles,
            Some(hi::accel_profile_index(&self.state.accel_profile)),
            Msg::AccelProfile,
            look,
        );

        let mouse_card = card(
            vec![
                slider_row(
                    "Sensitivity",
                    hi::format_sensitivity(self.state.sensitivity),
                    slider(
                        -1.0..=1.0,
                        self.state.sensitivity as f32,
                        0.1,
                        Msg::Sensitivity,
                        Some(Msg::SensitivityDone),
                        look,
                    ),
                    look,
                ),
                row("Acceleration profile", None, accel_select, look),
                switch_row(
                    "Left-handed",
                    Some("Swap left and right buttons".into()),
                    self.state.left_handed,
                    Msg::LeftHanded,
                    look,
                ),
            ],
            look,
        );

        let mut blocks = vec![crate::widgets::group_flush("Mouse", mouse_card, look)];

        if self.state.has_touchpad {
            let touchpad_card = card(
                vec![
                    switch_row("Tap to click", None, self.state.tap_to_click, Msg::TapToClick, look),
                    switch_row("Natural scrolling", None, self.state.natural_scroll, Msg::NaturalScroll, look),
                    switch_row(
                        "Disable while typing",
                        Some("Ignore touchpad input while a key is held".into()),
                        self.state.disable_while_typing,
                        Msg::DisableWhileTyping,
                        look,
                    ),
                ],
                look,
            );
            blocks.push(group("Touchpad", touchpad_card, look));
        }

        let free_card = card(
            vec![
                crate::widgets::slider_row(
                    "Speed",
                    Some("Hold I J K L to move the pointer".into()),
                    format!("{:.0} px/s", self.free.speed),
                    slider(200.0..=4000.0, self.free.speed as f32, 50.0, Msg::FreeSpeed, Some(Msg::FreeSave), look),
                    0.0,
                    look,
                ),
                crate::widgets::slider_row(
                    "Precise (hold A)",
                    None,
                    format!("{:.0}%", self.free.slow * 100.0),
                    slider(0.05..=0.5, self.free.slow as f32, 0.01, Msg::FreeSlow, Some(Msg::FreeSave), look),
                    0.0,
                    look,
                ),
                crate::widgets::slider_row(
                    "Faster (each of S, D, F held)",
                    None,
                    format!("×{:.1}", self.free.multiplier),
                    slider(1.2..=4.0, self.free.multiplier as f32, 0.1, Msg::FreeMultiplier, Some(Msg::FreeSave), look),
                    0.0,
                    look,
                ),
                crate::widgets::slider_row(
                    "Time to full speed",
                    None,
                    format!("{:.0} ms", self.free.ramp_ms),
                    slider(0.0..=1000.0, self.free.ramp_ms as f32, 10.0, Msg::FreeRamp, Some(Msg::FreeSave), look),
                    0.0,
                    look,
                ),
            ],
            look,
        );
        blocks.push(group("Keyboard Pointer · Super+Alt+H", free_card, look));

        let focus = FocusConfig::load(&ctx.store);
        let focus_summary = if focus.hover_focus {
            format!("Hover focus On · {} ms delay", focus.hover_delay_ms)
        } else {
            "Hover focus Off · Click to focus".to_string()
        };
        let chevron: Element<'a, Msg> = if crate::widgets::nevoa() {
            crate::icons::glyph("chevron_right", 11.0, look.fg_subtle)
        } else {
            text::<Msg>("›", 18.0, look.fg_subtle, Weight::Normal).into()
        };
        let focus_row_inner = widget::row::with_children(vec![
            crate::widgets::row_strut(),
            widget::container(row("Window hover focus & raise", Some(focus_summary.into()), chevron, look))
                .width(Length::Fill)
                .into(),
        ])
        .align_y(Alignment::Center);
        let focus_card = card_flush(
            widget::mouse_area(hover_bg(
                widget::container(focus_row_inner).padding([crate::widgets::row_pad(), card_pad_h()]).width(Length::Fill),
                row_hover_color(look),
                RADIUS_GROUP,
            ))
            .interaction(mouse::Interaction::Pointer)
            .on_press(Msg::OpenWindowFocus),
            look,
        );
        // It leads to the tab Focus & Hover and says what is set there.
        if shown(Unread::Focus) {
            blocks.push(group("Window Behavior", focus_card, look));
        }

        blocks.push(widget::Space::new().height(Length::Fixed(8.0)).into());
        page(blocks)
    }

    pub fn subscription(&self) -> Subscription<Msg> {
        Subscription::none()
    }
}

/// A row with a right-aligned value and a slider underneath (`MousePage.qml`).
fn slider_row<'a>(
    title: &'a str,
    value: String,
    slider: impl Into<Element<'a, Msg>>,
    look: &Look,
) -> Element<'a, Msg> {
    crate::widgets::slider_row(title, None, value, slider, 0.0, look)
}
