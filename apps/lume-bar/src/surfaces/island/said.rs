//! What the island's pill says, and how: one drawing for the two windows that
//! show it. The bar draws the pill at rest; the island, over it, the same one
//! while it opens and folds back. Each had its own, with a dot and gaps of its
//! own and not all that the bar knows to say, and as the one took the other's
//! place all of it jumped (seen by the owner, 23/12).

use std::cell::{Cell, RefCell};

use cosmic::Element;
use cosmic::iced::widget::{row, text::Wrapping};
use cosmic::iced::{Alignment, Background, Border, Color};
use cosmic::widget::{self, container, svg};
use lume_shell_core::media::{Player, State};
use lume_ui::text::{self as ui_text, Style as TextStyle};

use super::glass::IslandGlass;
use super::{IslandStyle, LiveActivity, fmt_mmss, truncate_chars};
use crate::{Look, glyphs};
use crate::surfaces::kit;

/// The one thing the pill says, of all there is.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Said<'a> {
    /// The screen, or else a voice, for so many seconds.
    Recording { screen: bool, secs: u32 },
    Transcribing,
    Activity(&'a LiveActivity),
    /// So many files.
    Shelf(usize),
    /// So many seconds left; `chosen` by the wheel, and not for it is running.
    Focus { secs: u32, chosen: bool },
    Mirror,
    Playing(&'a Player),
    /// The tab of what is playing, with nothing playing.
    Quiet,
}

impl Said<'_> {
    /// Ended, with nothing else to say, the pill goes back into the handle with
    /// it. A tab chosen by the wheel does not end: it was only looked at.
    pub(crate) fn goes_back(&self) -> bool {
        match self {
            Said::Recording { .. } | Said::Transcribing | Said::Activity(_) | Said::Playing(_) => true,
            Said::Focus { chosen, .. } => !chosen,
            Said::Shelf(_) | Said::Mirror | Said::Quiet => false,
        }
    }
}

/// All there is to say.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Has<'a> {
    /// The screen's, or else a voice's, since when (unix).
    pub recording: Option<(bool, i64)>,
    pub transcribing: bool,
    pub activity: Option<&'a LiveActivity>,
    pub shelf: usize,
    pub media: Option<&'a Player>,
    pub pomo_running: bool,
    pub pomo_secs: u32,
    /// The tab chosen by the wheel over the pill.
    pub chosen: Option<&'static str>,
    /// The moment it was so, when it no longer is (unix).
    pub at: Option<i64>,
}

impl<'a> Has<'a> {
    pub(crate) fn said(&self) -> Option<Said<'a>> {
        let focus = |chosen| Said::Focus { secs: self.pomo_secs, chosen };
        if let Some((screen, since)) = self.recording {
            let secs = (self.at.unwrap_or_else(|| chrono::Utc::now().timestamp()) - since).max(0) as u32;
            return Some(Said::Recording { screen, secs });
        }
        if self.transcribing {
            return Some(Said::Transcribing);
        }
        if let Some(activity) = self.activity {
            return Some(Said::Activity(activity));
        }
        match self.chosen {
            Some("shelf") => return Some(Said::Shelf(self.shelf)),
            Some("focus") => return Some(focus(true)),
            Some("mirror") => return Some(Said::Mirror),
            _ => {}
        }
        if let Some(player) = self.media {
            return Some(Said::Playing(player));
        }
        if self.chosen == Some("live") {
            return Some(Said::Quiet);
        }
        self.pomo_running.then(|| focus(false))
    }
}

/// All the pill and the orbs beside it are drawn from, as it was at one moment.
#[derive(Debug, Clone, Default)]
pub(crate) struct Held {
    pub recording: Option<(bool, i64)>,
    pub transcribing: bool,
    pub pill: super::PillState,
    pub media: Option<Player>,
    /// The earbuds are there, and how full they are, left and right.
    pub buds: Option<(i32, i32)>,
    pub chosen: Option<&'static str>,
    /// Kept as it was at this moment (unix): its clocks stand still.
    pub at: Option<i64>,
}

