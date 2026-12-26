//! A container for capturing mouse events.

use iced_renderer::core::mouse::Click;

use crate::core::event;
use crate::core::layout;
use crate::core::mouse;
use crate::core::overlay;
use crate::core::renderer;
use crate::core::touch;
use crate::core::widget::{Operation, Tree, tree};
use crate::core::{
    Clipboard, Element, Event, Layout, Length, Point, Rectangle, Shell, Size,
    Vector, Widget,
};

/// Emit messages on mouse events.
pub struct MouseArea<
    'a,
    Message,
    Theme = crate::Theme,
    Renderer = crate::Renderer,
> {
    content: Element<'a, Message, Theme, Renderer>,
    on_drag: Option<Message>,
    on_press: Option<Message>,
    on_double_press: Option<Message>,
    on_release: Option<Message>,
    on_double_click: Option<Message>,
    on_right_press: Option<Message>,
    on_right_release: Option<Message>,
    on_middle_press: Option<Message>,
    on_middle_release: Option<Message>,
    on_scroll: Option<Box<dyn Fn(mouse::ScrollDelta) -> Message + 'a>>,
    on_enter: Option<Message>,
    on_move: Option<Box<dyn Fn(Point) -> Message + 'a>>,
    on_exit: Option<Message>,
    interaction: Option<mouse::Interaction>,
    #[cfg(feature = "a11y")]
    id: crate::core::widget::Id,
    #[cfg(feature = "a11y")]
    begins_a_drag: bool,
}

impl<'a, Message, Theme, Renderer> MouseArea<'a, Message, Theme, Renderer> {
    /// lume: whether one click on it does something.
    #[cfg(feature = "a11y")]
    fn answers_a_click(&self) -> bool {
        !self.begins_a_drag
            && (self.on_press.is_some() || self.on_release.is_some())
    }

    /// lume: a press on it takes something, that goes with the pointer until
    /// it is let go: to whoever asks for a click it is not one that can be
    /// clicked, or what is taken would never be let go.
    #[must_use]
    pub fn begins_a_drag(mut self) -> Self {
        #[cfg(feature = "a11y")]
        {
            self.begins_a_drag = true;
        }
        #[cfg(not(feature = "a11y"))]
        let _ = &mut self;
        self
    }

    /// lume: what a press on it does is not to go to what is under it, and
    /// nothing else: to who asks it is no button.
    #[must_use]
    pub fn only_covers(self) -> Self {
        self.begins_a_drag()
    }

    /// The message to emit when a drag is initiated.
    #[must_use]
    pub fn on_drag(mut self, message: Message) -> Self {
        self.on_drag = Some(message);
        self
    }

    /// The message to emit on a left button press.
    #[must_use]
    pub fn on_press(mut self, message: Message) -> Self {
        self.on_press = Some(message);
        self
    }
    /// The message to emit on a left double button press.
    #[must_use]
    pub fn on_double_press(mut self, message: Message) -> Self {
        self.on_double_press = Some(message);
        self
    }

    /// The message to emit on a left button release.
    #[must_use]
    pub fn on_release(mut self, message: Message) -> Self {
        self.on_release = Some(message);
        self
    }

    /// The message to emit on a double click.
    ///
    /// If you use this with [`on_press`]/[`on_release`], those
    /// event will be emit as normal.
    ///
    /// The events stream will be: on_press -> on_release -> on_press
    /// -> on_double_click -> on_release -> on_press ...
    ///
    /// [`on_press`]: Self::on_press
    /// [`on_release`]: Self::on_release
    #[must_use]
    pub fn on_double_click(mut self, message: Message) -> Self {
        self.on_double_click = Some(message);
        self
    }

    /// The message to emit on a right button press.
    #[must_use]
    pub fn on_right_press(mut self, message: Message) -> Self {
        self.on_right_press = Some(message);
        self
    }

    /// The message to emit on a right button release.
    #[must_use]
    pub fn on_right_release(mut self, message: Message) -> Self {
        self.on_right_release = Some(message);
        self
    }

