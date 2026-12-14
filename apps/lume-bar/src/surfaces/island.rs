// SPDX-License-Identifier: GPL-3.0-or-later
//! LumeOS Dynamic Island Hub: expanded top-center live control panel with
//! three tabs — Live (media transport, active screen/voice recording, desktop
//! status), Actions (4x2 quick toggles & shell tools), and System (CPU, RAM,
//! GPU, battery, fan, and connected devices).

use std::time::Duration;

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::widget::{column, row, text::Wrapping};
use cosmic::iced::{Alignment, Border, Color, Length, Padding, Subscription, mouse};
use cosmic::widget::{self, container, mouse_area, text};
use lume_shell_core::{bluelight, caffeine, media, notifications, shell};

use super::{Cx, Placement, Screen, Shared, Surface, kit, run};
use crate::{Look, Message};

const WIDTH: f32 = 488.0;
const MAX_HEIGHT: f32 = 440.0;
const RADIUS: f32 = 20.0;

/// Dynamic Island is ALWAYS rich obsidian dark glass (even when desktop is light),
/// matching `--island-bg-expanded` in `docs/topbar-tahoe.html`.
fn obsidian_look(base: &Look) -> Look {
    Look::new(true, base.accent, 0.96)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Live,
    Actions,
    System,
}

#[derive(Debug, Clone)]
pub enum Msg {
    SelectTab(Tab),
    Close,
    Tick,
    MediaPlayPause,
    MediaPrev,
    MediaNext,
    OpenSurface(&'static str),
    StopScreenRec,
    StopVoice,
    ToggleDnd,
    ToggleNightLight,
    ToggleCaffeine,
    OpenSettings,
    OpenMonitor,
}

#[derive(Default)]
pub struct Island {
    tab: Tab,
    recording: bool,
}

fn send_media(cmd: media::Command) {
    if let Some(tx) = crate::MEDIA_TX.get() {
        let _ = tx.send(cmd);
    }
}

fn format_elapsed(since_unix: i64) -> String {
    let now = chrono::Utc::now().timestamp();
    let secs = (now - since_unix).max(0);
    let mins = secs / 60;
    let rem = secs % 60;
    format!("{mins:02}:{rem:02}")
}

fn focused_app_label(shared: &Shared<'_>) -> String {
    shared
        .hypr
        .clients
        .iter()
        .min_by_key(|c| c.focus_history_id)
        .map(|c| {
            let raw = if !c.class.trim().is_empty() {
                c.class.trim()
            } else {
                c.title.trim()
            };
            pretty_app_name(raw)
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "LumeOS".to_string())
}

pub(crate) fn pretty_app_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "LumeOS".to_string();
    }
    let lower = trimmed.to_ascii_lowercase();

    // Chrome / Chromium / Brave PWAs arrive as `chrome-<host>__-Default` or
    // `chrome-<host>__-Profile_1` (e.g. `chrome-mail.google.com__-Default`).
    let pwa_host = lower
        .strip_prefix("chrome-")
        .or_else(|| lower.strip_prefix("chromium-"))
        .or_else(|| lower.strip_prefix("brave-"))
        .map(|rest| {
            let host = rest.split("__").next().unwrap_or(rest);
            let host = host.strip_suffix("-default").unwrap_or(host);
            host.trim_matches(|c: char| c == '_' || c == '-' || c == '.')
        });

