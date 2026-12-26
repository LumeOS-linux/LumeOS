//! The window's traffic lights, drawn by the app (F7's, from Files): close,
//! minimize and zoom as macOS Tahoe has them, 14 across and 23 apart. Where
//! they sit is the frame's: in a [`crate::unified_toolbar`]
//! (`Toolbar::lights_view`) the first one's centre is 26 × 26 from the
//! window's corner; in [`crate::header_bar_framed`] (Viewer, Edit, Calc,
//! Player, Monitor), Files' sidebar and the compositor's own title bar it is
//! 16 from the left edge. On lume-comp every LumeOS app draws its own frame
//! (client-side decorations); on Hyprland the class needs
//! `hyprbars:no_bar` (hypr/config/hyprbars.lua) so hyprbars draws none.
//!
//! Glyphs (×, −, the zoom's arrows: SF Symbols) show on all three while the
//! pointer is over the group; an inactive window's lights are grey until
//! hovered. The app keeps a [`State`], feeds it [`Event`]s (the view's, and
//! its window's focus from [`focus`]) and answers the light pressed:
//!
//! ```ignore
//! Message::Lights(e) => match self.lights.update(e) {
//!     Some(Light::Close) => return cosmic::iced::window::close(id),
//!     Some(Light::Minimize) => lights::minimize(),
//!     Some(Light::Zoom) => lights::zoom(),
//!     None => {}
//! },
//! // subscription: lights::focus().map(|f| Message::Lights(lights::Event::Focus(f)))
//! ```
//!
//! Minimize is Super+M's (`minimize-active.sh`): the window to
//! `special:min<its desktop>`. Zoom is Hyprland's `fullscreen` mode 1, the
//! maximized state, toggled. Both act on the active window, and only when
//! it is this process's (its light was just pressed, but the focus may have
//! moved since): one request over Hyprland's socket, on a thread of its own.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use cosmic::iced::{Alignment, Background, Border, Color, Length, Subscription};
use cosmic::{Element, widget};

use crate::tokens::lights as t;
// The sizes, in `tokens::lights` (and there, every other value drawn here).
pub use t::{CENTRE, PITCH, SIZE};
/// The first light's left edge, from the window's edge.
pub const LEFT: f32 = CENTRE - SIZE / 2.0;
use t::{GLYPH, GLYPH_ALPHA};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Light {
    Close,
    Minimize,
    Zoom,
}

impl Light {
    pub const ALL: [Light; 3] = [Light::Close, Light::Minimize, Light::Zoom];

    /// The light's colour (AppKit's).
    pub fn color(self) -> Color {
        match self {
            Light::Close => t::CLOSE,
            Light::Minimize => t::MINIMIZE,
            Light::Zoom => t::ZOOM,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Light::Close => "Close",
            Light::Minimize => "Minimize",
            Light::Zoom => "Maximize",
        }
    }

    fn symbol(self) -> crate::symbol::Symbol {
        use crate::symbol::sym;
        match self {
            Light::Close => sym::XMARK,
            Light::Minimize => sym::MINUS,
            Light::Zoom => sym::ARROW_UP_LEFT_AND_ARROW_DOWN_RIGHT,
        }
    }
}

/// An inactive window's lights.
pub fn grey(dark: bool) -> Color {
    if dark { t::GREY_DARK } else { t::GREY_LIGHT }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// The pointer entered (true) or left the group.
    Hover(bool),
    /// The window gained (true) or lost the keyboard focus.
    Focus(bool),
    /// A light clicked: pressed and released on it (the release sends it).
    Press(Light),
}

/// What the lights show: the window's focus and the pointer over them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    pub active: bool,
    pub hovered: bool,
}

impl Default for State {
    fn default() -> Self {
        State { active: true, hovered: false }
    }
}

