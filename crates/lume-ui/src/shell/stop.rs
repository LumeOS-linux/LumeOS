//! How Tab goes by what a window has: a list of places, a menu and a
//! segmented control are one stop each, with the arrows inside, and the
//! window's own buttons are none. Only in `nevoa`.

use std::any::Any;

use cosmic::Element;
use cosmic::iced::advanced::clipboard::DndDestinationRectangles;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::operation::scrollable::AbsoluteOffset;
use cosmic::iced::advanced::widget::operation::{Focusable, Outcome, Scrollable, TextInput};
use cosmic::iced::advanced::widget::{Id, Operation, Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Shell, mouse, overlay, renderer};
use cosmic::iced::keyboard::{self, Key, key::Named};
use cosmic::iced::{Event, Length, Rectangle, Size, Vector, touch, window};

use crate::palette::Palette;

/// Which arrows go along it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Along {
    Rows,
    Columns,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Stop(Along),
    /// Where Tab comes in to the stop this is of.
    Chosen,
    /// Never a stop: pressed with the pointer, or by who reads the screen.
    Out,
    /// As without it.
    Nothing,
}

struct Held<'a, M> {
    content: Element<'a, M>,
    role: Role,
    /// Of a stop: an arrow comes in to it, too, not just Tab.
    open: bool,
}

fn held<'a, M: 'a>(content: impl Into<Element<'a, M>>, role: Role) -> Element<'a, M> {
    Element::new(Held { content: content.into(), role, open: false })
}

/// Everything in `places` as one stop of Tab: it comes in on the one chosen
/// and the next Tab goes out; the arrows up and down, Home and End go from
/// one to the other, and Enter opens. For a whole sidebar, with its titles and
/// its rules; [`list`](super::side::list) is one by itself, and in another
/// they are all one.
///
/// Round the `scrollable` they are in, not inside it: the one the keyboard
/// comes to is then scrolled to, by as little as shows it whole.
///
/// A program that gives the keyboard to one of them by its [`Id`] reaches only
/// the one Tab would stop on: a field to be typed in at once (a rename) is the
/// one chosen, or is outside.
pub fn stop<'a, M: 'a>(places: impl Into<Element<'a, M>>, p: &Palette) -> Element<'a, M> {
    along(places, Along::Rows, p)
}

/// The same, of what is open over the rest: with the keyboard on none of its
/// places an arrow, Home, End or Tab brings it to one, the chosen or an end.
pub(crate) fn open<'a, M: 'a>(places: impl Into<Element<'a, M>>, p: &Palette) -> Element<'a, M> {
    let role = if p.nevoa { Role::Stop(Along::Rows) } else { Role::Nothing };
    Element::new(Held { content: places.into(), role, open: true })
}

pub(crate) fn along<'a, M: 'a>(content: impl Into<Element<'a, M>>, along: Along, p: &Palette) -> Element<'a, M> {
    held(content, if p.nevoa { Role::Stop(along) } else { Role::Nothing })
}

/// Marks where Tab comes in to the [`stop`] this is in; outside of one it does
/// nothing. The first marked counts, and only while no place has the keyboard;
/// with none marked it is the first place.
///
/// Round every place, with `true` for one, and not round the chosen alone: the
/// tree keeps its shape when another is chosen.
pub fn chosen<'a, M: 'a>(content: impl Into<Element<'a, M>>, chosen: bool) -> Element<'a, M> {
    held(content, if chosen { Role::Chosen } else { Role::Nothing })
}

/// `content`, by which Tab goes without a stop; the pointer has it as ever.
/// For what a window has besides its contents. In `hoje` it does nothing.
pub fn out<'a, M: 'a>(content: impl Into<Element<'a, M>>, p: &Palette) -> Element<'a, M> {
    held(content, if p.nevoa { Role::Out } else { Role::Nothing })
}

/// Said of what comes next, by [`Role::Chosen`].
struct Mark;

/// Asked by a stop of what operates on it: whether it is in another one the
/// same way along, whose places its own are then.
struct Within {
    along: Along,
    joined: bool,
}

fn join(state: &mut dyn Any, along: Along) {
    if let Some(within) = state.downcast_mut::<Within>()
        && within.along == along
    {
        within.joined = true;
    }
}

/// What a stop has: how many could be stops, the one with the keyboard and
/// the one chosen.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Survey {
    along: Along,
    count: usize,
    focused: Option<usize>,
    chosen: Option<usize>,
    marked: bool,
    /// Where the one with the keyboard is, and whether it is typed in.
    bounds: Option<Rectangle>,
    typing: bool,
}

impl Survey {
    fn new(along: Along) -> Self {
        Self { along, count: 0, focused: None, chosen: None, marked: false, bounds: None, typing: false }
    }

    /// The one Tab stops on.
    fn at(&self) -> usize {
        self.focused.or(self.chosen).unwrap_or(0)
    }
}

impl Operation for Survey {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn custom(&mut self, _: Option<&Id>, _: Rectangle, state: &mut dyn Any) {
        self.marked |= state.is::<Mark>();
        join(state, self.along);
    }

    fn text_input(&mut self, _: Option<&Id>, bounds: Rectangle, _: &mut dyn TextInput) {
        self.typing |= self.bounds == Some(bounds);
    }

    fn focusable(&mut self, _: Option<&Id>, bounds: Rectangle, state: &mut dyn Focusable) {
        if state.is_focused() {
            (self.focused, self.bounds) = (Some(self.count), Some(bounds));
        }
        if std::mem::take(&mut self.marked) {
            self.chosen.get_or_insert(self.count);
        }
        self.count += 1;
    }
}

/// An operation of who is outside, told only of the stop `at` (None: of each);
/// all else of the content as it is.
struct One<'a> {
    of: &'a mut dyn Operation,
    along: Along,
    at: Option<usize>,
    next: usize,
    /// It gave the keyboard to one, or took it from one.
    moved: bool,
}

impl<'a> One<'a> {
    fn new(of: &'a mut dyn Operation, along: Along, at: Option<usize>) -> Self {
        One { of, along, at, next: 0, moved: false }
    }
}

/// A place's focus, and whether it was given or taken.
struct Told<'a> {
    of: &'a mut dyn Focusable,
    moved: &'a mut bool,
}

impl Focusable for Told<'_> {
    fn is_focused(&self) -> bool {
        self.of.is_focused()
    }

    fn focus(&mut self) {
        *self.moved = true;
        self.of.focus();
    }

    fn unfocus(&mut self) {
        *self.moved = true;
        self.of.unfocus();
    }
}

impl Operation for One<'_> {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        self.of.container(id, bounds);
    }

    fn scrollable(&mut self, id: Option<&Id>, bounds: Rectangle, content: Rectangle, translation: Vector, state: &mut dyn Scrollable) {
        self.of.scrollable(id, bounds, content, translation, state);
    }

    fn focusable(&mut self, id: Option<&Id>, bounds: Rectangle, state: &mut dyn Focusable) {
        if self.at.is_none_or(|at| at == self.next) {
            self.of.focusable(id, bounds, &mut Told { of: state, moved: &mut self.moved });
        }
        self.next += 1;
    }

    fn text_input(&mut self, id: Option<&Id>, bounds: Rectangle, state: &mut dyn TextInput) {
        self.of.text_input(id, bounds, state);
    }

    fn text(&mut self, id: Option<&Id>, bounds: Rectangle, text: &str) {
        self.of.text(id, bounds, text);
    }

    fn custom(&mut self, id: Option<&Id>, bounds: Rectangle, state: &mut dyn Any) {
        join(state, self.along);
        if !state.is::<Within>() {
            self.of.custom(id, bounds, state);
        }
    }

    fn finish(&self) -> Outcome<()> {
        Outcome::None
    }

    fn set_window_id(&mut self, id: window::Id) {
        self.of.set_window_id(id);
    }

    fn pre_operation(&mut self, id: Option<&Id>) {
        self.of.pre_operation(id);
    }
}

