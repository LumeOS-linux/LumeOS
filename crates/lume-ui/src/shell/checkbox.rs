//! A box to tick, with what it is of beside it. The values are `[checkbox]`.

use std::borrow::Cow;

use cosmic::Element;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::{Operation, Tree, Widget};
use cosmic::iced::advanced::{Clipboard, Shell, mouse, renderer};
use cosmic::iced::keyboard::{self, Key, key::Named};
use cosmic::iced::{Alignment, Border, Color, Event, Length, Rectangle, Size};
use cosmic::widget::{self, container};

use crate::palette::Palette;
use crate::shell::{button, focus, row};
use crate::text::{self, Style};
use crate::tokens;

/// A box that says `name` beside it, unless it is [`Checkbox::bare`].
pub fn checkbox<'a, M: Clone + 'static>(checked: bool, name: impl Into<Cow<'a, str>>, palette: Palette) -> Checkbox<'a, M> {
    Checkbox { checked, name: name.into(), bare: false, on_toggle: None, palette }
}

/// See [`checkbox`]. Without a message to send it is off.
#[allow(missing_debug_implementations)]
pub struct Checkbox<'a, M> {
    checked: bool,
    name: Cow<'a, str>,
    bare: bool,
    on_toggle: Option<M>,
    palette: Palette,
}

impl<'a, M: Clone + 'static> Checkbox<'a, M> {
    /// The box alone: its name is written by it already, or is its tip. Who
    /// hears the screen has it all the same.
    #[must_use]
    pub fn bare(mut self) -> Self {
        self.bare = true;
        self
    }

    #[must_use]
    pub fn on_toggle(mut self, message: M) -> Self {
        self.on_toggle = Some(message);
        self
    }

    #[must_use]
    pub fn on_toggle_maybe(mut self, message: Option<M>) -> Self {
        self.on_toggle = message;
        self
    }

    pub fn view(self) -> Element<'a, M> {
        let set = tokens::now();
        let (t, p, on) = (&set.checkbox, self.palette, self.on_toggle.is_some());
        let c = p.control;
        let shown = |c: Color| if on { c } else { Color { a: c.a * set.control.dimmed, ..c } };
        let (fill, line) = if self.checked { ([c.accent_top, p.accent], Color::TRANSPARENT) } else { ([c.fill; 2], c.ink_3) };
        let (fill, line) = (fill.map(shown), shown(line));
        let line_w = if self.checked { 0.0 } else { t.line_w };
        let tick: Element<'a, M> = if self.checked { row::check_icon(shown(c.on_accent)) } else { widget::Space::new().into() };
        let tick = container(tick).center(t.size).class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(button::plate(fill)),
            // The border is drawn over the plate: with none to see, none at all.
            border: Border { radius: t.radius.into(), width: line_w, color: line },
            ..Default::default()
        })));
        let mut all = widget::row::with_capacity(2).spacing(t.gap).align_y(Alignment::Center).push(tick);
        if !self.bare {
            all = all.push(text::text(self.name.clone(), Style::Body).class(cosmic::style::Text::Color(shown(p.fg))));
        }
        let style = move |focused: bool| {
            let mut s = widget::button::Style::new();
            s.border_radius = t.radius.into();
            if focused {
                button::ring(&mut s, set, &p);
            }
            s
        };
        let button = widget::button::custom(all)
            .padding(0)
            .class(cosmic::style::Button::Custom {
                active: Box::new(move |focused, _| style(focused)),
                disabled: Box::new(move |_| style(false)),
                hovered: Box::new(move |focused, _| style(focused)),
                pressed: Box::new(move |focused, _| style(focused)),
            })
            .on_press_maybe(self.on_toggle);
        let button = Space(crate::told::ticked(self.checked, focus::called(button, self.name)));
        focus::ring(Element::new(button), t.radius, &p).into()
    }
}

impl<'a, M: Clone + 'static> From<Checkbox<'a, M>> for Element<'a, M> {
    fn from(c: Checkbox<'a, M>) -> Self {
        c.view()
    }
}

/// A button that the space bar presses too: libcosmic's hears Enter alone.
struct Space<'a, M>(Element<'a, M>);

/// `event` as the button hears it: held down, it is one press.
fn heard(event: &Event) -> Option<Event> {
    match event {
        Event::Keyboard(keyboard::Event::KeyPressed { key, modified_key, physical_key, location, modifiers, text, repeat })
            if !repeat && matches!(key, Key::Character(c) if c == " ") =>
        {
            Some(Event::Keyboard(keyboard::Event::KeyPressed {
                key: Key::Named(Named::Enter),
                modified_key: modified_key.clone(),
                physical_key: *physical_key,
                location: *location,
                modifiers: *modifiers,
                text: text.clone(),
                repeat: *repeat,
            }))
        }
        _ => None,
    }
}

/// The space bar, held down.
fn is_held(event: &Event) -> bool {
    matches!(event, Event::Keyboard(keyboard::Event::KeyPressed { key: Key::Character(c), repeat: true, .. }) if c == " ")
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Space<'_, M> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.0)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.0));
    }

    fn size(&self) -> Size<Length> {
        self.0.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.0.as_widget().size_hint()
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        self.0.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        self.0.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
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
        // Held down it is still the box's, not of who else hears the keyboard.
        if is_held(event) && crate::shell::focus::has_keyboard(&mut self.0, &mut tree.children[0], layout, renderer) {
            shell.capture_event();
            return;
        }
        let heard = heard(event);
        let event = heard.as_ref().unwrap_or(event);
        self.0.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        self.0.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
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
        self.0.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        self.0.as_widget().a11y_nodes(layout, &tree.children[0], cursor)
    }

    /// lume: what is in it covers, and it does not.
    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        self.0.as_widget().a11y_covers(layout, &tree.children[0], out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic::iced::keyboard::{Location, Modifiers, key};

    #[test]
    fn the_space_bar_is_heard_as_enter_and_nothing_else_is() {
        let press = |key: Key, repeat: bool| {
            Event::Keyboard(keyboard::Event::KeyPressed {
                modified_key: key.clone(),
                key,
                physical_key: key::Physical::Code(key::Code::Space),
                location: Location::Standard,
                modifiers: Modifiers::default(),
                text: None,
                repeat,
            })
        };
        let Some(Event::Keyboard(keyboard::Event::KeyPressed { key, .. })) = heard(&press(Key::Character(" ".into()), false)) else { panic!() };
        assert_eq!(key, Key::Named(Named::Enter));
        let held = press(Key::Character(" ".into()), true);
        assert!(heard(&held).is_none() && is_held(&held), "one press, however long");
        for other in [Key::Character("a".into()), Key::Named(Named::Enter), Key::Named(Named::Tab)] {
            assert!(heard(&press(other.clone(), false)).is_none() && !is_held(&press(other, true)));
        }
    }
}