    /// The message to emit on a middle button press.
    #[must_use]
    pub fn on_middle_press(mut self, message: Message) -> Self {
        self.on_middle_press = Some(message);
        self
    }

    /// The message to emit on a middle button release.
    #[must_use]
    pub fn on_middle_release(mut self, message: Message) -> Self {
        self.on_middle_release = Some(message);
        self
    }

    /// The message to emit when scroll wheel is used
    #[must_use]
    pub fn on_scroll(
        mut self,
        on_scroll: impl Fn(mouse::ScrollDelta) -> Message + 'a,
    ) -> Self {
        self.on_scroll = Some(Box::new(on_scroll));
        self
    }

    /// The message to emit when the mouse enters the area.
    #[must_use]
    pub fn on_enter(mut self, message: Message) -> Self {
        self.on_enter = Some(message);
        self
    }

    /// The message to emit when the mouse moves in the area.
    #[must_use]
    pub fn on_move(mut self, on_move: impl Fn(Point) -> Message + 'a) -> Self {
        self.on_move = Some(Box::new(on_move));
        self
    }

    /// The message to emit when the mouse exits the area.
    #[must_use]
    pub fn on_exit(mut self, message: Message) -> Self {
        self.on_exit = Some(message);
        self
    }

    /// The [`mouse::Interaction`] to use when hovering the area.
    #[must_use]
    pub fn interaction(mut self, interaction: mouse::Interaction) -> Self {
        self.interaction = Some(interaction);
        self
    }
}

/// Local state of the [`MouseArea`].
struct State {
    is_hovered: bool,
    bounds: Rectangle,
    cursor_position: Option<Point>,
    previous_click: Option<mouse::Click>,
    // TODO: Support on_enter and on_exit
    drag_initiated: Option<Point>,
    is_out_of_bounds: bool,
    last_press: Option<Click>,
}
impl Default for State {
    fn default() -> Self {
        Self {
            is_hovered: Default::default(),
            drag_initiated: None,
            is_out_of_bounds: true,
            last_press: None,
            cursor_position: None,
            bounds: Rectangle::default(),
            previous_click: None,
        }
    }
}

impl<'a, Message, Theme, Renderer> MouseArea<'a, Message, Theme, Renderer> {
    /// Creates a [`MouseArea`] with the given content.
    pub fn new(
        content: impl Into<Element<'a, Message, Theme, Renderer>>,
    ) -> Self {
        MouseArea {
            content: content.into(),
            on_drag: None,
            on_press: None,
            on_double_press: None,
            on_release: None,
            on_double_click: None,
            on_right_press: None,
            on_right_release: None,
            on_middle_press: None,
            on_middle_release: None,
            on_scroll: None,
            on_enter: None,
            on_move: None,
            on_exit: None,
            interaction: None,
            #[cfg(feature = "a11y")]
            id: crate::core::widget::Id::unique(),
            #[cfg(feature = "a11y")]
            begins_a_drag: false,
        }
    }
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer>
    for MouseArea<'_, Message, Theme, Renderer>
where
    Renderer: renderer::Renderer,
    Message: Clone,
{
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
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

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.content.as_widget_mut().layout(
            &mut tree.children[0],
            renderer,
            limits,
        )
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        self.content.as_widget_mut().operate(
            &mut tree.children[0],
            layout,
            renderer,
            operation,
        );
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        self.content.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );

        if shell.is_event_captured() {
            return;
        }

        // lume: as a click with the mouse, press and release.
        #[cfg(feature = "a11y")]
        if let Event::A11y(id, asked) = event
            && self.answers_a_click()
            && crate::core::id::IdEq::eq(&self.id, id)
        {
            if matches!(
                asked.action,
                iced_accessibility::accesskit::Action::Click
            ) {
                for message in
                    [&self.on_press, &self.on_release].into_iter().flatten()
                {
                    shell.publish(message.clone());
                }
            }
            shell.capture_event();
            return;
        }

        update(self, tree, event, layout, cursor, shell);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        let content_interaction = self.content.as_widget().mouse_interaction(
            &tree.children[0],
            layout,
            cursor,
            viewport,
            renderer,
        );

