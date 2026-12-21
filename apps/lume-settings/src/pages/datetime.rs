//! Date & Time (DateTimePage.qml): timezone, automatic NTP sync, and topbar
//! clock display flags (24-hour, seconds, date, weekday).
//!
//! Timezone and NTP are read off the UI thread once per visit (`new`/`shown`)
//! with no polling. Clock display switches read directly from `ctx.store`
//! (`settings.json` + `DEFAULT_*`, identical to `lume-bar`) so async reads can
//! never race with clicks and refused writes revert the switch automatically.
//! Successful clock writes mirror to `gsettings` off the UI thread.

use cosmic::Element;
use cosmic::iced::{Length, Subscription, Task};
use cosmic::widget;
use serde_json::json;

use super::Ctx;
use crate::widgets::{card, group, page, row, switch_row};
use lume_settings_core::datetime::{self, ClockFormat};

pub struct Page {
    timezone: String,
    ntp_enabled: bool,
    timezones: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Read { timezone: String, ntp_enabled: bool },
    Timezone(usize),
    Ntp(bool),
    Format24h(bool),
    ShowSeconds(bool),
    ShowDate(bool),
    ShowWeekday(bool),
    Applied(Result<(), String>),
    Mirrored,
}

fn read_system_time() -> Task<Msg> {
    Task::future(async {
        let (timezone, ntp_enabled) = tokio::task::spawn_blocking(datetime::read_system_time)
            .await
            .unwrap_or_default();
        Msg::Read { timezone, ntp_enabled }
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

fn set_clock_flag(ctx: &mut Ctx, key: &'static str, on: bool) -> Task<Msg> {
    match ctx.store.set(key, json!(on)) {
        Ok(()) => mirror_gsetting(key, on),
        Err(e) => {
            log::warn!("settings.json {key}: {e}");
            Task::none()
        }
    }
}

impl Page {
    pub fn new(_ctx: &Ctx) -> (Page, Task<Msg>) {
        let page = Page {
            timezone: String::new(),
            ntp_enabled: false,
            timezones: datetime::common_timezones(),
        };
        (page, read_system_time())
    }

    pub fn shown(&mut self, _ctx: &Ctx) -> Task<Msg> {
        read_system_time()
    }

    pub fn update(&mut self, msg: Msg, ctx: &mut Ctx) -> Task<Msg> {
        match msg {
            Msg::Read { timezone, ntp_enabled } => {
                datetime::ensure_timezone(&mut self.timezones, &timezone);
                self.timezone = timezone;
                self.ntp_enabled = ntp_enabled;
            }
            Msg::Timezone(i) => {
                if let Some(zone) = self.timezones.get(i).cloned() {
                    if zone.is_empty() || zone == self.timezone {
                        return Task::none();
                    }
                    self.timezone = zone.clone();
                    return apply(move || datetime::set_timezone(&zone));
                }
            }
            Msg::Ntp(on) => {
                self.ntp_enabled = on;
                return apply(move || datetime::set_ntp(on));
            }
            Msg::Format24h(on) => return set_clock_flag(ctx, datetime::KEY_FORMAT_24H, on),
            Msg::ShowSeconds(on) => return set_clock_flag(ctx, datetime::KEY_SHOW_SECONDS, on),
            Msg::ShowDate(on) => return set_clock_flag(ctx, datetime::KEY_SHOW_DATE, on),
            Msg::ShowWeekday(on) => return set_clock_flag(ctx, datetime::KEY_SHOW_WEEKDAY, on),
            Msg::Applied(Ok(())) | Msg::Mirrored => {}
            Msg::Applied(Err(e)) => {
                log::warn!("datetime: {e}");
                return read_system_time();
            }
        }
        Task::none()
    }

    pub fn view<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;
        let clock = ClockFormat::from_store(&ctx.store);

        let tz_sub = if self.timezone.is_empty() { "—" } else { self.timezone.as_str() };
        let selected = self.timezones.iter().position(|z| z == &self.timezone);
        let tz_select: Element<'a, Msg> =
            crate::widgets::select(&self.timezones, selected, Msg::Timezone, look);

        let tz_card = card(vec![row("Time zone", Some(tz_sub.into()), tz_select, look)], look);

        let time_card = card(
            vec![
                switch_row("Automatic (NTP)", Some("Sync the clock from the network".into()), self.ntp_enabled, Msg::Ntp, look),
                switch_row("24-hour time", Some("Use 24-hour clock format".into()), clock.format_24h, Msg::Format24h, look),
                switch_row("Show seconds", Some("Display the seconds in the clock".into()), clock.show_seconds, Msg::ShowSeconds, look),
                switch_row("Show date", Some("Display the date in the clock".into()), clock.show_date, Msg::ShowDate, look),
                switch_row("Show weekday", Some("Display the day of the week".into()), clock.show_weekday, Msg::ShowWeekday, look),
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

#[cfg(test)]
mod tests {
    use super::*;
    use lume_settings_core::store::Store;

    fn test_ctx(path: std::path::PathBuf) -> Ctx {
        Ctx {
            store: Store::open(path),
            look: crate::look::Look::new(true, cosmic::iced::Color::WHITE),
            goto: None,
            page_scroll: super::super::PageScroll::default(),
        }
    }

    #[test]
    fn read_does_not_clobber_clock_click_and_broken_store_reverts_switch() {
        let dir = std::env::temp_dir().join(format!("lume-settings-dt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // A4: async Read arrives after a click on 24h; clock flag stays as clicked.
        let ok_path = dir.join("settings.json");
        std::fs::write(&ok_path, "{}\n").unwrap();
        let mut ctx = test_ctx(ok_path);
        let (mut page, _) = Page::new(&ctx);
        let _ = page.update(Msg::Format24h(false), &mut ctx);
        let _ = page.update(
            Msg::Read { timezone: "UTC".into(), ntp_enabled: true },
            &mut ctx,
        );
        assert_eq!(page.timezone, "UTC");
        assert!(page.ntp_enabled);
        assert!(!ClockFormat::from_store(&ctx.store).format_24h);

        // A5: malformed settings.json refuses the write and keeps the switch at its prior state.
        let bad_path = dir.join("broken.json");
        std::fs::write(&bad_path, "{ broken").unwrap();
        let mut bad_ctx = test_ctx(bad_path.clone());
        let (mut bad_page, _) = Page::new(&bad_ctx);
        let before = ClockFormat::from_store(&bad_ctx.store);
        let _ = bad_page.update(Msg::ShowSeconds(true), &mut bad_ctx);
        assert_eq!(ClockFormat::from_store(&bad_ctx.store), before);
        assert_eq!(std::fs::read_to_string(&bad_path).unwrap(), "{ broken");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