/// The keyboard goes to the stop `at`, and off every other.
struct Go {
    along: Along,
    at: usize,
    next: usize,
}

impl Operation for Go {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn focusable(&mut self, _: Option<&Id>, _: Rectangle, state: &mut dyn Focusable) {
        if self.next == self.at { state.focus() } else { state.unfocus() }
        self.next += 1;
    }

    fn custom(&mut self, _: Option<&Id>, _: Rectangle, state: &mut dyn Any) {
        join(state, self.along);
    }
}

/// Scrolls to what is at `of`, by as little as shows it whole.
struct Show {
    of: Rectangle,
}

impl Operation for Show {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn scrollable(&mut self, _: Option<&Id>, bounds: Rectangle, content: Rectangle, translation: Vector, state: &mut dyn Scrollable) {
        let held = self.of.y >= content.y && self.of.y + self.of.height <= content.y + content.height;
        if held && let Some(y) = shown(self.of, bounds, translation.y) {
            state.scroll_to(AbsoluteOffset { x: None, y: Some(y) });
        }
    }
}

/// How far what is seen through `bounds`, scrolled by `by`, is to be scrolled
/// for `of` to be whole in it; None: it is.
fn shown(of: Rectangle, bounds: Rectangle, by: f32) -> Option<f32> {
    let top = of.y - bounds.y;
    let end = top + of.height - bounds.height;
    // One taller than what is seen: its top.
    if top < by || end > top {
        (top != by).then_some(top.max(0.0))
    } else {
        (end > by).then_some(end)
    }
}