thread_local! {
    static HELD: RefCell<Held> = RefCell::default();
    /// Something came that waits.
    static WAITS: Cell<bool> = const { Cell::new(false) };
}

impl Held {
    pub(crate) fn of(sv: &crate::services::Services, media: &State, pill: super::PillState, chosen: Option<&'static str>) -> Self {
        Held {
            recording: sv.sys.screenrec.map(|since| (true, since)).or(sv.sys.voice.map(|since| (false, since))),
            transcribing: sv.sys.transcribing,
            pill,
            media: media.current().cloned(),
            buds: sv.buds.connected.then_some((sv.buds.left, sv.buds.right)),
            chosen,
            at: None,
        }
    }

    /// The same, to be shown when it is over.
    pub(crate) fn as_of_now(&self) -> Self {
        Held { at: Some(chrono::Utc::now().timestamp()), ..self.clone() }
    }

    pub(crate) fn has(&self) -> Has<'_> {
        Has {
            recording: self.recording,
            transcribing: self.transcribing,
            activity: self.pill.activity.as_ref(),
            shelf: self.pill.shelf_count,
            media: self.media.as_ref(),
            pomo_running: self.pill.pomo_running,
            pomo_secs: self.pill.pomo_secs,
            chosen: self.chosen,
            at: self.at,
        }
    }

    /// The same pill and orbs, but for the second a clock is at.
    fn is_as(&self, other: &Self) -> bool {
        let song = |held: &Self| held.media.as_ref().map(|p| (p.title.clone(), p.artist.clone(), p.identity.clone()));
        let at = other.pill.pomo_secs;
        (self.recording, self.transcribing, self.buds, self.chosen) == (other.recording, other.transcribing, other.buds, other.chosen)
            && super::PillState { pomo_secs: at, ..self.pill.clone() } == other.pill
            && song(self) == song(other)
    }

    /// What is to be drawn, this being so now. The folded island and the bar are
    /// two windows, with no frame in common: while the one fades into the other
    /// (about a second, for no step of it to be seen) a pill that moved or said
    /// another thing would be there twice, or half gone. So it is what it was
    /// when the island folded back, and right after that what it is now.
    pub(crate) fn shown(self) -> Self {
        HELD.with_borrow(|held| if super::glass::is_between() && !self.is_as(held) { held.clone() } else { self })
    }

    /// The same, as the bar draws it: what is shown now is what is to stay. What
    /// waited comes in from where the pill was ([`super::glass::pill_slides`]).
    pub(crate) fn shown_in_the_bar(self) -> Self {
        let waits = super::glass::is_between() && !HELD.with_borrow(|held| self.is_as(held));
        if WAITS.replace(waits) && !waits {
            super::glass::pill_slides();
        }
        let shown = self.shown();
        HELD.set(shown.clone());
        shown
    }
}

/// What it is written with, on the card it is on.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Inks {
    pub fg: Color,
    pub muted: Color,
    /// The accent written with.
    pub accent: Color,
    pub recording: Color,
    pub focus: Color,
    /// The equalizer's, and an activity's mark's.
    pub music: Color,
    /// Behind the note of what is playing.
    pub cover: Color,
    pub shelf: Color,
    /// An activity's badge, and what is written on it.
    pub badge: [Color; 2],
}

impl Inks {
    /// The pill's on a card written on in `fg` and `muted`, `dark` or not:
    /// `glass`, if it is one. `music` and `recording` are its own there.
    pub(crate) fn of(look: &Look, music: Color, glass: Option<IslandGlass>, dark: bool, fg: Color, muted: Color, recording: Color) -> Self {
        let new_look = kit::nevoa();
        // On the glass, its variant for the glass's tone (a black accent would
        // be lost on the dark one).
        let accent = glass.map_or(look.accent, |g| g.accent_text(look.accent));
        Inks {
            fg,
            muted,
            accent,
            recording,
            focus: if new_look { look.mark.focus } else { crate::topbar::FOCUS_TODAY },
            music,
            cover: look.mark.music,
            shelf: crate::topbar::shelf_ink(new_look, fg),
            badge: match new_look {
                true => [look.control.fill_2, fg],
                false => [Color { a: if dark { 0.18 } else { 0.12 }, ..look.accent }, if dark { Color::WHITE } else { accent }],
            },
        }
    }
}

