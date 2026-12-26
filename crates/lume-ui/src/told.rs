//! What a control is called, for who reads the window and not its pixels
//! (`TELLS_ITS_WINDOWS`): one that is only a drawing has no words of its own.

use std::borrow::Cow;

use cosmic::Element;

/// `content`, a control, is called `name`: what it does, as the tip by it
/// would say. Nothing of it changes on the screen.
#[cfg(not(feature = "a11y"))]
pub fn called<'a, M: 'a>(_name: impl Into<Cow<'a, str>>, content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    content.into()
}

/// `content`, a control, is called `name`: what it does, as the tip by it
/// would say. Nothing of it changes on the screen.
#[cfg(feature = "a11y")]
pub fn called<'a, M: 'a>(name: impl Into<Cow<'a, str>>, content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    told(content, Said { name: Some(name.into()), ..Said::default() })
}

/// The same, where the name has to be put together: only when it is of use.
pub fn called_by<'a, M: 'a>(_name: impl FnOnce() -> String, content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    #[cfg(feature = "a11y")]
    return called(_name(), content);
    #[cfg(not(feature = "a11y"))]
    content.into()
}

/// One of many, as a file in a list: called what `name` says, and the same
/// one, wherever it goes, as long as `key` is the same.
pub fn one_of<'a, M: 'a>(
    _key: impl FnOnce() -> String,
    _name: impl FnOnce() -> String,
    content: impl Into<Element<'a, M>>,
) -> Element<'a, M> {
    #[cfg(feature = "a11y")]
    return told(content, Said { name: Some(_name().into()), key: Some(_key()), ..Said::default() });
    #[cfg(not(feature = "a11y"))]
    content.into()
}

/// `content`, a control that is ticked or not, and only drawn so.
pub fn ticked<'a, M: 'a>(_on: bool, content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    #[cfg(feature = "a11y")]
    return told(content, Said { ticked: Some(_on), ..Said::default() });
    #[cfg(not(feature = "a11y"))]
    content.into()
}

/// `content`, a control that is one of a few of which one is chosen.
pub fn chosen<'a, M: 'a>(_it_is: bool, content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    #[cfg(feature = "a11y")]
    return told(content, Said { chosen: Some(_it_is), ..Said::default() });
    #[cfg(not(feature = "a11y"))]
    content.into()
}

/// `content` has a control that is told nothing by its own words (a switch, a
/// slider, a list to choose from, a field): it is of what is written by it,
/// `name`. What else is there keeps its own name, and is said to be of it.
pub fn of<'a, M: 'a>(_name: impl FnOnce() -> String, content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    #[cfg(feature = "a11y")]
    return told(content, Said { of: Some(_name()), ..Said::default() });
    #[cfg(not(feature = "a11y"))]
    content.into()
}

/// `content` is only a drawing, of what is said by the words beside it, and no
/// press on it does a thing: nothing is told of it.
pub fn drawing<'a, M: 'a>(content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    #[cfg(feature = "a11y")]
    return told(content, Said { drawing: true, ..Said::default() });
    #[cfg(not(feature = "a11y"))]
    content.into()
}

/// `content`, words by a drawing of what has to be said too, is read as
/// `words`, in one go: what is on the screen stays as it is.
pub fn read_as<'a, M: 'a>(_words: impl FnOnce() -> String, content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    #[cfg(feature = "a11y")]
    return told(content, Said { words: Some(_words()), ..Said::default() });
    #[cfg(not(feature = "a11y"))]
    content.into()
}

/// What is said of a control besides what it says itself.
#[cfg(feature = "a11y")]
#[derive(Default)]
struct Said<'a> {
    name: Option<Cow<'a, str>>,
    key: Option<String>,
    ticked: Option<bool>,
    chosen: Option<bool>,
    of: Option<String>,
    words: Option<String>,
    drawing: bool,
}

#[cfg(feature = "a11y")]
fn told<'a, M: 'a>(content: impl Into<Element<'a, M>>, said: Said<'a>) -> Element<'a, M> {
    Element::new(called::Called { content: content.into(), said })
}

#[cfg(feature = "a11y")]
mod called {
    use cosmic::Element;
    use cosmic::iced::advanced::clipboard::DndDestinationRectangles;
    use cosmic::iced::advanced::layout::{self, Layout};
    use cosmic::iced::advanced::widget::{Operation, Tree, Widget, tree};
    use cosmic::iced::advanced::{Clipboard, Shell, mouse, overlay, renderer};
    use cosmic::iced::{Event, Length, Rectangle, Size, Vector};
    use cosmic::iced_accessibility::accesskit::{Action, Node, Role};
    use cosmic::iced_accessibility::{A11yTree, Over};

