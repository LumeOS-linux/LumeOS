// SPDX-License-Identifier: GPL-3.0-only
//! The player in the new look (the set `nevoa` of the tokens): the window's
//! bar on its glass, the controls, the menus and the preview on solid sheets
//! over the picture, and the music on the window's page. What it does is
//! main.rs's; here is only how it is drawn, and [`on`], the one place that
//! asks which look it is. In `hoje` nothing of this is called.

use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::gradient::Linear;
use cosmic::iced::mouse;
use cosmic::iced::widget::canvas;
use cosmic::iced::widget::scrollable::{self, RelativeOffset};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Border, Color, ContentFit, Event, Gradient, Length, Padding, Radians, Rectangle, Shadow, Vector};
use cosmic::app::Task;
use cosmic::{Element, widget};
use lume_ui::palette::{Palette, atop};
use lume_ui::relief::{Relief, relief};
use lume_ui::shell::slider::tahoe;
use lume_ui::shell::{button, menu, sheet, window};
use lume_ui::text::{self, Style};
use lume_ui::{sidebar, tokens};
use std::sync::LazyLock;

use crate::media::Media;
use crate::queue::Repeat;
use crate::view::{SPEEDS, black, clock, fill, trim};
use crate::{App, Menu, Message, VOLUME_MAX, preview};

/// Whether this is the look in use.
pub fn on() -> bool {
    tokens::now().nevoa()
}

/// The symbols, drawn for LumeOS (the bar's, and four of the player's).
mod glyph {
    macro_rules! glyphs {
        ($($name:ident = $file:literal),* $(,)?) => {
            $(pub const $name: &[u8] = include_bytes!(concat!("../assets/icons/", $file, ".svg"));)*
            #[cfg(test)]
            pub const ALL: &[&[u8]] = &[$($name),*];
        };
    }
    glyphs! {
        PLAY = "play_fill",
        PAUSE = "pause_fill",
        PREVIOUS = "backward_fill",
        NEXT = "forward_fill",
        SHUFFLE = "shuffle",
        REPEAT = "repeat",
        REPEAT_ONE = "repeat_one",
        TRACKS = "captions",
        MUTED = "speaker_slash_fill",
        LOW = "speaker_1_fill",
        MEDIUM = "speaker_2_fill",
        HIGH = "speaker_3_fill",
        MUSIC = "music_note",
        FULL = "fullscreen",
        WINDOWED = "fullscreen_exit",
    }
}

const RULE: f32 = 1.0;
/// What floats over the picture is this far from the window's edges.
const MARGIN: f32 = 12.0;
/// The bar of the controls, and what opens over it.
const CONTROLS_H: f32 = 46.0;
const CONTROLS_MAX_W: f32 = 960.0;
const OVER_CONTROLS: f32 = MARGIN + CONTROLS_H + MARGIN;
/// A button of that bar and one of the music's, and the one that plays.
const ITEM: f32 = 30.0;
const MUSIC_ITEM: f32 = 34.0;
const PLAY_ITEM: f32 = 48.0;
const MENU_W: f32 = 240.0;
const VOLUME_W: f32 = 96.0;
const MUSIC_VOLUME_W: f32 = 160.0;
/// The music: the cover, the most it and what is under it take, and the
/// queue, beside them from this width of the window up.
const COVER: f32 = 280.0;
const PLAYER_MAX_W: f32 = 468.0;
const QUEUE_W: f32 = 280.0;
const QUEUE_FROM: f32 = 760.0;

/// `body` under the window's bar; alone in full screen.
pub fn view<'a>(app: &'a App, player: Option<Element<'a, Message>>) -> Element<'a, Message> {
    let p = app.look;
    if let Some(id) = app.core.main_window_id() {
        sidebar::declare_bar(id, app.lights.active);
    }
    let body = match player {
        Some(player) if app.has_video() => video(app, player),
        Some(player) => music(app, player),
        None => empty(app),
    };
    if app.fullscreen {
        // Nothing is seen through it.
        return filled(body, p.window.page, p.fg);
    }
    widget::column::with_children(vec![bar(app), filled(window::page(body, false, &p), p.window.page, p.fg)]).into()
}

fn filled<'a>(content: Element<'a, Message>, ground: Color, ink: Color) -> Element<'a, Message> {
    let class = cosmic::theme::Container::custom(move |_| widget::container::Style {
        background: Some(Background::Color(ground)),
        text_color: Some(ink),
        icon_color: Some(ink),
        ..Default::default()
    });
    widget::container(content).width(Length::Fill).height(Length::Fill).class(class).into()
}