/// How the pill is drawn, wherever it is.
#[derive(Debug, Clone, Copy)]
pub(crate) struct How {
    pub compact: bool,
    pub animated: bool,
}

thread_local! {
    /// The wheel's tab and the light of a recording's dot, as the bar has them.
    static BARS: Cell<(Option<&'static str>, f32)> = const { Cell::new((None, 1.0)) };
}

/// The bar says what only it knows of its pill, as it draws it.
pub(crate) fn bar_has(chosen: Option<&'static str>, recording_dot: f32) {
    BARS.with(|b| b.set((chosen, recording_dot)));
}

/// What the bar said last ([`bar_has`]).
pub(crate) fn of_the_bar() -> (Option<&'static str>, f32) {
    BARS.with(Cell::get)
}

/// How tall the pill is at rest.
pub(crate) fn pill_h(style: IslandStyle) -> f32 {
    match style {
        IslandStyle::Notch => 32.0,
        IslandStyle::Compact => 26.0,
        _ => crate::PILL_H + 2.0,
    }
}

/// What it leaves to the left and to the right of what it says.
pub(crate) fn pads(style: IslandStyle) -> (f32, f32) {
    match style {
        IslandStyle::Notch => (13.0, 14.0),
        IslandStyle::Compact => (8.0, 9.0),
        _ => (9.0, 11.0),
    }
}

/// A number that changes in place, on the pill or on the island: in the new
/// look its figures are all of a width, or what is beside it would move with
/// every second.
pub(crate) fn figures<'a>(says: impl Into<String>, style: TextStyle, strong: bool) -> ui_text::Text<'a> {
    let text = ui_text::styled(says.into(), style, strong).wrapping(Wrapping::None);
    if !kit::nevoa() {
        return text;
    }
    text.font(ui_text::tabular(if strong { style.font_emphasized() } else { style.font() }))
}

fn dot<'a, M: 'a>(color: Color) -> Element<'a, M> {
    let side = if kit::nevoa() { 6.0 } else { 7.0 };
    plate(widget::Space::new(), side, side / 2.0, color)
}

fn plate<'a, M: 'a>(content: impl Into<Element<'a, M>>, side: f32, radius: f32, color: Color) -> Element<'a, M> {
    container(content)
        .width(side)
        .height(side)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(color)),
            border: Border { radius: radius.into(), ..Default::default() },
            ..Default::default()
        })))
        .into()
}