impl State {
    /// Takes an event in; the light pressed, for the app to act on.
    pub fn update(&mut self, event: Event) -> Option<Light> {
        match event {
            Event::Hover(h) => self.hovered = h,
            Event::Focus(f) => {
                self.active = f;
                // Leaving the window, the pointer left the lights too.
                if !f {
                    self.hovered = false;
                }
            }
            Event::Press(light) => return Some(light),
        }
        None
    }

    fn fill(self, light: Light, dark: bool) -> Color {
        if self.active || self.hovered { light.color() } else { grey(dark) }
    }
}

/// The window's focus, from iced's window events.
pub fn focus() -> Subscription<bool> {
    use cosmic::iced::{event, window};
    event::listen_with(|e, _, _| match e {
        cosmic::iced::Event::Window(window::Event::Focused) => Some(true),
        cosmic::iced::Event::Window(window::Event::Unfocused) => Some(false),
        _ => None,
    })
}

/// The three lights, sized to their row (place them `LEFT` from the
/// window's edge, their centre `CENTRE` from its top).
pub fn view<'a, M: Clone + 'a>(state: State, dark: bool, on: impl Fn(Event) -> M + 'a) -> Element<'a, M> {
    only(&Light::ALL, state, dark, on)
}

/// Just these of them, for a window that has no use for the others.
pub fn only<'a, M: Clone + 'a>(
    lights: &[Light],
    state: State,
    dark: bool,
    on: impl Fn(Event) -> M + 'a,
) -> Element<'a, M> {
    let edge = Color { a: t::EDGE, ..Color::BLACK };
    let lights: Vec<Element<'a, M>> = lights
        .iter()
        .map(|&light| {
            let fill = state.fill(light, dark);
            let glyph: Element<'a, M> = if state.hovered {
                crate::symbol::symbol(light.symbol(), GLYPH, cosmic::iced::font::Weight::Bold)
                    .class(cosmic::style::Text::Color(Color { a: GLYPH_ALPHA, ..Color::BLACK }))
                    .into()
            } else {
                widget::Space::new().into()
            };
            let dot = widget::container(glyph).center(SIZE).class(cosmic::style::Container::Custom(Box::new(
                move |_| cosmic::iced::widget::container::Style {
                    background: Some(Background::Color(fill)),
                    border: Border { radius: (SIZE / 2.0).into(), width: t::EDGE_W, color: edge },
                    ..Default::default()
                },
            )));
            let press = Press {
                content: dot.into(),
                on_release: on(Event::Press(light)),
                #[cfg(feature = "a11y")]
                id: widget::Id::unique(),
            };
            crate::told::called(light.name(), Element::new(press))
        })
        .collect();
    let row = widget::row::with_children(lights).spacing(PITCH - SIZE).align_y(Alignment::Center);
    widget::mouse_area(widget::container(row).width(Length::Shrink))
        .on_enter(on(Event::Hover(true)))
        .on_exit(on(Event::Hover(false)))
        .into()
}

/// A press and a release on the same light, as a button has them and as the
/// compositor's own lights and the window menu's `⌄` do: the release, not
/// the press, acts. On a window without the focus, the compositor moves the
/// focus to it on the release; the light's request (`minimize_focused`,
/// `toggle_maximize_focused`) then reaches this window, not the one that had
/// the focus at the press.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Click {
    pressed: bool,
}

impl Click {
    /// A press, on the light (`over`) or elsewhere: whether it is the light's.
    fn press(&mut self, over: bool) -> bool {
        self.pressed = over;
        over
    }

    /// The release: whether the light acts (it was pressed there too).
    fn release(&mut self, over: bool) -> bool {
        std::mem::take(&mut self.pressed) && over
    }

    /// The gesture ended with no release here: the pointer left the window
    /// or the touch was lost. A later release must not act.
    fn cancel(&mut self) {
        self.pressed = false;
    }
}

/// What an input event is to a light. A touch counts as the left button, as
/// it does for `mouse_area` (iced puts the finger's position in the cursor).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Input {
    Press,
    Release,
    Cancel,
}