        match (self.interaction, content_interaction) {
            (Some(interaction), mouse::Interaction::None)
                if cursor.is_over(layout.bounds()) =>
            {
                interaction
            }
            _ => content_interaction,
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        renderer_style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.content.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            renderer_style,
            layout,
            cursor,
            viewport,
        );
    }
    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            layout,
            renderer,
            viewport,
            translation,
        )
    }
    fn drag_destinations(
        &self,
        state: &Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        dnd_rectangles: &mut crate::core::clipboard::DndDestinationRectangles,
    ) {
        if let Some(state) = state.children.first() {
            self.content.as_widget().drag_destinations(
                state,
                layout,
                renderer,
                dnd_rectangles,
            );
        }
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(
        &self,
        layout: Layout<'_>,
        state: &Tree,
        cursor: mouse::Cursor,
    ) -> iced_accessibility::A11yTree {
        use iced_accessibility::accesskit::{Action, Node, Rect, Role};
        use iced_accessibility::{A11yNode, A11yTree};

        let Some(state) = state.children.first() else {
            return A11yTree::unsaid();
        };
        let inside = self.content.as_widget().a11y_nodes(layout, state, cursor);
        if !self.answers_a_click() {
            return inside;
        }
        // lume: it is a button, called by the words in it. Around others that
        // are used it is what they are on (a card, a dialog that keeps the
        // clicks on it), and all the words there are no name for it.
        let is_around_others = inside
            .root()
            .iter()
            .chain(inside.children())
            .any(|n| {
                let n = n.node();
                n.supports_action(Action::Click)
                    || n.supports_action(Action::Focus)
                    || n.is_disabled()
                    || n.toggled().is_some()
                    || n.role() == Role::Slider
            });
        let b = layout.bounds();
        let mut node = Node::new(if is_around_others {
            Role::Group
        } else {
            Role::Button
        });
        node.add_action(Action::Click);
        node.set_bounds(Rect::new(
            f64::from(b.x),
            f64::from(b.y),
            f64::from(b.x + b.width),
            f64::from(b.y + b.height),
        ));
        A11yTree::node_with_child_tree(
            A11yNode::new(node, self.id.clone()),
            inside,
        )
    }

    /// lume: all of it. It keeps every press of the left button, also when it
    /// is there only to know that the pointer is.
    #[cfg(feature = "a11y")]
    fn a11y_covers(
        &self,
        layout: Layout<'_>,
        _state: &Tree,
        out: &mut Vec<iced_accessibility::Over>,
    ) {
        let b = layout.bounds();
        out.push(iced_accessibility::Over::new(
            b.x,
            b.y,
            b.width,
            b.height,
            iced_accessibility::Cover::Taken,
        ));
    }

    #[cfg(feature = "a11y")]
    fn id(&self) -> Option<crate::core::widget::Id> {
        Some(self.id.clone())
    }

    #[cfg(feature = "a11y")]
    fn set_id(&mut self, id: crate::core::widget::Id) {
        self.id = id;
    }
}

impl<'a, Message, Theme, Renderer> From<MouseArea<'a, Message, Theme, Renderer>>
    for Element<'a, Message, Theme, Renderer>
where
    Message: 'a + Clone,
    Theme: 'a,
    Renderer: 'a + renderer::Renderer,
{
    fn from(
        area: MouseArea<'a, Message, Theme, Renderer>,
    ) -> Element<'a, Message, Theme, Renderer> {
        Element::new(area)
    }
}

