//! Window Decorations (WindowDecorationsPage.qml + HyprDecorations.qml as
//! the Settings app runs it): gaps, corner radius, shadow, opacity, per-app
//! opacity exceptions, border size and colours, and Restore defaults.
//!
//! Values are read from the compositor once per visit. A change shows at
//! once, applies 50 ms later in one `eval hl.config(...)` and is stored
//! 300 ms later as a sparse override (`hypr_decorations`); the shell
//! re-applies the overrides on every Hyprland reload.

use std::time::Duration;

use cosmic::Element;
use cosmic::iced::{Alignment, Background, Border, Length, Subscription, Task};
use cosmic::widget;
use serde_json::{Map, Value, json};

use super::Ctx;
use crate::color_picker::{PickerMsg, PickerState};
use crate::look::Look;
use crate::widgets::{self, card, card_raw, group, label, page, row, small_button, stepper, switch_row, text};
use lume_settings_core::decorations::{self as deco, Current, Exception};
use lume_shell_core::hypr;

const ROWS: [(&str, &[&str]); 2] = [("Focused window", &["active1", "active2"]), ("Unfocused window", &["inactive"])];
/// Temporarily locks window opacity at 100% while blur & transparency are being reworked.
const OPACITY_LOCKED: bool = true;

pub struct Page {
    current: Current,
    /// Changes not yet stored (the QML's `_staged`).
    staged: Map<String, Value>,
    /// The shell's Super+W mode was on when the page opened: applies keep
    /// the focused window opaque until the user moves its opacity here.
    opaque: bool,
    apply_gen: u64,
    persist_gen: u64,
    open_classes: Vec<String>,
    add_options: Vec<String>,
    pending_lua: Vec<String>,
    lua_gen: u64,
    border_gen: u64,
    /// Hex being typed per border row.
    border_edit: [Option<String>; 2],
    picker: Option<(usize, PickerState)>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Read(Box<Current>, Vec<String>, bool),
    Options(Box<Current>),
    Set(&'static str, Value),
    Apply(u64),
    Persist(u64),
    ShadowEnabled(bool),
    ShadowIntensity(f32),
    Exception(String, f32, f32),
    RemoveException(String),
    AddException(usize),
    FlushLua(u64),
    BorderEdit(usize, String),
    BorderSubmit(usize),
    BorderPick(usize),
    Picker(PickerMsg),
    ApplyBorders(u64),
    Reset,
    Done,
}

async fn read_options(merged: Map<String, Value>) -> Current {
    let mut c = Current::default();
    for spec in &deco::SPECS {
        if let Ok(answer) = hypr::request(&format!("j/getoption {}", spec.path)).await {
            c.read_option(&answer, &merged);
        }
    }
    c
}

fn later(ms: u64, msg: Msg) -> Task<Msg> {
    Task::future(async move {
        tokio::time::sleep(Duration::from_millis(ms)).await;
        msg
    })
}

async fn send(req: String) {
    match hypr::request(&req).await {
        Ok(r) if !r.trim().is_empty() && r.trim() != "ok" => log::warn!("hyprland `{req}`: {}", r.trim()),
        Err(e) => log::warn!("hyprland: {e}"),
        _ => {}
    }
}

impl Page {
    pub fn new(ctx: &Ctx) -> (Page, Task<Msg>) {
        let mut page = Page {
            current: Current::default(),
            staged: Map::new(),
            opaque: false,
            apply_gen: 0,
            persist_gen: 0,
            open_classes: Vec::new(),
            add_options: Vec::new(),
            pending_lua: Vec::new(),
            lua_gen: 0,
            border_gen: 0,
            border_edit: [None, None],
            picker: None,
        };
        let task = page.shown(ctx);
        (page, task)
    }

    pub fn shown(&mut self, ctx: &Ctx) -> Task<Msg> {
        self.border_edit = [None, None];
        self.picker = None;
        let merged = self.merged(ctx);
        Task::future(async move {
            let current = read_options(merged).await;
            let classes = hypr::request("j/clients").await.map(|j| deco::open_classes(&j)).unwrap_or_default();
            let opaque = tokio::task::spawn_blocking(deco::opaque_mode_active).await.unwrap_or(false);
            Msg::Read(Box::new(current), classes, opaque)
        })
    }

    pub fn picker_open(&self) -> bool {
        self.picker.is_some()
    }

    pub fn picker_overlay<'a>(&'a self, look: &'a Look) -> Option<Element<'a, Msg>> {
        self.picker.as_ref().map(|(_, p)| p.view(look, Msg::Picker))
    }