fn input(event: &cosmic::iced::Event) -> Option<Input> {
    use cosmic::iced::{Event, mouse, touch};
    match event {
        Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
        | Event::Touch(touch::Event::FingerPressed { .. }) => Some(Input::Press),
        Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
        | Event::Touch(touch::Event::FingerLifted { .. }) => Some(Input::Release),
        Event::Mouse(mouse::Event::CursorLeft) | Event::Touch(touch::Event::FingerLost { .. }) => {
            Some(Input::Cancel)
        }
        _ => None,
    }
}

/// One light: its dot, `on_release` for a [`Click`] on it.
struct Press<'a, M> {
    content: Element<'a, M>,
    on_release: M,
    #[cfg(feature = "a11y")]
    id: widget::Id,
}

mod press {
    use super::{Click, Input, Press, input};
    use cosmic::iced::advanced::layout::{self, Layout};
    use cosmic::iced::advanced::widget::{Operation, Tree, Widget, tree};
    use cosmic::iced::advanced::{Clipboard, Shell, mouse, renderer};
    use cosmic::iced::{Event, Length, Rectangle, Size};

    impl<M: Clone> Widget<M, cosmic::Theme, cosmic::Renderer> for Press<'_, M> {
        fn tag(&self) -> tree::Tag {
            tree::Tag::of::<Click>()
        }
        fn state(&self) -> tree::State {
            tree::State::new(Click::default())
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
            #[cfg(feature = "a11y")]
            if let Event::A11y(id, asked) = event
                && cosmic::iced_accessibility::IdEq::eq(&self.id, id)
            {
                if asked.action == cosmic::iced_accessibility::accesskit::Action::Click {
                    shell.publish(self.on_release.clone());
                }
                shell.capture_event();
                return;
            }
            let click = tree.state.downcast_mut::<Click>();
            let over = cursor.is_over(layout.bounds());
            match input(event) {
                Some(Input::Press) => {
                    // The press is the light's: the strip under it must not drag.
                    if click.press(over) {
                        shell.capture_event();
                    }
                }
                Some(Input::Release) => {
                    if click.release(over) {
                        shell.capture_event();
                        shell.publish(self.on_release.clone());
                    }
                }
                Some(Input::Cancel) => click.cancel(),
                None => {}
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
        #[cfg(feature = "a11y")]
        fn a11y_nodes(&self, layout: Layout<'_>, _tree: &Tree, _cursor: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
            use cosmic::iced_accessibility::accesskit::{Action, Node, Rect, Role};
            let b = layout.bounds();
            let mut node = Node::new(Role::Button);
            node.add_action(Action::Click);
            node.set_bounds(Rect::new(b.x.into(), b.y.into(), (b.x + b.width).into(), (b.y + b.height).into()));
            cosmic::iced_accessibility::A11yTree::leaf(node, self.id.clone())
        }
        #[cfg(feature = "a11y")]
        fn a11y_covers(&self, layout: Layout<'_>, _tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
            let b = layout.bounds();
            out.push(cosmic::iced_accessibility::Over::new(b.x, b.y, b.width, b.height, cosmic::iced_accessibility::Cover::Taken));
        }
    }
}

/// Super+M's minimize: on `lume-comp` sends `minimize_focused`; on Hyprland runs
/// `MinimizeWindow` (Genie GPU animation via `lume-winanim` when available, else
/// silent move to `special:min<its desktop>`).
pub fn minimize() {
    if let Some(sock) = lume_comp_socket() {
        dispatch_lume_comp(sock, "minimize_focused");
        return;
    }
    on_own_window(|w| {
        w.desktop.map(|ws| {
            format!(
                "function() if MinimizeWindow then MinimizeWindow() else hl.dispatch(hl.dsp.window.move({{workspace='special:min{ws}', follow=false}})) end end"
            )
        })
    });
}

/// The zoom light: on `lume-comp` sends `toggle_maximize_focused`; on Hyprland
/// runs Elastic maximize (`MaximizeToggle`) when defined, else Hyprland's maximized toggle.
pub fn zoom() {
    if let Some(sock) = lume_comp_socket() {
        dispatch_lume_comp(sock, "toggle_maximize_focused");
        return;
    }
    on_own_window(|_| {
        Some(
            "function() if MaximizeToggle then MaximizeToggle() else hl.dispatch(hl.dsp.window.fullscreen({ mode = 1 })) end end".into(),
        )
    });
}

fn resize_payload(width: f32, height: f32) -> String {
    let (width, height) = (width.round() as i32, height.round() as i32);
    format!("{{\"op\":\"action\",\"action\":{{\"type\":\"resize_own\",\"width\":{width},\"height\":{height}}}}}\n")
}

/// What [`resize`] came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resize {
    /// The size is on its way.
    Given,
    /// The window stays as it is.
    Kept,
    /// Not `lume-comp`: the window can size itself.
    Elsewhere,
}

