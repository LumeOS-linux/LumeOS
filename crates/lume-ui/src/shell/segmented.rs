//! The segmented control: a few choices side by side in a sunken track, the
//! one in use raised in it. Its values are `[segmented]`.

use std::borrow::Cow;

use cosmic::Element;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Border, Color, Length, Pixels, Shadow};
use cosmic::widget::{self, container};
use lume_tokens::Set;

use crate::palette::{self, Palette};
use crate::relief::relief;
use crate::shell::{button, stop};
use crate::text::{self, Style};
use crate::tokens;

/// The control with `items`: what each says, whether it is the one in use,
/// and what pressing it sends.
pub fn segmented<'a, M: Clone + 'static>(items: Vec<(Cow<'a, str>, bool, M)>, palette: Palette) -> Segmented<'a, M> {
    Segmented { items, palette, small: false, bar: false, fill: false, enabled: true, icons: Vec::new(), focused: None }
}

/// See [`segmented`].
#[allow(missing_debug_implementations)]
pub struct Segmented<'a, M> {
    items: Vec<(Cow<'a, str>, bool, M)>,
    palette: Palette,
    small: bool,
    bar: bool,
    fill: bool,
    enabled: bool,
    icons: Vec<Option<widget::icon::Handle>>,
    focused: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Measures {
    height: f32,
    radius: f32,
    thumb_radius: f32,
    pad_x: f32,
    text: f32,
}

impl Measures {
    fn of(set: &Set, small: bool) -> Measures {
        let t = &set.segmented;
        let (height, radius, thumb_radius, pad_x, text) = if small {
            (t.small_height, t.small_radius, t.small_thumb_radius, t.small_pad_x, t.small_text)
        } else {
            (t.height, t.radius, t.thumb_radius, t.item_pad_x, t.text)
        };
        Measures { height, radius, thumb_radius, pad_x, text }
    }

    fn at_most(self, height: f32) -> Measures {
        Measures { height: self.height.min(height), ..self }
    }
}

/// The colours of the control.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Drawn {
    track: Color,
    /// The raised item, top and bottom, its edge, and its shadows.
    thumb: [Color; 2],
    edge: Color,
    shadows: [Shadow; 2],
    ink: Color,
    faint: Color,
}

impl Drawn {
    fn new(set: &Set, p: &Palette, enabled: bool) -> Drawn {
        let (t, c) = (&set.segmented, &p.control);
        let shown = |c: Color| if enabled { c } else { Color { a: c.a * set.control.dimmed, ..c } };
        let written = |c: Color| if enabled { c } else { p.off(c, set.control.dimmed) };
        let ink = |a: f32| Color { a, ..p.fg };
        let (track, thumb, edge, shadows) = if set.nevoa() {
            (c.track, [c.thumb; 2], c.line, button::shadows(set, p))
        } else {
            let thumb = if p.dark { ink(t.thumb_dark) } else { Color::WHITE };
            let shadow = palette::shadow(t.thumb_shadow_y, t.thumb_shadow_blur, Color { a: t.thumb_shadow, ..Color::BLACK });
            (ink(t.track.get(p.dark)), [thumb; 2], ink(t.thumb_edge), [shadow, Shadow::default()])
        };
        Drawn {
            track: shown(track),
            thumb: thumb.map(shown),
            edge: shown(edge),
            shadows: if enabled { shadows } else { Default::default() },
            ink: written(p.fg),
            faint: written(p.subtle_on(track)),
        }
    }
}

impl<'a, M: Clone + 'static> Segmented<'a, M> {
    #[must_use]
    pub fn small(mut self) -> Self {
        self.small = true;
        self
    }

    /// In the window's bar, as tall as the controls there.
    #[must_use]
    pub fn in_bar(mut self) -> Self {
        self.bar = true;
        self
    }

    /// As wide as there is, every item the same.
    #[must_use]
    pub fn fill(mut self) -> Self {
        self.fill = true;
        self
    }

    /// An icon before each name, in the same order: symbolic, for they take
    /// the names' ink.
    #[must_use]
    pub fn icons(self, icons: Vec<widget::icon::Handle>) -> Self {
        self.some_icons(icons.into_iter().map(Some).collect())
    }

    /// As [`Segmented::icons`], where only some have one: a name without it
    /// stands as if none had.
    #[must_use]
    pub fn some_icons(mut self, icons: Vec<Option<widget::icon::Handle>>) -> Self {
        self.icons = icons;
        self
    }

    /// The item the keyboard is on, where the program moves it itself.
    #[must_use]
    pub fn focused(mut self, item: Option<usize>) -> Self {
        self.focused = item;
        self
    }

    #[must_use]
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub fn view(self) -> Element<'a, M> {
        let (set, p) = (tokens::now(), self.palette);
        let (t, m, d) = (&set.segmented, Measures::of(set, self.small).at_most(if self.bar { set.window.tool_h } else { f32::INFINITY }), Drawn::new(set, &p, self.enabled));
        let width = if self.fill { Length::FillPortion(1) } else { Length::Shrink };
        let enabled = self.enabled;
        let mut icons = self.icons.into_iter();
        let marked = self.focused.filter(|_| enabled);
        let items = self.items.into_iter().enumerate().map(|(i, (label, active, message))| {
            let marked = marked == Some(i);
            let label = text::styled(label, Style::Control, active).size(Pixels(text::px(m.text))).wrapping(Wrapping::None);
            let icon = icons.next().flatten().map(|icon| widget::icon::icon(icon).size(t.icon));
            let content = container(widget::row::with_capacity(2).spacing(t.icon_gap).align_y(Alignment::Center).push_maybe(icon).push(label))
                .center_y(m.height - 2.0 * t.inset)
                .center_x(if self.fill { Length::Fill } else { Length::Shrink })
                .padding([0.0, m.pad_x]);
            let style = move |ink: Color, focused: bool| {
                let mut s = widget::button::Style::new();
                s.border_radius = m.thumb_radius.into();
                s.text_color = Some(ink);
                s.icon_color = Some(ink);
                if active {
                    s.background = Some(button::plate(d.thumb));
                    s.border_width = if d.edge.a > 0.0 { 1.0 } else { 0.0 };
                    s.border_color = d.edge;
                }
                if focused || marked {
                    button::ring(&mut s, set, &p);
                }
                s
            };
            let rest = if active { d.ink } else { d.faint };
            let item = widget::button::custom(content)
                .padding(0)
                .width(width)
                .class(cosmic::style::Button::Custom {
                    active: Box::new(move |focused, _| style(rest, focused)),
                    disabled: Box::new(move |_| style(rest, false)),
                    hovered: Box::new(move |focused, _| style(d.ink, focused)),
                    pressed: Box::new(move |focused, _| style(d.ink, focused)),
                })
                .on_press_maybe(enabled.then_some(message));
            let item: Element<'a, M> = if active && enabled {
                let lifted = crate::relief::Relief { shadows: d.shadows, ..button::lifted(set, &p) };
                relief(item, lifted, m.thumb_radius).into()
            } else {
                item.into()
            };
            // Its neighbours are nearer than a ring round it.
            stop::chosen(crate::told::chosen(active, crate::shell::focus::ring(item, m.thumb_radius, &p).inside().marked(marked)), active)
        });
        let row = widget::row::with_children(items.collect::<Vec<Element<'a, M>>>()).spacing(t.gap).align_y(Alignment::Center);
        container(stop::along(row, stop::Along::Columns, &p))
            .padding(t.inset)
            .height(m.height)
            .width(if self.fill { Length::Fill } else { Length::Shrink })
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(Background::Color(d.track)),
                border: Border { radius: m.radius.into(), ..Default::default() },
                ..Default::default()
            })))
            .into()
    }
}

