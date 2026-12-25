//! The same in the new look, on the sheets and buttons of lume_ui. Nothing
//! here decides what is said, nor what a button does: that is `view`'s, the
//! same in both looks.

use std::time::Duration;

use cosmic::iced::{Alignment, Background, Border, Color, Length, Padding, Point, Rectangle, Size};
use cosmic::widget::{self, container, mouse_area};
use cosmic::{Apply, Element};
use lume_ui::palette::Palette;
use lume_ui::shell::button::{Kind, Size as Tall, button};
use lume_ui::shell::sheet::sheet;
use lume_ui::shell::window::reach;
use lume_ui::shell::{field, focus, stop};
use lume_ui::text::{self as ui_text, Style};
use lume_ui::{appear, tokens};

use crate::view::{self, ICON, Notice, Press, Tool, Unlock, Who};

/// Whether the new look is on. The one place that asks, and it goes with the
/// old one.
pub fn on() -> bool {
    tokens::now().nevoa()
}

/// The buttons under a notice, and what is between it and the window's sides.
const BLOCK_W: f32 = 300.0;
const SIDE: f32 = 16.0;
const TITLE_GAP: f32 = 24.0;
const TEXT_GAP: f32 = 6.0;
/// Two lines, so that the buttons are where they were with one.
const TEXT_H: f32 = 36.0;
/// The longest name that leaves all of a text in them, in letters.
const NAME_MOST: usize = 26;
const BUTTONS_GAP: f32 = 20.0;
/// Where the phone's PIN or password is typed.
pub static SECRET: std::sync::LazyLock<widget::Id> = std::sync::LazyLock::new(|| widget::Id::new("mirror-secret"));
const BUTTON_GAP: f32 = 8.0;
/// How much of the ring is seen under what is in it.
const RING: f32 = 0.3;

/// A capsule's edge to its buttons, and the line between two groups of them.
const PAD: f32 = 5.0;
const RULE: Size = Size::new(1.0, 12.0);
const RULE_GAP: f32 = 4.0;
const GLYPH: f32 = 17.0;

/// `notice`, `alpha` opaque, on [`plate`].
pub fn notice<'a, M: Clone + 'static>(
    notice: Notice,
    who: Who<'a>,
    p: &Palette,
    alpha: f32,
    time: Duration,
    on: impl Fn(Press) -> M + Copy + 'static,
    typed: impl Fn(String) -> M + 'static,
) -> Element<'a, M> {
    let ring = || widget::motion(view::svg(view::icon!("ring"), ICON, p.fg_subtle, 0.0)).opacity(RING).into();
    let drawn = |bytes| view::svg(bytes, ICON, p.fg_subtle, 0.0);
    let icon: Element<'a, M> = match notice {
        Notice::Off(_) => drawn(view::icon!("phone-off")),
        Notice::Locked => drawn(view::icon!("lock")),
        Notice::Guarded => drawn(view::icon!("shield")),
        Notice::Choose => cosmic::iced::widget::stack(vec![ring(), drawn(view::icon!("phone"))]).into(),
        Notice::Connecting => {
            let arc = view::svg(view::icon!("arc"), ICON, p.mark(), view::turned(time));
            cosmic::iced::widget::stack(vec![ring(), drawn(view::icon!("phone")), arc]).into()
        }
    };
    // One that is too long would push the last words out.
    let name = view::short(who.name, NAME_MOST);
    let (title, text) = notice.words(Who { name: &name, ..who });
    let text = last_two_together(text);
    let title = ui_text::text(title, Style::Title2)
        .font(cosmic::iced::Font { weight: Style::Title3.emphasized_weight(), ..Style::Title2.font() })
        .align_x(Alignment::Center)
        .width(Length::Fill)
        .class(cosmic::style::Text::Color(p.fg));
    // Body's, with the room between two lines that a row's has.
    let text = ui_text::text(text, Style::Row)
        .font(Style::Body.font())
        .align_x(Alignment::Center)
        .width(Length::Fill)
        .class(cosmic::style::Text::Color(p.fg_subtle));
    let buttons = notice.buttons(who).into_iter().map(|(label, main, press)| {
        let kind = if main { Kind::Primary } else { Kind::Neutral };
        let can = press != Press::Unlock || who.lock.can_unlock();
        button(label, *p).size(Tall::Large).kind(kind).width(Length::Fill).on_press_maybe(can.then(|| on(press))).view()
    });
    let mut under: Vec<Element<'a, M>> = Vec::with_capacity(4);
    if notice == Notice::Locked {
        let input = widget::text_input("PIN or password", who.lock.typed)
            .id(SECRET.clone())
            .password()
            .on_input(typed)
            .on_submit(move |_| on(Press::Unlock))
            .width(Length::Fill);
        under.push(field::field(input, who.lock.unlock == Unlock::Wrong, *p).into());
    }
    under.extend(buttons);
    let block = widget::column::with_children(vec![
        container(icon).center_x(Length::Fill).into(),
        widget::Space::new().height(TITLE_GAP).into(),
        title.into(),
        widget::Space::new().height(TEXT_GAP).into(),
        container(text).height(TEXT_H).into(),
        widget::Space::new().height(BUTTONS_GAP).into(),
        widget::column::with_children(under).spacing(BUTTON_GAP).into(),
    ])
    .max_width(BLOCK_W)
    .apply(container)
    .padding([0.0, SIDE])
    .center(Length::Fill);
    appear(block, alpha, 0.0, 1.0)
}