/// `said`, as the pill says it.
pub(crate) fn drawn<'a, M: 'static>(said: Said<'_>, inks: Inks, how: How) -> Element<'a, M> {
    const STYLE: TextStyle = TextStyle::Subheadline;
    let ink = cosmic::style::Text::Color;
    let strong = |says: String| -> Element<'a, M> { ui_text::emphasized(says, STYLE).wrapping(Wrapping::None).class(ink(inks.fg)).into() };
    let soft = |says: String| -> Element<'a, M> { ui_text::subheadline(says).wrapping(Wrapping::None).class(ink(inks.muted)).into() };
    // What leads, and what is said beside it.
    let gap = if kit::nevoa() { 8.0 } else { 6.0 };
    let line = |parts: Vec<Element<'a, M>>| -> Element<'a, M> { row(parts).spacing(gap).align_y(Alignment::Center).into() };
    match said {
        Said::Recording { screen, secs } => {
            let light = Color { a: inks.recording.a * of_the_bar().1, ..inks.recording };
            let name = if screen { "REC" } else { "Whisper" };
            line(vec![dot(light), strong(name.into()), figures(fmt_mmss(secs), STYLE, false).class(ink(inks.muted)).into()])
        }
        Said::Transcribing => {
            let lead = if kit::nevoa() { kit::icon("mic_fill", 11.0, inks.fg) } else { dot(inks.accent) };
            line(vec![lead, strong("Transcribing…".into())])
        }
        Said::Activity(activity) => {
            let mark = svg(glyphs::lume_logo(inks.music)).width(11).height(11);
            let mut parts = vec![mark.into(), strong(truncate_chars(&activity.title, 18))];
            if !activity.badge.is_empty() {
                let [fill, on] = inks.badge;
                let says = ui_text::emphasized(truncate_chars(&activity.badge, 8), TextStyle::Footnote).wrapping(Wrapping::None);
                parts.push(
                    container(says.class(ink(on)))
                        .padding([1, 6])
                        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                            background: Some(Background::Color(fill)),
                            border: Border { radius: 5.0.into(), ..Default::default() },
                            ..Default::default()
                        })))
                        .into(),
                );
            }
            row(parts).spacing(7).align_y(Alignment::Center).into()
        }
        Said::Shelf(files) => {
            let count = if files == 1 { "1 file".to_string() } else { format!("{files} files") };
            line(vec![kit::icon("folder_open", 12.0, inks.shelf), strong("Shelf".into()), soft(count)])
        }
        Said::Focus { secs, .. } => {
            line(vec![dot(inks.focus), strong("Focus".into()), figures(fmt_mmss(secs), STYLE, true).class(ink(inks.muted)).into()])
        }
        Said::Mirror => line(vec![kit::icon("picture_in_picture", 12.0, inks.muted), strong("Mirror".into()), soft("Camera".into())]),
        Said::Playing(player) => {
            let raw = if player.title.trim().is_empty() { player.identity.trim() } else { player.title.trim() };
            let (letters, side, note) = if how.compact { (12, 16.0, 9.0) } else { (17, 19.0, 10.0) };
            let cover = plate(kit::icon("music_note", note, Color::WHITE), side, lume_ui::tokens::now().bar.art_radius, inks.cover);
            let mut words = vec![strong(truncate_chars(raw, letters))];
            let artist = truncate_chars(player.artist.trim(), 12);
            if !how.compact && !artist.is_empty() {
                words.push(soft(format!("· {artist}")));
            }
            let equalizer = crate::topbar::equalizer_bars(player.playing, how.animated, inks.music, 11.0);
            row(vec![cover, row(words).spacing(5).align_y(Alignment::Center).into(), equalizer]).spacing(8).align_y(Alignment::Center).into()
        }
        Said::Quiet => line(vec![kit::icon("music_note", 11.5, inks.muted), strong("Now Playing".into())]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic::iced::Size;
    use cosmic::iced::core::{layout, renderer::Headless, widget::Tree};

    fn wide(said: Said<'_>) -> f32 {
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
        let look = Look::new(true, Color::from_rgb8(0x35, 0x84, 0xE4), 1.0);
        let inks = Inks::of(&look, Color::WHITE, None, true, Color::WHITE, Color::WHITE, Color::WHITE);
        let mut e: Element<'_, ()> = drawn(said, inks, How { compact: false, animated: false });
        let mut tree = Tree::new(&e);
        e.as_widget_mut().layout(&mut tree, &renderer, &layout::Limits::new(Size::ZERO, Size::new(600.0, 40.0))).size().width
    }

    /// The pill is as wide at every second.
    #[test]
    fn in_nevoa_a_clock_that_runs_moves_nothing() {
        if !kit::nevoa() {
            return;
        }
        let of = |secs| [Said::Focus { secs, chosen: false }, Said::Recording { screen: true, secs }].map(wide);
        let at = of(24 * 60 + 50);
        for secs in [0, 71, 11 * 60 + 11, 24 * 60 + 51, 24 * 60 + 47] {
            let now = of(secs);
            assert!(at.iter().zip(now).all(|(a, b)| (a - b).abs() < 0.01), "{secs}: {at:?} {now:?}");
        }
    }

    /// While the bar's pill takes the island's place, both stay as they were:
    /// only a clock goes on. What came meanwhile is there right after.
    #[test]
    fn what_comes_while_it_is_handed_over_waits() {
        use super::super::glass;
        let song = |title: &str| Player { title: title.into(), ..Player::default() };
        let at = |secs, media| Held { pill: super::super::PillState { pomo_running: true, pomo_secs: secs, ..Default::default() }, media, ..Held::default() };
        let title = |held: &Held| held.media.as_ref().map(|p| p.title.clone());
        glass::opened();
        assert_eq!(title(&at(90, Some(song("One"))).shown_in_the_bar()).as_deref(), Some("One"));
        glass::collapsed();
        // Another song, none, an activity, no more focus: for either window.
        let held = at(89, Some(song("One"))).shown_in_the_bar();
        assert_eq!(held.pill.pomo_secs, 89, "the clock goes on");
        let activity = Some(LiveActivity { title: "Build".into(), subtitle: String::new(), badge: String::new() });
        let mut told = at(88, Some(song("One")));
        told.pill.activity = activity;
        let mut done = at(0, Some(song("One")));
        done.pill.pomo_running = false;
        for now in [at(88, Some(song("Two"))), at(88, None), told.clone(), done, Held { buds: Some((80, 90)), ..at(88, Some(song("One"))) }] {
            for shown in [now.clone().shown(), now.shown_in_the_bar()] {
                assert_eq!(title(&shown).as_deref(), Some("One"));
                assert!(shown.pill == held.pill && shown.buds.is_none(), "{shown:?}");
            }
        }
        assert_eq!(glass::slides_from(0.0, 200.0), None);
        glass::opened();
        assert!(matches!(told.clone().shown_in_the_bar().has().said(), Some(Said::Activity(_))));
        // From where the pill was, once.
        assert_eq!(glass::slides_from(-20.0, 240.0), Some((0.0, 200.0)));
        told.shown_in_the_bar();
        assert_eq!(glass::slides_from(-20.0, 240.0), None);
        HELD.take();
    }

    #[test]
    fn one_thing_is_said_of_all_there_is() {
        let activity = LiveActivity { title: "Build".into(), subtitle: String::new(), badge: String::new() };
        let mut has = Has { pomo_running: true, pomo_secs: 90, ..Has::default() };
        assert!(matches!(has.said(), Some(Said::Focus { secs: 90, chosen: false })));
        has.chosen = Some("live");
        assert!(matches!(has.said(), Some(Said::Quiet)));
        has.chosen = Some("shelf");
        assert!(matches!(has.said(), Some(Said::Shelf(0))));
        has.chosen = Some("focus");
        assert!(matches!(has.said(), Some(Said::Focus { chosen: true, .. })));
        has.activity = Some(&activity);
        assert!(matches!(has.said(), Some(Said::Activity(_))));
        has.transcribing = true;
        assert!(matches!(has.said(), Some(Said::Transcribing)));
        has.recording = Some((false, 0));
        assert!(matches!(has.said(), Some(Said::Recording { screen: false, .. })));
        assert!(Has::default().said().is_none());
    }

    /// What the pill goes back with stands still, however long it takes.
    #[test]
    fn the_clock_of_what_ended_stands_still() {
        let at = chrono::Utc::now().timestamp();
        let recording = Held { recording: Some((true, at - 100)), at: Some(at - 60), ..Held::default() };
        assert!(matches!(recording.has().said(), Some(Said::Recording { secs: 40, .. })));
        assert!(Held::default().as_of_now().at.is_some_and(|now| now >= at));
    }

    #[test]
    fn what_ends_goes_back_and_a_tab_looked_at_does_not() {
        let activity = LiveActivity { title: "Build".into(), subtitle: String::new(), badge: String::new() };
        let player = Player::default();
        let focus = |chosen| Said::Focus { secs: 0, chosen };
        for ends in [Said::Recording { screen: true, secs: 3 }, Said::Transcribing, Said::Activity(&activity), Said::Playing(&player), focus(false)] {
            assert!(ends.goes_back(), "{ends:?}");
        }
        for tab in [Said::Shelf(2), Said::Mirror, Said::Quiet, focus(true)] {
            assert!(!tab.goes_back(), "{tab:?}");
        }
    }
}