/// Where `key` goes from `at` of `count`; None: it is not one of these. At an
/// end it stays.
fn aimed(key: &Key, along: Along, at: usize, count: usize) -> Option<usize> {
    let last = count.checked_sub(1)?;
    let (back, on) = match along {
        Along::Rows => (Named::ArrowUp, Named::ArrowDown),
        Along::Columns => (Named::ArrowLeft, Named::ArrowRight),
    };
    match key {
        Key::Named(k) if *k == back => Some(at.saturating_sub(1)),
        Key::Named(k) if *k == on => Some((at + 1).min(last)),
        Key::Named(Named::Home) => Some(0),
        Key::Named(Named::End) => Some(last),
        _ => None,
    }
}

/// Where `key` comes in to `count` places, one of them maybe `chosen`; None: it
/// is not one of these.
fn entered(key: &Key, along: Along, chosen: Option<usize>, count: usize) -> Option<usize> {
    if matches!(key, Key::Named(Named::Tab)) {
        return (count > 0).then(|| chosen.unwrap_or(0));
    }
    let to = aimed(key, along, 0, count)?;
    let last = count - 1;
    Some(match key {
        Key::Named(Named::Home | Named::End) => to,
        Key::Named(Named::ArrowUp | Named::ArrowLeft) => chosen.unwrap_or(last),
        _ => chosen.unwrap_or(0),
    })
}

/// Which of how many had the keyboard, as last seen.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Had {
    focused: Option<usize>,
    count: usize,
}

/// Where the keyboard goes when the place that `had` it is gone: with fewer
/// than there were, and it on none.
fn lost(had: Had, now: Survey) -> Option<usize> {
    let last = now.count.checked_sub(1)?;
    had.focused.filter(|_| now.focused.is_none() && now.count < had.count).map(|at| at.min(last))
}

impl<M> Held<'_, M> {
    fn all(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn survey(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer) -> Survey {
        let mut survey = Survey::new(self.along());
        self.all(tree, layout, renderer, &mut survey);
        survey
    }

    fn along(&self) -> Along {
        if let Role::Stop(along) = self.role { along } else { Along::Rows }
    }

    /// Keeps in `tree` where the keyboard is, and gives it to the next place,
    /// or to the last, where the one that had it is gone.
    fn keep(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer) -> bool {
        let survey = self.survey(tree, layout, renderer);
        let had = std::mem::replace(tree.state.downcast_mut::<Had>(), Had { focused: survey.focused, count: survey.count });
        let Some(at) = lost(had, survey) else { return false };
        self.go(tree, layout, renderer, at);
        true
    }

    fn go(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, at: usize) {
        let along = self.along();
        self.all(tree, layout, renderer, &mut Go { along, at, next: 0 });
        self.show(tree, layout, renderer);
    }

    fn show(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer) {
        let survey = self.survey(tree, layout, renderer);
        *tree.state.downcast_mut::<Had>() = Had { focused: survey.focused, count: survey.count };
        if let Some(of) = survey.bounds {
            self.all(tree, layout, renderer, &mut Show { of });
        }
    }
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Held<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Had>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Had::default())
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

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        match self.role {
            Role::Stop(along) => {
                let mut within = Within { along, joined: false };
                operation.custom(None, layout.bounds(), &mut within);
                let was = self.survey(tree, layout, renderer);
                let mut one = One::new(operation, along, if within.joined { None } else { Some(was.at()) });
                self.all(tree, layout, renderer, &mut one);
                if !one.moved {
                    return;
                }
                // Where the program, or Tab, has it now: not for the list to
                // take back (see [`lost`]).
                let now = self.survey(tree, layout, renderer);
                *tree.state.downcast_mut::<Had>() = Had { focused: now.focused, count: now.count };
                if !within.joined && now.focused.is_some() && now.focused != was.focused {
                    self.show(tree, layout, renderer);
                }
            }
            Role::Chosen => {
                operation.custom(None, layout.bounds(), &mut Mark);
                self.all(tree, layout, renderer, operation);
            }
            Role::Out => self.all(tree, layout, renderer, &mut One::new(operation, Along::Rows, Some(usize::MAX))),
            Role::Nothing => self.all(tree, layout, renderer, operation),
        }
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
        if let (Role::Stop(along), Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. })) = (self.role, event)
            && modifiers.is_empty()
            && !shell.is_event_captured()
        {
            let survey = self.survey(tree, layout, renderer);
            // What is typed in has the keys; and before what it holds, so that
            // a list in another does not stop at its own end.
            if let Some(from) = survey.focused.filter(|_| !survey.typing)
                && let Some(at) = aimed(key, along, from, survey.count)
            {
                if at != from {
                    self.go(tree, layout, renderer, at);
                    shell.request_redraw();
                }
                shell.capture_event();
                return;
            }
            if self.open
                && survey.focused.is_none()
                && let Some(at) = entered(key, along, survey.chosen, survey.count)
            {
                self.go(tree, layout, renderer, at);
                shell.request_redraw();
                shell.capture_event();
                return;
            }
        }
        self.content.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
        let moved = matches!(event, Event::Mouse(mouse::Event::CursorMoved { .. }));
        if matches!(self.role, Role::Stop(_)) && !moved && self.keep(tree, layout, renderer) {
            shell.request_redraw();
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

    fn drag_destinations(&self, tree: &Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, dnd_rectangles: &mut DndDestinationRectangles) {
        self.content.as_widget().drag_destinations(&tree.children[0], layout, renderer, dnd_rectangles);
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        self.content.as_widget().a11y_nodes(layout, &tree.children[0], cursor)
    }

    /// lume: what is in it covers, and it does not.
    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        self.content.as_widget().a11y_covers(layout, &tree.children[0], out)
    }
}

