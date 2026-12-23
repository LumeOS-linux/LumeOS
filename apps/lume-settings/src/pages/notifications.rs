//! Notifications (NotificationsPage.qml): Do Not Disturb and per-app
//! muting.
//!
//! DND and the apps that sent notifications live in the shell, which
//! mirrors them to $XDG_RUNTIME_DIR/lumeos-notif-state.json
//! (`{"dnd": bool, "apps": [{"key", "name", "icon"}]}`); the page watches it
//! while on screen. The file is optional: without it DND reads off and only
//! the muted apps of settings.json are listed. DND is set through the
//! shell's IPC; muting writes `muted_apps` in settings.json.

use std::path::PathBuf;

use cosmic::Element;
use cosmic::iced::{Alignment, Length, Subscription, Task};
use cosmic::widget;
use serde_json::{Value, json};

use super::Ctx;
use crate::look::Look;
use crate::widgets::{card, label, page, slider, slider_row, switch_row, text};
use lume_settings_core::shell_ipc;
use lume_shell_core::notifications::{
    CARD_WIDTH_DEFAULT, CARD_WIDTH_KEY, CARD_WIDTH_MAX, CARD_WIDTH_MIN, CARD_WIDTH_STEP, clamp_card_width,
};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AppInfo {
    pub key: String,
    pub name: String,
    pub icon: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Mirror {
    pub dnd: bool,
    pub apps: Vec<AppInfo>,
}

pub struct Page {
    mirror: Mirror,
    icons: Vec<(String, widget::icon::Handle)>,
    /// Live drag preview for the notification card width slider (persisted on release).
    width: Option<f32>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Mirror(Mirror, Vec<(String, Option<PathBuf>)>),
    Dnd(bool),
    Width(f32),
    WidthDone,
    Mute(String, bool),
}

fn mirror_path() -> PathBuf {
    let dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
    PathBuf::from(dir).join("lumeos-notif-state.json")
}

fn parse_mirror(raw: &str) -> Mirror {
    let Ok(v) = serde_json::from_str::<Value>(raw) else { return Mirror::default() };
    let s = |a: &Value, k: &str| a.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    Mirror {
        dnd: v.get("dnd").and_then(Value::as_bool).unwrap_or(false),
        apps: v
            .get("apps")
            .and_then(Value::as_array)
            .map(|a| a.iter().map(|x| AppInfo { key: s(x, "key"), name: s(x, "name"), icon: s(x, "icon") }).collect())
            .unwrap_or_default(),
    }
}

fn read_mirror() -> Mirror {
    std::fs::read_to_string(mirror_path()).map(|r| parse_mirror(&r)).unwrap_or_default()
}

fn read_mirror_with_icons() -> (Mirror, Vec<(String, Option<PathBuf>)>) {
    let m = read_mirror();
    let icons = m.apps.iter().map(|a| (a.icon.clone(), crate::icons::resolve_app_icon_path(&a.icon))).collect();
    (m, icons)
}

fn read_mirror_task() -> Task<Msg> {
    Task::future(async {
        let (m, icons) = tokio::task::spawn_blocking(read_mirror_with_icons).await.unwrap_or_default();
        Msg::Mirror(m, icons)
    })
}

fn mirror_changes() -> impl cosmic::iced::futures::Stream<Item = Msg> {
    cosmic::iced::stream::channel(1, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        std::thread::spawn(move || {
            // Ends with the subscription (the window hidden, the page left).
            let _ = lume_settings_core::watch::watch_file_while(&mirror_path(), || !tx.is_closed(), || {
                let _ = tx.send(());
            });
        });
        while rx.recv().await.is_some() {
            let (m, icons) = tokio::task::spawn_blocking(read_mirror_with_icons).await.unwrap_or_default();
            if out.send(Msg::Mirror(m, icons)).await.is_err() {
                break;
            }
        }
        std::future::pending().await
    })
}

/// The apps the shell knows plus the muted ones it no longer has, by name.
fn known_apps(mirror: &Mirror, muted: &[String]) -> Vec<AppInfo> {
    let mut out: Vec<AppInfo> = Vec::new();
    for a in &mirror.apps {
        if !out.iter().any(|o| o.key == a.key) {
            out.push(a.clone());
        }
    }
    for k in muted {
        if !out.iter().any(|o| &o.key == k) {
            out.push(AppInfo { key: k.clone(), name: k.strip_prefix("web:").unwrap_or(k).to_string(), icon: String::new() });
        }
    }
    out.sort_by_key(|a| a.name.to_lowercase());
    out
}