fn framed(event: window::Event) -> Message {
    match event {
        window::Event::Lights(e) => Message::Lights(e),
        window::Event::Menu => Message::WindowMenu,
        window::Event::Drag => Message::Drag,
        window::Event::Zoom => Message::ToggleMaximize,
    }
}

/// Before the title, as wide as the window's three buttons are more than its
/// menu's: the title is in the middle of the window.
fn balance(button: f32, gap: f32) -> f32 {
    2.0 * button - gap
}

fn bar(app: &App) -> Element<'_, Message> {
    let (t, p) = (&tokens::now().window, app.look);
    let ink = if app.lights.active { p.fg } else { p.fg_subtle };
    let title = one_line(text::emphasized(app.meta.window_title(), Style::Body)).class(cosmic::theme::Text::Color(ink));
    window::bar(app.lights, p, framed)
        .maximized(app.core.window.is_maximized)
        .start(widget::Space::new().width(balance(t.button, t.gap)))
        .tabs(widget::container(title).center_x(Length::Fill).center_y(Length::Fill))
        .view()
}

fn one_line(text: text::Text<'_>) -> text::Text<'_> {
    text.wrapping(Wrapping::None).ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
}

/// In the ink of what it is in: the button's, the sheet's, the page's.
fn icon<'a>(of: &'static [u8], size: u16) -> Element<'a, Message> {
    let mut handle = widget::icon::from_svg_bytes(of);
    handle.symbolic = true;
    widget::icon::icon(handle).size(size).into()
}

/// Flat until the pointer is on it. `on`: what it turns on or opens is so.
/// Without a message it is off.
fn plain<'a>(content: Element<'a, Message>, width: Length, height: f32, on: bool, message: Option<Message>, p: Palette) -> Element<'a, Message> {
    let set = tokens::now();
    let radius = set.control.radius_small;
    let chosen = button::Look::new(button::Kind::Chosen, &p);
    let ink = match (&message, on) {
        (None, _) => p.off(p.fg, set.control.disabled),
        (_, true) => chosen.ink,
        _ => p.fg,
    };
    let rest = on.then_some(chosen.rest[0]);
    let style = move |fill: Option<Color>| widget::button::Style {
        background: fill.map(Background::Color),
        border_radius: radius.into(),
        text_color: Some(ink),
        icon_color: Some(ink),
        ..Default::default()
    };
    let content = widget::container(content).width(width).height(height).align_x(Alignment::Center).align_y(Alignment::Center);
    widget::button::custom(content)
        .on_press_maybe(message)
        .padding(0)
        .class(cosmic::theme::Button::Custom {
            active: Box::new(move |_, _| style(rest)),
            disabled: Box::new(move |_| style(rest)),
            hovered: Box::new(move |_, _| style(Some(p.control.fill_2))),
            pressed: Box::new(move |_, _| style(Some(p.control.fill))),
        })
        .into()
}

fn item<'a>(of: &'static [u8], size: u16, side: f32, on: bool, message: Option<Message>, p: Palette) -> Element<'a, Message> {
    plain(icon(of, size), Length::Fixed(side), side, on, message, p)
}

fn play_glyph(app: &App) -> &'static [u8] {
    if app.paused() { glyph::PLAY } else { glyph::PAUSE }
}

fn volume_glyph(volume: f64, muted: bool) -> &'static [u8] {
    if muted || volume <= 0.0 {
        glyph::MUTED
    } else if volume < 0.34 {
        glyph::LOW
    } else if volume < 0.67 {
        glyph::MEDIUM
    } else {
        glyph::HIGH
    }
}

fn volume<'a>(app: &App, width: f32, p: Palette) -> Element<'a, Message> {
    let shown = if app.muted { 0.0 } else { app.volume };
    // To the hundredth again: the slider's are 32-bit.
    let change = |v: f32| Message::Volume((f64::from(v) * 100.0).round() / 100.0);
    let slider = tahoe::slider(0.0..=VOLUME_MAX as f32, shown as f32, change, p).step(0.01);
    widget::container(slider).width(width).into()
}

fn time<'a>(secs: f64, style: Style) -> Element<'a, Message> {
    text::text(clock(secs), style).font(text::tabular(style.font())).wrapping(Wrapping::None).into()
}

