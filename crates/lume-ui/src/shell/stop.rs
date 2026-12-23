//! How Tab goes by what a window has: a list of places, a menu and a
//! segmented control are one stop each, with the arrows inside, and the
//! window's own buttons are none. Only in `nevoa`.

use std::any::Any;

use cosmic::Element;
use cosmic::iced::advanced::clipboard::DndDestinationRectangles;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::operation::{Focusable, Outcome, Scrollable, TextInput};
use cosmic::iced::advanced::widget::{Id, Operation, Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Shell, mouse, overlay, renderer};
use cosmic::iced::keyboard::{self, Key, key::Named};
use cosmic::iced::{Event, Length, Rectangle, Size, Vector, window};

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
}

fn held<'a, M: 'a>(content: impl Into<Element<'a, M>>, role: Role) -> Element<'a, M> {
    Element::new(Held { content: content.into(), role })
}

/// Everything in `places` as one stop of Tab: it comes in on the one chosen
/// and the next Tab goes out; the arrows up and down, Home and End go from
/// one to the other, and Enter opens. For a whole sidebar, with its titles and
/// its rules; [`list`](super::side::list) is one by itself.
pub fn stop<'a, M: 'a>(places: impl Into<Element<'a, M>>, p: &Palette) -> Element<'a, M> {
    along(places, Along::Rows, p)
}

pub(crate) fn along<'a, M: 'a>(content: impl Into<Element<'a, M>>, along: Along, p: &Palette) -> Element<'a, M> {
    held(content, if p.nevoa { Role::Stop(along) } else { Role::Nothing })
}

pub(crate) fn chosen<'a, M: 'a>(content: impl Into<Element<'a, M>>, chosen: bool) -> Element<'a, M> {
    held(content, if chosen { Role::Chosen } else { Role::Nothing })
}

pub(crate) fn out<'a, M: 'a>(content: impl Into<Element<'a, M>>, p: &Palette) -> Element<'a, M> {
    held(content, if p.nevoa { Role::Out } else { Role::Nothing })
}

/// Said of what comes next, by [`Role::Chosen`].
struct Mark;

/// What a stop has: how many could be stops, the one with the keyboard and
/// the one chosen.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Survey {
    count: usize,
    focused: Option<usize>,
    chosen: Option<usize>,
    marked: bool,
}

impl Survey {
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
    }

    fn focusable(&mut self, _: Option<&Id>, _: Rectangle, state: &mut dyn Focusable) {
        if state.is_focused() {
            self.focused = Some(self.count);
        }
        if std::mem::take(&mut self.marked) {
            self.chosen.get_or_insert(self.count);
        }
        self.count += 1;
    }
}

/// An operation of who is outside, told only of the stop `at`; all else of
/// the content as it is.
struct One<'a> {
    of: &'a mut dyn Operation,
    at: usize,
    next: usize,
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
        if self.next == self.at {
            self.of.focusable(id, bounds, state);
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
        self.of.custom(id, bounds, state);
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

impl<M> Held<'_, M> {
    fn all(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn survey(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer) -> Survey {
        let mut survey = Survey::default();
        self.all(tree, layout, renderer, &mut survey);
        survey
    }
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Held<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Role>()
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
            Role::Stop(_) => {
                let at = self.survey(tree, layout, renderer).at();
                self.all(tree, layout, renderer, &mut One { of: operation, at, next: 0 });
            }
            Role::Chosen => {
                operation.custom(None, layout.bounds(), &mut Mark);
                self.all(tree, layout, renderer, operation);
            }
            Role::Out => self.all(tree, layout, renderer, &mut One { of: operation, at: usize::MAX, next: 0 }),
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
        self.content.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
        let Role::Stop(along) = self.role else { return };
        let Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) = event else { return };
        if shell.is_event_captured() || !modifiers.is_empty() {
            return;
        }
        let survey = self.survey(tree, layout, renderer);
        let Some(from) = survey.focused else { return };
        let Some(at) = aimed(key, along, from, survey.count) else { return };
        if at != from {
            self.all(tree, layout, renderer, &mut Go { at, next: 0 });
            shell.request_redraw();
        }
        shell.capture_event();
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
}

#[cfg(test)]
mod tests {
    use cosmic::iced::Color;
    use cosmic::iced::advanced::widget::operation::focusable::focus_next;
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

    /// The program's bar, its sidebar and its page: a window's buttons are no
    /// stop, the sidebar is one, on the place that is chosen.
    #[test]
    fn tab_goes_from_the_bar_to_the_sidebar_to_the_page() {
        let set = lume_tokens::live::tried("[tokens]\nvisual = \"nevoa\"\n").unwrap().set;
        let p = Palette::of(&set, true, Color::from_rgb8(0x00, 0x6E, 0xCE), 1.0, false);
        let renderer = renderer();
        let press = |name: &'static str| -> Element<'static, ()> { button::button(name, p).on_press(()).into() };
        let bar = widget::row::with_children(vec![press("More"), out(press("Close"), &p)]);
        let places = (0..4).map(|i| chosen(press("Place"), i == 2)).collect::<Vec<Element<'static, ()>>>();
        let side = stop(widget::column::with_children(places), &p);
        let page = widget::column::with_children(vec![press("First"), press("Second")]);
        let mut window: Element<'static, ()> =
            widget::column::with_children(vec![bar.into(), widget::row::with_children(vec![side, page.into()]).into()]).into();
        let mut tree = Tree::new(&window);
        tree.diff(&mut window);
        let limits = layout::Limits::new(Size::ZERO, Size::new(800.0, 600.0));
        let node = window.as_widget_mut().layout(&mut tree, &renderer, &limits);
        let mut stops = Vec::new();
        for _ in 0..5 {
            let mut next: Box<dyn Operation> = Box::new(focus_next());
            loop {
                window.as_widget_mut().operate(&mut tree, Layout::new(&node), &renderer, next.as_mut());
                match next.finish() {
                    Outcome::Chain(chained) => next = chained,
                    _ => break,
                }
            }
            let mut told = Where(Vec::new());
            window.as_widget_mut().operate(&mut tree, Layout::new(&node), &renderer, &mut told);
            assert_eq!(told.0.len(), 4, "the control, the sidebar and the page's two");
            stops.push(told.0.iter().position(|on| *on).expect("the keyboard is somewhere"));
        }
        assert_eq!(stops, [0, 1, 2, 3, 0]);
    }

    #[test]
    fn it_comes_in_on_the_one_chosen_and_stays_on_the_one_it_was_taken_to() {
        assert_eq!(Survey { count: 4, chosen: Some(2), ..Default::default() }.at(), 2);
        assert_eq!(Survey { count: 4, focused: Some(3), chosen: Some(2), ..Default::default() }.at(), 3);
        assert_eq!(Survey { count: 4, ..Default::default() }.at(), 0);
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
        let mut survey = Survey::default();
        list.as_widget_mut().operate(&mut tree, Layout::new(&node), &renderer, &mut survey);
        assert_eq!((survey.count, survey.at()), (4, 1));
        list.as_widget_mut().operate(&mut tree, Layout::new(&node), &renderer, &mut Go { at: 3, next: 0 });
        let mut survey = Survey::default();
        list.as_widget_mut().operate(&mut tree, Layout::new(&node), &renderer, &mut survey);
        assert_eq!((survey.focused, survey.at()), (Some(3), 3));
    }
}
