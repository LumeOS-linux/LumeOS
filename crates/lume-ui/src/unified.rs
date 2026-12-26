//! The unified toolbar (macOS Tahoe): title and controls on one 52 pt strip
//! the app draws itself, the window's traffic lights over its left end. The
//! title is Title 3 emphasized (15/600, F12's text token), or with a
//! subtitle Headline emphasized (13/700) over Subheadline (11): 103 from the
//! window's edge, where the lights end (79) plus the measured gap.
//!
//! Finder's layout, with a floating sidebar under the lights: the strip
//! starts right of the sidebar (`lights: false`, 16 of room), and the
//! controls before the title (`start`, the ‹|› capsule) come first.
//!
//! The lights over the strip's left end, the first one's centre 26×26 from
//! the corner, are either hyprbars' or the app's. With the Hyprland tag
//! `lume-unified`, hyprbars draws only the three lights over this strip (no
//! bar strip, no reserved space; in fullscreen or in a group its normal bar
//! comes back). With `hyprbars:no_bar` for the class (today Files only, the
//! owner's choice; others behind an option off until he decides), hyprbars
//! draws nothing and the app puts [`crate::lights::view`] in
//! `Toolbar::lights_view`. `LIGHTS_W` keeps that
//! end free either way.
//!
//! The strip moves the window: a press on an empty part of it that leaves
//! the drag threshold sends `on_drag` (the app answers with
//! `window::drag`, an xdg_toplevel.move, which hyprbars honours only for the
//! tag); a double-click sends `on_double` (the app: `window::toggle_maximize`).
//! As GTK's header bar, the move waits for the threshold, so a double-click
//! stays one. Presses on controls (and on a [`crate::glass`] capsule's plate)
//! are theirs.
//!
//! The app needs, in Hyprland: `tag = "+lume-unified"` for its class, and the
//! window's rounding at `CORNER_RADIUS` (a rule by that tag).

use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::iced::advanced::layout::{self, Layout};
use crate::text::{self, Style};
use cosmic::iced::advanced::renderer;
use cosmic::iced::advanced::widget::{Operation, Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Shell, mouse, overlay};
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Color, Event, Length, Point, Rectangle, Size, Vector};
use cosmic::widget;

use crate::tokens::unified as t;
// The sizes, in `tokens::unified` (and there, every other value drawn here).
pub use t::{CORNER_RADIUS, DOC_ICON_X, LIGHTS_W, START_PAD, STRIP_H, TITLE_X};
/// Where the lights end: hyprbars' unified_padding 19, three of 14 at 23.
pub const LIGHTS_END: f32 = crate::lights::LEFT + 2.0 * crate::lights::PITCH + crate::lights::SIZE;
/// The title: Title 3 emphasized (15/600); with a subtitle, Headline
/// emphasized (13/700) over Subheadline (11). F12's lume_ui::text tokens.
const TITLE: Style = Style::Title3;
const TITLE_WITH_SUB: Style = Style::Headline;
const SUBTITLE: Style = Style::Subheadline;
/// The right end: as far from the edge as the capsules are tall from it.
const END_PAD: f32 = (STRIP_H - crate::glass::CAPSULE_H) / 2.0 + t::END_EXTRA;
/// Between the controls along the strip.
const SPACING: f32 = t::SPACING;
/// How far a press travels before it is a drag (GTK's threshold is 8 at 2x).
const DRAG_THRESHOLD: f32 = 4.0;
/// Two presses this close in time and place make a double-click.
const DOUBLE_CLICK: Duration = Duration::from_millis(400);

/// The strip's colours (Tahoe: a white strip on light, #23272A over a
/// #1E1E1E body on dark; title 15 bold, subtitle 11 grey).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Colors {
    pub strip: Color,
    pub title: Color,
    pub subtitle: Color,
}

impl Colors {
    pub fn new(dark: bool) -> Colors {
        if dark {
            Colors { strip: t::STRIP_DARK, title: t::TITLE_DARK, subtitle: t::SUBTITLE }
        } else {
            Colors { strip: t::STRIP_LIGHT, title: t::TITLE_LIGHT, subtitle: t::SUBTITLE }
        }
    }
}

/// What goes on the strip: controls before the title (`start`), the title
/// (and a subtitle under it), controls after it (`leading`), controls at
/// the right end (`trailing`). `lights`: the window's lights sit over this
/// strip's left end (true), or it starts right of a sidebar (false).
pub struct Toolbar<'a, M> {
    pub title: String,
    pub subtitle: Option<String>,
    pub lights: bool,
    /// The app's own lights ([`crate::lights::view`]), drawn at their place
    /// in the room `lights` keeps; none when hyprbars draws them.
    pub lights_view: Option<Element<'a, M>>,
    pub start: Vec<Element<'a, M>>,
    pub leading: Vec<Element<'a, M>>,
    pub trailing: Vec<Element<'a, M>>,
    pub colors: Colors,
}