/// A place with its ×, seen while the pointer or the keyboard is on the place.
/// Only the place is for the keyboard; Delete is the ×'s.
pub(crate) struct Closed<'a, M> {
    /// The place, and its × over it.
    parts: [Element<'a, M>; 2],
    message: M,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Seen(bool);

impl<'a, M: Clone + 'a> Closed<'a, M> {
    pub(crate) fn new(place: impl Into<Element<'a, M>>, close: impl Into<Element<'a, M>>, message: M) -> Self {
        Self { parts: [place.into(), close.into()], message }
    }
}

impl<'a, M: Clone + 'a> From<Closed<'a, M>> for Element<'a, M> {
    fn from(c: Closed<'a, M>) -> Self {
        Element::new(c)
    }
}

/// The place's layout and the ×'s, in `layout`.
fn both(layout: Layout<'_>) -> [Layout<'_>; 2] {
    let mut of = layout.children();
    [of.next().expect("the place"), of.next().expect("its close")]
}

impl<M: Clone> Widget<M, cosmic::Theme, cosmic::Renderer> for Closed<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Seen>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Seen::default())
    }

    fn children(&self) -> Vec<Tree> {
        self.parts.iter().map(Tree::new).collect()
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(&mut self.parts);
    }

    fn size(&self) -> Size<Length> {
        self.parts[0].as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.parts[0].as_widget().size_hint()
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let place = self.parts[0].as_widget_mut().layout(&mut tree.children[0], renderer, limits);
        let over = layout::Limits::new(Size::ZERO, place.size());
        let close = self.parts[1].as_widget_mut().layout(&mut tree.children[1], renderer, &over);
        layout::Node::with_children(place.size(), vec![place, close])
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        self.parts[0].as_widget_mut().operate(&mut tree.children[0], both(layout)[0], renderer, operation);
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
        let [place, close] = both(layout);
        let focused = crate::shell::focus::has_keyboard(&mut self.parts[0], &mut tree.children[0], place, renderer);
        if let Event::Keyboard(keyboard::Event::KeyPressed { key: Key::Named(Named::Delete), modifiers, repeat, .. }) = event
            && focused
            && modifiers.is_empty()
            && !shell.is_event_captured()
        {
            // It ends here, held down too: elsewhere Delete is of a file.
            if !repeat {
                shell.publish(self.message.clone());
            }
            shell.capture_event();
            return;
        }
        let seen = Seen(focused || cursor.is_over(layout.bounds()));
        if std::mem::replace(tree.state.downcast_mut::<Seen>(), seen) != seen {
            shell.request_redraw();
        }
        // One held when the pointer left is let go too, or a release over it
        // later on would press it.
        let let_go = matches!(
            event,
            Event::Mouse(mouse::Event::ButtonReleased(_)) | Event::Touch(touch::Event::FingerLifted { .. } | touch::Event::FingerLost { .. })
        );
        if seen.0 || let_go {
            self.parts[1].as_widget_mut().update(&mut tree.children[1], event, close, cursor, renderer, clipboard, shell, viewport);
            if shell.is_event_captured() {
                return;
            }
        }
        self.parts[0].as_widget_mut().update(&mut tree.children[0], event, place, cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        let [place, close] = both(layout);
        match self.parts[1].as_widget().mouse_interaction(&tree.children[1], close, cursor, viewport, renderer) {
            mouse::Interaction::None => self.parts[0].as_widget().mouse_interaction(&tree.children[0], place, cursor, viewport, renderer),
            of_close => of_close,
        }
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
        let [place, close] = both(layout);
        self.parts[0].as_widget().draw(&tree.children[0], renderer, theme, style, place, cursor, viewport);
        if (tree.state.downcast_ref::<Seen>().0 || cursor.is_over(layout.bounds()))
            && let Some(bounds) = layout.bounds().intersection(viewport)
        {
            // Over the place, which has layers of its own.
            renderer::Renderer::with_layer(renderer, bounds, |renderer| {
                self.parts[1].as_widget().draw(&tree.children[1], renderer, theme, style, close, cursor, viewport);
            });
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        self.parts[0].as_widget_mut().overlay(&mut tree.children[0], both(layout)[0], renderer, viewport, translation)
    }

    fn drag_destinations(&self, tree: &Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, dnd_rectangles: &mut DndDestinationRectangles) {
        self.parts[0].as_widget().drag_destinations(&tree.children[0], both(layout)[0], renderer, dnd_rectangles);
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        let of = self.parts.iter().zip(both(layout)).zip(&tree.children);
        cosmic::iced_accessibility::A11yTree::join(of.map(|((part, at), tree)| part.as_widget().a11y_nodes(at, tree, cursor)))
    }

    /// lume: what is in it covers, and it does not.
    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        let of = self.parts.iter().zip(both(layout)).zip(&tree.children);
        of.map(|((part, at), tree)| part.as_widget().a11y_covers(at, tree, out))
        .for_each(drop);
    }
}