/// The app's own window (`lume-comp` knows it by the process that asks), `width` by `height`: on
/// `lume-comp`, whose floating windows are told they are tiled and so cannot
/// size themselves (winit refuses). Waits for its answer (not for the UI
/// thread).
pub fn resize(width: f32, height: f32) -> Resize {
    let Some(sock) = lume_comp_socket() else { return Resize::Elsewhere };
    match send_lume_comp(&sock, &resize_payload(width, height)) {
        Ok(()) => Resize::Given,
        Err(err) => {
            log::info!("lume-comp left the window as it is: {err}");
            Resize::Kept
        }
    }
}

/// Whether the compositor is `lume-comp`.
pub(crate) fn on_lume_comp() -> bool {
    lume_comp_socket().is_some()
}

/// The window-menu chevron (matching hyprbars' `⌄` button): on `lume-comp` sends
/// `open_window_menu`; on Hyprland opens `lume-bar`'s WindowMenu under the pointer.
pub fn window_menu() {
    if let Some(sock) = lume_comp_socket() {
        dispatch_lume_comp(sock, "open_window_menu");
        return;
    }
    on_own_window(|_| Some(r#"hl.dsp.global("lume:window-menu")"#.into()));
}

/// Top-right window-menu chevron (`⌄`) for native-header apps (`hyprbars:no_bar`),
/// matching the hyprbars chevron's color and opening the same WindowMenu.
pub fn window_menu_button<'a, M: Clone + 'a>(dark: bool, on_press: M) -> Element<'a, M> {
    let rest_fg = if dark { Color::from_rgb8(0xc7, 0xc7, 0xcc) } else { Color::from_rgb8(0x6e, 0x6e, 0x73) };
    let hover_fg = if dark { Color::WHITE } else { Color::from_rgb8(0x1d, 0x1d, 0x1f) };
    let hover_bg = if dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.10)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.07)
    };
    let pressed_bg = if dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.16)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.12)
    };
    let glyph = crate::symbol::symbol(crate::symbol::sym::CHEVRON_DOWN, 8.5, cosmic::iced::font::Weight::Medium);
    let content = widget::container(glyph)
        .width(crate::framed::WINDOW_MENU_W)
        .height(crate::framed::WINDOW_MENU_W)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center);
    let button = widget::button::custom(content)
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| {
                let mut s = widget::button::Style::new();
                s.text_color = Some(rest_fg);
                s.icon_color = Some(rest_fg);
                s.border_radius = 6.0.into();
                s
            }),
            disabled: Box::new(move |_| {
                let mut s = widget::button::Style::new();
                s.text_color = Some(rest_fg);
                s.icon_color = Some(rest_fg);
                s
            }),
            hovered: Box::new(move |_, _| {
                let mut s = widget::button::Style::new();
                s.background = Some(Background::Color(hover_bg));
                s.text_color = Some(hover_fg);
                s.icon_color = Some(hover_fg);
                s.border_radius = 6.0.into();
                s
            }),
            pressed: Box::new(move |_, _| {
                let mut s = widget::button::Style::new();
                s.background = Some(Background::Color(pressed_bg));
                s.text_color = Some(hover_fg);
                s.icon_color = Some(hover_fg);
                s.border_radius = 6.0.into();
                s
            }),
        })
        .on_press(on_press);
    crate::told::called("Window menu", button)
}