    fn commit_border(&mut self, i: usize, hex: &str, ctx: &mut Ctx) -> Task<Msg> {
        let mode = if ctx.look.dark { "dark" } else { "light" };
        let colors = deco::border_colors(ctx.store.get("border_colors"));
        ctx.set("border_colors", deco::with_border(&colors, mode, ROWS[i].1, hex));
        self.border_gen += 1;
        // One reload for a burst; also lets settings.json land first.
        later(200, Msg::ApplyBorders(self.border_gen))
    }

    fn overrides(ctx: &Ctx) -> Map<String, Value> {
        ctx.store.get("hypr_decorations").and_then(Value::as_object).cloned().unwrap_or_default()
    }

    /// Overrides + what is in flight.
    fn merged(&self, ctx: &Ctx) -> Map<String, Value> {
        let mut m = Self::overrides(ctx);
        for (k, v) in &self.staged {
            m.insert(k.clone(), v.clone());
        }
        m
    }

    fn exceptions(ctx: &Ctx) -> Vec<Exception> {
        deco::exceptions(ctx.store.get("opacity_exceptions"))
    }

    fn sync_add_options(&mut self, ctx: &Ctx) {
        let taken: Vec<String> = Self::exceptions(ctx).into_iter().map(|e| e.class).collect();
        let mut opts = vec!["Choose…".to_string()];
        opts.extend(self.open_classes.iter().filter(|c| !taken.contains(c)).cloned());
        self.add_options = opts;
    }

    fn queue_lua(&mut self, stmt: String) -> Task<Msg> {
        self.pending_lua.push(stmt);
        self.lua_gen += 1;
        later(80, Msg::FlushLua(self.lua_gen))
    }

    fn set(&mut self, key: &'static str, value: Value) -> Task<Msg> {
        if OPACITY_LOCKED && matches!(key, "activeOpacity" | "inactiveOpacity") {
            return Task::none();
        }
        let v = deco::normalize(key, value);
        if key == "activeOpacity" {
            // Moving it here cancels Super+W (the shell sees the stored change).
            self.opaque = false;
        }
        self.current.set(key, &v);
        self.staged.insert(key.to_string(), v);
        self.apply_gen += 1;
        self.persist_gen += 1;
        Task::batch([later(50, Msg::Apply(self.apply_gen)), later(300, Msg::Persist(self.persist_gen))])
    }

    pub fn update(&mut self, msg: Msg, ctx: &mut Ctx) -> Task<Msg> {
        match msg {
            Msg::Read(current, classes, opaque) => {
                self.current = *current;
                self.open_classes = classes;
                self.opaque = opaque;
                self.sync_add_options(ctx);
            }
            Msg::Options(current) => self.current = *current,
            Msg::Set(key, value) => return self.set(key, value),
            Msg::Apply(generation) => {
                if generation != self.apply_gen {
                    return Task::none();
                }
                let merged = self.merged(ctx);
                let Some(req) = deco::eval_request(&merged, ctx.look.dark, self.opaque.then_some(1.0)) else {
                    return Task::none();
                };
                return Task::future(async move {
                    send(req).await;
                    // What the compositor holds now, keys without an override included.
                    Msg::Options(Box::new(read_options(merged).await))
                });
            }
            Msg::Persist(generation) => {
                if generation == self.persist_gen && !self.staged.is_empty() {
                    let merged = self.merged(ctx);
                    ctx.set("hypr_decorations", Value::Object(merged));
                    self.staged.clear();
                }
            }
            Msg::ShadowEnabled(on) => {
                let mut task = self.set("shadowEnabled", json!(on));
                // On at 0 % would show nothing: bring the intensity back too.
                if on && self.current.shadow_intensity() == 0 {
                    let color = deco::with_intensity(&self.current.shadow_color, 35);
                    task = Task::batch([task, self.set("shadowColor", json!(color))]);
                }
                return task;
            }
            Msg::ShadowIntensity(pct) => {
                let color = deco::with_intensity(&self.current.shadow_color, pct.round() as i64);
                return self.set("shadowColor", json!(color));
            }
            Msg::Exception(class, active, inactive) => {
                let mut list = Self::exceptions(ctx);
                let stmt = deco::set_exception(&mut list, &class, active as f64 / 100.0, inactive as f64 / 100.0);
                ctx.set("opacity_exceptions", deco::exceptions_value(&list));
                self.sync_add_options(ctx);
                return self.queue_lua(stmt);
            }
            Msg::RemoveException(class) => {
                let mut list = Self::exceptions(ctx);
                let stmt = deco::remove_exception(&mut list, &class);
                ctx.set("opacity_exceptions", deco::exceptions_value(&list));
                self.sync_add_options(ctx);
                return self.queue_lua(stmt);
            }
            Msg::AddException(i) => {
                if i > 0
                    && let Some(class) = self.add_options.get(i).cloned()
                {
                    return self.update(Msg::Exception(class, 100.0, 100.0), ctx);
                }
            }
            Msg::FlushLua(generation) => {
                if generation == self.lua_gen && !self.pending_lua.is_empty() {
                    let req = format!("eval {}", self.pending_lua.join(" "));
                    self.pending_lua.clear();
                    return Task::future(async move {
                        send(req).await;
                        Msg::Done
                    });
                }
            }
            Msg::BorderEdit(i, s) => self.border_edit[i] = Some(s),
            Msg::BorderSubmit(i) => {
                let Some(hex) = self.border_edit[i].take().as_deref().and_then(deco::parse_hex) else {
                    return Task::none();
                };
                return self.commit_border(i, &hex, ctx);
            }
            Msg::BorderPick(i) => {
                let mode = if ctx.look.dark { "dark" } else { "light" };
                let colors = deco::border_colors(ctx.store.get("border_colors"));
                let stored = deco::border_hex(&colors, mode, ROWS[i].1[0]);
                let current = self.border_edit[i].as_deref().unwrap_or(&stored);
                self.picker = Some((i, PickerState::from_hex(ROWS[i].0, current, ctx.look.accent)));
            }
            Msg::Picker(pm) => {
                if let Some((idx, p)) = self.picker.as_mut() {
                    let row_idx = *idx;
                    if let Some(done) = p.update(pm) {
                        self.picker = None;
                        if let Some(hex) = done {
                            self.border_edit[row_idx] = None;
                            return self.commit_border(row_idx, &hex.to_lowercase(), ctx);
                        }
                    }
                }
            }
            Msg::ApplyBorders(generation) => {
                if generation == self.border_gen {
                    return Task::future(async {
                        let _ = tokio::task::spawn_blocking(|| {
                            // toggle-theme rewrites colors.lua for the current mode and reloads Hyprland.
                            let home = std::env::var("HOME").unwrap_or_default();
                            let _ = std::process::Command::new(format!("{home}/.local/bin/toggle-theme"))
                                .args(["borders", "-q"])
                                .stdin(std::process::Stdio::null())
                                .status();
                        })
                        .await;
                        Msg::Done
                    });
                }
            }
            Msg::Reset => {
                // Only a reload truly gives a key back to decorations.lua.
                self.staged.clear();
                self.apply_gen += 1;
                self.persist_gen += 1;
                ctx.set("hypr_decorations", json!({}));
                return Task::future(async {
                    send("reload config-only".into()).await;
                    tokio::time::sleep(Duration::from_millis(60)).await;
                    Msg::Options(Box::new(read_options(Map::new()).await))
                });
            }
            Msg::Done => {}
        }
        Task::none()
    }