    if let Some(host) = pwa_host.filter(|h| !h.is_empty()) {
        let known = match host {
            h if h.contains("whatsapp") => Some("WhatsApp"),
            h if h.starts_with("mail.google") || h.contains("gmail") => Some("Gmail"),
            h if h.starts_with("music.youtube") => Some("YouTube Music"),
            h if h.contains("youtube") => Some("YouTube"),
            h if h.contains("claude.ai") || h == "claude" => Some("Claude"),
            h if h.contains("chatgpt") || h.contains("openai") => Some("ChatGPT"),
            h if h.contains("gemini.google") => Some("Gemini"),
            h if h.contains("calendar.google") => Some("Calendar"),
            h if h.contains("meet.google") => Some("Google Meet"),
            h if h.contains("drive.google") => Some("Google Drive"),
            h if h.contains("docs.google") => Some("Google Docs"),
            h if h.contains("github") => Some("GitHub"),
            h if h.contains("figma") => Some("Figma"),
            h if h.contains("notion") => Some("Notion"),
            h if h.contains("linear.app") => Some("Linear"),
            h if h.contains("slack") => Some("Slack"),
            h if h.contains("discord") => Some("Discord"),
            h if h.contains("telegram") => Some("Telegram"),
            h if h.contains("spotify") => Some("Spotify"),
            h if h == "x.com" || h.contains("twitter") => Some("X"),
            _ => None,
        };
        if let Some(name) = known {
            return truncate_chars(name, 18);
        }
        // Strip leading subdomain (`www.`, `web.`, `app.`) and trailing TLD
        // (`.com`, `.org`, `.net`, `.ai`, `.io`, `.app`, `.dev`, `.br`, `.co`).
        let mut h = host;
        for pre in ["www.", "web.", "app.", "m."] {
            h = h.strip_prefix(pre).unwrap_or(h);
        }
        for suf in [".com.br", ".com", ".org", ".net", ".ai", ".io", ".app", ".dev", ".br", ".co"] {
            h = h.strip_suffix(suf).unwrap_or(h);
        }
        let stem = h.rsplit('.').next().unwrap_or(h).replace(['-', '_'], " ");
        let stem = stem.trim();
        if !stem.is_empty() {
            let mut chars = stem.chars();
            let titled = match chars.next() {
                Some(first) if first.is_ascii_lowercase() => {
                    format!("{}{}", first.to_ascii_uppercase(), chars.as_str())
                }
                _ => stem.to_string(),
            };
            return truncate_chars(&titled, 18);
        }
    }

    let tail = trimmed.rsplit('.').next().unwrap_or(trimmed).trim();
    if tail.is_empty() {
        return "LumeOS".to_string();
    }
    let clean = match tail.to_ascii_lowercase().as_str() {
        "ghostty" => "Ghostty",
        "term" => "Terminal",
        "files" | "nautilus" => "Files",
        "settings" => "Settings",
        "edit" => "Text Editor",
        "viewer" => "Preview",
        "player" => "Media",
        "monitor" => "Monitor",
        "calc" => "Calculator",
        "google-chrome" | "chromium" => "Chrome",
        "code" | "code-oss" => "VS Code",
        "spotify" => "Spotify",
        "discord" | "vesktop" => "Discord",
        "obsidian" => "Obsidian",
        _ => tail,
    };
    let mut chars = clean.chars();
    let titled = match chars.next() {
        Some(first) if first.is_ascii_lowercase() => {
            format!("{}{}", first.to_ascii_uppercase(), chars.as_str())
        }
        _ => clean.to_string(),
    };
    truncate_chars(&titled, 18)
}

pub(crate) fn truncate_chars(s: &str, max: usize) -> String {
    let count = s.chars().count();
    if count <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn sub_card_style(look: &Look, radius: f32) -> cosmic::style::Container<'static> {
    let bg = if look.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.045)
    } else {
        Color::from_rgba(0.0, 0.0, 0.0, 0.035)
    };
    let edge = if look.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.09)
    } else {
        Color::from_rgba(0.0, 0.0, 0.0, 0.09)
    };
    cosmic::style::Container::Custom(Box::new(move |_| container::Style {
        background: Some(bg.into()),
        border: Border { radius: radius.into(), width: 1.0, color: edge },
        ..Default::default()
    }))
}

fn pill_btn<'a>(
    look: &Look,
    content: Element<'a, Msg>,
    active: bool,
    on_press: Msg,
    pad: Padding,
    radius: f32,
) -> Element<'a, Msg> {
    let bg = if active {
        look.accent
    } else if look.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.07)
    } else {
        Color::from_rgba(0.0, 0.0, 0.0, 0.06)
    };
    let edge = if active {
        Color::from_rgba(1.0, 1.0, 1.0, 0.16)
    } else if look.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.09)
    } else {
        Color::from_rgba(0.0, 0.0, 0.0, 0.09)
    };
    mouse_area(
        container(content)
            .padding(pad)
            .align_y(Alignment::Center)
            .align_x(Alignment::Center)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(bg.into()),
                border: Border { radius: radius.into(), width: 1.0, color: edge },
                ..Default::default()
            }))),
    )
    .interaction(mouse::Interaction::Pointer)
    .on_press(on_press)
    .into()
}