/// The seek bar between what has played and the whole. Over a picture it
/// tells where the pointer is, for the preview.
fn seek<'a>(app: &App, with_whole: bool, p: Palette) -> Element<'a, Message> {
    let whole = app.duration.max(0.0);
    let at = app.position.min(whole);
    let slider = move || {
        tahoe::slider(0.0..=whole.max(0.001) as f32, at as f32, |v| Message::Seek(f64::from(v)), p)
            .step(0.1)
            .on_release(Message::SeekRelease)
    };
    let slider: Element<'a, Message> = if app.has_video() {
        widget::responsive(move |size| {
            widget::mouse_area(slider())
                .on_move(move |point| Message::PreviewMove(point.x, size.width))
                .on_exit(Message::PreviewExit)
                .into()
        })
        .width(Length::Fill)
        .height(Length::Shrink)
        .into()
    } else {
        slider().into()
    };
    let mut row = vec![time(app.position, Style::Callout), slider];
    if with_whole {
        row.push(time(whole, Style::Callout));
    }
    widget::row::with_children(row)
        .spacing(SEEK_GAP)
        .width(Length::Fill)
        .align_y(Alignment::Center)
        .into()
}

fn video<'a>(app: &'a App, player: Element<'a, Message>) -> Element<'a, Message> {
    let p = app.look;
    let set = tokens::now();
    let picture = widget::container(player).width(Length::Fill).height(Length::Fill).class(fill(black));
    // A double click on the picture is full screen.
    let mut layers: Vec<Element<'a, Message>> = vec![widget::mouse_area(picture).on_press(Message::VideoClick).into()];
    if let Some(says) = &app.error {
        let card = sheet::sheet(p, |_| text::text(says.as_str(), Style::Body)).corners(set.control.radius).padding([8, 14]);
        layers.push(widget::container(card).center_x(Length::Fill).padding(MARGIN).into());
    }
    if app.controls {
        let controls = widget::responsive(move |size| {
            let controls = widget::container(controls(app, size.width)).width(Length::Fill).height(Length::Fill);
            controls.align_y(Alignment::End).padding(MARGIN).into()
        });
        layers.push(controls.width(Length::Fill).height(Length::Fill).into());
        if let Some(active) = app.preview.active() {
            layers.push(preview_layer(active, p));
        }
        if let Some(menu) = app.menu {
            layers.push(menu_layer(app, menu));
        }
    }
    cosmic::iced::widget::Stack::with_children(layers).width(Length::Fill).height(Length::Fill).into()
}

/// What the bar of the controls has room for, besides what is always in it:
/// the buttons that play and turn, the seek bar, the mute and the full screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Room {
    volume: bool,
    speed: bool,
    tracks: bool,
    /// How long the whole of it is, after the seek bar.
    whole: bool,
}

const BAR_PAD: f32 = 10.0;
const GAP: f32 = 4.0;
const SEEK_GAP: f32 = 10.0;
const VOLUME_GAP: f32 = 6.0;
const SPEED_PAD: f32 = 9.0;
/// The seek bar is not shorter than this while there is something to leave out.
const SEEK_LEAST: f32 = 96.0;
/// With nothing else to leave out, one shorter than this takes the place of
/// the whole's time.
const SEEK_USABLE: f32 = 40.0;

impl Room {
    /// In a window `width` wide, with `several` files, the times and the
    /// speed as wide as they are written, and `tracks` to choose from. What
    /// does not fit goes in this order: volume, speed, tracks.
    fn new(width: f32, several: bool, time: f32, speed: f32, tracks: bool) -> Room {
        let bar = (width - 2.0 * MARGIN).min(CONTROLS_MAX_W) - 2.0 * BAR_PAD;
        let buttons = if several { 5.0 } else { 3.0 };
        let seek = 2.0 * (time + SEEK_GAP) + 2.0 * BAR_PAD + SEEK_LEAST;
        let mut left = bar - buttons * (ITEM + GAP) - seek;
        let mut takes = |wide: f32| {
            left -= wide + GAP;
            left >= 0.0
        };
        let tracks = tracks && takes(ITEM);
        let speed = takes(speed + 2.0 * SPEED_PAD);
        let volume = takes(VOLUME_W + VOLUME_GAP);
        // The seek bar with all of that left out.
        let alone = bar - buttons * (ITEM + GAP) - seek + SEEK_LEAST;
        Room { volume, speed, tracks, whole: alone >= SEEK_USABLE }
    }
}