/// So that a line that breaks does not leave one word alone in the next.
fn last_two_together(text: String) -> String {
    text.rsplit_once(' ').map(|(start, last)| format!("{start}\u{a0}{last}")).unwrap_or(text)
}

/// What the notices are on, `share` of itself. All of the window, with no
/// corner and no line of its own: those are the compositor's, and two of each
/// would show what is behind between them.
pub fn plate<'a, M: 'a>(look: &Palette, share: f32) -> Element<'a, M> {
    view::fill(Some(view::faded(ground(look), share)), Border::default())
}

/// A page's: solid, however clear the windows are.
fn ground(look: &Palette) -> Color {
    look.window.page
}

/// How high the capsules are.
pub fn bar_h() -> f32 {
    tokens::now().control.height + 2.0 * PAD
}

/// Around the capsules, for their shadow: a card's, for they are a few pixels
/// from the phone, and theirs would fall on it.
pub fn room() -> Padding {
    let t = &tokens::now().sheet;
    Padding {
        top: (t.card_shadow_blur - t.card_shadow_y).max(0.0).ceil(),
        right: t.card_shadow_blur.ceil(),
        bottom: (t.card_shadow_blur + t.card_shadow_y).ceil(),
        left: t.card_shadow_blur.ceil(),
    }
}

/// The capsules over a phone `width` wide, on a surface with [`room`] around
/// them: its size, and where in it the pointer is theirs.
pub fn bar_surface(width: f32) -> (Size, Rectangle) {
    let (room, all) = (room(), Size::new(width, bar_h()));
    let size = Size::new(all.width + room.left + room.right, all.height + room.top + room.bottom);
    (size, Rectangle::new(Point::new(room.left, room.top), all))
}

/// The window's two on the left, the phone's keys on the right. The buttons
/// know by themselves when the pointer is on them.
pub fn bar<'a, M: Clone + 'static>(
    look: &Palette,
    live: bool,
    dark: Option<bool>,
    on: impl Fn(Tool) -> M + Copy + 'a,
) -> Element<'a, M> {
    // On the popups' material, where there is one.
    let p = if look.popup_opacity.is_some() { look.popup_look(look.popup_tone()) } else { *look };
    let capsule = |keys: Vec<Element<'a, M>>, p: Palette| -> Element<'a, M> {
        // Some are as high as the capsule: the room is only at its ends.
        let keys = container(widget::row::with_children(keys).align_y(Alignment::Center)).center_y(bar_h());
        mouse_area(sheet(p, |_| keys).padding([0.0, PAD]).menu().low()).on_press(on(Tool::Grab)).into()
    };
    let t = tokens::now();
    let inked = p.on_sheet();
    let (c, w) = (inked.control, inked.window);
    let own = Veils { hover: c.fill_2, pressed: w.pressed, ink: inked.fg };
    let closes = Veils { hover: w.close_hover, pressed: w.close_pressed, ink: w.on_close };
    let disc =
        Shape { reach: t.window.button, plate: t.window.disc, radius: t.window.disc / 2.0, glyph: t.window.glyph };
    let square =
        Shape { reach: t.control.height, plate: t.control.height, radius: t.control.radius_small, glyph: GLYPH };
    let mut row = vec![
        capsule(
            vec![
                key(view::icon!("minimize"), "Minimize", disc, own, &inked, on(Tool::Minimize)),
                key(view::icon!("close"), "Close", disc, closes, &inked, on(Tool::Close)),
            ],
            p,
        ),
        widget::Space::new().width(Length::Fill).into(),
    ];
    if live {
        let phone = |bytes, name, tool| key(bytes, name, square, own, &inked, on(tool));
        // See-through, as a menu's: a card's is opaque, and over what is behind the glass it is
        // lost or stands out.
        let rule = inked.control.line;
        let rule = container(widget::Space::new().width(RULE.width).height(RULE.height)).class(
            cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(Background::Color(rule)),
                ..Default::default()
            })),
        );
        let mut keys = vec![
            phone(view::icon!("back"), "Back", Tool::Back),
            phone(view::icon!("home"), "Home", Tool::Home),
            phone(view::icon!("recents"), "Recent Apps", Tool::Recents),
            container(rule).padding([0.0, RULE_GAP]).into(),
            phone(view::icon!("rotate"), "Rotate", Tool::Rotate),
        ];
        keys.extend(dark.map(view::panel).map(|(screen, does)| phone(screen, does, Tool::Panel)));
        row.push(capsule(keys, p));
    }
    // Tab is the phone's, or goes by the notice's buttons: never here.
    stop::out(container(widget::row::with_children(row)).padding(room()), &inked)
}