fn progress_bar<'a>(look: &Look, pct: u8, fill: Color) -> Element<'a, Msg> {
    let frac = (pct.min(100) as f32) / 100.0;
    let track = if look.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.08)
    } else {
        Color::from_rgba(0.0, 0.0, 0.0, 0.08)
    };
    let filled_parts = ((frac * 100.0).round() as u16).max(if pct > 0 { 2 } else { 0 });
    let rest_parts = 100u16.saturating_sub(filled_parts);
    let mut parts: Vec<Element<'a, Msg>> = Vec::new();
    if filled_parts > 0 {
        parts.push(
            container(widget::Space::new())
                .width(Length::FillPortion(filled_parts))
                .height(6)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(fill.into()),
                    border: Border { radius: 3.0.into(), ..Default::default() },
                    ..Default::default()
                })))
                .into(),
        );
    }
    if rest_parts > 0 {
        parts.push(widget::Space::new().width(Length::FillPortion(rest_parts)).height(6).into());
    }
    container(row(parts).width(Length::Fill).height(6))
        .width(Length::Fill)
        .height(6)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(track.into()),
            border: Border { radius: 3.0.into(), ..Default::default() },
            ..Default::default()
        })))
        .into()
}

impl Island {
    fn header<'a>(&self, look: &Look) -> Element<'a, Msg> {
        let tabs = [
            (Tab::Live, "Live"),
            (Tab::Actions, "Actions"),
            (Tab::System, "System"),
        ];
        let tab_items: Vec<Element<'a, Msg>> = tabs
            .into_iter()
            .map(|(tab, label)| {
                let active = self.tab == tab;
                let ink = if active { Color::WHITE } else { Color::from_rgba(0.922, 0.922, 0.961, 0.62) };
                let bg = if active { Color::from_rgba(1.0, 1.0, 1.0, 0.16) } else { Color::TRANSPARENT };
                mouse_area(
                    container(
                        text(label)
                            .size(12)
                            .font(if active {
                                cosmic::font::semibold()
                            } else {
                                cosmic::font::Font { weight: cosmic::iced::font::Weight::Medium, ..cosmic::font::default() }
                            })
                            .class(cosmic::style::Text::Color(ink)),
                    )
                    .padding([5, 13])
                    .align_y(Alignment::Center)
                    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        background: (bg.a > 0.0).then_some(bg.into()),
                        border: Border { radius: 7.0.into(), ..Default::default() },
                        ..Default::default()
                    }))),
                )
                .interaction(mouse::Interaction::Pointer)
                .on_press(Msg::SelectTab(tab))
                .into()
            })
            .collect();

        // Segmented `.di-tabs` track matching docs/topbar-tahoe.html.
        let tabs_track = container(row(tab_items).spacing(2).align_y(Alignment::Center))
            .padding(3)
            .class(cosmic::style::Container::Custom(Box::new(|_| container::Style {
                background: Some(Color::from_rgba(1.0, 1.0, 1.0, 0.06).into()),
                border: Border {
                    radius: 10.0.into(),
                    width: 1.0,
                    color: Color::from_rgba(1.0, 1.0, 1.0, 0.09),
                },
                ..Default::default()
            })));

        let close_btn = pill_btn(
            look,
            kit::icon("xmark", 10.5, Color::from_rgba(0.922, 0.922, 0.961, 0.68)),
            false,
            Msg::Close,
            Padding { top: 6.0, bottom: 6.0, left: 6.0, right: 6.0 },
            99.0,
        );

        let brand = row![
            container(widget::Space::new())
                .width(6)
                .height(6)
                .class(cosmic::style::Container::Custom(Box::new(|_| container::Style {
                    background: Some(Color::from_rgb8(0x30, 0xD1, 0x58).into()),
                    border: Border { radius: 3.0.into(), ..Default::default() },
                    ..Default::default()
                }))),
            text("LumeOS")
                .size(12)
                .font(cosmic::font::semibold())
                .class(cosmic::style::Text::Color(Color::from_rgba(0.922, 0.922, 0.961, 0.66))),
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        row![
            brand,
            widget::Space::new().width(Length::Fill),
            tabs_track,
            widget::Space::new().width(8),
            close_btn,
        ]
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .into()
    }

    fn live_tab<'a>(&self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let look = &shared.look;
        let mut blocks: Vec<Element<'a, Msg>> = Vec::new();

        // Active screen recording or voice dictation banner.
        if let Some(since) = shared.sys.screenrec {
            let coral = Color::from_rgb(0.984, 0.443, 0.522);
            let bg = Color::from_rgba(0.984, 0.443, 0.522, 0.14);
            let edge = Color::from_rgba(0.984, 0.443, 0.522, 0.34);
            let stop_btn = mouse_area(
                container(
                    row![
                        kit::icon("stop_fill", 11.0, Color::WHITE),
                        text("Stop").size(12).font(cosmic::font::bold()).class(cosmic::style::Text::Color(Color::WHITE)),
                    ]
                    .spacing(5)
                    .align_y(Alignment::Center),
                )
                .padding([5, 11])
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(coral.into()),
                    border: Border { radius: 8.0.into(), ..Default::default() },
                    ..Default::default()
                }))),
            )
            .interaction(mouse::Interaction::Pointer)
            .on_press(Msg::StopScreenRec);

            let banner = container(
                row![
                    kit::icon("desktopcomputer", 16.0, coral),
                    column![
                        text("Screen Recording")
                            .size(13)
                            .font(cosmic::font::bold())
                            .class(cosmic::style::Text::Color(look.fg)),
                        text(format!("Elapsed {}", format_elapsed(since)))
                            .size(11)
                            .class(cosmic::style::Text::Color(look.fg_subtle)),
                    ]
                    .spacing(1),
                    widget::Space::new().width(Length::Fill),
                    stop_btn,
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .padding([10, 12])
            .width(Length::Fill)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(bg.into()),
                border: Border { radius: 13.0.into(), width: 1.0, color: edge },
                ..Default::default()
            })));
            blocks.push(banner.into());
        } else if shared.sys.voice.is_some() || shared.sys.transcribing {
            let coral = Color::from_rgb(0.984, 0.443, 0.522);
            let bg = Color::from_rgba(0.984, 0.443, 0.522, 0.14);
            let edge = Color::from_rgba(0.984, 0.443, 0.522, 0.34);
            let sub = if let Some(since) = shared.sys.voice {
                format!("Recording {}", format_elapsed(since))
            } else {
                "Transcribing audio…".to_string()
            };
            let stop_btn = mouse_area(
                container(
                    text("Stop").size(12).font(cosmic::font::bold()).class(cosmic::style::Text::Color(Color::WHITE)),
                )
                .padding([5, 11])
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(coral.into()),
                    border: Border { radius: 8.0.into(), ..Default::default() },
                    ..Default::default()
                }))),
            )
            .interaction(mouse::Interaction::Pointer)
            .on_press(Msg::StopVoice);

            let banner = container(
                row![
                    kit::icon("mic_fill", 16.0, coral),
                    column![
                        text("Voice Dictation")
                            .size(13)
                            .font(cosmic::font::bold())
                            .class(cosmic::style::Text::Color(look.fg)),
                        text(sub).size(11).class(cosmic::style::Text::Color(look.fg_subtle)),
                    ]
                    .spacing(1),
                    widget::Space::new().width(Length::Fill),
                    stop_btn,
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .padding([10, 12])
            .width(Length::Fill)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(bg.into()),
                border: Border { radius: 13.0.into(), width: 1.0, color: edge },
                ..Default::default()
            })));
            blocks.push(banner.into());
        }

        // Now Playing hero card when any MPRIS player is active.
        if let Some(p) = shared.media.current() {
            let teal = Color::from_rgb(0.176, 0.831, 0.749);
            let title = if p.title.trim().is_empty() {
                p.identity.trim().to_string()
            } else {
                p.title.trim().to_string()
            };
            let artist = if !p.artist.trim().is_empty() {
                p.artist.trim().to_string()
            } else if !p.identity.trim().is_empty() {
                p.identity.trim().to_string()
            } else {
                "Media".to_string()
            };
            let emblem_bg = Color::from_rgba(0.176, 0.831, 0.749, 0.16);
            let emblem = container(kit::icon("music_note", 22.0, teal))
                .width(46)
                .height(46)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(emblem_bg.into()),
                    border: Border { radius: 12.0.into(), width: 1.0, color: Color::from_rgba(0.176, 0.831, 0.749, 0.30) },
                    ..Default::default()
                })));

            let status_txt = if p.playing { "Playing" } else { "Paused" };
            let status_badge = container(
                text(status_txt)
                    .size(10)
                    .font(cosmic::font::bold())
                    .class(cosmic::style::Text::Color(if p.playing { teal } else { look.fg_subtle })),
            )
            .padding([3, 8])
            .class(sub_card_style(look, 7.0));

            let transport = row![
                pill_btn(
                    look,
                    kit::icon("backward_fill", 14.0, look.fg),
                    false,
                    Msg::MediaPrev,
                    Padding { top: 8.0, bottom: 8.0, left: 12.0, right: 12.0 },
                    10.0,
                ),
                pill_btn(
                    look,
                    kit::icon(if p.playing { "pause_fill" } else { "play_fill" }, 15.0, look.fg_on_accent),
                    true,
                    Msg::MediaPlayPause,
                    Padding { top: 8.0, bottom: 8.0, left: 16.0, right: 16.0 },
                    10.0,
                ),
                pill_btn(
                    look,
                    kit::icon("forward_fill", 14.0, look.fg),
                    false,
                    Msg::MediaNext,
                    Padding { top: 8.0, bottom: 8.0, left: 12.0, right: 12.0 },
                    10.0,
                ),
                widget::Space::new().width(Length::Fill),
                pill_btn(
                    look,
                    text("Full Player")
                        .size(11)
                        .font(cosmic::font::semibold())
                        .class(cosmic::style::Text::Color(look.fg_subtle))
                        .into(),
                    false,
                    Msg::OpenSurface("media"),
                    Padding { top: 7.0, bottom: 7.0, left: 10.0, right: 10.0 },
                    9.0,
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center);

            let media_card = container(
                column![
                    row![
                        emblem,
                        column![
                            text(truncate_chars(&title, 34))
                                .size(14)
                                .font(cosmic::font::bold())
                                .wrapping(Wrapping::None)
                                .class(cosmic::style::Text::Color(look.fg)),
                            text(truncate_chars(&artist, 36))
                                .size(12)
                                .wrapping(Wrapping::None)
                                .class(cosmic::style::Text::Color(look.fg_subtle)),
                        ]
                        .spacing(2)
                        .width(Length::Fill),
                        status_badge,
                    ]
                    .spacing(12)
                    .align_y(Alignment::Center),
                    transport,
                ]
                .spacing(12),
            )
            .padding(12)
            .width(Length::Fill)
            .class(sub_card_style(look, 14.0));
            blocks.push(media_card.into());
        }

        // Calm desktop & session summary strip (always helpful; primary card when idle).
        let app_name = focused_app_label(shared);
        let wifi_txt = if shared.net.wifi_connected && !shared.net.ssid.is_empty() {
            truncate_chars(&shared.net.ssid, 16)
        } else if shared.net.wifi_enabled {
            "Not connected".to_string()
        } else {
            "Wi-Fi Off".to_string()
        };
        let unread = shared.notifications.list.len();
        let notif_txt = if shared.notifications.dnd {
            "DND On".to_string()
        } else if unread == 0 {
            "No alerts".to_string()
        } else {
            format!("{unread} unread")
        };

        let summary = container(
            column![
                row![
                    column![
                        text("Focused App")
                            .size(10)
                            .font(cosmic::font::semibold())
                            .class(cosmic::style::Text::Color(look.fg_subtle)),
                        text(app_name)
                            .size(13)
                            .font(cosmic::font::bold())
                            .class(cosmic::style::Text::Color(look.fg)),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                    column![
                        text("Network")
                            .size(10)
                            .font(cosmic::font::semibold())
                            .class(cosmic::style::Text::Color(look.fg_subtle)),
                        text(wifi_txt)
                            .size(13)
                            .font(cosmic::font::bold())
                            .class(cosmic::style::Text::Color(look.fg)),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                    column![
                        text("Notifications")
                            .size(10)
                            .font(cosmic::font::semibold())
                            .class(cosmic::style::Text::Color(look.fg_subtle)),
                        text(notif_txt)
                            .size(13)
                            .font(cosmic::font::bold())
                            .class(cosmic::style::Text::Color(look.fg)),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                ]
                .spacing(10),
                row![
                    pill_btn(
                        look,
                        row![
                            kit::icon("bell_fill", 12.0, look.fg),
                            text("Notifications").size(11).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(look.fg)),
                        ]
                        .spacing(6)
                        .align_y(Alignment::Center)
                        .into(),
                        false,
                        Msg::OpenSurface("notifications"),
                        Padding { top: 7.0, bottom: 7.0, left: 10.0, right: 10.0 },
                        9.0,
                    ),
                    pill_btn(
                        look,
                        row![
                            kit::icon("grid_view", 12.0, look.fg),
                            text("Control Center").size(11).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(look.fg)),
                        ]
                        .spacing(6)
                        .align_y(Alignment::Center)
                        .into(),
                        false,
                        Msg::OpenSurface("cc"),
                        Padding { top: 7.0, bottom: 7.0, left: 10.0, right: 10.0 },
                        9.0,
                    ),
                ]
                .spacing(8),
            ]
            .spacing(12),
        )
        .padding(12)
        .width(Length::Fill)
        .class(sub_card_style(look, 14.0));
        blocks.push(summary.into());

        column(blocks).spacing(10).width(Length::Fill).into()
    }

    fn action_tile<'a>(
        look: &Look,
        icon_name: &'static str,
        title: &'static str,
        subtitle: &'static str,
        active: bool,
        on_press: Msg,
    ) -> Element<'a, Msg> {
        let fg = if active { look.fg_on_accent } else { look.fg };
        let sub = if active {
            Color { a: 0.82, ..look.fg_on_accent }
        } else {
            look.fg_subtle
        };
        let bg = if active {
            look.accent
        } else if look.dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.05)
        } else {
            Color::from_rgba(0.0, 0.0, 0.0, 0.04)
        };
        let edge = if active {
            Color::from_rgba(1.0, 1.0, 1.0, 0.18)
        } else if look.dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.09)
        } else {
            Color::from_rgba(0.0, 0.0, 0.0, 0.09)
        };

        mouse_area(
            container(
                column![
                    kit::icon(icon_name, 16.0, fg),
                    text(title)
                        .size(12)
                        .font(cosmic::font::bold())
                        .wrapping(Wrapping::None)
                        .class(cosmic::style::Text::Color(fg)),
                    text(subtitle)
                        .size(10)
                        .wrapping(Wrapping::None)
                        .class(cosmic::style::Text::Color(sub)),
                ]
                .spacing(4)
                .align_x(Alignment::Start),
            )
            .padding([10, 11])
            .width(Length::Fill)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(bg.into()),
                border: Border { radius: 13.0.into(), width: 1.0, color: edge },
                ..Default::default()
            }))),
        )
        .interaction(mouse::Interaction::Pointer)
        .on_press(on_press)
        .into()
    }

    fn actions_tab<'a>(&self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let look = &shared.look;
        let dnd = shared.notifications.dnd;
        let night = shared.bluelight.enabled;
        let awake = shared.caffeine.active;

        let row1 = row![
            Self::action_tile(look, "moon_fill", "Do Not Disturb", if dnd { "Active" } else { "Off" }, dnd, Msg::ToggleDnd),
            Self::action_tile(look, "sun_half", "Night Light", if night { "Warm" } else { "Off" }, night, Msg::ToggleNightLight),
            Self::action_tile(look, "coffee", "Always Active", if awake { "Awake" } else { "Normal" }, awake, Msg::ToggleCaffeine),
            Self::action_tile(look, "screenshot_monitor", "Capture", "Screen shot", false, Msg::OpenSurface("shot")),
        ]
        .spacing(8)
        .width(Length::Fill);

        let row2 = row![
            Self::action_tile(look, "doc_on_clipboard", "Clipboard", "History", false, Msg::OpenSurface("clipboard")),
            Self::action_tile(look, "mood", "Emoji", "Picker", false, Msg::OpenSurface("emoji")),
            Self::action_tile(look, "gear_alt_fill", "Settings", "LumeOS", false, Msg::OpenSettings),
            Self::action_tile(look, "monitor", "Monitor", "Processes", false, Msg::OpenMonitor),
        ]
        .spacing(8)
        .width(Length::Fill);

        column![row1, row2].spacing(8).width(Length::Fill).into()
    }

    fn system_tab<'a>(&self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let look = &shared.look;
        let blue = Color::from_rgb(0.376, 0.647, 0.980);
        let teal = Color::from_rgb(0.176, 0.831, 0.749);
        let amber = Color::from_rgb(0.984, 0.749, 0.141);

        let mut metrics: Vec<Element<'a, Msg>> = vec![
            column![
                row![
                    kit::icon("nf_cpu", 13.0, blue),
                    text("CPU").size(12).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(look.fg)),
                    widget::Space::new().width(Length::Fill),
                    text(format!("{}%", shared.sys.cpu))
                        .size(12)
                        .font(cosmic::font::bold())
                        .class(cosmic::style::Text::Color(look.fg)),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
                progress_bar(look, shared.sys.cpu, blue),
            ]
            .spacing(5)
            .into(),
            column![
                row![
                    kit::icon("nf_ram", 13.0, teal),
                    text("Memory").size(12).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(look.fg)),
                    widget::Space::new().width(Length::Fill),
                    text(format!("{}%", shared.sys.mem))
                        .size(12)
                        .font(cosmic::font::bold())
                        .class(cosmic::style::Text::Color(look.fg)),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
                progress_bar(look, shared.sys.mem, teal),
            ]
            .spacing(5)
            .into(),
        ];

        if let Some(gpu) = shared.sys.gpu {
            metrics.push(
                column![
                    row![
                        kit::icon("nf_gpu", 13.0, amber),
                        text("GPU").size(12).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(look.fg)),
                        widget::Space::new().width(Length::Fill),
                        text(format!("{gpu}%"))
                            .size(12)
                            .font(cosmic::font::bold())
                            .class(cosmic::style::Text::Color(look.fg)),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                    progress_bar(look, gpu, amber),
                ]
                .spacing(5)
                .into(),
            );
        }

        let metrics_card = container(column(metrics).spacing(10))
            .padding(12)
            .width(Length::Fill)
            .class(sub_card_style(look, 14.0));

        // Hardware chips: Battery + Fan.
        let batt_txt = if shared.power.present {
            let pct = (shared.power.level * 100.0).round() as i32;
            let st = if shared.power.charging {
                "Charging"
            } else if shared.power.plugged {
                "Plugged"
            } else {
                "Battery"
            };
            format!("{pct}% · {st}")
        } else {
            "AC Power".to_string()
        };
        let fan_txt = shared
            .sys
            .fan
            .as_deref()
            .map(|f| format!("Fan · {f}"))
            .unwrap_or_else(|| "Fan · Auto".to_string());

        let chips = row![
            container(
                row![
                    kit::icon(if shared.power.charging { "bolt_fill" } else { "battery_full" }, 13.0, teal),
                    text(batt_txt).size(12).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(look.fg)),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding([8, 10])
            .width(Length::Fill)
            .class(sub_card_style(look, 11.0)),
            container(
                row![
                    kit::icon("mode_fan", 13.0, blue),
                    text(fan_txt).size(12).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(look.fg)),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding([8, 10])
            .width(Length::Fill)
            .class(sub_card_style(look, 11.0)),
        ]
        .spacing(8)
        .width(Length::Fill);

        // Connected devices (Bluetooth + Phone/Tablet).
        let mut dev_rows: Vec<Element<'a, Msg>> = Vec::new();
        for d in shared.bt.connected.iter().take(3) {
            let batt = d.battery.map(|b| format!("{b}%")).unwrap_or_else(|| "Connected".to_string());
            dev_rows.push(
                row![
                    kit::icon("bluetooth", 13.0, blue),
                    text(truncate_chars(&d.name, 26))
                        .size(12)
                        .font(cosmic::font::semibold())
                        .class(cosmic::style::Text::Color(look.fg)),
                    widget::Space::new().width(Length::Fill),
                    text(batt).size(11).class(cosmic::style::Text::Color(look.fg_subtle)),
                ]
                .spacing(8)
                .align_y(Alignment::Center)
                .into(),
            );
        }
        for p in [&shared.phones.phone, &shared.phones.tablet] {
            if p.enabled && p.reachable {
                let batt = if p.battery >= 0 {
                    format!("{}%", p.battery)
                } else {
                    "Online".to_string()
                };
                dev_rows.push(
                    row![
                        kit::icon("device_phone_portrait", 13.0, teal),
                        text(truncate_chars(&p.name, 26))
                            .size(12)
                            .font(cosmic::font::semibold())
                            .class(cosmic::style::Text::Color(look.fg)),
                        widget::Space::new().width(Length::Fill),
                        text(batt).size(11).class(cosmic::style::Text::Color(look.fg_subtle)),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center)
                    .into(),
                );
            }
        }
        if dev_rows.is_empty() {
            dev_rows.push(
                text("No connected Bluetooth or companion devices")
                    .size(11)
                    .class(cosmic::style::Text::Color(look.fg_subtle))
                    .into(),
            );
        }

        let devices_card = container(
            column![
                row![
                    text("Connected Devices")
                        .size(11)
                        .font(cosmic::font::bold())
                        .class(cosmic::style::Text::Color(look.fg_subtle)),
                    widget::Space::new().width(Length::Fill),
                    pill_btn(
                        look,
                        text("Devices").size(10).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(look.fg_subtle)).into(),
                        false,
                        Msg::OpenSurface("devices"),
                        Padding { top: 3.0, bottom: 3.0, left: 8.0, right: 8.0 },
                        7.0,
                    ),
                ]
                .align_y(Alignment::Center),
                column(dev_rows).spacing(6),
            ]
            .spacing(8),
        )
        .padding(12)
        .width(Length::Fill)
        .class(sub_card_style(look, 14.0));

        column![metrics_card, chips, devices_card]
            .spacing(10)
            .width(Length::Fill)
            .into()
    }
}

