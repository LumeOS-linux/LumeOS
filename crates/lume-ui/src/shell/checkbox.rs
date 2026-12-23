//! A box to tick, with what it is of beside it. The values are `[checkbox]`.

use std::borrow::Cow;

use cosmic::Element;
use cosmic::iced::{Alignment, Border, Color};
use cosmic::widget::{self, container};

use crate::palette::Palette;
use crate::shell::{button, row};
use crate::text::{self, Style};
use crate::tokens;

pub fn checkbox<'a, M: Clone + 'static>(checked: bool, palette: Palette) -> Checkbox<'a, M> {
    Checkbox { checked, label: None, on_toggle: None, palette }
}

/// See [`checkbox`]. Without a message to send it is off.
#[allow(missing_debug_implementations)]
pub struct Checkbox<'a, M> {
    checked: bool,
    label: Option<Cow<'a, str>>,
    on_toggle: Option<M>,
    palette: Palette,
}

impl<'a, M: Clone + 'static> Checkbox<'a, M> {
    #[must_use]
    pub fn label(mut self, label: impl Into<Cow<'a, str>>) -> Self {
        self.label = Some(label.into());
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
        if let Some(label) = self.label {
            all = all.push(text::text(label, Style::Body).class(cosmic::style::Text::Color(shown(p.fg))));
        }
        let style = move |focused: bool| {
            let mut s = widget::button::Style::new();
            s.border_radius = t.radius.into();
            if focused {
                button::ring(&mut s, set, &p);
            }
            s
        };
        widget::button::custom(all)
            .padding(0)
            .class(cosmic::style::Button::Custom {
                active: Box::new(move |focused, _| style(focused)),
                disabled: Box::new(move |_| style(false)),
                hovered: Box::new(move |focused, _| style(focused)),
                pressed: Box::new(move |focused, _| style(focused)),
            })
            .on_press_maybe(self.on_toggle)
            .into()
    }
}

impl<'a, M: Clone + 'static> From<Checkbox<'a, M>> for Element<'a, M> {
    fn from(c: Checkbox<'a, M>) -> Self {
        c.view()
    }
}