    pub fn view<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;
        let c = &self.current;
        let px = |key: &'static str, v: i64, max: f32| -> Element<'a, Msg> {
            stepper(v as f32, 0.0..=max, 1.0, move |x| Msg::Set(key, json!(x)), look).suffix(" px").view()
        };
        let pct = |key: &'static str, v: f64| -> Element<'a, Msg> {
            stepper((v * 100.0).round() as f32, 50.0..=100.0, 1.0, move |x| Msg::Set(key, json!((x / 100.0) as f64)), look)
                .suffix("%")
                .view()
        };

        let mut items: Vec<Element<'a, Msg>> = vec![
            widgets::group_flush(
                "GAPS",
                card(
                    vec![
                        row("Inner gap", None, px("gapsIn", c.gaps_in, 30.0), look),
                        row("Outer gap", None, px("gapsOut", c.gaps_out, 60.0), look),
                    ],
                    look,
                ),
                look,
            ),
            group("APPEARANCE", card(vec![row("Corner radius", None, px("rounding", c.rounding, 40.0), look)], look), look),
            group(
                "SHADOW",
                card(
                    vec![
                        switch_row(
                            "Window shadows",
                            Some("Shadow behind windows; costs some GPU on large displays".into()),
                            c.shadow_enabled,
                            Msg::ShadowEnabled,
                            look,
                        ),
                        row(
                            "Intensity",
                            None,
                            stepper(c.shadow_intensity() as f32, 0.0..=100.0, 5.0, Msg::ShadowIntensity, look)
                                .suffix("%")
                                .enabled(c.shadow_enabled)
                                .view(),
                            look,
                        ),
                    ],
                    look,
                ),
                look,
            ),
            group(
                "OPACITY",
                card(
                    if OPACITY_LOCKED {
                        let locked = |key: &'static str| -> Element<'a, Msg> {
                            stepper(100.0, 50.0..=100.0, 1.0, move |x| Msg::Set(key, json!((x / 100.0) as f64)), look)
                                .suffix("%")
                                .enabled(false)
                                .view()
                        };
                        let sub: Option<std::borrow::Cow<'a, str>> =
                            Some("Temporarily disabled while blur & transparency are being reworked".into());
                        vec![
                            row("Active window", sub.clone(), locked("activeOpacity"), look),
                            row("Inactive window", sub, locked("inactiveOpacity"), look),
                        ]
                    } else {
                        vec![
                            row("Active window", None, pct("activeOpacity", c.active_opacity), look),
                            row("Inactive window", None, pct("inactiveOpacity", c.inactive_opacity), look),
                        ]
                    },
                    look,
                ),
                look,
            ),
            group("OPACITY EXCEPTIONS", self.exceptions_card(ctx), look),
        ];

