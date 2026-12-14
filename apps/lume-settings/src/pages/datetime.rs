//! Date & Time (DateTimePage.qml): timezone, automatic NTP sync, and GNOME
//! clock display flags (24-hour, seconds, date, weekday).
//!
//! State is read off the UI thread once per visit (`new`/`shown`) with no
//! polling. Writes run off the UI thread and reconcile on failure (for example
//! if Polkit authentication for `timedatectl` is cancelled).

use cosmic::Element;
use cosmic::iced::{Length, Subscription, Task};
use cosmic::widget;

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

impl Page {
    pub fn new(_ctx: &Ctx) -> (Page, Task<Msg>) {
        let page = Page { state: DateTimeState::default(), timezones: datetime::common_timezones() };
        (page, read())
    }

    pub fn shown(&mut self, _ctx: &Ctx) -> Task<Msg> {
        read()
    }

    pub fn update(&mut self, msg: Msg, _ctx: &mut Ctx) -> Task<Msg> {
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
                return apply(move || datetime::set_clock_format(on));
            }
            Msg::ShowSeconds(on) => {
                self.state.show_seconds = on;
                return apply(move || datetime::set_clock_show_seconds(on));
            }
            Msg::ShowDate(on) => {
                self.state.show_date = on;
                return apply(move || datetime::set_clock_show_date(on));
            }
            Msg::ShowWeekday(on) => {
                self.state.show_weekday = on;
                return apply(move || datetime::set_clock_show_weekday(on));
            }
            Msg::Applied(Ok(())) => {}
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