impl<'a, M: Clone + 'static> From<Segmented<'a, M>> for Element<'a, M> {
    fn from(s: Segmented<'a, M>) -> Self {
        s.view()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::{contrast, over};

    #[test]
    fn the_thumb_fits_its_track_and_every_label_reads() {
        for visual in ["hoje", "nevoa"] {
            let set = lume_tokens::live::tried(&format!("[tokens]\nvisual = \"{visual}\"\n")).unwrap().set;
            for small in [false, true] {
                let m = Measures::of(&set, small);
                assert!(m.thumb_radius <= m.radius && m.radius <= m.height / 2.0, "{visual} {small}: {m:?}");
                assert!(m.text * 1.3 <= m.height - 2.0 * set.segmented.inset);
            }
            for (dark, ground) in [(true, Color::from_rgb8(0x1B, 0x1C, 0x20)), (false, Color::WHITE)] {
                let p = Palette::of(&set, dark, Color::from_rgb8(0x32, 0x75, 0xF0), 1.0, false);
                let d = Drawn::new(&set, &p, true);
                let on = |under: Color, c: Color| Color { a: 1.0, ..over(under, c, c.a) };
                let track = on(ground, d.track);
                assert!(contrast(d.faint, track) >= 4.4, "{visual} dark {dark}: {:.2}", contrast(d.faint, track));
                for thumb in d.thumb {
                    assert!(contrast(d.ink, on(track, thumb)) >= 4.5, "{visual} dark {dark}");
                }
            }
        }
    }

    /// How wide each item of three is, with these icons.
    fn widths(icons: [bool; 3]) -> Vec<f32> {
        use cosmic::iced::advanced::layout::{Limits, Node};
        use cosmic::iced::advanced::{renderer::Headless, widget::Tree};

        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
        let p = Palette::of(tokens::now(), false, Color::from_rgb8(0x32, 0x75, 0xF0), 1.0, false);
        let icon = || widget::icon::from_svg_bytes(b"<svg xmlns='http://www.w3.org/2000/svg' width='16' height='16'/>".as_slice());
        let items = ["Saver", "Auto", "High"].map(|name| (name.into(), false, ())).into();
        let mut view = segmented(items, p).some_icons(icons.map(|has| has.then(icon)).into()).view();
        let mut tree = Tree::new(&view);
        let laid = view.as_widget_mut().layout(&mut tree, &renderer, &Limits::new(cosmic::iced::Size::ZERO, cosmic::iced::Size::new(600.0, 100.0)));
        let mut row: &Node = &laid;
        while row.children().len() == 1 {
            row = &row.children()[0];
        }
        row.children().iter().map(|item| item.size().width).collect()
    }

    /// Settings > Power: Saver and High have an icon, Auto none.
    #[test]
    fn an_item_without_an_icon_keeps_no_room_for_one() {
        let t = &tokens::now().segmented;
        let (none, some, all) = (widths([false; 3]), widths([true, false, true]), widths([true; 3]));
        assert_eq!(none.len(), 3);
        let wider = f32::from(t.icon) + t.icon_gap;
        for i in 0..3 {
            assert!((all[i] - none[i] - wider).abs() < 0.01, "{none:?} {all:?}");
        }
        assert_eq!(some, [all[0], none[1], all[2]]);
    }
}