#[cfg(test)]
mod tests {
    use cosmic::iced::Color;
    use cosmic::iced::advanced::widget::operation::focusable::{focus_next, focus_previous};
    use cosmic::widget;

    use super::*;
    use crate::shell::{button, side};

    #[test]
    fn the_arrows_go_along_and_stay_at_the_ends() {
        let key = |k: Named| Key::Named(k);
        let rows = |k: Named, at: usize| aimed(&key(k), Along::Rows, at, 3);
        assert_eq!([rows(Named::ArrowDown, 0), rows(Named::ArrowDown, 2), rows(Named::ArrowUp, 0)], [Some(1), Some(2), Some(0)]);
        assert_eq!([rows(Named::Home, 2), rows(Named::End, 0)], [Some(0), Some(2)]);
        assert_eq!([rows(Named::ArrowLeft, 1), rows(Named::Tab, 1), rows(Named::Enter, 1)], [None; 3]);
        assert_eq!(aimed(&key(Named::ArrowRight), Along::Columns, 0, 2), Some(1));
        assert_eq!(aimed(&key(Named::ArrowDown), Along::Columns, 0, 2), None);
        assert_eq!(aimed(&key(Named::Home), Along::Rows, 0, 0), None);
    }

    fn renderer() -> cosmic::Renderer {
        let new = <cosmic::Renderer as cosmic::iced::advanced::renderer::Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        cosmic::iced::futures::executor::block_on(new).expect("tiny-skia")
    }

    /// Tells where the keyboard is, of everything there is: past the stops.
    struct Where(Vec<bool>);

    impl Operation for Where {
        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
            operate(self);
        }