/// The active window, as `activewindow` gives it.
#[derive(Debug, PartialEq, Eq)]
struct Active {
    pid: Option<u32>,
    /// Its desktop; none in a special workspace (a negative id).
    desktop: Option<i32>,
}

fn field<'s>(answer: &'s str, key: &str) -> Option<&'s str> {
    answer.lines().map(str::trim).find_map(|l| l.strip_prefix(key)?.strip_prefix(':')).map(str::trim)
}

fn parse_active(answer: &str) -> Active {
    let pid = field(answer, "pid").and_then(|v| v.parse().ok());
    let desktop = field(answer, "workspace")
        .and_then(|v| v.split_whitespace().next()?.parse::<i32>().ok())
        .filter(|&id| id >= 1);
    Active { pid, desktop }
}

/// `dispatch` what `what` makes of the active window, if it is ours.
fn on_own_window(what: impl FnOnce(&Active) -> Option<String> + Send + 'static) {
    std::thread::spawn(move || {
        let active = match hypr("activewindow") {
            Ok(a) => parse_active(&a),
            Err(err) => return log::warn!("hyprland: {err}"),
        };
        if active.pid != Some(std::process::id()) {
            return log::info!("lights: the active window is not this app's; nothing done");
        }
        if let Some(expr) = what(&active)
            && let Err(err) = hypr(&format!("dispatch {expr}"))
        {
            log::warn!("hyprland dispatch failed: {err}");
        }
    });
}

const LUME_COMP_IO_TIMEOUT: Duration = Duration::from_millis(300);

/// Locates the `lume-comp` IPC Unix socket when running under `lume-comp`:
/// 1. `LUME_COMP_SOCK` or `LUME_COMP_SOCKET` if set and existing.
/// 2. `None` if `HYPRLAND_INSTANCE_SIGNATURE` is set and non-empty.
/// 3. `$XDG_RUNTIME_DIR/lume-comp.sock` if it exists.
pub(crate) fn lume_comp_socket() -> Option<PathBuf> {
    let sock = std::env::var("LUME_COMP_SOCK").ok();
    let sock_alt = std::env::var("LUME_COMP_SOCKET").ok();
    let hypr_sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok();
    let runtime_dir = std::env::var("XDG_RUNTIME_DIR").ok();
    lume_comp_socket_with(
        sock.as_deref(),
        sock_alt.as_deref(),
        hypr_sig.as_deref(),
        runtime_dir.as_deref(),
    )
}

fn lume_comp_socket_with(
    lume_sock: Option<&str>,
    lume_socket: Option<&str>,
    hypr_sig: Option<&str>,
    runtime_dir: Option<&str>,
) -> Option<PathBuf> {
    for explicit in [lume_sock, lume_socket].into_iter().flatten() {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            let path = PathBuf::from(trimmed);
            if path.exists() {
                return Some(path);
            }
        }
    }
    if hypr_sig.map(str::trim).is_some_and(|s| !s.is_empty()) {
        return None;
    }
    let rt = runtime_dir
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("/tmp");
    let default_sock = PathBuf::from(rt).join("lume-comp.sock");
    default_sock.exists().then_some(default_sock)
}

fn lume_comp_action_payload(action_type: &str) -> String {
    format!("{{\"op\":\"action\",\"action\":{{\"type\":\"{action_type}\"}}}}\n")
}

fn send_lume_comp_action_at(path: &Path, action_type: &str) -> std::io::Result<()> {
    send_lume_comp(path, &lume_comp_action_payload(action_type))
}