        let mode = if look.dark { "dark" } else { "light" };
        let colors = deco::border_colors(ctx.store.get("border_colors"));
        let mut border_rows = vec![row("Border size", None, px("borderSize", c.border_size, 10.0), look)];
        for (i, (title, roles)) in ROWS.iter().enumerate() {
            let stored = deco::border_hex(&colors, mode, roles[0]);
            let swatch_color = crate::look::parse_hex(&stored).unwrap_or(look.fg_subtle);
            let edge = look.card_edge;
            let swatch = widget::mouse_area(
                widget::container(widget::Space::new())
                    .width(24)
                    .height(24)
                    .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
                        background: Some(Background::Color(swatch_color)),
                        border: Border { radius: 7.0.into(), width: 1.0, color: edge },
                        ..Default::default()
                    }))),
            )
            .interaction(cosmic::iced::mouse::Interaction::Pointer)
            .on_press(Msg::BorderPick(i));
            let value = self.border_edit[i].clone().unwrap_or(stored);
            let input = widget::text_input("#rrggbb", value)
                .on_input(move |s| Msg::BorderEdit(i, s))
                .on_submit(move |_| Msg::BorderSubmit(i))
                .width(Length::Fixed(96.0));
            let suffix = widget::row::with_children(vec![swatch.into(), widgets::text_field(input, 13.0, widgets::FieldEdge::Filled, look).into()]).spacing(8).align_y(Alignment::Center);
            let sub = if look.dark { "Color in dark mode" } else { "Color in light mode" };
            border_rows.push(row(*title, Some(sub.into()), suffix, look));
        }
        items.push(group("BORDER", card(border_rows, look), look));

        if !Self::overrides(ctx).is_empty() || !self.staged.is_empty() {
            items.push(card(
                vec![row(
                    "Restore defaults",
                    Some("Discards this page's tweaks and returns to decorations.lua".into()),
                    small_button("Restore", Some(Msg::Reset), look),
                    look,
                )],
                look,
            ));
        }
        items.push(widget::Space::new().height(8).into());
        page(items)
    }

    fn exceptions_card<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look: &Look = &ctx.look;
        let mut col = widget::column::with_capacity(8).spacing(0);
        col = col.push(
            widget::container(text::<Msg>(
                "These apps ignore the opacity above and keep their own, focused and unfocused. Every other window follows the opacity above.",
                11.0,
                look.fg_subtle,
                cosmic::iced::font::Weight::Normal,
            ))
            .padding([10, 0]),
        );
        for e in Self::exceptions(ctx) {
            let (act, inact) = ((e.active * 100.0).round() as f32, (e.inactive * 100.0).round() as f32);
            let (c1, c2, c3) = (e.class.clone(), e.class.clone(), e.class.clone());
            let remove = widget::button::custom(widget::icon::from_name("window-close-symbolic").size(14))
                .padding(6)
                .on_press(Msg::RemoveException(c3))
                .class(widgets::button_class(look, 7.0));
            col = col.push(widgets::fill(look.row_divider, Length::Fill, 1));
            col = col.push(
                widget::row::with_children(vec![
                    widget::container(label(e.class, 13.0, look.fg)).width(Length::Fill).clip(true).into(),
                    label("Focused", 11.0, look.fg_subtle),
                    stepper(act, 50.0..=100.0, 1.0, move |v| Msg::Exception(c1.clone(), v, inact), look).suffix("%").view(),
                    label("Unfocused", 11.0, look.fg_subtle),
                    stepper(inact, 50.0..=100.0, 1.0, move |v| Msg::Exception(c2.clone(), act, v), look).suffix("%").view(),
                    remove.into(),
                ])
                .spacing(8)
                .align_y(Alignment::Center)
                .height(44),
            );
        }
        col = col.push(widgets::fill(look.row_divider, Length::Fill, 1));
        let has = self.add_options.len() > 1;
        let mut add = widget::row::with_capacity(2).spacing(10).align_y(Alignment::Center).height(44).push(
            widget::container(label(if has { "Add an open app" } else { "Open the app to add it here" }, 13.0, look.fg))
                .width(Length::Fill),
        );
        if has {
            add = add.push(crate::widgets::select(&self.add_options, Some(0), Msg::AddException, look));
        }
        col = col.push(add);
        card_raw(col, look)
    }

    pub fn subscription(&self) -> Subscription<Msg> {
        Subscription::none()
    }
}