fn controls(app: &App, width: f32) -> Element<'_, Message> {
    let set = tokens::now();
    let several = app.queue.items.len() > 1;
    let tracks = app.media.as_ref().is_some_and(|m| m.audio.len() > 1 || !m.text.is_empty());
    let speed = format!("{}×", trim(app.speed));
    let wide = |s: &str, style: Style| text::width(s, text::tabular(style.font()), style.size());
    let room = Room::new(width, several, wide(&clock(app.duration), Style::Callout), wide(&speed, Style::Body), tracks);
    let bar = sheet::sheet(app.look, |p| {
        let item = |of, size, on, message| item(of, size, ITEM, on, Some(message), p);
        let mut row = widget::row::with_capacity(9).spacing(GAP).align_y(Alignment::Center);
        if several {
            row = row.push(item(glyph::PREVIOUS, 16, false, Message::Previous));
        }
        row = row.push(item(play_glyph(app), 16, false, Message::PlayPause));
        if several {
            row = row.push(item(glyph::NEXT, 16, false, Message::Next));
        }
        row = row.push(widget::container(seek(app, room.whole, p)).padding([0.0, BAR_PAD]));
        row = row.push(item(volume_glyph(app.volume, app.muted), 16, false, Message::ToggleMute));
        if room.volume {
            row = row.push(widget::container(volume(app, VOLUME_W, p)).padding(Padding { left: VOLUME_GAP, ..Padding::ZERO }));
        }
        if room.tracks {
            row = row.push(item(glyph::TRACKS, 18, app.menu == Some(Menu::Tracks), Message::Menu(Some(Menu::Tracks))));
        }
        if room.speed {
            let speed = text::text(speed, Style::Body).font(text::tabular(Style::Body.font()));
            let speed = widget::container(speed.wrapping(Wrapping::None)).padding([0.0, SPEED_PAD]);
            let open = app.menu == Some(Menu::Speed);
            row = row.push(plain(speed.into(), Length::Shrink, ITEM, open, Some(Message::Menu(Some(Menu::Speed))), p));
        }
        let screen = if app.fullscreen { glyph::WINDOWED } else { glyph::FULL };
        row = row.push(item(screen, 17, false, Message::ToggleFullscreen));
        widget::container(row).height(CONTROLS_H).align_y(Alignment::Center)
    })
    .corners(set.sheet.card_radius)
    .padding([0.0, BAR_PAD])
    .width(Length::Fill);
    let bar = cosmic::iced::widget::Stack::with_children(vec![bar.into(), pointer_over().into()]);
    widget::container(widget::container(bar).max_width(CONTROLS_MAX_W)).center_x(Length::Fill).into()
}

/// Tells whether the pointer is over what it covers, drawing nothing and
/// taking nothing. A `mouse_area` learns it from a move only, and the controls
/// come under a pointer that may be still.
struct Over;

fn pointer_over() -> canvas::Canvas<Over, Message, cosmic::Theme, cosmic::Renderer> {
    canvas::Canvas::new(Over).width(Length::Fill).height(Length::Fill)
}

impl canvas::Program<Message, cosmic::Theme, cosmic::Renderer> for Over {
    /// What was told last; nothing yet, as the controls come.
    type State = Option<bool>;

    fn update(&self, told: &mut Option<bool>, _: &Event, bounds: Rectangle, cursor: mouse::Cursor) -> Option<canvas::Action<Message>> {
        let over = cursor.is_over(bounds);
        (told.replace(over) != Some(over)).then(|| canvas::Action::publish(Message::ControlsHover(over)))
    }

    fn draw(&self, _: &Option<bool>, _: &cosmic::Renderer, _: &cosmic::Theme, _: Rectangle, _: mouse::Cursor) -> Vec<canvas::Geometry> {
        Vec::new()
    }
}

/// The frame and the time over the point of the seek bar under the pointer.
fn preview_layer<'a>(active: preview::Active, p: Palette) -> Element<'a, Message> {
    let set = tokens::now();
    widget::responsive(move |size| {
        const PAD: f32 = 6.0;
        let inner = match &active.frame {
            Some(frame) => frame.width as f32,
            None if active.secs >= 3600.0 => 64.0,
            None => 48.0,
        };
        let frame = active.frame.as_ref().map(|frame| {
            widget::image(frame.handle.clone())
                .width(frame.width as f32)
                .height(frame.height as f32)
                .content_fit(ContentFit::Contain)
                .border_radius(set.menu.highlight_radius)
        });
        let secs = active.secs;
        let card = sheet::sheet(p, |_| {
            let mut column = widget::column::with_capacity(2).spacing(4).width(inner).align_x(Alignment::Center);
            if let Some(frame) = frame {
                column = column.push(frame);
            }
            column.push(time(secs, Style::Subheadline))
        })
        .menu()
        .padding(PAD);
        let whole = inner + 2.0 * PAD;
        let most = (size.width - whole - MARGIN).max(MARGIN);
        let left = (active.pointer_x - whole / 2.0).clamp(MARGIN, most);
        widget::container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(Alignment::End)
            .padding(Padding { left, bottom: OVER_CONTROLS, ..Padding::ZERO })
            .into()
    })
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

fn menu_layer(app: &App, of: Menu) -> Element<'_, Message> {
    let p = app.look;
    widget::responsive(move |size| {
        let menu = menu::menu(lines(app, of), p).width(MENU_W);
        // A film with many subtitles: its menu scrolls in the room there is.
        let room = size.height - OVER_CONTROLS - MARGIN;
        let menu = if menu.height() > room { menu.scroll_id(MENU_SCROLL.clone()).scroll((room - 2.0 * tokens::now().menu.card_pad).max(0.0)) } else { menu };
        widget::container(menu)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::End)
            .align_y(Alignment::End)
            .padding(Padding { right: MARGIN, bottom: OVER_CONTROLS, ..Padding::ZERO })
            .into()
    })
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