/// Processes the given [`Event`] and updates the [`State`] of an [`MouseArea`]
/// accordingly.
fn update<Message: Clone, Theme, Renderer>(
    widget: &mut MouseArea<'_, Message, Theme, Renderer>,
    tree: &mut Tree,
    event: &Event,
    layout: Layout<'_>,
    cursor: mouse::Cursor,
    shell: &mut Shell<'_, Message>,
) {
    let state: &mut State = tree.state.downcast_mut();
    let cursor_position = cursor.position();

    if cursor_position.is_none() {
        state.drag_initiated = None;
        // lume: the pointer left the surface. Without this the area stays
        // hovered until it comes back. Only on CursorLeft: under an overlay
        // the cursor has no position either, and a tooltip opened by this
        // very hover would close, reopen and blink.
        if state.is_hovered
            && matches!(event, Event::Mouse(mouse::Event::CursorLeft))
        {
            state.is_hovered = false;
            state.is_out_of_bounds = true;
            state.cursor_position = None;
            if let Some(message) = widget.on_exit.as_ref() {
                shell.publish(message.clone());
            }
        }
        return;
    }

    if let Event::Mouse(mouse::Event::CursorMoved { .. })
    | Event::Touch(touch::Event::FingerMoved { .. })
    | Event::Mouse(mouse::Event::CursorLeft)
    | Event::Touch(touch::Event::FingerLost { .. }) = event
    {
        let was_hovered = state.is_hovered;
        let bounds = layout.bounds();

        state.is_hovered = cursor.is_over(bounds);
        state.cursor_position = cursor_position;
        state.bounds = bounds;

        match (
            widget.on_enter.as_ref(),
            widget.on_move.as_ref(),
            widget.on_exit.as_ref(),
        ) {
            (Some(on_enter), _, _) if state.is_hovered && !was_hovered => {
                shell.publish(on_enter.clone());
            }
            (_, Some(on_move), _) if state.is_hovered => {
                if let Some(position) = cursor.position_in(layout.bounds()) {
                    shell.publish(on_move(position));
                }
            }
            (_, _, Some(on_exit)) if !state.is_hovered && was_hovered => {
                shell.publish(on_exit.clone());
            }
            _ => {}
        }
    }

    if !cursor.is_over(layout.bounds()) {
        if !state.is_out_of_bounds
            && widget
                .on_enter
                .as_ref()
                .or(widget.on_exit.as_ref())
                .is_some()
        {
            if let Event::Mouse(mouse::Event::CursorMoved { .. }) = event {
                state.is_out_of_bounds = true;
                if let Some(message) = widget.on_exit.as_ref() {
                    shell.publish(message.clone());
                }
                return;
            }
        }

        return;
    }

    if let Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
    | Event::Touch(touch::Event::FingerPressed { .. }) = event
    {
        if let Some(position) = cursor_position {
            let new_click = mouse::Click::new(
                position,
                mouse::Button::Left,
                state.last_press,
            );
            if new_click.kind() == mouse::click::Kind::Double
                && let Some(double_press) = widget.on_double_press.as_ref()
            {
                state.drag_initiated = None;
                shell.publish(double_press.clone());
                shell.capture_event();
                state.last_press = Some(new_click);
                return;
            } else if let Some(on_press_message) = widget.on_press.as_ref() {
                shell.publish(on_press_message.clone());
            }

            state.last_press = Some(new_click);

            // Even if this is not a double click, but the press is nevertheless
            // processed by us and should not be popup to parent widgets.
            shell.capture_event();
        }
    }

    if let Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
    | Event::Touch(touch::Event::FingerLifted { .. }) = event
    {
        state.drag_initiated = None;
        if let Some(position) = cursor_position {
            let new_click = mouse::Click::new(
                position,
                mouse::Button::Left,
                state.previous_click,
            );
            if new_click.kind() == mouse::click::Kind::Double
                && let Some(double_press) = widget.on_double_click.as_ref()
            {
                shell.publish(double_press.clone());
                shell.capture_event();
                state.previous_click = Some(new_click);
                return;
            } else if let Some(on_press_message) = widget.on_release.as_ref() {
                shell.publish(on_press_message.clone());
            }

            state.previous_click = Some(new_click);

            // Even if this is not a double click, but the press is nevertheless
            // processed by us and should not be popup to parent widgets.
            shell.capture_event();
        }
    }

    match event {
        Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Right)) => {
            if let Some(message) = widget.on_right_release.as_ref() {
                shell.publish(message.clone());
            }
        }
        Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)) => {
            if let Some(message) = widget.on_right_press.as_ref() {
                shell.publish(message.clone());
            }
        }
        Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Middle)) => {
            if let Some(message) = widget.on_middle_press.as_ref() {
                shell.publish(message.clone());
                shell.capture_event();
            }
        }
        Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Middle)) => {
            if let Some(message) = widget.on_middle_release.as_ref() {
                shell.publish(message.clone());
            }
        }
        Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
            if let Some(on_scroll) = widget.on_scroll.as_ref() {
                shell.publish(on_scroll(*delta));
                shell.capture_event();
            }
        }
        _ => {}
    };

    if let Some(on_scroll) = widget.on_scroll.as_ref() {
        if let Event::Mouse(mouse::Event::WheelScrolled { delta }) = event {
            shell.publish(on_scroll(*delta));
            shell.capture_event();

            return;
        }
    }

    if let Some(message) = widget.on_enter.as_ref().or(widget.on_exit.as_ref())
    {
        if let Event::Mouse(mouse::Event::CursorMoved { .. }) = event {
            if state.is_out_of_bounds {
                state.is_out_of_bounds = false;
                if widget.on_enter.is_some() {
                    shell.publish(message.clone());
                }
                shell.capture_event();

                return;
            }
        }
    }

    if state.drag_initiated.is_none() && widget.on_drag.is_some() {
        if let Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
        | Event::Touch(touch::Event::FingerPressed { .. }) = event
        {
            state.drag_initiated = cursor.position();
        }
    } else if let Some((message, drag_source)) =
        widget.on_drag.as_ref().zip(state.drag_initiated)
    {
        if let Some(position) = cursor.position() {
            if position.distance(drag_source) > 1.0 {
                state.drag_initiated = None;
                shell.publish(message.clone());

                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::Point;

    #[derive(Debug, Clone, PartialEq)]
    enum Msg {
        Enter,
        Exit,
    }

    fn run(steps: &[(mouse::Event, mouse::Cursor)]) -> Vec<Msg> {
        let mut area: MouseArea<'_, Msg, (), ()> =
            MouseArea::new(crate::Space::new())
                .on_enter(Msg::Enter)
                .on_exit(Msg::Exit);
        let mut tree = Tree::new(&area as &dyn Widget<Msg, (), ()>);
        let node = layout::Node::new(Size::new(100.0, 40.0));
        let mut messages = Vec::new();
        for (event, cursor) in steps {
            let mut shell = Shell::new(&mut messages);
            update(
                &mut area,
                &mut tree,
                &Event::Mouse(*event),
                Layout::new(&node),
                *cursor,
                &mut shell,
            );
        }
        // An entry is published twice (by both blocks of `update`).
        messages.dedup_by(|b, a| *a == Msg::Enter && a == b);
        messages
    }

    fn moved(x: f32, y: f32) -> (mouse::Event, mouse::Cursor) {
        let position = Point::new(x, y);
        (
            mouse::Event::CursorMoved { position },
            mouse::Cursor::Available(position),
        )
    }

    const LEFT: (mouse::Event, mouse::Cursor) =
        (mouse::Event::CursorLeft, mouse::Cursor::Unavailable);

    #[test]
    fn leaving_the_surface_publishes_one_exit() {
        assert_eq!(
            run(&[moved(10.0, 10.0), LEFT, LEFT]),
            [Msg::Enter, Msg::Exit]
        );
    }

    #[test]
    fn coming_back_enters_again() {
        assert_eq!(
            run(&[moved(10.0, 10.0), LEFT, moved(20.0, 10.0), LEFT]),
            [Msg::Enter, Msg::Exit, Msg::Enter, Msg::Exit]
        );
    }

    #[test]
    fn an_overlay_above_is_no_exit() {
        let over = Point::new(10.0, 10.0);
        let covered = (
            mouse::Event::CursorMoved { position: over },
            mouse::Cursor::Levitating(over),
        );
        assert_eq!(run(&[moved(10.0, 10.0), covered]), [Msg::Enter]);
    }

    #[test]
    fn a_pointer_that_was_never_over_publishes_nothing() {
        assert_eq!(run(&[LEFT]), []);
    }
}
