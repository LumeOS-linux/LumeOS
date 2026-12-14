//! Keyboard (KeyboardPage.qml): keyboard layout, repeat rate and delay,
//! and NumLock on startup.
//!
//! Reads live state from Hyprland's socket (`j/getoption`) and the layout
//! from `~/.config/hypr/config/input.lua` once per visit (`new`/`shown`).
//! Changes apply live over the socket (`eval hl.config({input={...}})`) and,
//! as in the QML, are not written to the Hyprland config.

use cosmic::Element;
use cosmic::iced::font::Weight;
use cosmic::iced::{Alignment, Length, Subscription, Task, mouse};
use cosmic::widget;
use serde_json::json;

use super::Ctx;
use crate::widgets::{
    CARD_PAD_H, RADIUS_GROUP, ROW_MIN_H, ROW_PAD, card, card_flush, group, hover_bg, label, page,
    row, row_hover_color, stepper, switch_row, text,
};
use lume_settings_core::hypr_input;
use lume_shell_core::hypr;

const DEFAULT_REPEAT_RATE: i64 = 25;
const DEFAULT_REPEAT_DELAY: i64 = 600;
const RATE_MIN: i64 = hypr_input::REPEAT_RATE_MIN;
const RATE_MAX: i64 = hypr_input::REPEAT_RATE_MAX;
const DELAY_MIN: i64 = hypr_input::REPEAT_DELAY_MIN;
const DELAY_MAX: i64 = hypr_input::REPEAT_DELAY_MAX;

#[derive(Debug, Clone, Default)]
pub struct KeyboardState {
    pub kb_layout: String,
    pub kb_variant: String,
    pub repeat_rate: Option<i64>,
    pub repeat_delay: Option<i64>,
    pub numlock_by_default: Option<bool>,
    pub layouts: Vec<String>,
}

pub struct Page {
    kb_layout: String,
    kb_variant: String,
    repeat_rate: i64,
    repeat_delay: i64,
    numlock_by_default: bool,
    layouts: Vec<String>,
    layout_options: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Read(Box<KeyboardState>),
    Layout(usize),
    RepeatRate(f32),
    RepeatDelay(f32),
    Numlock(bool),
    OpenShortcuts,
    Applied,
}

fn read() -> Task<Msg> {
    Task::future(async {
        let files_fut = tokio::task::spawn_blocking(|| {
            let lua = std::fs::read_to_string(hypr_input::input_lua_path()).unwrap_or_default();
            let layout = hypr_input::read_string(&lua, "kb_layout");
            let variant = hypr_input::read_string(&lua, "kb_variant").unwrap_or_default();
            let layouts = hypr_input::list_keyboard_layouts();
            (layout, variant, layouts)
        });

        let (files_res, rate_res, delay_res, numlock_res, hypr_layout_res) = tokio::join!(
            files_fut,
            hypr::request("j/getoption input:repeat_rate"),
            hypr::request("j/getoption input:repeat_delay"),
            hypr::request("j/getoption input:numlock_by_default"),
            hypr::request("j/getoption input:kb_layout"),
        );

        let (file_layout, kb_variant, layouts) =
            files_res.unwrap_or_else(|_| (None, String::new(), hypr_input::fallback_layouts()));
        let kb_layout = file_layout
            .or_else(|| hypr_layout_res.ok().and_then(|j| hypr_input::parse_option_str(&j)))
            .unwrap_or_default();

        let state = KeyboardState {
            kb_layout,
            kb_variant,
            repeat_rate: rate_res.ok().and_then(|j| hypr_input::parse_option_int(&j)),
            repeat_delay: delay_res.ok().and_then(|j| hypr_input::parse_option_int(&j)),
            numlock_by_default: numlock_res.ok().and_then(|j| hypr_input::parse_option_bool(&j)),
            layouts,
        };
        Msg::Read(Box::new(state))
    })
}

fn apply_input(key: &'static str, literal: String) -> Task<Msg> {
    Task::future(async move {
        let eval_req = hypr_input::eval_input(key, &literal);
        match hypr::request(&eval_req).await {
            Ok(resp) => {
                let r = resp.trim();
                if !r.is_empty() && r != "ok" {
                    log::warn!("hyprland eval {key}: {r}");
                }
            }
            Err(e) => log::warn!("hyprland eval {key}: {e}"),
        }
        Msg::Applied
    })
}

impl Page {
    pub fn new(_ctx: &Ctx) -> (Page, Task<Msg>) {
        let layouts = hypr_input::fallback_layouts();
        let layout_options = hypr_input::layout_options(&layouts, "");
        let page = Page {
            kb_layout: String::new(),
            kb_variant: String::new(),
            repeat_rate: DEFAULT_REPEAT_RATE,
            repeat_delay: DEFAULT_REPEAT_DELAY,
            numlock_by_default: false,
            layouts,
            layout_options,
        };
        (page, read())
    }

    pub fn shown(&mut self, _ctx: &Ctx) -> Task<Msg> {
        read()
    }

    fn sync_layout_options(&mut self) {
        self.layout_options = hypr_input::layout_options(&self.layouts, &self.kb_layout);
    }