static MENU_SCROLL: LazyLock<widget::Id> = LazyLock::new(widget::Id::unique);

/// Brings the subtitle that is on into the view of its menu, just opened.
pub fn show_chosen(app: &App) -> Task<Message> {
    if !on() || app.menu != Some(Menu::Tracks) {
        return Task::none();
    }
    let Some(chosen) = app.media.as_ref().and_then(chosen_line) else { return Task::none() };
    let menu = menu::menu(lines(app, Menu::Tracks), app.look);
    let y = |line| menu.line_y(line) - menu.line_y(0);
    scrollable::snap_to(MENU_SCROLL.clone(), RelativeOffset { x: None, y: Some(share(y(chosen), y(chosen + 1), y(usize::MAX))) })
}

/// The line of the menu of tracks the subtitle that is on has, as [`lines`]
/// puts them.
fn chosen_line(media: &Media) -> Option<usize> {
    let at = media.text.iter().position(|t| Some(t.id) == media.current_text)?;
    // «Audio», its tracks and a separator; «Subtitles» and «Off».
    let audio = if media.audio.len() > 1 { media.audio.len() + 2 } else { 0 };
    Some(audio + 2 + at)
}

/// How far to scroll lines `all` tall for one from `top` to `bottom` to be in
/// view, whatever the height they are seen in: the first is at the top, the
/// last at the bottom, and the others in between.
fn share(top: f32, bottom: f32, all: f32) -> f32 {
    let rest = all - (bottom - top);
    if rest > 0.0 { (top / rest).clamp(0.0, 1.0) } else { 0.0 }
}

fn lines<'a>(app: &App, of: Menu) -> Vec<menu::Line<'a, Message>> {
    let item = |label: String, on: bool, message: Message| -> menu::Line<'a, Message> { menu::item(label, message).checked(on).into() };
    let mut lines = Vec::new();
    match of {
        Menu::Speed => {
            for speed in SPEEDS {
                let label = if speed == 1.0 { "Normal".to_string() } else { format!("{}×", trim(speed)) };
                lines.push(item(label, (app.speed - speed).abs() < 0.005, Message::Speed(speed)));
            }
        }
        Menu::Tracks => {
            let Some(media) = &app.media else { return lines };
            if media.audio.len() > 1 {
                lines.push(menu::header("Audio"));
                for track in &media.audio {
                    lines.push(item(track.name.clone(), track.id == media.current_audio, Message::AudioTrack(track.id)));
                }
            }
            if !media.text.is_empty() {
                if media.audio.len() > 1 {
                    lines.push(menu::separator());
                }
                lines.push(menu::header("Subtitles"));
                lines.push(item("Off".into(), media.current_text.is_none(), Message::TextTrack(None)));
                for track in &media.text {
                    lines.push(item(track.name.clone(), media.current_text == Some(track.id), Message::TextTrack(Some(track.id))));
                }
            }
        }
    }
    lines
}

/// Nothing open, or it did not open: what to do about it.
fn empty(app: &App) -> Element<'_, Message> {
    let p = app.look;
    let dim = cosmic::theme::Container::custom(move |_| widget::container::Style { icon_color: Some(p.fg_subtle), ..Default::default() });
    let mut column = widget::column::with_capacity(4).spacing(8).align_x(Alignment::Center);
    column = column.push(widget::container(icon(glyph::PLAY, 64)).class(dim));
    column = match &app.error {
        Some(says) => column.push(text::text(says.as_str(), Style::Body)),
        None => column.push(text::emphasized("No file open", Style::Title3)).push(
            text::text("Open a video or a song from Files, or press Ctrl+O", Style::Body)
                .align_x(Alignment::Center)
                .class(cosmic::theme::Text::Color(p.fg_subtle)),
        ),
    };
    let open = button::button("Open…", p).kind(button::Kind::Primary).on_press(Message::OpenDialog);
    column = column.push(widget::container(open).padding(Padding { top: 8.0, ..Padding::ZERO }));
    widget::container(column).center(Length::Fill).padding(MARGIN).into()
}