/// Whether an app's switch is on. In the new look (`new`) on is that its popups
/// show; today it is that they do not. `muted_apps` says the same in both.
fn app_switch_on(muted: &[String], key: &str, new: bool) -> bool {
    muted.iter().any(|m| m == key) != new
}

/// What turning that switch `on`, or off, asks for.
fn app_switched(key: String, on: bool, new: bool) -> Msg {
    Msg::Mute(key, on != new)
}

impl Page {
    pub fn new(_ctx: &Ctx) -> (Page, Task<Msg>) {
        (Page { mirror: Mirror::default(), icons: Vec::new(), width: None }, read_mirror_task())
    }

    pub fn shown(&mut self, _ctx: &Ctx) -> Task<Msg> {
        self.width = None;
        read_mirror_task()
    }

    pub fn update(&mut self, msg: Msg, ctx: &mut Ctx) -> Task<Msg> {
        match msg {
            Msg::Mirror(m, icon_paths) => {
                self.icons = icon_paths.into_iter().map(|(n, p)| (n, crate::icons::handle_from_path(p))).collect();
                self.mirror = m;
            }
            Msg::Dnd(on) => {
                // Shown at once; the mirror confirms it when the shell has it.
                self.mirror.dnd = on;
                shell_ipc::set_dnd(on);
            }
            Msg::Width(v) => {
                self.width = Some(v);
            }
            Msg::WidthDone => {
                if let Some(v) = self.width.take() {
                    ctx.set(CARD_WIDTH_KEY, json!(clamp_card_width(v)));
                }
            }
            Msg::Mute(key, mute) => {
                let mut list = ctx.store.strings("muted_apps");
                list.retain(|k| *k != key);
                if mute {
                    list.push(key);
                }
                ctx.set("muted_apps", json!(list));
            }
        }
        Task::none()
    }

