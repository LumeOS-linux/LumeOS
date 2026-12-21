//! Date & Time (DateTimePage.qml): timezone, automatic NTP sync, and topbar
//! clock display flags (24-hour, seconds, date, weekday).
//!
//! State is read off the UI thread once per visit (`new`/`shown`) with no
//! polling. Clock display switches write to `settings.json` (watched live by
//! `lume-bar`) and mirror to `gsettings` off the UI thread; timezone and NTP
//! writes run `timedatectl` off the UI thread and reconcile on failure (for
//! example if Polkit authentication is cancelled).

use cosmic::Element;
use cosmic::iced::{Length, Subscription, Task};
use cosmic::widget;
use serde_json::json;

use super::Ctx;
use crate::widgets::{card, group, page, row, switch_row};
use lume_settings_core::datetime::{self, DateTimeState};

pub struct Page {
    state: DateTimeState,
    timezones: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Read(DateTimeState),
    Timezone(usize),
    Ntp(bool),
    Format24h(bool),
    ShowSeconds(bool),
    ShowDate(bool),
    ShowWeekday(bool),
    Applied(Result<(), String>),
    Mirrored,
}

fn read() -> Task<Msg> {
    Task::future(async {
        let state = tokio::task::spawn_blocking(datetime::read).await.unwrap_or_default();
        Msg::Read(state)
    })
}

fn apply(f: impl FnOnce() -> Result<(), String> + Send + 'static) -> Task<Msg> {
    Task::future(async move {
        let res = tokio::task::spawn_blocking(f).await.unwrap_or_else(|e| Err(e.to_string()));
        Msg::Applied(res)
    })
}

fn mirror_gsetting(key: &'static str, on: bool) -> Task<Msg> {
    Task::future(async move {
        let _ = tokio::task::spawn_blocking(move || datetime::mirror_clock_gsetting(key, on)).await;
        Msg::Mirrored
    })
}

impl Page {
    pub fn new(ctx: &Ctx) -> (Page, Task<Msg>) {
        let state = DateTimeState {
            format_24h: ctx.store.bool(datetime::KEY_FORMAT_24H, datetime::DEFAULT_FORMAT_24H),
            show_seconds: ctx.store.bool(datetime::KEY_SHOW_SECONDS, datetime::DEFAULT_SHOW_SECONDS),
            show_date: ctx.store.bool(datetime::KEY_SHOW_DATE, datetime::DEFAULT_SHOW_DATE),
            show_weekday: ctx.store.bool(datetime::KEY_SHOW_WEEKDAY, datetime::DEFAULT_SHOW_WEEKDAY),
            ..DateTimeState::default()
        };
        let page = Page { state, timezones: datetime::common_timezones() };
        (page, read())
    }

    pub fn shown(&mut self, _ctx: &Ctx) -> Task<Msg> {
        read()
    }

    pub fn update(&mut self, msg: Msg, ctx: &mut Ctx) -> Task<Msg> {
        match msg {
            Msg::Read(state) => {
                datetime::ensure_timezone(&mut self.timezones, &state.timezone);
                self.state = state;
            }
            Msg::Timezone(i) => {
                if let Some(zone) = self.timezones.get(i).cloned() {
                    if zone.is_empty() || zone == self.state.timezone {
                        return Task::none();
                    }
                    self.state.timezone = zone.clone();
                    return apply(move || datetime::set_timezone(&zone));
                }
            }
            Msg::Ntp(on) => {
                self.state.ntp_enabled = on;
                return apply(move || datetime::set_ntp(on));
            }
            Msg::Format24h(on) => {
                self.state.format_24h = on;
                ctx.set(datetime::KEY_FORMAT_24H, json!(on));
                return mirror_gsetting(datetime::KEY_FORMAT_24H, on);
            }
            Msg::ShowSeconds(on) => {
                self.state.show_seconds = on;
                ctx.set(datetime::KEY_SHOW_SECONDS, json!(on));
                return mirror_gsetting(datetime::KEY_SHOW_SECONDS, on);
            }
            Msg::ShowDate(on) => {
                self.state.show_date = on;
                ctx.set(datetime::KEY_SHOW_DATE, json!(on));
                return mirror_gsetting(datetime::KEY_SHOW_DATE, on);
            }
            Msg::ShowWeekday(on) => {
                self.state.show_weekday = on;
                ctx.set(datetime::KEY_SHOW_WEEKDAY, json!(on));
                return mirror_gsetting(datetime::KEY_SHOW_WEEKDAY, on);
            }
            Msg::Applied(Ok(())) | Msg::Mirrored => {}
            Msg::Applied(Err(e)) => {
                log::warn!("datetime: {e}");
                return read();
            }
        }
        Task::none()
    }

    pub fn view<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;

        let tz_sub = if self.state.timezone.is_empty() { "—" } else { self.state.timezone.as_str() };
        let selected = self.timezones.iter().position(|z| z == &self.state.timezone);
        let tz_select: Element<'a, Msg> =
            crate::widgets::select(&self.timezones, selected, Msg::Timezone, look);

        let tz_card = card(vec![row("Time zone", Some(tz_sub.into()), tz_select, look)], look);

        let time_card = card(
            vec![
                switch_row("Automatic (NTP)", Some("Sync the clock from the network".into()), self.state.ntp_enabled, Msg::Ntp, look),
                switch_row("24-hour time", Some("Use 24-hour clock format".into()), self.state.format_24h, Msg::Format24h, look),
                switch_row("Show seconds", Some("Display the seconds in the clock".into()), self.state.show_seconds, Msg::ShowSeconds, look),
                switch_row("Show date", Some("Display the date in the clock".into()), self.state.show_date, Msg::ShowDate, look),
                switch_row("Show weekday", Some("Display the day of the week".into()), self.state.show_weekday, Msg::ShowWeekday, look),
            ],
            look,
        );

        page(vec![
            crate::widgets::group_flush("Time Zone", tz_card, look),
            group("Time", time_card, look),
            widget::Space::new().height(Length::Fixed(8.0)).into(),
        ])
    }

    pub fn subscription(&self) -> Subscription<Msg> {
        Subscription::none()
    }
}
