//! Keyboard: layout, variant (e.g. `br` ABNT2 or `custom` / `backslash_p`),
//! repeat rate and delay, and NumLock on startup; and when the on-screen
//! keyboard comes up on its own (`on_screen_keyboard`).
//!
//! On `lume-comp`, settings persist to `settings.json` (`hypr_input`) and apply
//! live over `lume-comp.sock` via `WmAction::SetInput`.

use cosmic::Element;
use cosmic::iced::font::Weight;
use cosmic::iced::{Alignment, Length, Subscription, Task, mouse};
use cosmic::widget;
use serde_json::json;

use super::Ctx;
use crate::widgets::{
    CARD_PAD_H, FieldEdge, RADIUS_GROUP, ROW_MIN_H, ROW_PAD, card, card_flush, group, hover_bg,
    label, page, row, row_hover_color, segmented_control_enabled, stepper, switch_row, text, text_field,
};
use lume_settings_core::hypr_input;
use lume_shell_core::hypr;
use lume_shell_core::monitors::lume_wm::{self, OnScreenKeyboardMode};

const DEFAULT_REPEAT_RATE: i64 = 25;
const DEFAULT_REPEAT_DELAY: i64 = 600;
const RATE_MIN: i64 = hypr_input::REPEAT_RATE_MIN;
const RATE_MAX: i64 = hypr_input::REPEAT_RATE_MAX;
const DELAY_MIN: i64 = hypr_input::REPEAT_DELAY_MIN;
const DELAY_MAX: i64 = hypr_input::REPEAT_DELAY_MAX;

/// The key of settings.json that holds an [`OnScreenKeyboardMode`].
const ON_SCREEN_KEY: &str = "on_screen_keyboard";

const ON_SCREEN_MODES: [(OnScreenKeyboardMode, &str); 3] = [
    (OnScreenKeyboardMode::Touch, "With touch"),
    (OnScreenKeyboardMode::Always, "Always"),
    (OnScreenKeyboardMode::Never, "Never"),
];

/// The saved mode; the default when there is none, or none we know.
fn on_screen_mode(ctx: &Ctx) -> OnScreenKeyboardMode {
    ctx.store.get(ON_SCREEN_KEY).and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default()
}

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
    on_screen: OnScreenKeyboardMode,
    /// The compositor running has the keyboard ([`lume_wm::osk::supported`]).
    on_screen_works: Option<bool>,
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
    OnScreen(OnScreenKeyboardMode),
    OnScreenWorks(Option<bool>),
    Layout(usize),
    VariantInput(String),
    VariantSubmit,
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

        if hypr::is_lume_comp() {
            let (file_layout, kb_variant, layouts) =
                files_fut.await.unwrap_or_else(|_| (None, String::new(), hypr_input::fallback_layouts()));
            return Msg::Read(Box::new(KeyboardState {
                kb_layout: file_layout.unwrap_or_default(),
                kb_variant,
                repeat_rate: None,
                repeat_delay: None,
                numlock_by_default: None,
                layouts,
            }));
        }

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

fn apply_lume_input(action: lume_wm::WmAction) -> Task<Msg> {
    Task::future(async move {
        if let Err(err) = hypr_input::send_lume_comp_input_async(action).await {
            log::warn!("lume-comp set_input: {err}");
        }
        Msg::Applied
    })
}

fn ask_on_screen() -> Task<Msg> {
    if !hypr::is_lume_comp() {
        return Task::none();
    }
    Task::future(async { Msg::OnScreenWorks(lume_wm::osk::supported().await) })
}

fn on_screen_hint(works: bool) -> &'static str {
    if works { "When you tap a text field on the touchscreen" } else { "Sign out and back in to use it" }
}

fn apply_on_screen(mode: OnScreenKeyboardMode) -> Task<Msg> {
    if !hypr::is_lume_comp() {
        return Task::none();
    }
    Task::future(async move {
        if let Err(err) = lume_wm::lume_comp::send_action(lume_wm::WmAction::SetOnScreenKeyboard { mode }).await {
            log::warn!("lume-comp set_on_screen_keyboard: {err}");
        }
        Msg::Applied
    })
}

