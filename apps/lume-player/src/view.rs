// SPDX-License-Identifier: GPL-3.0-only
//! The window: a header with the window's frame (the compositor leaves
//! `org.lumeos.*` windows to the app: the lights, the title, the window
//! menu's `⌄`), and under it the video under its controls (they float over
//! the bottom and hide with the pointer), or the music view. Full screen
//! shows no header.
//!
//! Every pane paints an opaque fill: libcosmic's window is transparent, and
//! the window's transparency is Hyprland's opacity rule, never ours.

use cosmic::iced::{self, Alignment, Background, Color, ContentFit, Length};
use cosmic::widget;
use cosmic::{Element, Theme};
use cosmic_player::iced_video_player::VideoPlayer;

use crate::{App, Menu, Message, VOLUME_MAX};
use lume_ui::framed::TITLE_BALANCE;

/// Speeds offered in the menu ([ and ] reach any other).
pub const SPEEDS: [f64; 7] = [0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0];
/// The controls float this far from the window's edges.
const BAR_MARGIN: u16 = 12;
/// Floating popovers (menus, seek preview) sit this far from the bottom, above the bar.
const POPOVER_BOTTOM: f32 = 72.0;

/// The page fill under music and the empty window (Theme.settingsContentBg),
/// by the shell's live mode (`App::look`).
pub fn content_bg(dark: bool) -> Color {
    if dark { Color::from_rgb(0.067, 0.067, 0.075) } else { Color::WHITE }
}

/// The window's fill: the theme's background, opaque.
pub fn window_bg(theme: &Theme) -> Color {
    Color { a: 1.0, ..theme.cosmic().bg_color().into() }
}

fn on_bg(theme: &Theme) -> Color {
    theme.cosmic().on_bg_color().into()
}

/// An opaque container class.
pub fn fill(color: impl Fn(&Theme) -> Color + 'static) -> cosmic::style::Container<'static> {
    cosmic::style::Container::Custom(Box::new(move |theme: &Theme| iced::widget::container::Style {
        background: Some(Background::Color(color(theme))),
        text_color: Some(on_bg(theme)),
        icon_color: Some(on_bg(theme)),
        ..Default::default()
    }))
}

/// Around a picture that does not fill its place.
pub fn black(_: &Theme) -> Color {
    Color::BLACK
}

/// 75 → "1:15", 3725 → "1:02:05".
pub fn clock(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

pub fn view(app: &App) -> Element<'_, Message> {
    let body: Element<'_, Message> = match &app.media {
        Some(media) if media.has_video() => {
            let player = VideoPlayer::new(&media.video)
                .mouse_hidden(!app.controls)
                .on_end_of_stream(Message::EndOfStream)
                .on_new_frame(Message::NewFrame)
                .on_missing_plugin(Message::MissingPlugin)
                .on_error(|err| Message::PlaybackError(err.to_string()))
                .on_tags(Message::Tags)
                .content_fit(ContentFit::Contain)
                .width(Length::Fill)
                .height(Length::Fill);
            if crate::nevoa::on() {
                return crate::nevoa::view(app, Some(player.into()));
            }
            video(app, player.into())
        }
        // Audio only: the widget stays (zero size) for the bus: EOS, tags.
        Some(media) => {
            let hidden = VideoPlayer::new(&media.video)
                .on_end_of_stream(Message::EndOfStream)
                .on_missing_plugin(Message::MissingPlugin)
                .on_error(|err| Message::PlaybackError(err.to_string()))
                .on_tags(Message::Tags)
                .width(Length::Fixed(0.0))
                .height(Length::Fixed(0.0));
            if crate::nevoa::on() {
                return crate::nevoa::view(app, Some(hidden.into()));
            }
            crate::music::view(app, hidden.into())
        }
        None if crate::nevoa::on() => return crate::nevoa::view(app, None),
        None => empty(app),
    };

    let mut page = widget::column::with_capacity(2);
    if let Some(header) = header(app) {
        page = page.push(header);
    }
    widget::container(page.push(body)).width(Length::Fill).height(Length::Fill).class(fill(window_bg)).into()
}