    fn icon_for(&self, name: &str) -> widget::icon::Handle {
        self.icons
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, h)| h.clone())
            .unwrap_or_else(|| crate::icons::handle_from_path(None))
    }

    /// The card of the apps, in the new look.
    fn app_rows<'a>(&'a self, apps: Vec<AppInfo>, muted: &[String], look: &Look) -> Element<'a, Msg> {
        use crate::widgets::{card_lines, empty_line, lead_row, line_least, styled, switch, words};
        let row_h = lume_ui::tokens::now().group.row_min_h;
        let about = "Apps that have sent notifications appear here. Turn one off to silence its popups.";
        let about = styled::<Msg>(about, lume_ui::text::Style::Subheadline, false, look.fg_subtle);
        let mut rows = vec![line_least(words(about), row_h)];
        if apps.is_empty() {
            rows.push(empty_line("No apps have sent notifications yet.", look));
        }
        for a in apps {
            let icon = widget::icon::icon(self.icon_for(&a.icon)).size(18);
            let popups = switch(app_switch_on(muted, &a.key, true), move |on| app_switched(a.key.clone(), on, true), look);
            rows.push(line_least(lead_row(icon, a.name, None, popups, look), row_h));
        }
        card_lines(rows, look)
    }

    pub fn view<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;
        let muted = ctx.store.strings("muted_apps");
        let dnd = card(
            vec![switch_row(
                "Do Not Disturb",
                Some("Suppress all notification popups; history is still recorded".into()),
                self.mirror.dnd,
                Msg::Dnd,
                look,
            )],
            look,
        );

        let saved_width = clamp_card_width(ctx.store.f64(CARD_WIDTH_KEY, f64::from(CARD_WIDTH_DEFAULT)) as f32);
        let width = self.width.unwrap_or(saved_width);
        let layout = card(
            vec![slider_row(
                "Notification width",
                // The number and its unit stay together where the line breaks.
                Some(if crate::widgets::nevoa() { "Popups and Notification Center (default 400\u{a0}px)" } else { "Card width for popups and Notification Center (default 400 px)" }.into()),
                format!("{} px", width.round() as i32),
                slider(
                    CARD_WIDTH_MIN..=CARD_WIDTH_MAX,
                    width,
                    CARD_WIDTH_STEP,
                    Msg::Width,
                    Some(Msg::WidthDone),
                    look,
                ),
                0.0,
                look,
            )],
            look,
        );

        let apps = known_apps(&self.mirror, &muted);
        if crate::widgets::nevoa() {
            return page(vec![
                crate::widgets::group_flush("Do Not Disturb", dnd, look),
                crate::widgets::group("Layout", layout, look),
                crate::widgets::group("Per-Application", self.app_rows(apps, &muted, look), look),
                widget::Space::new().height(8).into(),
            ]);
        }
        let mut col = widget::column::with_capacity(apps.len() * 2 + 2).push(
            widget::container(text::<Msg>(
                "Apps that have sent notifications appear here. Toggle to suppress their popups individually.",
                11.0,
                look.fg_subtle,
                cosmic::iced::font::Weight::Normal,
            ))
            .padding([0, 0, 4, 0]),
        );
        if apps.is_empty() {
            col = col.push(
                widget::container(label("No apps have sent notifications yet.", 13.0, look.fg_subtle))
                    .center_x(Length::Fill)
                    .padding([12, 0, 0, 0]),
            );
        }
        let n = apps.len();
        for (i, a) in apps.into_iter().enumerate() {
            let on = app_switch_on(&muted, &a.key, false);
            let key = a.key.clone();
            let row = widget::row::with_children(vec![
                widget::icon::icon(self.icon_for(&a.icon)).size(18).into(),
                widget::container(text::<Msg>(a.name, crate::widgets::FONT_ROW, look.fg, crate::widgets::WEIGHT_ROW))
                    .width(Length::Fill)
                    .into(),
                crate::widgets::switch(on, move |on| app_switched(key.clone(), on, false), look),
            ])
            .spacing(10)
            .align_y(Alignment::Center);
            // The column's 4 px spacing above each row, 6 px in it.
            col = col.push(widget::container(row).padding([10, 0, 6, 0]));
            if i + 1 < n {
                col = col.push(crate::widgets::fill(look.row_divider, Length::Fill, 1));
            }
        }

        page(vec![
            crate::widgets::group_flush("Do Not Disturb", dnd, look),
            crate::widgets::group("Layout", layout, look),
            crate::widgets::group("Per-Application", crate::widgets::card_pad(col.width(Length::Fill), 14.0, look), look),
            widget::Space::new().height(8).into(),
        ])
    }

    pub fn subscription(&self) -> Subscription<Msg> {
        Subscription::run(mirror_changes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirror_and_known_apps() {
        let m = parse_mirror(r#"{"dnd":true,"apps":[{"key":"org.x","name":"Xylo","icon":"x"},{"key":"a","name":"alpha","icon":""}]}"#);
        assert!(m.dnd);
        let k = known_apps(&m, &["web:mail.example".into(), "a".into()]);
        let names: Vec<_> = k.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["alpha", "mail.example", "Xylo"]);
        assert_eq!(parse_mirror("nope"), Mirror::default());
    }

    /// The two looks say it the other way round and keep the same.
    #[test]
    fn an_app_muted_in_one_look_is_muted_in_the_other() {
        let dir = std::env::temp_dir().join(format!("lume-settings-mute-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let open = |name: &str| {
            let path = dir.join(name);
            std::fs::write(&path, "{\"muted_apps\": [\"a\"], \"accent\": \"#006ECE\"}\n").unwrap();
            let ctx = Ctx {
                store: lume_settings_core::store::Store::open(path.clone()),
                look: Look::new(true, cosmic::iced::Color::WHITE),
                goto: None,
                page_scroll: super::super::PageScroll::default(),
            };
            (ctx, path)
        };
        let muted = |ctx: &Ctx| ctx.store.strings("muted_apps");
        let raw = |path: &PathBuf| std::fs::read_to_string(path).unwrap();
        let (mut today, today_file) = open("today.json");
        let (mut new, new_file) = open("new.json");
        let mut page = Page { mirror: Mirror::default(), icons: Vec::new(), width: None };

        // Muted already: on today, off in the new look; one never touched, the reverse.
        assert_eq!(["a", "b"].map(|k| app_switch_on(&muted(&today), k, false)), [true, false]);
        assert_eq!(["a", "b"].map(|k| app_switch_on(&muted(&new), k, true)), [false, true]);

        // Off in the new look writes what on writes today, to the byte.
        let _ = page.update(app_switched("b".into(), true, false), &mut today);
        let _ = page.update(app_switched("b".into(), false, true), &mut new);
        assert_eq!(muted(&new), ["a", "b"]);
        assert_eq!(raw(&today_file), raw(&new_file));

        // From one look to the other and back, on the same file: nothing changes.
        assert!(app_switch_on(&muted(&new), "b", false) && !app_switch_on(&muted(&new), "b", true));
        let before = raw(&new_file);
        for look in [false, true, false] {
            for key in ["a", "b", "c"] {
                let shown = app_switch_on(&muted(&new), key, look);
                assert_eq!(app_switch_on(&muted(&new), key, !look), !shown);
            }
        }
        assert_eq!(raw(&new_file), before);

        // Unmuted from the new look, it is off today.
        let _ = page.update(app_switched("a".into(), true, true), &mut new);
        assert_eq!(muted(&new), ["b"]);
        assert!(!app_switch_on(&muted(&new), "a", false));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