impl<'a, M> Toolbar<'a, M> {
    /// A title over the lights, nothing else yet: fill the fields in.
    pub fn new(title: impl Into<String>, colors: Colors) -> Self {
        Toolbar {
            title: title.into(),
            subtitle: None,
            lights: true,
            lights_view: None,
            start: Vec::new(),
            leading: Vec::new(),
            trailing: Vec::new(),
            colors,
        }
    }
}

/// Where the strip's first item starts, from its left edge: right of the
/// lights (the title at TITLE_X, or `start` from LIGHTS_W), or START_PAD.
fn inset(lights: bool, has_start: bool) -> f32 {
    match (lights, has_start) {
        (true, false) => TITLE_X,
        (true, true) => LIGHTS_W,
        (false, _) => START_PAD,
    }
}

/// The strip, `on_drag` and `on_double` for its empty parts.
pub fn unified_toolbar<'a, M: Clone + 'a>(bar: Toolbar<'a, M>, on_drag: M, on_double: M) -> Element<'a, M> {
    let Toolbar { title, subtitle, lights, lights_view, start, leading, trailing, colors } = bar;
    let style = if subtitle.is_some() { TITLE_WITH_SUB } else { TITLE };
    let mut heading = vec![
        text::emphasized(title, style)
            .wrapping(Wrapping::None)
            .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
            .class(cosmic::style::Text::Color(colors.title))
            .into(),
    ];
    if let Some(sub) = subtitle {
        heading.push(
            text::text(sub, SUBTITLE)
                .wrapping(Wrapping::None)
                .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
                .class(cosmic::style::Text::Color(colors.subtitle))
                .into(),
        );
    }
    // The row's spacing comes after this space too.
    let room = inset(lights, !start.is_empty()) - SPACING;
    let lead: Element<'a, M> = match lights_view {
        // The strip's centre is the lights' (STRIP_H / 2 = lights::CENTRE).
        Some(view) if lights => widget::container(view)
            .width(room)
            .padding(cosmic::iced::Padding { left: crate::lights::LEFT, ..Default::default() })
            .into(),
        _ => widget::Space::new().width(room).into(),
    };
    let mut items: Vec<Element<'a, M>> = vec![lead];
    items.extend(start);
    items.push(widget::column::with_children(heading).width(Length::Shrink).into());
    items.extend(leading);
    items.push(widget::Space::new().width(Length::Fill).into());
    items.extend(trailing);
    let row = widget::row::with_children(items).spacing(SPACING).height(Length::Fill).align_y(Alignment::Center);
    let strip = widget::container(row)
        .width(Length::Fill)
        .height(STRIP_H)
        .padding(cosmic::iced::Padding { top: 0.0, right: END_PAD, bottom: 0.0, left: 0.0 })
        .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
            background: Some(Background::Color(colors.strip)),
            text_color: Some(colors.title),
            icon_color: Some(colors.title),
            ..Default::default()
        })));
    Element::new(Strip { content: strip.into(), on_drag, on_double })
}

/// Any strip that moves its window, as the unified toolbar's: a press on an
/// empty part of `content` that leaves the drag threshold sends `on_drag`,
/// a double-click sends `on_double`. Presses its controls capture stay
/// theirs (a control that is off, or a capsule's edge, must capture its
/// own to not drag).
pub fn strip<'a, M: Clone + 'a>(content: impl Into<Element<'a, M>>, on_drag: M, on_double: M) -> Element<'a, M> {
    Element::new(Strip { content: content.into(), on_drag, on_double })
}

/// The pointer on the strip's empty parts.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct Gesture {
    /// A press not yet a drag: where.
    pressed: Option<Point>,
    /// The last press: where and when (for the double-click).
    last: Option<(Point, Instant)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ask {
    Nothing,
    Drag,
    Double,
}

impl Gesture {
    fn press(&mut self, at: Point, now: Instant) -> Ask {
        if let Some((p, t)) = self.last
            && now.saturating_duration_since(t) <= DOUBLE_CLICK
            && p.distance(at) <= DRAG_THRESHOLD
        {
            *self = Gesture::default();
            return Ask::Double;
        }
        self.pressed = Some(at);
        self.last = Some((at, now));
        Ask::Nothing
    }

    fn moved(&mut self, at: Point) -> Ask {
        match self.pressed {
            Some(p) if p.distance(at) > DRAG_THRESHOLD => {
                *self = Gesture::default();
                Ask::Drag
            }
            _ => Ask::Nothing,
        }
    }

    fn released(&mut self) {
        self.pressed = None;
    }
}

struct Strip<'a, M> {
    content: Element<'a, M>,
    on_drag: M,
    on_double: M,
}