/// The header: the lights, the title and the window menu's `⌄`; none in
/// full screen.
fn header(app: &App) -> Option<Element<'_, Message>> {
    if app.fullscreen {
        return None;
    }
    let dark = app.look.dark;
    let title = widget::container(
        lume_ui::text::emphasized(app.meta.window_title(), lume_ui::text::Style::Title3)
            .wrapping(iced::widget::text::Wrapping::None),
    )
    .center_x(Length::Fill)
    .center_y(Length::Fill)
    .clip(true);
    Some(lume_ui::header_bar_framed(
        lume_ui::lights::view(app.lights, dark, Message::Lights),
        widget::Space::new().width(0.0).into(),
        title.into(),
        widget::Space::new().width(TITLE_BALANCE).into(),
        lume_ui::lights::window_menu_button(dark, Message::WindowMenu),
        Message::Drag,
        Message::ToggleMaximize,
    ))
}

/// Nothing open (or it failed): a hint, and the error if any.
fn empty(app: &App) -> Element<'_, Message> {
    let dark = app.look.dark;
    let mut col = widget::column::with_capacity(4).spacing(8).align_x(Alignment::Center);
    col = col.push(widget::icon::from_name("multimedia-player-symbolic").size(64));
    match &app.error {
        Some(err) => col = col.push(lume_ui::text::body(err.as_str())),
        None => {
            col = col.push(lume_ui::text::emphasized("No file open", lume_ui::text::Style::Title3));
            col = col.push(lume_ui::text::body("Open a video or a song from Files, or press Ctrl+O").class(cosmic::style::Text::Custom(lume_ui::dim)));
        }
    }
    col = col.push(
        widget::container(widget::button::suggested("Open…").on_press(Message::OpenDialog))
            .padding([8, 0, 0, 0]),
    );
    widget::container(col).center(Length::Fill).class(fill(move |_: &Theme| content_bg(dark))).into()
}

fn video<'a>(app: &'a App, player: Element<'a, Message>) -> Element<'a, Message> {
    let picture = widget::container(player).width(Length::Fill).height(Length::Fill).class(fill(black));
    // Clicks on the picture: double click is fullscreen.
    let click = widget::mouse_area(picture).on_press(Message::VideoClick);
    let mut layers: Vec<Element<'a, Message>> = vec![click.into()];
    if let Some(err) = &app.error {
        layers.push(
            widget::container(lume_ui::popover_card(lume_ui::text::body(err.as_str())).padding([8, 14]))
                .center_x(Length::Fill)
                .padding(BAR_MARGIN)
                .into(),
        );
    }
    if app.controls {
        layers.push(
            widget::container(controls(app))
                .width(Length::Fill)
                .height(Length::Fill)
                .align_y(iced::alignment::Vertical::Bottom)
                .padding(BAR_MARGIN)
                .into(),
        );
        if let Some(preview) = app.preview.active() {
            layers.push(preview_layer(preview));
        }
        if let Some(menu) = app.menu {
            layers.push(
                widget::container(menu_card(app, menu))
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .align_x(iced::alignment::Horizontal::Right)
                    .align_y(iced::alignment::Vertical::Bottom)
                    // Above the bar.
                    .padding(iced::Padding { top: 0.0, right: 12.0, bottom: POPOVER_BOTTOM, left: 0.0 })
                    .into(),
            );
        }
    }
    iced::widget::Stack::with_children(layers).width(Length::Fill).height(Length::Fill).into()
}