    pub struct Called<'a, M> {
        pub content: Element<'a, M>,
        pub said: super::Said<'a>,
    }

    /// Its state is its content's: it is there or not without a difference.
    impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Called<'_, M> {
        fn tag(&self) -> tree::Tag {
            self.content.as_widget().tag()
        }

        fn state(&self) -> tree::State {
            self.content.as_widget().state()
        }

        fn children(&self) -> Vec<Tree> {
            self.content.as_widget().children()
        }

        fn diff(&mut self, tree: &mut Tree) {
            self.content.as_widget_mut().diff(tree);
        }

        fn id(&self) -> Option<cosmic::iced::advanced::widget::Id> {
            self.content.as_widget().id()
        }

        fn set_id(&mut self, id: cosmic::iced::advanced::widget::Id) {
            self.content.as_widget_mut().set_id(id);
        }

        fn size(&self) -> Size<Length> {
            self.content.as_widget().size()
        }

        fn size_hint(&self) -> Size<Length> {
            self.content.as_widget().size_hint()
        }

        fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
            self.content.as_widget_mut().layout(tree, renderer, limits)
        }

        fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
            self.content.as_widget_mut().operate(tree, layout, renderer, operation);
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
            self.content.as_widget_mut().update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
        }

        fn mouse_interaction(
            &self,
            tree: &Tree,
            layout: Layout<'_>,
            cursor: mouse::Cursor,
            viewport: &Rectangle,
            renderer: &cosmic::Renderer,
        ) -> mouse::Interaction {
            self.content.as_widget().mouse_interaction(tree, layout, cursor, viewport, renderer)
        }

        fn drag_destinations(&self, tree: &Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, rectangles: &mut DndDestinationRectangles) {
            self.content.as_widget().drag_destinations(tree, layout, renderer, rectangles);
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
            self.content.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
        }

        fn overlay<'b>(
            &'b mut self,
            tree: &'b mut Tree,
            layout: Layout<'b>,
            renderer: &cosmic::Renderer,
            viewport: &Rectangle,
            translation: Vector,
        ) -> Option<overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
            self.content.as_widget_mut().overlay(tree, layout, renderer, viewport, translation)
        }

        fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: mouse::Cursor) -> A11yTree {
            if self.said.drawing {
                return A11yTree::default();
            }
            let mut inside = self.content.as_widget().a11y_nodes(layout, tree, cursor);
            let is_used = |n: &Node| n.supports_action(Action::Click) || n.supports_action(Action::Focus) || n.supports_action(Action::SetValue) || n.is_disabled();
            if let Some(of) = &self.said.of {
                let wordless = [Role::Switch, Role::Slider, Role::ComboBox, Role::TextInput, Role::PasswordInput];
                let name = |n: &mut Node| {
                    if wordless.contains(&n.role()) && n.label().is_none_or(|own| own.trim().is_empty()) {
                        n.set_label(of.as_str());
                    } else if is_used(n) && n.description().is_none() {
                        n.set_description(of.as_str());
                    }
                };
                inside.root_mut().iter_mut().for_each(|n| name(n.node_mut()));
                inside.children_mut().iter_mut().for_each(|n| name(n.node_mut()));
                return inside;
            }
            if let Some(words) = &self.said.words {
                if let Some(n) = inside.root_mut().iter_mut().find(|n| n.node().role() == Role::Label) {
                    n.node_mut().set_value(words.as_str());
                }
                return inside;
            }
            for n in inside.root_mut().iter_mut().filter(|n| is_used(n.node())) {
                let (n, said) = (n.node_mut(), &self.said);
                if let Some(name) = &said.name {
                    n.set_label(name.as_ref());
                }
                if let Some(key) = &said.key {
                    n.set_author_id(key.as_str());
                }
                if let Some(on) = said.ticked {
                    n.set_role(Role::CheckBox);
                    n.set_toggled(on.into());
                }
                if let Some(it_is) = said.chosen {
                    n.set_selected(it_is);
                }
            }
            inside
        }

        fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<Over>) {
            if !self.said.drawing {
                self.content.as_widget().a11y_covers(layout, tree, out);
            }
        }
    }
}