    pub fn update(&mut self, msg: Msg, ctx: &mut Ctx) -> Task<Msg> {
        match msg {
            Msg::Read(state) => {
                let stored_layout = ctx
                    .store
                    .object(hypr_input::SETTINGS_KEY)
                    .and_then(|o| o.get("kbLayout"))
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                if let Some(saved) = stored_layout {
                    self.kb_layout = saved;
                } else if !state.kb_layout.is_empty() {
                    self.kb_layout = state.kb_layout;
                }
                self.kb_variant = state.kb_variant;
                if let Some(rate) = state.repeat_rate {
                    self.repeat_rate = rate;
                }
                if let Some(delay) = state.repeat_delay {
                    self.repeat_delay = delay;
                }
                if let Some(numlock) = state.numlock_by_default {
                    self.numlock_by_default = numlock;
                }
                if !state.layouts.is_empty() {
                    self.layouts = state.layouts;
                }
                self.sync_layout_options();
            }
            Msg::Layout(i) => {
                if let Some(code) = self.layout_options.get(i).cloned()
                    && !code.is_empty()
                    && code != self.kb_layout
                {
                    self.kb_layout = code.clone();
                    self.sync_layout_options();
                    ctx.set_in_object(hypr_input::SETTINGS_KEY, "kbLayout", json!(code));
                    return apply_input("kb_layout", hypr_input::lua_string(&code));
                }
            }
            Msg::RepeatRate(v) => {
                let rate = (v.round() as i64).clamp(RATE_MIN, RATE_MAX);
                if rate != self.repeat_rate {
                    self.repeat_rate = rate;
                    ctx.set_in_object(hypr_input::SETTINGS_KEY, "repeatRate", json!(rate));
                    return apply_input("repeat_rate", rate.to_string());
                }
            }
            Msg::RepeatDelay(v) => {
                let delay = (v.round() as i64).clamp(DELAY_MIN, DELAY_MAX);
                if delay != self.repeat_delay {
                    self.repeat_delay = delay;
                    ctx.set_in_object(hypr_input::SETTINGS_KEY, "repeatDelay", json!(delay));
                    return apply_input("repeat_delay", delay.to_string());
                }
            }
            Msg::Numlock(on) => {
                self.numlock_by_default = on;
                ctx.set_in_object(hypr_input::SETTINGS_KEY, "numlockByDefault", json!(on));
                return apply_input("numlock_by_default", hypr_input::lua_bool(on).into());
            }
            Msg::OpenShortcuts => {
                ctx.goto = Some(crate::sections::Section::Shortcuts);
            }
            Msg::Applied => {}
        }
        Task::none()
    }

    pub fn view<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;

        let variant_sub = (!self.kb_variant.is_empty()).then(|| format!("Variant: {}", self.kb_variant).into());
        let selected = self.layout_options.iter().position(|l| l == &self.kb_layout);
        let layout_select: Element<'a, Msg> = if self.layout_options.is_empty() {
            label("—", 13.0, look.fg_subtle)
        } else {
            crate::widgets::select(&self.layout_options, selected, Msg::Layout, look)
        };
        let layout_card = card(vec![row("Keyboard layout", variant_sub, layout_select, look)], look);

        let rate_stepper = stepper(
            self.repeat_rate as f32,
            RATE_MIN as f32..=RATE_MAX as f32,
            1.0,
            Msg::RepeatRate,
            look,
        )
        .suffix(" /s");
        let delay_stepper = stepper(
            self.repeat_delay as f32,
            DELAY_MIN as f32..=DELAY_MAX as f32,
            50.0,
            Msg::RepeatDelay,
            look,
        )
        .suffix(" ms");
        let repeat_card = card(
            vec![
                row("Repeat rate", None, rate_stepper, look),
                row("Repeat delay", None, delay_stepper, look),
            ],
            look,
        );

        let numlock_card = card(
            vec![switch_row(
                "NumLock on at startup",
                Some("Turn on NumLock when Hyprland starts".into()),
                self.numlock_by_default,
                Msg::Numlock,
                look,
            )],
            look,
        );

        let chevron = text::<Msg>("›", 18.0, look.fg_subtle, Weight::Normal);
        let shortcuts_row_inner = widget::row::with_children(vec![
            widget::Space::new().width(0).height(ROW_MIN_H - 2.0 * ROW_PAD).into(),
            widget::container(row(
                "Keyboard Shortcuts",
                Some("Customize Hyprland window, workspace, and shell keybinds".into()),
                chevron,
                look,
            ))
            .width(Length::Fill)
            .into(),
        ])
        .align_y(Alignment::Center);
        let shortcuts_card = card_flush(
            widget::mouse_area(hover_bg(
                widget::container(shortcuts_row_inner).padding([ROW_PAD, CARD_PAD_H]).width(Length::Fill),
                row_hover_color(look),
                RADIUS_GROUP,
            ))
            .interaction(mouse::Interaction::Pointer)
            .on_press(Msg::OpenShortcuts),
            look,
        );

        page(vec![
            crate::widgets::group_flush("Layout", layout_card, look),
            group("Repeat", repeat_card, look),
            group("NumLock", numlock_card, look),
            group("Shortcuts", shortcuts_card, look),
            widget::Space::new().height(Length::Fixed(8.0)).into(),
        ])
    }

    pub fn subscription(&self) -> Subscription<Msg> {
        Subscription::none()
    }
}