/// A button of a capsule: what of it takes the press, a square, and in the
/// middle of that the plate seen under the pointer, and its glyph.
#[derive(Clone, Copy)]
struct Shape {
    reach: f32,
    plate: f32,
    radius: f32,
    glyph: f32,
}

/// Its plate under the pointer and pressed, and its ink then.
#[derive(Clone, Copy)]
struct Veils {
    hover: Color,
    pressed: Color,
    ink: Color,
}

fn key<'a, M: Clone + 'static>(
    bytes: &'static [u8],
    name: &'static str,
    shape: Shape,
    veils: Veils,
    p: &Palette,
    press: M,
) -> Element<'a, M> {
    let rest = p.fg;
    let style = move |plate: Option<Color>, ink: Color| {
        let mut s = widget::button::Style::new();
        s.background = plate.map(Background::Color);
        s.border_radius = shape.radius.into();
        s.text_color = Some(ink);
        s.icon_color = Some(ink);
        s
    };
    // Its colour is the button's, which changes under the pointer.
    let mut glyph = widget::icon::from_svg_bytes(bytes);
    glyph.symbolic = true;
    let glyph = widget::icon::icon(glyph).size(shape.glyph.round() as u16);
    let plate = widget::button::custom(container(glyph).center(shape.plate))
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| style(None, rest)),
            disabled: Box::new(move |_| style(None, rest)),
            hovered: Box::new(move |_, _| style(Some(veils.hover), veils.ink)),
            pressed: Box::new(move |_, _| style(Some(veils.pressed), veils.ink)),
        })
        .on_press(press);
    // The capsules' surface has no room for a tip.
    reach(focus::named(plate, name, shape.radius, p).no_tip(), shape.reach)
}

#[cfg(test)]
mod tests {
    use cosmic::iced::Limits;
    use cosmic::iced::advanced::Layout;
    use cosmic::iced::advanced::renderer::Headless;
    use cosmic::iced::advanced::widget::operation::{Focusable, Operation};
    use cosmic::iced::advanced::widget::{Id, Tree};

    use super::*;

    #[test]
    fn the_pointer_is_the_capsules_where_they_are_and_not_on_their_shadow() {
        let (size, zone) = bar_surface(374.0);
        let room = room();
        assert_eq!((zone.width, zone.height), (374.0, bar_h()));
        assert_eq!((zone.x + zone.width + room.right, zone.y + zone.height + room.bottom), (size.width, size.height));
    }

    /// Counts what Tab could stop on.
    struct Stops(usize);

    impl Operation for Stops {
        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
            operate(self);
        }