impl<M: Clone> Widget<M, cosmic::Theme, cosmic::Renderer> for Strip<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Gesture>()
    }
    fn state(&self) -> tree::State {
        tree::State::new(Gesture::default())
    }
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }
    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }
    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }
    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn drag_destinations(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        dnd_rectangles: &mut cosmic::iced::advanced::clipboard::DndDestinationRectangles,
    ) {
        self.content.as_widget().drag_destinations(&tree.children[0], layout, renderer, dnd_rectangles);
    }
    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        self.content
            .as_widget_mut()
            .update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
        let g = tree.state.downcast_mut::<Gesture>();
        let Event::Mouse(e) = event else { return };
        let ask = match e {
            mouse::Event::ButtonReleased(mouse::Button::Left) => {
                g.released();
                Ask::Nothing
            }
            // Controls keep their own presses.
            _ if shell.is_event_captured() => return,
            mouse::Event::ButtonPressed(mouse::Button::Left) => match cursor.position_over(layout.bounds()) {
                Some(at) => {
                    shell.capture_event();
                    g.press(at, Instant::now())
                }
                None => return,
            },
            mouse::Event::CursorMoved { position } => g.moved(*position),
            _ => Ask::Nothing,
        };
        match ask {
            Ask::Drag => shell.publish(self.on_drag.clone()),
            Ask::Double => shell.publish(self.on_double.clone()),
            Ask::Nothing => {}
        }
    }
    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }
    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        self.content.as_widget().a11y_nodes(layout, &tree.children[0], cursor)
    }

    /// lume: all of it: a press on its empty parts is its own.
    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        let b = layout.bounds();
        out.push(cosmic::iced_accessibility::Over::new(b.x, b.y, b.width, b.height, cosmic::iced_accessibility::Cover::Taken));
        self.content.as_widget().a11y_covers(layout, &tree.children[0], out)
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }
    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drag_waits_for_the_threshold_and_a_double_click_stays_one() {
        let t0 = Instant::now();
        let mut g = Gesture::default();
        // Press and wobble within the threshold: nothing yet.
        assert_eq!(g.press(Point::new(300.0, 26.0), t0), Ask::Nothing);
        assert_eq!(g.moved(Point::new(302.0, 27.0)), Ask::Nothing);
        // Past it: one drag, then nothing more for the same press.
        assert_eq!(g.moved(Point::new(310.0, 30.0)), Ask::Drag);
        assert_eq!(g.moved(Point::new(340.0, 40.0)), Ask::Nothing);

        // Two presses in place, quickly: a double-click, never a drag.
        let mut g = Gesture::default();
        assert_eq!(g.press(Point::new(400.0, 26.0), t0), Ask::Nothing);
        g.released();
        assert_eq!(g.press(Point::new(401.0, 26.0), t0 + Duration::from_millis(150)), Ask::Double);
        assert_eq!(g.moved(Point::new(450.0, 26.0)), Ask::Nothing);

        // Too slow, or too far: a new press.
        let mut g = Gesture::default();
        g.press(Point::new(400.0, 26.0), t0);
        g.released();
        assert_eq!(g.press(Point::new(400.0, 26.0), t0 + Duration::from_millis(600)), Ask::Nothing);
        g.released();
        assert_eq!(g.press(Point::new(420.0, 26.0), t0 + Duration::from_millis(700)), Ask::Nothing);
    }

    #[test]
    fn the_strip_starts_after_the_lights_or_the_sidebar() {
        assert_eq!(inset(true, false), TITLE_X);
        assert_eq!(inset(true, true), LIGHTS_W);
        assert_eq!(inset(false, true), START_PAD);
        // Every inset leaves room for the row's spacing after it.
        assert!([TITLE_X, LIGHTS_W, START_PAD].iter().all(|&x| x > SPACING));
    }

    #[test]
    fn the_lights_have_their_room() {
        // Matches hyprbars.lua: centre 26, size 14 (LEFT 19), pitch 22:
        // the last ends at 77, well inside DOC_ICON_X (84) and LIGHTS_W (92).
        assert_eq!(LIGHTS_END, 77.0);
        assert!(LIGHTS_END < DOC_ICON_X && LIGHTS_END < LIGHTS_W && LIGHTS_W < TITLE_X);
        assert_eq!(END_PAD, 14.0);
    }
}