fn send_lume_comp(path: &Path, payload: &str) -> std::io::Result<()> {
    let mut stream = UnixStream::connect(path)?;
    stream.set_read_timeout(Some(LUME_COMP_IO_TIMEOUT))?;
    stream.set_write_timeout(Some(LUME_COMP_IO_TIMEOUT))?;
    stream.write_all(payload.as_bytes())?;
    stream.flush()?;

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let n = reader.read_line(&mut line)?;
    if n == 0 {
        return Ok(());
    }
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim())
        && v.get("ok").and_then(serde_json::Value::as_bool) == Some(false)
    {
        let msg = v.get("error").and_then(serde_json::Value::as_str).unwrap_or("unknown error");
        return Err(std::io::Error::other(msg.to_string()));
    }
    Ok(())
}

fn dispatch_lume_comp(sock: PathBuf, action_type: &'static str) {
    std::thread::spawn(move || {
        if let Err(err) = send_lume_comp_action_at(&sock, action_type) {
            log::warn!("lume-comp action `{action_type}` failed: {err}");
        }
    });
}

/// One request over Hyprland's socket, and its answer.
fn hypr(req: &str) -> std::io::Result<String> {
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
    let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").unwrap_or_default();
    let mut s = UnixStream::connect(format!("{runtime}/hypr/{sig}/.socket.sock"))?;
    s.write_all(req.as_bytes())?;
    let mut out = String::new();
    s.read_to_string(&mut out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_light_acts_on_the_release_of_a_press_on_it() {
        let mut c = Click::default();
        // The press alone does nothing yet: the compositor moves the focus
        // only on the release, so a request now would reach another window.
        assert!(c.press(true));
        assert!(c.release(true));
        // Pressed on the light, released off it: nothing (as a button).
        assert!(c.press(true));
        assert!(!c.release(false));
        // Pressed elsewhere (a drag from the strip), released on it: nothing,
        // and the press is not taken from the strip.
        assert!(!c.press(false));
        assert!(!c.release(true));
        // A release with no press before it: nothing.
        assert!(!Click::default().release(true));
        // One click acts once.
        c.press(true);
        assert!(c.release(true));
        assert!(!c.release(true));
    }

    #[test]
    fn a_touch_is_a_press_and_leaving_ends_it() {
        use cosmic::iced::{Event, Point, mouse, touch};
        let id = touch::Finger(0);
        let at = Point::ORIGIN;
        // A finger presses and lifts as the left button does.
        assert_eq!(input(&Event::Touch(touch::Event::FingerPressed { id, position: at })), Some(Input::Press));
        assert_eq!(input(&Event::Touch(touch::Event::FingerLifted { id, position: at })), Some(Input::Release));
        assert_eq!(input(&Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))), Some(Input::Press));
        assert_eq!(input(&Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))), Some(Input::Release));
        // Other buttons and a moving finger are not the light's.
        assert_eq!(input(&Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right))), None);
        assert_eq!(input(&Event::Touch(touch::Event::FingerMoved { id, position: at })), None);
        // The pointer leaving the window, or a lost touch, ends the press:
        // a release after it, back on the light, does not act.
        for end in [Event::Mouse(mouse::Event::CursorLeft), Event::Touch(touch::Event::FingerLost { id, position: at })] {
            assert_eq!(input(&end), Some(Input::Cancel));
            let mut c = Click::default();
            assert!(c.press(true));
            c.cancel();
            assert!(!c.release(true));
        }
    }

    #[test]
    fn the_active_window_is_read_off_activewindow() {
        let a = "Window 55d1c0 -> Files:\n\tmapped: 1\n\tworkspace: 3 (3)\n\tfloating: 0\n\tpid: 4242\n\txwayland: 0\n";
        assert_eq!(parse_active(a), Active { pid: Some(4242), desktop: Some(3) });
        let special = "Window 1 -> x:\n\tworkspace: -98 (special:min3)\n\tpid: 7\n";
        assert_eq!(parse_active(special), Active { pid: Some(7), desktop: None });
        assert_eq!(parse_active("Invalid"), Active { pid: None, desktop: None });
    }

    #[test]
    fn grey_when_inactive_until_hovered() {
        let mut s = State::default();
        assert_eq!(s.fill(Light::Close, false), Light::Close.color());
        assert_eq!(s.update(Event::Hover(true)), None);
        assert_eq!(s.update(Event::Focus(false)), None);
        assert!(!s.hovered, "leaving the window, the hover goes too");
        assert_eq!(s.fill(Light::Zoom, true), grey(true));
        s.update(Event::Hover(true));
        assert_eq!(s.fill(Light::Zoom, true), Light::Zoom.color());
        assert_eq!(s.update(Event::Press(Light::Minimize)), Some(Light::Minimize));
    }

    #[test]
    fn the_lights_sit_where_hyprbars_put_them() {
        assert_eq!(LEFT, 19.0);
        assert_eq!(LEFT + 2.0 * PITCH + SIZE, crate::unified::LIGHTS_END);
    }

    #[test]
    fn lume_comp_socket_detection_and_wire_actions() {
        use std::os::unix::net::UnixListener;

        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("lume-ui-lights-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("lume-comp.sock");
        let custom = dir.join("custom.sock");
        std::fs::write(&custom, b"").unwrap();
        let listener = UnixListener::bind(&sock).unwrap();

        // Precedence checks
        assert_eq!(
            lume_comp_socket_with(custom.to_str(), None, Some("hypr-sig"), dir.to_str()),
            Some(custom.clone())
        );
        assert_eq!(
            lume_comp_socket_with(None, custom.to_str(), Some("hypr-sig"), dir.to_str()),
            Some(custom.clone())
        );
        assert_eq!(
            lume_comp_socket_with(None, None, Some("hypr-sig"), dir.to_str()),
            None
        );
        assert_eq!(
            lume_comp_socket_with(None, None, None, dir.to_str()),
            Some(sock.clone())
        );

        // Wire JSON payloads
        assert_eq!(
            lume_comp_action_payload("open_window_menu"),
            "{\"op\":\"action\",\"action\":{\"type\":\"open_window_menu\"}}\n"
        );
        assert_eq!(
            lume_comp_action_payload("minimize_focused"),
            "{\"op\":\"action\",\"action\":{\"type\":\"minimize_focused\"}}\n"
        );
        assert_eq!(
            lume_comp_action_payload("toggle_maximize_focused"),
            "{\"op\":\"action\",\"action\":{\"type\":\"toggle_maximize_focused\"}}\n"
        );
        assert_eq!(
            resize_payload(620.0, 540.0),
            "{\"op\":\"action\",\"action\":{\"type\":\"resize_own\",\"width\":620,\"height\":540}}\n"
        );

        // Live Unix socket roundtrip for all three actions + error propagation
        let srv = std::thread::spawn(move || {
            let mut received = Vec::new();
            for i in 0..4 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                received.push(line);
                let resp = if i < 3 {
                    "{\"ok\":true}\n"
                } else {
                    "{\"ok\":false,\"error\":\"no focused window\"}\n"
                };
                stream.write_all(resp.as_bytes()).unwrap();
            }
            received
        });

        send_lume_comp_action_at(&sock, "open_window_menu").unwrap();
        send_lume_comp_action_at(&sock, "minimize_focused").unwrap();
        send_lume_comp_action_at(&sock, "toggle_maximize_focused").unwrap();
        let err = send_lume_comp_action_at(&sock, "open_window_menu").unwrap_err();
        assert!(err.to_string().contains("no focused window"), "got: {err}");

        let got = srv.join().unwrap();
        assert_eq!(
            got,
            vec![
                "{\"op\":\"action\",\"action\":{\"type\":\"open_window_menu\"}}\n",
                "{\"op\":\"action\",\"action\":{\"type\":\"minimize_focused\"}}\n",
                "{\"op\":\"action\",\"action\":{\"type\":\"toggle_maximize_focused\"}}\n",
                "{\"op\":\"action\",\"action\":{\"type\":\"open_window_menu\"}}\n",
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