fn apply_input(key: &'static str, literal: String) -> Task<Msg> {
    if hypr::is_lume_comp() {
        if let Some(action) = hypr_input::set_input_action_from_kv(&["input"], key, &literal) {
            return apply_lume_input(action);
        }
        return Task::none();
    }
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
    pub fn new(ctx: &Ctx) -> (Page, Task<Msg>) {
        let layouts = hypr_input::fallback_layouts();
        let layout_options = hypr_input::layout_options(&layouts, "");
        let page = Page {
            on_screen: on_screen_mode(ctx),
            on_screen_works: None,
            kb_layout: String::new(),
            kb_variant: String::new(),
            repeat_rate: DEFAULT_REPEAT_RATE,
            repeat_delay: DEFAULT_REPEAT_DELAY,
            numlock_by_default: false,
            layouts,
            layout_options,
        };
        (page, Task::batch([read(), ask_on_screen()]))
    }

    pub fn shown(&mut self, ctx: &Ctx) -> Task<Msg> {
        self.on_screen = on_screen_mode(ctx);
        Task::batch([read(), ask_on_screen()])
    }

    fn sync_layout_options(&mut self) {
        self.layout_options = hypr_input::layout_options(&self.layouts, &self.kb_layout);
    }

    pub fn update(&mut self, msg: Msg, ctx: &mut Ctx) -> Task<Msg> {
        match msg {
            Msg::Read(state) => {
                let stored = ctx.store.object(hypr_input::SETTINGS_KEY);
                let stored_layout = stored
                    .and_then(|o| o.get("kbLayout"))
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                if let Some(saved) = stored_layout {
                    self.kb_layout = saved;
                } else if !state.kb_layout.is_empty() {
                    self.kb_layout = state.kb_layout;
                } else if self.kb_layout.is_empty() {
                    self.kb_layout = "br".to_string();
                }

                let stored_variant = stored
                    .and_then(|o| o.get("kbVariant"))
                    .and_then(serde_json::Value::as_str)
                    .map(|s| s.trim().to_string());
                if let Some(saved) = stored_variant {
                    self.kb_variant = saved;
                } else if !state.kb_variant.is_empty() {
                    self.kb_variant = state.kb_variant;
                }

                if let Some(rate) = state.repeat_rate.or_else(|| {
                    stored
                        .and_then(|o| o.get("repeatRate"))
                        .and_then(serde_json::Value::as_i64)
                }) {
                    self.repeat_rate = rate.clamp(RATE_MIN, RATE_MAX);
                }
                if let Some(delay) = state.repeat_delay.or_else(|| {
                    stored
                        .and_then(|o| o.get("repeatDelay"))
                        .and_then(serde_json::Value::as_i64)
                }) {
                    self.repeat_delay = delay.clamp(DELAY_MIN, DELAY_MAX);
                }
                if let Some(numlock) = state.numlock_by_default.or_else(|| {
                    stored
                        .and_then(|o| o.get("numlockByDefault"))
                        .and_then(serde_json::Value::as_bool)
                }) {
                    self.numlock_by_default = numlock;
                }
                if !state.layouts.is_empty() {
                    self.layouts = state.layouts;
                }
                self.sync_layout_options();
            }
            Msg::OnScreen(mode) => {
                if mode != self.on_screen {
                    self.on_screen = mode;
                    ctx.set(ON_SCREEN_KEY, json!(mode));
                    return apply_on_screen(mode);
                }
            }
            Msg::OnScreenWorks(works) => self.on_screen_works = works,
            Msg::Layout(i) => {
                if let Some(code) = self.layout_options.get(i).cloned()
                    && !code.is_empty()
                    && code != self.kb_layout
                {
                    self.kb_layout = code.clone();
                    // Preserve `backslash_p` for custom; clear incompatible variant when switching to standard layout.
                    let variant = if code == "custom" {
                        if self.kb_variant.is_empty() {
                            self.kb_variant = "backslash_p".to_string();
                        }
                        self.kb_variant.clone()
                    } else if self.kb_variant == "backslash_p" {
                        self.kb_variant.clear();
                        String::new()
                    } else {
                        self.kb_variant.clone()
                    };
                    self.sync_layout_options();
                    ctx.set_in_object(hypr_input::SETTINGS_KEY, "kbLayout", json!(code));
                    ctx.set_in_object(hypr_input::SETTINGS_KEY, "kbVariant", json!(variant));
                    if hypr::is_lume_comp() {
                        return apply_lume_input(lume_wm::WmAction::SetInput {
                            kb_layout: Some(code),
                            kb_variant: Some(variant),
                            kb_model: None,
                            kb_options: None,
                            repeat_rate: None,
                            repeat_delay: None,
                            accel_profile: None,
                            accel_speed: None,
                            left_handed: None,
                            natural_scroll: None,
                            tap_to_click: None,
                            disable_while_typing: None,
                            scroll_factor: None,
                        });
                    }
                    return apply_input("kb_layout", hypr_input::lua_string(&code));
                }
            }
            Msg::VariantInput(v) => {
                self.kb_variant = v;
            }
            Msg::VariantSubmit => {
                let variant = self.kb_variant.trim().to_string();
                self.kb_variant = variant.clone();
                ctx.set_in_object(hypr_input::SETTINGS_KEY, "kbVariant", json!(variant));
                if hypr::is_lume_comp() {
                    let layout = (!self.kb_layout.is_empty()).then(|| self.kb_layout.clone());
                    return apply_lume_input(lume_wm::WmAction::SetInput {
                        kb_layout: layout,
                        kb_variant: Some(variant),
                        kb_model: None,
                        kb_options: None,
                        repeat_rate: None,
                        repeat_delay: None,
                        accel_profile: None,
                        accel_speed: None,
                        left_handed: None,
                        natural_scroll: None,
                        tap_to_click: None,
                        disable_while_typing: None,
                        scroll_factor: None,
                    });
                }
                return apply_input("kb_variant", hypr_input::lua_string(&variant));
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

        let works = self.on_screen_works != Some(false);
        let on_screen_card = card(
            vec![row(
                "Show automatically",
                Some(on_screen_hint(works).into()),
                segmented_control_enabled(&ON_SCREEN_MODES, self.on_screen, Msg::OnScreen, false, works, look),
                look,
            )],
            look,
        );

        let selected = self.layout_options.iter().position(|l| l == &self.kb_layout);
        let layout_select: Element<'a, Msg> = if self.layout_options.is_empty() {
            label("—", 13.0, look.fg_subtle)
        } else {
            crate::widgets::select(&self.layout_options, selected, Msg::Layout, look)
        };
        let variant_input = widget::text_input("Default (e.g. abnt2, backslash_p)", &self.kb_variant)
            .on_input(Msg::VariantInput)
            .on_submit(|_| Msg::VariantSubmit)
            .width(Length::Fixed(210.0));
        let variant_ctl = text_field(variant_input, 13.0, FieldEdge::Filled, look);
        let layout_card = card(
            vec![
                row(
                    "Keyboard layout",
                    Some("XKB layout code (e.g. br for ABNT2, us, custom)".into()),
                    layout_select,
                    look,
                ),
                row(
                    "Layout variant",
                    Some("Press Enter to apply live (e.g. backslash_p, abnt2, intl)".into()),
                    variant_ctl,
                    look,
                ),
            ],
            look,
        );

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
                Some("Turn on NumLock when the LumeOS session starts".into()),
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
                Some("Customize LumeOS window, workspace, and shell shortcuts".into()),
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

        let mut groups = vec![
            crate::widgets::group_flush("Layout", layout_card, look),
            group("Repeat", repeat_card, look),
            group("NumLock", numlock_card, look),
            group("Shortcuts", shortcuts_card, look),
            widget::Space::new().height(Length::Fixed(8.0)).into(),
        ];
        // The other compositors never have it.
        if hypr::is_lume_comp() {
            groups.insert(0, group("On-screen keyboard", on_screen_card, look));
        }
        page(groups)
    }

    pub fn subscription(&self) -> Subscription<Msg> {
        Subscription::none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::look::Look;
    use lume_settings_core::store::Store;

    fn ctx(path: &std::path::Path) -> Ctx {
        let look = Look::new(true, cosmic::iced::Color::WHITE);
        Ctx { store: Store::open(path), look, goto: None, page_scroll: Default::default() }
    }

    #[test]
    fn on_screen_keyboard_is_saved_beside_the_other_keys_and_read_back() {
        let path = std::env::temp_dir().join(format!("lume-osk-setting-{}.json", std::process::id()));
        std::fs::write(&path, r##"{"accent":"#3E86BE","hypr_input":{"kbLayout":"br"}}"##).unwrap();

        let mut c = ctx(&path);
        let (mut page, _) = Page::new(&c);
        assert_eq!(page.on_screen, OnScreenKeyboardMode::default());
        for (mode, name) in [(OnScreenKeyboardMode::Never, "never"), (OnScreenKeyboardMode::Always, "always"), (OnScreenKeyboardMode::Touch, "touch")] {
            let _ = page.update(Msg::OnScreen(mode), &mut c);
            let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            assert_eq!(saved, json!({"accent": "#3E86BE", "hypr_input": {"kbLayout": "br"}, "on_screen_keyboard": name}));
            assert_eq!(Page::new(&ctx(&path)).0.on_screen, mode);
        }

        // A compositor that has no keyboard yet changes nothing of it.
        let _ = page.update(Msg::OnScreenWorks(Some(false)), &mut c);
        assert_eq!((page.on_screen_works, page.on_screen), (Some(false), OnScreenKeyboardMode::Touch));
        assert_eq!(on_screen_hint(false), "Sign out and back in to use it");

        // A mode of a later LumeOS counts as none.
        std::fs::write(&path, r#"{"on_screen_keyboard":"someday"}"#).unwrap();
        assert_eq!(on_screen_mode(&ctx(&path)), OnScreenKeyboardMode::default());
        let _ = std::fs::remove_file(&path);
    }
}