        fn focusable(&mut self, _: Option<&Id>, _: Rectangle, _: &mut dyn Focusable) {
            self.0 += 1;
        }
    }

    /// Each of the seven would be one, as any button is.
    #[test]
    fn tab_has_nowhere_to_stop_on_the_capsules() {
        if !on() {
            return;
        }
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
        let look = Palette::new(true, Color::WHITE, 1.0);
        let mut all: Element<'static, Tool> = bar(&look, true, Some(true), |tool| tool);
        let mut tree = Tree::new(&all);
        tree.diff(&mut all);
        let node = all.as_widget_mut().layout(&mut tree, &renderer, &Limits::new(Size::ZERO, bar_surface(374.0).0));
        let mut stops = Stops(0);
        all.as_widget_mut().operate(&mut tree, Layout::new(&node), &renderer, &mut stops);
        assert_eq!(stops.0, 0);
    }

    /// The lock's notice has a field: all of it is in the narrowest window it is
    /// in. `LUME_PROOF_OUT` leaves it there as it looks, dark and light.
    #[test]
    fn what_unlocks_the_phone_is_typed_in_the_window() {
        use cosmic::iced::advanced::renderer::Headless;
        use cosmic::iced::advanced::{Renderer as _, renderer, widget::Operation};
        struct Fields(Vec<Rectangle>);
        impl Operation for Fields {
            fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
                operate(self);
            }
            fn focusable(&mut self, _: Option<&Id>, at: Rectangle, _: &mut dyn Focusable) {
                self.0.push(at);
            }
        }
        if !on() {
            return;
        }
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let mut paints = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
        let window = Rectangle::with_size(Size::new(265.0, 552.0));
        for (dark, typed, unlock, front) in [(true, "", Unlock::NotAsked, "SubScreenKeyguard"), (false, "", Unlock::Wrong, "")] {
            let look = Palette::new(dark, Color::from_rgb8(0xAB, 0xB1, 0xFF), 1.0);
            let who = Who { name: "Galaxy S22 Ultra", is_kept: false, others: &[], lock: view::Lock { typed, unlock, front } };
            let mut all = notice(Notice::Locked, who, &look, 1.0, Duration::ZERO, |_| 0, |_| 1);
            let mut tree = Tree::new(&all);
            tree.diff(&mut all);
            let node = all.as_widget_mut().layout(&mut tree, &paints, &Limits::new(Size::ZERO, window.size()));
            let mut fields = Fields(Vec::new());
            all.as_widget_mut().operate(&mut tree, Layout::new(&node), &paints, &mut fields);
            assert!(fields.0.len() >= 3, "a field and two buttons: {:?}", fields.0);
            for at in fields.0 {
                let is_in = at.x >= SIDE && at.x + at.width <= window.width - SIDE && at.y >= 0.0 && at.y + at.height <= window.height;
                assert!(is_in, "{at:?}");
            }
            let Some(out) = std::env::var_os("LUME_PROOF_OUT") else { continue };
            paints.reset(window);
            let style = renderer::Style { icon_color: look.fg, text_color: look.fg, scale_factor: 2.0 };
            let theme = if dark { cosmic::Theme::dark() } else { cosmic::Theme::light() };
            let away = cosmic::iced::advanced::mouse::Cursor::Unavailable;
            all.as_widget().draw(&tree, &mut paints, &theme, &style, Layout::new(&node), away, &window);
            let rgba = paints.screenshot(Size::new(530, 1104), 2.0, ground(&look));
            let name = std::path::PathBuf::from(out).join(format!("lock-{}-530x1104.rgba", if dark { "dark" } else { "light" }));
            std::fs::write(name, rgba).unwrap();
        }
    }

    #[test]
    fn the_notices_are_on_a_page_however_clear_the_windows_are() {
        if !on() {
            return;
        }
        for (dark, page) in [(true, Color::from_rgb8(0x1B, 0x1C, 0x20)), (false, Color::WHITE)] {
            for opacity in [0.2, 0.7, 1.0] {
                assert_eq!(ground(&Palette::new(dark, Color::WHITE, opacity)), page);
            }
        }
    }

    #[test]
    fn the_window_s_buttons_take_the_press_as_any_window_s_do_and_fit() {
        // Today's capsules are not these, and its buttons are as high as its bar.
        assert!(!on() || tokens::now().window.button <= bar_h());
    }

    #[test]
    fn a_long_name_leaves_the_rest_of_the_text_in_two_lines() {
        use crate::view::Why;
        let name = view::short("Marina and Teo's Holiday Phone in the Kitchen", NAME_MOST);
        let who = Who { name: &name, is_kept: false, others: &[], lock: view::Lock::default() };
        let in_two_lines = |notice: Notice, who: Who| {
            let wide = |s: &str| ui_text::width(s, Style::Body.font(), Style::Body.size());
            let text = last_two_together(notice.words(who).1);
            let mut lines = vec![String::new()];
            for word in text.split(' ') {
                let line = lines.last_mut().unwrap();
                let longer = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
                if wide(&longer) <= BLOCK_W { *line = longer } else { lines.push(word.to_string()) }
            }
            assert!(lines.len() <= 2, "{lines:?}");
            assert!(lines.last().unwrap().contains([' ', '\u{a0}']), "a word alone: {lines:?}");
        };
        for notice in [Why::Away, Why::Shizuku, Why::NoKey, Why::Unproven, Why::Failed, Why::TurnedOff].map(Notice::Off).into_iter().chain([Notice::Locked, Notice::Guarded]) {
            // As they are laid out: a line takes the words that fit.
            in_two_lines(notice, who);
        }
        for unlock in [Unlock::Tries, Unlock::Wrong, Unlock::NotAsked, Unlock::Away] {
            in_two_lines(Notice::Locked, Who { lock: view::Lock { unlock, ..Default::default() }, ..who });
        }
        for front in ["SubScreenKeyguard", "com.sec.android.app/com.sec.android.app.camera.SecureCameraActivity"] {
            in_two_lines(Notice::Locked, Who { lock: view::Lock { unlock: Unlock::NotAsked, front, typed: "" }, ..who });
        }
    }

    #[test]
    fn the_capsules_of_the_narrowest_phone_do_not_meet() {
        let t = tokens::now();
        let window = 2.0 * t.window.button + 2.0 * PAD;
        let phone = 5.0 * t.control.height + RULE.width + 2.0 * RULE_GAP + 2.0 * PAD;
        assert!(window + phone < view::BAR_MIN_W, "{window} + {phone}");
    }
}
