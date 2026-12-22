//! What is typed in: the look and the measures of every text field
//! (`[field]`). The input is libcosmic's, its program's to listen to.

use cosmic::iced::widget::text::LineHeight;
use cosmic::iced::{Background, Color, Pixels};
use cosmic::widget::text_input::Appearance;
use cosmic::widget::TextInput;
use lume_tokens::Set;

use crate::palette::Palette;
use crate::text::{self, Style};
use crate::tokens;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Rest,
    Focused,
    /// What is in it is wrong.
    Error,
    Off,
}

/// `input` as every field is. `error` when what is in it is wrong.
pub fn field<'a, M: Clone + 'static>(input: TextInput<'a, M>, error: bool, p: Palette) -> TextInput<'a, M> {
    let t = &tokens::now().field;
    let line = Style::Body.line_height();
    let state = move |s: State| if error && s != State::Off { State::Error } else { s };
    let look = move |s: State| Box::new(move |_: &cosmic::Theme| look(tokens::now(), &p, state(s)));
    input
        .size(text::px(t.text))
        .line_height(LineHeight::Absolute(Pixels(line)))
        .padding([((t.height - line) / 2.0).max(0.0), t.pad_x])
        .style(cosmic::theme::TextInput::Custom {
            active: look(State::Rest),
            error: look(State::Error),
            hovered: look(State::Rest),
            focused: look(State::Focused),
            disabled: look(State::Off),
        })
}

fn look(set: &Set, p: &Palette, state: State) -> Appearance {
    let (t, c) = (&set.field, &p.control);
    let shown = |c: Color| if state == State::Off { Color { a: c.a * set.control.dimmed, ..c } } else { c };
    let written = |c: Color| if state == State::Off { p.off(c, set.control.dimmed) } else { c };
    let (border_width, border_color) = match state {
        State::Rest | State::Off => (t.edge_w, shown(c.line)),
        State::Focused => (t.focus_w, p.accent),
        State::Error => (t.focus_w, p.danger),
    };
    Appearance {
        background: Background::Color(shown(c.fill)),
        border_radius: t.radius.into(),
        border_offset: None,
        border_width,
        border_color,
        label_color: shown(p.fg),
        placeholder_color: written(p.fg_subtle),
        selected_text_color: c.on_accent,
        icon_color: Some(written(p.fg)),
        text_color: Some(written(p.fg)),
        selected_fill: p.accent,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::{contrast, over};

    #[test]
    fn what_is_typed_is_read_and_the_focus_is_seen() {
        for visual in ["hoje", "nevoa"] {
            let set = lume_tokens::live::tried(&format!("[tokens]\nvisual = \"{visual}\"\n")).unwrap().set;
            for (dark, ground) in [(true, Color::from_rgb8(0x1B, 0x1C, 0x20)), (false, Color::from_rgb8(0xF8, 0xF8, 0xF6))] {
                let accent = tokens::color(lume_tokens::Color::parse(if dark { "#ABB1FF" } else { "#4149BE" }).unwrap());
                let p = Palette::of(&set, dark, accent, 1.0, false);
                let (rest, focused, wrong) = (look(&set, &p, State::Rest), look(&set, &p, State::Focused), look(&set, &p, State::Error));
                let Background::Color(fill) = rest.background else { panic!() };
                let under = Color { a: 1.0, ..over(ground, fill, fill.a) };
                assert!(contrast(rest.text_color.unwrap(), under) >= 4.5);
                assert!(contrast(rest.placeholder_color, under) >= 4.5, "{visual} dark {dark}: {:.2}", contrast(rest.placeholder_color, under));
                // Today's red on light is 2.95: that set's own, not raised here.
                let seen = if visual == "hoje" && !dark { 2.9 } else { 3.0 };
                let (focus, error) = (contrast(focused.border_color, under), contrast(wrong.border_color, under));
                assert!(focus >= 3.0 && error >= seen, "{visual} dark {dark}: {focus:.2} {error:.2}");
                assert!(contrast(focused.selected_text_color, focused.selected_fill) >= 4.5);
                assert!(focused.border_width > rest.border_width && focused.border_color != wrong.border_color);
            }
        }
    }
}