/// Floating thumbnail and timestamp positioned above the hovered seek point.
fn preview_layer<'a>(active: crate::preview::Active) -> Element<'a, Message> {
    widget::responsive(move |size| {
        let margin = f32::from(BAR_MARGIN);
        let label = clock(active.secs);
        let (card, card_width): (Element<'_, Message>, f32) = match &active.frame {
            Some(frame) => {
                let (w, h) = (frame.width as f32, frame.height as f32);
                let pic = widget::image(frame.handle.clone())
                    .width(Length::Fixed(w))
                    .height(Length::Fixed(h))
                    .content_fit(ContentFit::Contain)
                    .border_radius(lume_ui::tokens::RADIUS_POPOVER - 6.0);
                let time = lume_ui::text::mono(label, lume_ui::text::Style::Subheadline);
                let col = widget::column::with_children(vec![pic.into(), time.into()])
                    .spacing(4)
                    .align_x(Alignment::Center);
                // popover_card adds 6 px padding on each side.
                (lume_ui::popover_card(col).into(), w + 12.0)
            }
            None => {
                let inner_w = if active.secs >= 3600.0 { 76.0 } else { 56.0 };
                let time = widget::container(lume_ui::text::mono(label, lume_ui::text::Style::Subheadline))
                    .width(Length::Fixed(inner_w))
                    .center_x(Length::Fixed(inner_w));
                (lume_ui::popover_card(time).padding([6, 8]).into(), inner_w + 16.0)
            }
        };
        let max_left = (size.width - card_width - margin).max(margin);
        let left = (active.pointer_x - card_width / 2.0).clamp(margin, max_left);
        widget::container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(iced::alignment::Horizontal::Left)
            .align_y(iced::alignment::Vertical::Bottom)
            .padding(iced::Padding { top: 0.0, right: margin, bottom: POPOVER_BOTTOM, left })
            .into()
    })
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

fn icon_button<'a>(icon: &'static str, on_press: Message) -> Element<'a, Message> {
    lume_ui::circle_button(widget::icon::from_name(icon).handle(), Some(on_press))
}

/// The floating bar: play, the seek bar between the times, volume, tracks,
/// speed, fullscreen.
pub fn controls(app: &App) -> Element<'_, Message> {
    let paused = app.paused();
    let mut row = widget::row::with_capacity(10).spacing(4).align_y(Alignment::Center);
    if app.queue.items.len() > 1 {
        row = row.push(icon_button("media-skip-backward-symbolic", Message::Previous));
    }
    row = row.push(icon_button(
        if paused { "media-playback-start-symbolic" } else { "media-playback-pause-symbolic" },
        Message::PlayPause,
    ));
    if app.queue.items.len() > 1 {
        row = row.push(icon_button("media-skip-forward-symbolic", Message::Next));
    }
    row = row.push(seek_bar(app));
    let volume_icon = if app.muted || app.volume <= 0.0 {
        "audio-volume-muted-symbolic"
    } else if app.volume < 0.34 {
        "audio-volume-low-symbolic"
    } else if app.volume < 0.67 {
        "audio-volume-medium-symbolic"
    } else {
        "audio-volume-high-symbolic"
    };
    row = row.push(icon_button(volume_icon, Message::ToggleMute));
    row = row.push(
        widget::slider(0.0..=VOLUME_MAX, if app.muted { 0.0 } else { app.volume }, Message::Volume)
            .step(0.01)
            .width(Length::Fixed(96.0))
            .class(lume_ui::slider_class()),
    );
    if app.media.as_ref().is_some_and(|m| m.audio.len() > 1 || !m.text.is_empty()) {
        row = row.push(icon_button("media-view-subtitles-symbolic", Message::Menu(Some(Menu::Tracks))));
    }
    let speed = widget::button::custom(lume_ui::text::body(format!("{}×", trim(app.speed))))
        .height(34)
        .padding([0, 10])
        .class(lume_ui::flat_class(0.0, 17.0))
        .on_press(Message::Menu(Some(Menu::Speed)));
    row = row.push(speed);
    row = row.push(icon_button(
        if app.fullscreen { "view-restore-symbolic" } else { "view-fullscreen-symbolic" },
        Message::ToggleFullscreen,
    ));
    let bar = lume_ui::popover_card(row).padding([6, 10]).width(Length::Fill).max_width(960.0);
    let bar = widget::container(bar).center_x(Length::Fill);
    widget::mouse_area(bar)
        .on_enter(Message::ControlsHover(true))
        .on_exit(Message::ControlsHover(false))
        .into()
}