fn music<'a>(app: &'a App, player: Element<'a, Message>) -> Element<'a, Message> {
    let line = app.look.control.line;
    let body = widget::responsive(move |size| {
        if size.width < QUEUE_FROM {
            return player_pane(app);
        }
        let rule = widget::container(widget::Space::new()).width(RULE).height(Length::Fill).class(cosmic::theme::Container::custom(
            move |_| widget::container::Style { background: Some(Background::Color(line)), ..Default::default() },
        ));
        widget::row::with_children(vec![player_pane(app), rule.into(), queue(app)]).into()
    });
    widget::row::with_children(vec![player, body.into()]).width(Length::Fill).height(Length::Fill).into()
}

fn player_pane(app: &App) -> Element<'_, Message> {
    let p = app.look;
    let mut column = widget::column::with_capacity(6).width(Length::Fill).spacing(12).align_x(Alignment::Center);
    if let Some(says) = &app.error {
        column = column.push(one_line(text::text(says.as_str(), Style::Body)));
    }
    let volume = widget::row::with_children(vec![
        item(volume_glyph(app.volume, app.muted), 16, ITEM, false, Some(Message::ToggleMute), p),
        volume(app, MUSIC_VOLUME_W, p),
    ]);
    let column = column
        .push(cover(app))
        .push(names(app))
        .push(widget::container(seek(app, true, p)).padding([0, 10]))
        .push(transport(app))
        .push(volume.spacing(6).align_y(Alignment::Center));
    let column = widget::container(column).padding([20, 24]).max_width(PLAYER_MAX_W);
    widget::container(column).center(Length::Fill).into()
}

/// Raised as a card, with the card's corners.
fn cover(app: &App) -> Element<'_, Message> {
    let (set, p) = (tokens::now(), app.look);
    let radius = set.sheet.card_radius;
    let content: Element<'_, Message> = match &app.meta.cover {
        Some(cover) => {
            widget::image(cover.clone()).width(COVER).height(COVER).content_fit(ContentFit::Cover).border_radius(radius).into()
        }
        None => widget::container(icon(glyph::MUSIC, 96))
            .center(COVER)
            .class(cosmic::theme::Container::custom(move |_| widget::container::Style {
                icon_color: Some(p.control.ink_3),
                ..Default::default()
            }))
            .into(),
    };
    let (t, c) = (&set.sheet, &p.sheet);
    let shadow = |y: f32, blur: f32, color: Color| Shadow { color, offset: Vector::new(0.0, y), blur_radius: blur };
    let plate = Relief {
        shadows: [
            shadow(t.card_shadow_y, t.card_shadow_blur, c.card_shadow),
            shadow(t.card_contact_y, t.card_contact_blur, c.card_contact),
        ],
        ..button::raised(set, &p, [atop(p.control.fill, p.window.page); 2])
    };
    relief(content, plate, radius).into()
}

fn names(app: &App) -> Element<'_, Message> {
    let mut column = widget::column::with_capacity(3).width(Length::Fill).spacing(4).align_x(Alignment::Center);
    column = column.push(one_line(text::emphasized(app.meta.title_or_name().unwrap_or_default(), Style::Title2)));
    if !app.meta.artists.is_empty() {
        column = column.push(one_line(text::text(app.meta.artists.join(", "), Style::Body)));
    }
    if !app.meta.album.is_empty() {
        let album = one_line(text::text(app.meta.album.as_str(), Style::Body));
        column = column.push(album.class(cosmic::theme::Text::Color(app.look.fg_subtle)));
    }
    column.into()
}

fn transport(app: &App) -> Element<'_, Message> {
    let p = app.look;
    let item = |of, on, message| item(of, 17, MUSIC_ITEM, on, message, p);
    let shuffled = app.queue.shuffle;
    let (repeat, then) = match app.queue.repeat {
        Repeat::Off => (glyph::REPEAT, Repeat::All),
        Repeat::All => (glyph::REPEAT, Repeat::One),
        Repeat::One => (glyph::REPEAT_ONE, Repeat::Off),
    };
    widget::row::with_children(vec![
        item(glyph::SHUFFLE, shuffled, Some(Message::Shuffle(!shuffled))),
        item(glyph::PREVIOUS, false, Some(Message::Previous)),
        play(app),
        item(glyph::NEXT, false, app.queue.can_next().then_some(Message::Next)),
        item(repeat, app.queue.repeat != Repeat::Off, Some(Message::Repeat(then))),
    ])
    .spacing(10)
    .align_y(Alignment::Center)
    .into()
}