        fn focusable(&mut self, _: Option<&Id>, _: Rectangle, state: &mut dyn Focusable) {
            self.0.push(state.is_focused());
        }
    }

    fn look() -> Palette {
        let set = lume_tokens::live::tried("[tokens]\nvisual = \"nevoa\"\n").unwrap().set;
        Palette::of(&set, true, Color::from_rgb8(0x00, 0x6E, 0xCE), 1.0, false)
    }

    fn press(name: &'static str) -> Element<'static, u8> {
        button::button(name, look()).on_press(0).into()
    }

    /// A window as laid out, and what is done to it.
    struct Bench {
        window: Element<'static, u8>,
        tree: Tree,
        node: layout::Node,
        renderer: cosmic::Renderer,
    }

    impl Bench {
        fn new(mut window: Element<'static, u8>, height: f32) -> Self {
            let renderer = renderer();
            let mut tree = Tree::new(&window);
            tree.diff(&mut window);
            let node = window.as_widget_mut().layout(&mut tree, &renderer, &Self::limits(height));
            Self { window, tree, node, renderer }
        }

        fn limits(height: f32) -> layout::Limits {
            layout::Limits::new(Size::ZERO, Size::new(400.0, height))
        }

        /// The program draws another over the same state.
        fn draw_again(&mut self, window: Element<'static, u8>, height: f32) {
            self.window = window;
            self.tree.diff(&mut self.window);
            self.node = self.window.as_widget_mut().layout(&mut self.tree, &self.renderer, &Self::limits(height));
        }

        fn operate(&mut self, operation: &mut dyn Operation) {
            self.window.as_widget_mut().operate(&mut self.tree, Layout::new(&self.node), &self.renderer, operation);
        }

        /// Which of the stops there are has the keyboard, and how many.
        fn at(&mut self) -> (Option<usize>, usize) {
            let mut told = Where(Vec::new());
            self.operate(&mut told);
            (told.0.iter().position(|on| *on), told.0.len())
        }

        fn tab(&mut self, back: bool) {
            let mut next: Box<dyn Operation> = if back { Box::new(focus_previous()) } else { Box::new(focus_next()) };
            loop {
                self.operate(next.as_mut());
                match next.finish() {
                    Outcome::Chain(chained) => next = chained,
                    _ => break,
                }
            }
        }

        /// `event`, and what the program is told; and whether it stopped there.
        fn send(&mut self, event: &Event) -> (Vec<u8>, bool) {
            let mut messages = Vec::new();
            let mut shell = Shell::new(&mut messages);
            let all = Rectangle::with_size(Size::new(400.0, 4000.0));
            self.window.as_widget_mut().update(
                &mut self.tree,
                event,
                Layout::new(&self.node),
                mouse::Cursor::Unavailable,
                &self.renderer,
                &mut cosmic::iced::advanced::clipboard::Null,
                &mut shell,
                &all,
            );
            let captured = shell.is_event_captured();
            (messages, captured)
        }

        fn key(&mut self, key: Named) -> (Vec<u8>, bool) {
            self.send(&Event::Keyboard(keyboard::Event::KeyPressed {
                key: Key::Named(key),
                modified_key: Key::Named(key),
                physical_key: keyboard::key::Physical::Unidentified(keyboard::key::NativeCode::Unidentified),
                location: keyboard::Location::Standard,
                modifiers: keyboard::Modifiers::default(),
                text: None,
                repeat: false,
            }))
        }
    }

    /// The program's bar, its sidebar and its page: a window's buttons are no
    /// stop, the sidebar is one, on the place that is chosen.
    #[test]
    fn tab_goes_from_the_bar_to_the_sidebar_to_the_page_and_back() {
        let p = look();
        let bar = widget::row::with_children(vec![press("More"), out(press("Close"), &p)]);
        let places = (0..4).map(|i| chosen(press("Place"), i == 2)).collect::<Vec<Element<'static, u8>>>();
        let side = stop(widget::column::with_children(places), &p);
        let page = widget::column::with_children(vec![press("First"), press("Second")]);
        let row = widget::row::with_children(vec![side, page.into()]);
        let mut bench = Bench::new(widget::column::with_children(vec![bar.into(), row.into()]).into(), 600.0);
        let mut stops = |back: bool| {
            (0..5)
                .map(|_| {
                    bench.tab(back);
                    let (at, count) = bench.at();
                    assert_eq!(count, 4, "the control, the sidebar and the page's two");
                    at.expect("the keyboard is somewhere")
                })
                .collect::<Vec<usize>>()
        };
        assert_eq!(stops(false), [0, 1, 2, 3, 0]);
        assert_eq!(stops(true), [3, 2, 1, 0, 3]);
    }

    fn list(names: usize, first: usize) -> Element<'static, u8> {
        let p = look();
        let places = (0..names).map(|i| side::item("Place", 100).chosen(i == first).closes("Close Place", i as u8).view(p));
        widget::column::with_children(places.collect::<Vec<Element<'static, u8>>>()).into()
    }

    fn focused(bench: &mut Bench) -> Survey {
        let mut survey = Survey::new(Along::Rows);
        bench.operate(&mut survey);
        survey
    }

    /// Two lists under one another in what scrolls: one stop, and what the
    /// keyboard is on is seen.
    #[test]
    fn the_arrows_go_through_every_list_and_scroll_to_the_place() {
        let p = look();
        let lists = widget::column::with_children(vec![stop(list(10, 99), &p), stop(list(10, 0), &p)]);
        let side = stop(widget::scrollable(lists).height(Length::Fixed(100.0)), &p);
        let mut bench = Bench::new(side, 100.0);
        assert_eq!(bench.at(), (None, 1));
        // On the chosen one, the first of the second list, which was not seen.
        bench.tab(false);
        let on = focused(&mut bench);
        assert_eq!((on.focused, on.count), (Some(10), 20));
        let mut by = Scrolled(0.0);
        bench.operate(&mut by);
        let place = on.bounds.unwrap();
        assert!((by.0 - (place.y + place.height - 100.0)).abs() < 0.5, "{} for {place:?}", by.0);
        assert!(bench.key(Named::ArrowUp).1, "it stops there");
        assert_eq!(focused(&mut bench).focused, Some(9), "out of the second list");
        bench.key(Named::Home);
        bench.operate(&mut by);
        assert_eq!((focused(&mut bench).focused, by.0), (Some(0), 0.0));
        bench.key(Named::ArrowUp);
        assert_eq!(focused(&mut bench).focused, Some(0));
        bench.key(Named::End);
        assert_eq!(focused(&mut bench).focused, Some(19));
    }

    struct Scrolled(f32);

    impl Operation for Scrolled {
        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
            operate(self);
        }

        fn scrollable(&mut self, _: Option<&Id>, _: Rectangle, _: Rectangle, translation: Vector, _: &mut dyn Scrollable) {
            self.0 = translation.y;
        }
    }

    #[test]
    fn it_scrolls_by_as_little_as_shows_the_place() {
        let seen = Rectangle { x: 0.0, y: 40.0, width: 200.0, height: 100.0 };
        let of = |y: f32, height: f32| Rectangle { x: 0.0, y: 40.0 + y, width: 200.0, height };
        assert_eq!(shown(of(20.0, 30.0), seen, 0.0), None);
        assert_eq!(shown(of(90.0, 30.0), seen, 0.0), Some(20.0));
        assert_eq!(shown(of(20.0, 30.0), seen, 35.0), Some(20.0));
        assert_eq!(shown(of(20.0, 30.0), seen, 20.0), None);
        assert_eq!(shown(of(50.0, 150.0), seen, 0.0), Some(50.0), "taller than what is seen: its top");
    }

    /// Delete on a place is its ×, stops there, and the next place has the
    /// keyboard then; or the one before, from the last.
    #[test]
    fn delete_closes_the_place_with_the_keyboard_and_goes_to_the_next() {
        let p = look();
        let mut bench = Bench::new(stop(list(4, 2), &p), 600.0);
        assert_eq!(bench.key(Named::Delete), (vec![], false), "the keyboard is elsewhere");
        bench.tab(false);
        assert_eq!(bench.key(Named::Delete), (vec![2], true));
        bench.draw_again(stop(list(3, 99), &p), 600.0);
        bench.send(&Event::Window(window::Event::Focused));
        assert_eq!(focused(&mut bench).focused, Some(2), "the one after it, in its place");
        assert_eq!(bench.key(Named::Delete), (vec![2], true));
        bench.draw_again(stop(list(2, 99), &p), 600.0);
        bench.send(&Event::Window(window::Event::Focused));
        assert_eq!(focused(&mut bench).focused, Some(1), "it was the last");
        // One with no × leaves the key to who is under it.
        let plain = stop(widget::column::with_children(vec![side::item("Place", 7).view(p)]), &p);
        let mut bench = Bench::new(plain, 600.0);
        bench.tab(false);
        assert_eq!(bench.key(Named::Delete), (vec![], false));
    }

    /// A step of the program makes the list shorter and gives the keyboard to
    /// a field: it stays there. Gone with its place, it comes back to the list.
    #[test]
    fn the_list_takes_back_only_what_nobody_was_given() {
        use cosmic::iced::advanced::widget::operation::focusable::focus;
        let p = look();
        let window = |places: usize| {
            let field: Element<'static, u8> = widget::text_input("", "").id(Id::new("field")).into();
            Element::from(widget::column::with_children(vec![press("Find"), field, stop(list(places, 0), &p)]))
        };
        let on_list = |bench: &mut Bench| bench.at().0 == Some(2);
        for given in [true, false] {
            let mut bench = Bench::new(window(4), 600.0);
            (0..3).for_each(|_| bench.tab(false));
            assert!(on_list(&mut bench), "{:?}", bench.at());
            bench.key(Named::End);
            bench.draw_again(window(3), 600.0);
            if given {
                bench.operate(&mut focus::<()>(Id::new("field")));
            }
            bench.send(&Event::Window(window::Event::Focused));
            assert_eq!(bench.at().0, Some(if given { 1 } else { 2 }), "given {given}");
        }
    }

    /// Only in a menu: a button that is off, by itself, still takes Tab.
    #[test]
    fn the_arrows_pass_over_a_line_that_is_off() {
        use crate::shell::menu;
        let line = |message: u8| menu::item("Line", message).enabled(message != 1).into();
        let mut bench = Bench::new(menu::menu(vec![line(0), line(1), line(2)], look()).into(), 600.0);
        let mut survey = Survey::new(Along::Rows);
        bench.operate(&mut survey);
        assert_eq!(survey.count, 2, "the places the arrows go to");
        assert_eq!(bench.at().1, 1, "one stop");
        bench.tab(false);
        assert!(bench.key(Named::ArrowDown).1);
        assert_eq!(bench.key(Named::Enter).0, vec![2], "not the one that is off");
    }

    /// A menu just opened takes the arrows, if it is told to, and then Enter.
    #[test]
    fn an_arrow_comes_in_to_a_menu_that_is_open() {
        use crate::shell::menu;
        let lines = |chosen: Option<u8>| (0..4).map(|i| menu::item("Line", i).enabled(i != 0).lit(Some(i) == chosen).into()).collect::<Vec<_>>();
        for (key, chosen, want) in [
            (Named::ArrowDown, None, 1),
            (Named::ArrowUp, None, 3),
            (Named::Home, None, 1),
            (Named::End, None, 3),
            (Named::ArrowDown, Some(2), 2),
            (Named::ArrowUp, Some(2), 2),
            (Named::End, Some(2), 3),
        ] {
            let mut bench = Bench::new(menu::menu(lines(chosen), look()).keys().into(), 600.0);
            assert_eq!(bench.key(Named::Enter), (vec![], false), "nothing is lit yet");
            assert!(bench.key(key).1, "{key:?}, {chosen:?}: it stops there");
            assert_eq!(bench.key(Named::Enter).0, vec![want], "{key:?}, {chosen:?}");
        }
        let mut bench = Bench::new(menu::menu(lines(None), look()).keys().into(), 600.0);
        bench.key(Named::ArrowDown);
        bench.key(Named::ArrowDown);
        assert_eq!(bench.key(Named::Enter).0, vec![2], "and goes on from there");
        assert!(!bench.key(Named::ArrowLeft).1, "not one of these");
        // One that is not told to leaves them to who is under it.
        let mut bench = Bench::new(menu::menu(lines(None), look()).into(), 600.0);
        assert!(!bench.key(Named::ArrowDown).1);
    }

    /// Opened by the keyboard, from its button: one of them has it, not both,
    /// and Enter is the row's.
    #[test]
    fn a_menu_opened_from_a_button_has_the_keyboard_alone() {
        use cosmic::iced::advanced::widget::operation::focusable::unfocus;

        use crate::shell::menu;
        for (key, want) in [(Named::ArrowDown, 10), (Named::ArrowUp, 12), (Named::Tab, 10)] {
            let lines = (10..13).map(|i| menu::item("Line", i).into()).collect();
            let menu = menu::menu(lines, look()).keys();
            let window = cosmic::iced::widget::Stack::with_children(vec![press("More"), menu.into()]);
            let mut bench = Bench::new(window.into(), 600.0);
            bench.tab(false);
            assert_eq!(bench.at().0, Some(0), "the button");
            // What the program does as the menu opens (`focus::let_go`).
            bench.operate(&mut unfocus::<()>());
            assert!(bench.key(key).1, "{key:?}: it stops there");
            let mut told = Where(Vec::new());
            bench.operate(&mut told);
            assert_eq!(told.0.iter().filter(|on| **on).count(), 1, "{key:?}: {:?}", told.0);
            assert_eq!(bench.key(Named::Enter).0, vec![want], "{key:?}");
        }
    }

    /// Escape gives the button of a menu the keyboard back, if it had it.
    #[test]
    fn the_button_of_a_menu_has_the_keyboard_back() {
        use crate::shell::{focus::Kept, menu};
        let window = |open: bool| {
            let mut layers = vec![widget::row::with_children(vec![press("Back"), press("More")]).into()];
            if open {
                let lines = (10..13).map(|i| menu::item("Line", i).into()).collect();
                layers.push(menu::menu(lines, look()).keys().into());
            }
            Element::from(cosmic::iced::widget::Stack::with_children(layers))
        };
        for by_keyboard in [true, false] {
            let kept = Kept::default();
            let mut bench = Bench::new(window(false), 600.0);
            if by_keyboard {
                bench.tab(false);
                bench.tab(false);
                assert_eq!(bench.at().0, Some(1));
            }
            bench.draw_again(window(true), 600.0);
            bench.operate(&mut kept.taking());
            assert_eq!(bench.at().0, None);
            assert!(bench.key(Named::ArrowDown).1);
            bench.draw_again(window(false), 600.0);
            let given = kept.giving();
            assert_eq!(given.is_some(), by_keyboard);
            if let Some(mut give) = given {
                bench.operate(&mut give);
            }
            assert_eq!(bench.at().0, by_keyboard.then_some(1));
            assert!(kept.giving().is_none(), "once");
        }
    }

    #[test]
    fn it_comes_in_on_the_one_chosen_and_stays_on_the_one_it_was_taken_to() {
        assert_eq!(Survey { count: 4, chosen: Some(2), ..Survey::new(Along::Rows) }.at(), 2);
        assert_eq!(Survey { count: 4, focused: Some(3), chosen: Some(2), ..Survey::new(Along::Rows) }.at(), 3);
        assert_eq!(Survey { count: 4, ..Survey::new(Along::Rows) }.at(), 0);
        // A place says it itself.
        let set = lume_tokens::live::tried("[tokens]\nvisual = \"nevoa\"\n").unwrap().set;
        let p = Palette::of(&set, true, Color::from_rgb8(0x00, 0x6E, 0xCE), 1.0, false);
        let places: Vec<side::Item<'static, ()>> = (0..4).map(|i| side::item("Place", ()).chosen(i == 1)).collect();
        let places: Vec<Element<'static, ()>> = places.into_iter().map(|i| i.view(p)).collect();
        let mut list: Element<'static, ()> = widget::column::with_children(places).into();
        let mut tree = Tree::new(&list);
        tree.diff(&mut list);
        let renderer = renderer();
        let node = list.as_widget_mut().layout(&mut tree, &renderer, &layout::Limits::new(Size::ZERO, Size::new(200.0, 600.0)));
        let mut survey = Survey::new(Along::Rows);
        list.as_widget_mut().operate(&mut tree, Layout::new(&node), &renderer, &mut survey);
        assert_eq!((survey.count, survey.at()), (4, 1));
        list.as_widget_mut().operate(&mut tree, Layout::new(&node), &renderer, &mut Go { along: Along::Rows, at: 3, next: 0 });
        let mut survey = Survey::new(Along::Rows);
        list.as_widget_mut().operate(&mut tree, Layout::new(&node), &renderer, &mut survey);
        assert_eq!((survey.focused, survey.at()), (Some(3), 3));
    }
}