/// Elapsed, the bar, and the total (both tabular, so the bar keeps still).
pub fn seek_bar(app: &App) -> Element<'_, Message> {
    let time = |secs: f64| lume_ui::text::mono(clock(secs), lume_ui::text::Style::Body);
    let duration = app.duration.max(0.0);
    let pos = app.position.min(duration);
    let slider: Element<'_, Message> = if app.has_video() {
        // Measure the slider's layout width so hover x maps to seconds.
        widget::responsive(move |size| {
            let width = size.width;
            let bar = widget::slider(0.0..=duration.max(0.001), pos, Message::Seek)
                .on_release(Message::SeekRelease)
                .step(0.1)
                .width(Length::Fill)
                .class(lume_ui::slider_class());
            widget::mouse_area(bar)
                .on_move(move |point| Message::PreviewMove(point.x, width))
                .on_exit(Message::PreviewExit)
                .into()
        })
        .width(Length::Fill)
        .height(Length::Shrink)
        .into()
    } else {
        widget::slider(0.0..=duration.max(0.001), pos, Message::Seek)
            .on_release(Message::SeekRelease)
            .step(0.1)
            .width(Length::Fill)
            .class(lume_ui::slider_class())
            .into()
    };
    widget::row::with_children(vec![time(app.position).into(), slider, time(duration).into()])
        .spacing(10)
        .padding([0, 8])
        .width(Length::Fill)
        .align_y(Alignment::Center)
        .into()
}

/// 1.0 → "1", 1.25 → "1.25", 1.1 → "1.1".
pub fn trim(speed: f64) -> String {
    let s = format!("{speed:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn menu_card(app: &App, menu: Menu) -> Element<'_, Message> {
    let mark = |on: bool| if on { "•".to_string() } else { String::new() };
    let mut col = widget::column::with_capacity(16).width(Length::Fixed(240.0));
    match menu {
        Menu::Speed => {
            for speed in SPEEDS {
                let label = if speed == 1.0 { "Normal".to_string() } else { format!("{}×", trim(speed)) };
                col = col.push(menu_item_owned(label, mark((app.speed - speed).abs() < 0.005), Message::Speed(speed)));
            }
        }
        Menu::Tracks => {
            let Some(media) = &app.media else { return col.into() };
            if media.audio.len() > 1 {
                col = col.push(section("Audio"));
                for track in &media.audio {
                    col = col.push(menu_item_owned(
                        track.name.clone(),
                        mark(track.id == media.current_audio),
                        Message::AudioTrack(track.id),
                    ));
                }
            }
            if !media.text.is_empty() {
                if media.audio.len() > 1 {
                    col = col.push(lume_ui::separator());
                }
                col = col.push(section("Subtitles"));
                col = col.push(menu_item_owned("Off".into(), mark(media.current_text.is_none()), Message::TextTrack(None)));
                for track in &media.text {
                    col = col.push(menu_item_owned(
                        track.name.clone(),
                        mark(media.current_text == Some(track.id)),
                        Message::TextTrack(Some(track.id)),
                    ));
                }
            }
        }
    }
    lume_ui::popover_card(col).into()
}

fn section<'a>(title: &'a str) -> Element<'a, Message> {
    widget::container(lume_ui::text::emphasized(title, lume_ui::text::Style::Subheadline).class(cosmic::style::Text::Custom(lume_ui::dim)))
        .padding([6, 12, 2, 12])
        .into()
}

/// `lume_ui::menu_item` with an owned label (track names live in the media).
fn menu_item_owned<'a>(label: String, accel: String, on_press: Message) -> Element<'a, Message> {
    let content = widget::row::with_children(vec![
        lume_ui::text::body(label).width(Length::Fill).into(),
        lume_ui::text::body(accel).into(),
    ])
    .spacing(24)
    .align_y(Alignment::Center);
    widget::button::custom(content)
        .width(Length::Fill)
        .padding([8, 12])
        .class(lume_ui::flat_class(0.0, lume_ui::tokens::RADIUS_POPOVER - 6.0))
        .on_press(on_press)
        .into()
}

#[cfg(test)]
mod tests {
    use super::TITLE_BALANCE;
    use lume_ui::framed;
    use lume_ui::tokens::header::SPACING;

    #[test]
    fn title_sits_in_the_window_middle() {
        // Left of the title: the lights' side, an empty start and two gaps.
        let left = framed::LEFT + framed::LIGHTS_SLOT + SPACING + 0.0 + SPACING;
        // Right of it: the balance, the `⌄` and its end, and two gaps.
        let right = SPACING + TITLE_BALANCE + SPACING + framed::WINDOW_MENU_W + framed::END;
        assert_eq!(left, right);
    }
}