/// The primary button, round and larger than the shell's.
fn play(app: &App) -> Element<'_, Message> {
    let (set, p) = (tokens::now(), app.look);
    let look = button::Look::new(button::Kind::Primary, &p);
    let radius = PLAY_ITEM / 2.0;
    let style = move |[top, base]: [Color; 2]| widget::button::Style {
        background: Some(Background::Gradient(Gradient::Linear(
            Linear::new(Radians(std::f32::consts::PI)).add_stop(0.0, top).add_stop(1.0, base),
        ))),
        border_radius: radius.into(),
        text_color: Some(look.ink),
        icon_color: Some(look.icon),
        ..Default::default()
    };
    let button = widget::button::custom(widget::container(icon(play_glyph(app), 19)).center(PLAY_ITEM))
        .on_press(Message::PlayPause)
        .padding(0)
        .class(cosmic::theme::Button::Custom {
            active: Box::new(move |_, _| style(look.rest)),
            disabled: Box::new(move |_| style(look.rest)),
            hovered: Box::new(move |_, _| style(look.hover)),
            pressed: Box::new(move |_, _| style(look.pressed)),
        });
    relief(button, button::raised(set, &p, look.rest), radius).into()
}

fn queue(app: &App) -> Element<'_, Message> {
    let p = app.look;
    let head = text::emphasized("Queue", Style::Subheadline).class(cosmic::theme::Text::Color(p.fg_subtle));
    let head = widget::container(head).padding(Padding { top: 14.0, right: 16.0, bottom: 6.0, left: 16.0 });
    let mut list = widget::column::with_capacity(app.queue.names.len()).spacing(2).width(Length::Fill);
    for (i, name) in app.queue.names.iter().enumerate() {
        list = list.push(row(i, name, i == app.queue.index, app.lights.active, p));
    }
    let list = widget::container(list).padding(Padding { top: 4.0, right: 8.0, bottom: 12.0, left: 8.0 }).width(Length::Fill);
    let list = lume_ui::scroll::thin(list).class(cosmic::style::iced::Scrollable::Minimal).width(Length::Fill).height(Length::Fill);
    widget::column::with_children(vec![head.into(), list.into()]).width(QUEUE_W).height(Length::Fill).into()
}

