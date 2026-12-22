//! The entry's shortcuts. libcosmic's text field takes every Ctrl+letter and
//! does nothing with most (Ctrl+Z, Ctrl+C with nothing selected); this
//! wrapper is the field itself (same tree, same layout) that asks first
//! whether the app has a use for one.

use cosmic::Element;
use cosmic::iced::advanced::clipboard::DndDestinationRectangles;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::Id;
use cosmic::iced::advanced::widget::operation::Operation;
use cosmic::iced::advanced::widget::tree::{self, Tree};
use cosmic::iced::advanced::{Clipboard, Shell, Widget, mouse, overlay, renderer};
use cosmic::iced::keyboard::key::Physical;
use cosmic::iced::keyboard::{self, Key, Modifiers};
use cosmic::iced::{Event, Length, Rectangle, Size, Vector};
use cosmic::widget::text_input::{State, TextInput};

pub struct Entry<'a, M> {
    input: TextInput<'a, M>,
    value: &'a str,
    on_shortcut: fn(Shortcut) -> M,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Shortcut {
    /// Ctrl+C with nothing selected.
    CopyAll,
    Undo,
    Redo,
    /// Esc: here, not once the field is done with it, so a digit typed right
    /// after it comes after it.
    Clear,
}

/// The shortcut a key is, on any keyboard layout.
pub fn shortcut(key: &Key, physical: Physical, modifiers: Modifiers) -> Option<Shortcut> {
    if *key == Key::Named(keyboard::key::Named::Escape) {
        return Some(Shortcut::Clear);
    }
    if !modifiers.command() {
        return None;
    }
    match (key.to_latin(physical)?.to_ascii_lowercase(), modifiers.shift()) {
        ('c', false) => Some(Shortcut::CopyAll),
        ('z', false) => Some(Shortcut::Undo),
        ('z', true) | ('y', false) => Some(Shortcut::Redo),
        _ => None,
    }
}

pub fn entry<'a, M: Clone + 'static>(input: TextInput<'a, M>, value: &'a str, on_shortcut: fn(Shortcut) -> M) -> Element<'a, M> {
    Element::new(Entry { input, value, on_shortcut })
}

type Inner<'a, M> = dyn Widget<M, cosmic::Theme, cosmic::Renderer> + 'a;

impl<'a, M: Clone + 'static> Entry<'a, M> {
    fn inner(&self) -> &Inner<'a, M> {
        &self.input
    }

    fn inner_mut(&mut self) -> &mut Inner<'a, M> {
        &mut self.input
    }
}

impl<M: Clone + 'static> Widget<M, cosmic::Theme, cosmic::Renderer> for Entry<'_, M> {
    fn tag(&self) -> tree::Tag {
        self.inner().tag()
    }

    fn state(&self) -> tree::State {
        self.inner().state()
    }

    fn children(&self) -> Vec<Tree> {
        self.inner().children()
    }

    fn diff(&mut self, tree: &mut Tree) {
        self.inner_mut().diff(tree);
    }

    fn size(&self) -> Size<Length> {
        self.inner().size()
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        self.inner_mut().layout(tree, renderer, limits)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        self.inner_mut().operate(tree, layout, renderer, operation);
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
        if let Event::Keyboard(keyboard::Event::KeyPressed { key, physical_key, modifiers, .. }) = event
            && let Some(shortcut) = shortcut(key, *physical_key, *modifiers)
        {
            let state = tree.state.downcast_ref::<State>();
            let selected = state.selected_text(self.value).is_some_and(|s| !s.is_empty());
            // A selection is the field's to copy.
            if state.is_focused() && !(shortcut == Shortcut::CopyAll && selected) {
                shell.publish((self.on_shortcut)(shortcut));
                shell.capture_event();
                return;
            }
        }
        self.inner_mut().update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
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
        Widget::<M, cosmic::Theme, cosmic::Renderer>::draw(
            &self.input, tree, renderer, theme, style, layout, cursor, viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        self.inner().mouse_interaction(tree, layout, cursor, viewport, renderer)
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        self.input.overlay(tree, layout, renderer, viewport, translation)
    }

    fn id(&self) -> Option<Id> {
        self.inner().id()
    }

    fn set_id(&mut self, id: Id) {
        self.inner_mut().set_id(id);
    }

    fn drag_destinations(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        rectangles: &mut DndDestinationRectangles,
    ) {
        self.inner().drag_destinations(tree, layout, renderer, rectangles);
    }
}