impl Surface for Island {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_island";
    const WIDTH: f32 = WIDTH;
    const MAX_HEIGHT: f32 = MAX_HEIGHT;
    const PLACEMENT: Placement = Placement::TopCenter;
    const RADIUS: f32 = RADIUS;

    fn on_open(&mut self, shared: &Shared, _screen: &Screen) -> Task<Msg> {
        self.recording = shared.sys.screenrec.is_some() || shared.sys.voice.is_some();
        Task::none()
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        self.recording = cx.shared.sys.screenrec.is_some() || cx.shared.sys.voice.is_some();
        match msg {
            Msg::SelectTab(t) => self.tab = t,
            Msg::Close => cx.close(),
            Msg::Tick => {}
            Msg::MediaPlayPause => send_media(media::Command::PlayPause),
            Msg::MediaPrev => send_media(media::Command::Previous),
            Msg::MediaNext => send_media(media::Command::Next),
            Msg::OpenSurface(name) => cx.open_other(name),
            Msg::StopScreenRec => {
                return run(crate::topbar::screenrec_stop());
            }
            Msg::StopVoice => {
                cx.send(Message::Surfaces(super::Event::Ipc("voice".to_string(), "stop".to_string())));
            }
            Msg::ToggleDnd => {
                let next = !cx.shared.notifications.dnd;
                notifications::send(notifications::Command::SetDnd(next));
            }
            Msg::ToggleNightLight => {
                let next = !cx.shared.bluelight.enabled;
                return run(bluelight::set_enabled(next));
            }
            Msg::ToggleCaffeine => {
                let next = !cx.shared.caffeine.active;
                return run(caffeine::set(next));
            }
            Msg::OpenSettings => {
                cx.close();
                shell::open_settings("");
            }
            Msg::OpenMonitor => {
                cx.close();
                return run(crate::topbar::monitor_send("toggle", "toggle"));
            }
        }
        Task::none()
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let obs = obsidian_look(&shared.look);
        let dark_shared = Shared { look: obs, animations: shared.animations, sv: shared.sv, media: shared.media };
        let body = match self.tab {
            Tab::Live => self.live_tab(&dark_shared),
            Tab::Actions => self.actions_tab(&dark_shared),
            Tab::System => self.system_tab(&dark_shared),
        };
        let obs_bg = Color::from_rgba(0.047, 0.051, 0.071, 0.96);
        let obs_edge = Color::from_rgba(1.0, 1.0, 1.0, 0.12);
        container(column![self.header(&obs), body].spacing(12))
            .padding(14)
            .width(Length::Fill)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(obs_bg.into()),
                border: Border { radius: RADIUS.into(), width: 1.0, color: obs_edge },
                ..Default::default()
            })))
            .into()
    }

    fn subscription(&self, open: bool) -> Subscription<Msg> {
        if open && self.recording {
            Subscription::run(|| {
                cosmic::iced::stream::channel(2, async |mut out| {
                    use cosmic::iced::futures::SinkExt;
                    loop {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        if out.send(Msg::Tick).await.is_err() {
                            return;
                        }
                    }
                })
            })
        } else {
            Subscription::none()
        }
    }
}