fn row(i: usize, name: &str, playing: bool, focused: bool, p: Palette) -> Element<'_, Message> {
    let radius = tokens::now().control.radius;
    let number = text::text((i + 1).to_string(), Style::Subheadline)
        .font(text::tabular(Style::Subheadline.font()))
        .class(cosmic::theme::Text::Color(p.fg_subtle));
    let number = widget::container(number).width(26).align_x(Alignment::End);
    let name = one_line(text::styled(name, Style::Body, playing)).width(Length::Fill);
    let row = widget::row::with_children(vec![number.into(), name.into()]).spacing(10).align_y(Alignment::Center);
    let chosen = button::Look::new(button::Kind::Chosen, &p);
    let (rest, line) = match (playing, focused) {
        (false, _) => (None, Color::TRANSPARENT),
        (true, true) => (Some(chosen.rest[0]), if p.dark { chosen.line } else { Color::TRANSPARENT }),
        (true, false) => (Some(p.control.fill_2), Color::TRANSPARENT),
    };
    let border = Border { color: line, width: if line.a > 0.0 { RULE } else { 0.0 }, radius: radius.into() };
    let style = move |fill: Option<Color>| widget::button::Style {
        background: fill.map(Background::Color),
        border_radius: border.radius,
        border_width: border.width,
        border_color: border.color,
        text_color: Some(p.fg),
        icon_color: Some(p.fg),
        ..Default::default()
    };
    let hover = rest.or(Some(p.control.fill));
    let pressed = rest.or(Some(p.control.fill_2));
    widget::button::custom(row)
        .on_press(Message::Jump(i))
        .width(Length::Fill)
        .padding([8, 10])
        .class(cosmic::theme::Button::Custom {
            active: Box::new(move |_, _| style(rest)),
            disabled: Box::new(move |_| style(rest)),
            hovered: Box::new(move |_, _| style(hover)),
            pressed: Box::new(move |_, _| style(pressed)),
        })
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic::iced::Point;
    use cosmic::widget::svg;

    #[test]
    fn the_title_sits_in_the_window_middle() {
        let t = &lume_tokens::live::tried("[tokens]\nvisual = \"nevoa\"\n").unwrap().set.window;
        let left = t.pad_x + t.button + t.gap + balance(t.button, t.gap) + t.gap;
        let right = t.gap + 3.0 * t.button + t.pad_x;
        assert_eq!(left, right);
        // At the window's least width the title keeps some room.
        assert!(360.0 - left - right >= 80.0);
    }

    /// The bar of the controls leaves out what does not fit, and nothing else.
    #[test]
    fn the_controls_fit_every_width_down_to_the_least() {
        // As wide as «1:02:05» and «1.25×», more or less.
        let (time, speed) = (44.0, 34.0);
        let at = |w: f32| Room::new(w, true, time, speed, true);
        let order = |r: Room| usize::from(r.tracks) + usize::from(r.speed) + usize::from(r.volume);
        assert_eq!(at(1024.0), Room { volume: true, speed: true, tracks: true, whole: true });
        assert_eq!(at(540.0), Room { volume: false, speed: true, tracks: true, whole: true });
        assert_eq!(at(360.0), Room { volume: false, speed: false, tracks: false, whole: false });
        for w in 360..1024 {
            let r = at(w as f32);
            assert!(order(r) <= order(at((w + 1) as f32)), "{w}");
            assert!((!r.volume || r.speed) && (!r.speed || r.tracks), "{w}: {r:?}");
        }
        // The time of the whole goes last, and only for a film of an hour:
        // the seek bar left can be used.
        let bar = 360.0 - 2.0 * MARGIN - 2.0 * BAR_PAD;
        assert!(bar - 5.0 * (ITEM + GAP) - (time + SEEK_GAP) - 2.0 * BAR_PAD >= SEEK_USABLE);
        assert!(Room::new(360.0, true, 28.0, 18.0, true).whole);
        // A single file has no tracks and no neighbours: the volume stays longer.
        assert!(Room::new(520.0, false, 28.0, 18.0, false).volume);
    }

    /// Told once each time it changes, whatever event tells it: a frame does.
    #[test]
    fn a_still_pointer_is_known_to_be_over_the_controls() {
        use canvas::Program;
        let bar = Rectangle::new(Point::new(10.0, 10.0), cosmic::iced::Size::new(100.0, 40.0));
        let frame = Event::Window(cosmic::iced::window::Event::RedrawRequested(std::time::Instant::now()));
        let mut told = None;
        let mut at = |cursor| {
            let action = Over.update(&mut told, &frame, bar, cursor);
            action.and_then(|a| match a.into_inner().0 {
                Some(Message::ControlsHover(over)) => Some(over),
                _ => None,
            })
        };
        let over = mouse::Cursor::Available(Point::new(50.0, 30.0));
        let away = mouse::Cursor::Unavailable;
        assert_eq!([at(over), at(over), at(away), at(away), at(over)], [Some(true), None, Some(false), None, Some(true)]);
        // Come where the pointer is not: that is told too.
        told = None;
        assert!(Over.update(&mut told, &frame, bar, away).is_some());
    }

    /// Whatever its place and the height the lines are seen in.
    #[test]
    fn the_subtitle_that_is_on_is_in_view() {
        let (line, header, all) = (27.0, 24.0, 24.0 + 30.0 * 27.0);
        for seen in [60.0, 200.0, 500.0] {
            for i in 0..30 {
                let top = header + line * i as f32;
                let scrolled = share(top, top + line, all) * (all - seen);
                assert!(scrolled <= top + 0.01 && top + line <= scrolled + seen + 0.01, "{i} in {seen}");
            }
        }
        assert_eq!(share(0.0, 27.0, 27.0), 0.0);
    }

    #[test]
    fn the_volume_s_glyph_follows_it() {
        for (volume, glyph) in [(0.0, glyph::MUTED), (0.2, glyph::LOW), (0.5, glyph::MEDIUM), (1.0, glyph::HIGH), (2.0, glyph::HIGH)] {
            assert!(volume_glyph(volume, false) == glyph, "{volume}");
            assert!(volume_glyph(volume, true) == glyph::MUTED);
        }
    }

    /// A glyph takes the ink of what it is in: it has no colour of its own.
    #[test]
    fn every_glyph_is_a_drawing_with_no_colour_of_its_own() {
        for bytes in glyph::ALL {
            let text = std::str::from_utf8(bytes).unwrap();
            assert!(text.starts_with("<svg") && !text.contains('#') && !text.contains("rgb"), "{text}");
            let _ = svg::Handle::from_memory(*bytes);
        }
    }
}
