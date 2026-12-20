// SPDX-License-Identifier: GPL-3.0-only
//! Unified header `⋯` action menu in authentic macOS Tahoe (`NSMenu`) style:
//! compact 26 px rows with aligned symbolic SF icons, native accent blue hover,
//! compact symbolic shortcuts (`⌃⇧T`), recessed Appearance segmented control
//! (`Auto | Claro | Escuro`), inline Zoom pill (`− | 100% | +` with reset), and
//! top-right anchored macOS open/dissolve motion.

use cosmic::Element;
use cosmic::iced::{self, Alignment, Background, Border, Color, Length, Padding, Shadow, Vector};
use cosmic::widget::{self, icon, pane_grid};
use cosmic_term::config::AppTheme;
use cosmic_term::shortcuts::{self, KeyBindAction};

use crate::lume;
use crate::prefs::{self, Page, PrefsMsg};
use crate::{App, Message};

pub const OPEN_MS: u64 = 145;
pub const CLOSE_MS: u64 = 110;

const MENU_W: f32 = 250.0;
const ROW_H: f32 = 26.0;
const ROW_RADIUS: f32 = 7.0;

impl App {
    pub(crate) fn menu_view(&self, chrome: lume::TermChrome) -> Element<'_, Message> {
        let (p, opening) = match self.menu_anim {
            Some(a) => (a.value(), a.opening()),
            None => (1.0, true),
        };
        let config = shortcuts::ShortcutsConfig::new(self.config.shortcuts_custom.clone());
        let theme = self.config.app_theme;
        let accent = self.look.accent;
        let is_dark = chrome.is_dark;
        let pane_count = self.pane_model.panes.panes.len();
        let is_maximized = self.pane_model.panes.maximized().is_some();

        let fg = if is_dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.92)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.92)
        };
        let fg_icon = if is_dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.78)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.74)
        };
        let fg_sec = if is_dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.46)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.48)
        };

        let item = |glyph: icon::Handle, label: &'static str, action: Option<KeyBindAction>, msg: Message| {
            let raw = action.map(|a| prefs::accel(&config, a)).unwrap_or_default();
            let first = raw.split(", ").next().unwrap_or("");
            let accel = compact_accel(first);
            mac_row(glyph, label, accel, fg, fg_icon, accent, Message::FromMenu(Box::new(msg)))
        };

        let mut items: Vec<Element<'_, Message>> = vec![
            item(lume::icons::add(), "Nova aba", Some(KeyBindAction::TabNew), Message::TabNew),
            item(
                lume::icons::split(),
                "Dividir à direita",
                Some(KeyBindAction::PaneSplitVertical),
                Message::PaneSplit(pane_grid::Axis::Vertical),
            ),
            item(
                lume::icons::split_h(),
                "Dividir abaixo",
                Some(KeyBindAction::PaneSplitHorizontal),
                Message::PaneSplit(pane_grid::Axis::Horizontal),
            ),
            item(lume::icons::find(), "Buscar no painel…", Some(KeyBindAction::Find), Message::Find(true)),
        ];

        if pane_count > 1 {
            items.push(item(
                if is_maximized { lume::icons::restore() } else { lume::icons::maximize() },
                if is_maximized { "Restaurar layout" } else { "Expandir painel" },
                Some(KeyBindAction::PaneToggleMaximized),
                Message::PaneToggleMaximized,
            ));
            items.push(item(
                lume::icons::close(),
                "Fechar painel",
                Some(KeyBindAction::TabClose),
                Message::TabClose(None),
            ));
        }

        let sec_label: Element<'_, Message> = widget::container(
            lume_ui::text::emphasized("Aparência", lume_ui::text::Style::Subheadline)
                .class(cosmic::style::Text::Color(fg_sec)),
        )
        .padding(Padding { top: 2.0, right: 9.0, bottom: 3.0, left: 9.0 })
        .into();

        let appearance = appearance_segmented(theme, is_dark, fg);
        let zoom = zoom_row(self.zoom_percent(), is_dark, fg, fg_icon);

        items.extend([
            mac_divider(is_dark),
            sec_label,
            appearance,
            zoom,
            mac_divider(is_dark),
            item(lume::icons::prefs(), "Configurações…", Some(KeyBindAction::Settings), Message::PrefsOpen),
            item(
                icon_keyboard(),
                "Atalhos de teclado",
                None,
                Message::Prefs(PrefsMsg::Page(Page::Shortcuts)),
            ),
        ]);

        let est_h: f32 = if pane_count > 1 { 318.0 } else { 264.0 };
        let content = widget::column::with_children(items).spacing(1);
        // 100% solid opaque surface matching lume-term's opaque chrome standard (zero bleed-through).
        let bg = Color { a: 1.0, ..chrome.popover_bg };
        let border_col = if is_dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.14)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.13)
        };
        let shadow_col = Color::from_rgba(0.0, 0.0, 0.0, if is_dark { 0.52 } else { 0.18 });

        let card = widget::container(content)
            .width(Length::Fixed(MENU_W))
            .padding(5)
            .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
                background: Some(Background::Color(bg)),
                text_color: Some(fg),
                icon_color: Some(fg_icon),
                border: Border { radius: 13.0.into(), width: 1.0, color: border_col },
                shadow: Shadow {
                    color: shadow_col,
                    offset: Vector::new(0.0, 14.0),
                    blur_radius: 34.0,
                },
                ..Default::default()
            })));
        let card: Element<'_, Message> = widget::mouse_area(card).on_press(Message::Prefs(PrefsMsg::Nop)).into();

        // Authentic macOS NSMenu motion:
        //  - Open (145ms): top-right anchored scale 0.94->1.0 + -4px drop, pixel-snapped, zero bounce.
        //  - Close (110ms): pure dissolve (opacity 1->0, subtle 0.985 scale, zero slide-up).
        //  - At rest (p >= 0.999): render directly without `widget::motion` offscreen FBO so text stays
        //    100% crisp at native physical pixels with zero shimmer.
        let card: Element<'_, Message> = if p >= 0.999 {
            card
        } else if opening {
            let s = 0.94 + 0.06 * p;
            let dx = ((1.0 - s) * (MENU_W * 0.45)).round();
            let dy = (-(1.0 - s) * (est_h * 0.45) - 4.0 * (1.0 - p)).round();
            widget::motion(card).opacity(p.powf(0.75).clamp(0.0, 1.0)).scale(s).offset(Vector::new(dx, dy)).into()
        } else {
            let s = 0.985 + 0.015 * p;
            widget::motion(card).opacity(p.clamp(0.0, 1.0)).scale(s).into()
        };

        widget::mouse_area(
            widget::container(card)
                .padding([lume::HEADER_UNIFIED_H + 4.0, 12.0, 0.0, 0.0])
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::End),
        )
        .on_press(Message::MenuClose)
        .into()
    }

    /// The active tab's zoom, as a percentage of the configured font size.
    pub(crate) fn zoom_percent(&self) -> i32 {
        let base = f32::from(self.config.font_size.max(1));
        let step = f32::from(self.config.font_size_zoom_step_mul_100) / 100.0;
        let adj = self.active_terminal().map(|t| t.lock().unwrap().zoom_adj()).unwrap_or(0);
        (100.0 * (base + f32::from(adj) * step) / base).round() as i32
    }

    pub(crate) fn menu_frame(&mut self) {
        if let Some(anim) = self.menu_anim
            && !anim.running()
        {
            if !anim.opening() {
                self.menu = false;
            }
            self.menu_anim = None;
        }
    }

    pub(crate) fn menu_set(&mut self, open: bool) {
        if open && !self.menu {
            self.menu = true;
            self.menu_anim = Some(lume_ui::Anim::open(OPEN_MS));
        } else if !open && self.menu && !self.menu_anim.is_some_and(|a| !a.opening()) {
            self.menu_anim = Some(lume_ui::Anim::close(CLOSE_MS));
        }
    }
}

/// Converts verbose shortcut text like `"Ctrl + Shift + T"` into compact macOS symbols `"⌃⇧T"`.
fn compact_accel(raw: &str) -> String {
    if raw.trim().is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len());
    for part in raw.split('+') {
        let tok = part.trim();
        match tok {
            "Ctrl" | "Control" => out.push('⌃'),
            "Shift" => out.push('⇧'),
            "Alt" | "Option" => out.push('⌥'),
            "Super" | "Meta" | "Cmd" => out.push('⌘'),
            other => out.push_str(other),
        }
    }
    out
}

fn mac_divider<'a>(is_dark: bool) -> Element<'a, Message> {
    let col = if is_dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.11)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.09)
    };
    widget::container(
        widget::container(widget::Space::new())
            .width(Length::Fill)
            .height(1)
            .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
                background: Some(Background::Color(col)),
                ..Default::default()
            }))),
    )
    .padding([4, 9])
    .into()
}

fn mac_row<'a>(
    glyph: icon::Handle,
    label: &'static str,
    accel: String,
    fg: Color,
    fg_icon: Color,
    accent: Color,
    on_press: Message,
) -> Element<'a, Message> {
    let mut children: Vec<Element<'a, Message>> = vec![
        widget::container(icon::icon(glyph).size(13)).width(14).center_x(14).center_y(ROW_H).into(),
        lume_ui::text::body(label).width(Length::Fill).into(),
    ];
    if !accel.is_empty() {
        let kbd_col = Color { a: 0.48, ..fg };
        children.push(
            lume_ui::text::subheadline(accel)
                .class(cosmic::style::Text::Color(kbd_col))
                .into(),
        );
    }
    let inner = widget::row::with_children(children)
        .spacing(8)
        .align_y(Alignment::Center)
        .height(ROW_H);

    let pressed_bg = Color {
        r: (accent.r * 0.86).clamp(0.0, 1.0),
        g: (accent.g * 0.86).clamp(0.0, 1.0),
        b: (accent.b * 0.86).clamp(0.0, 1.0),
        a: accent.a,
    };

    widget::button::custom(inner)
        .width(Length::Fill)
        .padding([0, 9])
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| {
                let mut s = widget::button::Style::new();
                s.border_radius = ROW_RADIUS.into();
                s.text_color = Some(fg);
                s.icon_color = Some(fg_icon);
                s
            }),
            disabled: Box::new(move |_| {
                let mut s = widget::button::Style::new();
                s.border_radius = ROW_RADIUS.into();
                s.text_color = Some(Color { a: 0.38, ..fg });
                s.icon_color = Some(Color { a: 0.38, ..fg_icon });
                s
            }),
            hovered: Box::new(move |_, _| {
                let mut s = widget::button::Style::new();
                s.background = Some(Background::Color(accent));
                s.border_radius = ROW_RADIUS.into();
                s.text_color = Some(Color::WHITE);
                s.icon_color = Some(Color::WHITE);
                s
            }),
            pressed: Box::new(move |_, _| {
                let mut s = widget::button::Style::new();
                s.background = Some(Background::Color(pressed_bg));
                s.border_radius = ROW_RADIUS.into();
                s.text_color = Some(Color::WHITE);
                s.icon_color = Some(Color::WHITE);
                s
            }),
        })
        .on_press(on_press)
        .into()
}

fn appearance_segmented<'a>(active: AppTheme, is_dark: bool, fg: Color) -> Element<'a, Message> {
    let track_bg = if is_dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.07)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.065)
    };
    let on_bg = if is_dark { Color::from_rgba(1.0, 1.0, 1.0, 0.18) } else { Color::WHITE };
    let hover_bg = if is_dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.08)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.05)
    };
    let on_edge = if is_dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.14)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.10)
    };

    let seg = |label: &'static str, target: AppTheme| -> Element<'a, Message> {
        let selected = active == target;
        let lbl = if selected {
            lume_ui::text::emphasized(label, lume_ui::text::Style::Subheadline)
        } else {
            lume_ui::text::subheadline(label)
        };
        let txt_col = if selected { fg } else { Color { a: 0.68, ..fg } };
        widget::button::custom(widget::container(lbl).center_x(Length::Fill).center_y(22))
            .width(Length::Fill)
            .padding(0)
            .class(cosmic::style::Button::Custom {
                active: Box::new(move |_, _| {
                    let mut s = widget::button::Style::new();
                    s.background = selected.then_some(Background::Color(on_bg));
                    s.border_radius = 6.0.into();
                    s.border_width = if selected { 0.5 } else { 0.0 };
                    s.border_color = if selected { on_edge } else { Color::TRANSPARENT };
                    s.text_color = Some(txt_col);
                    s
                }),
                disabled: Box::new(move |_| {
                    let mut s = widget::button::Style::new();
                    s.border_radius = 6.0.into();
                    s.text_color = Some(txt_col);
                    s
                }),
                hovered: Box::new(move |_, _| {
                    let mut s = widget::button::Style::new();
                    s.background = Some(Background::Color(if selected { on_bg } else { hover_bg }));
                    s.border_radius = 6.0.into();
                    s.border_width = if selected { 0.5 } else { 0.0 };
                    s.border_color = if selected { on_edge } else { Color::TRANSPARENT };
                    s.text_color = Some(fg);
                    s
                }),
                pressed: Box::new(move |_, _| {
                    let mut s = widget::button::Style::new();
                    s.background = Some(Background::Color(on_bg));
                    s.border_radius = 6.0.into();
                    s.border_width = 0.5;
                    s.border_color = on_edge;
                    s.text_color = Some(fg);
                    s
                }),
            })
            .on_press(Message::Prefs(PrefsMsg::AppTheme(target)))
            .into()
    };

    let track = widget::container(
        widget::row::with_children(vec![
            seg("Auto", AppTheme::System),
            seg("Claro", AppTheme::Light),
            seg("Escuro", AppTheme::Dark),
        ])
        .spacing(2),
    )
    .width(Length::Fill)
    .padding(2)
    .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
        background: Some(Background::Color(track_bg)),
        border: Border { radius: 8.0.into(), ..Default::default() },
        ..Default::default()
    })));

    widget::container(track).padding(Padding { top: 0.0, right: 6.0, bottom: 4.0, left: 6.0 }).into()
}

fn zoom_row<'a>(pct: i32, is_dark: bool, fg: Color, fg_icon: Color) -> Element<'a, Message> {
    let pill_bg = if is_dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.075)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.06)
    };
    let pill_edge = if is_dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.08)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.08)
    };
    let hover_bg = if is_dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.14)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.10)
    };
    let press_bg = if is_dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.20)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.15)
    };
    let div_col = if is_dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.09)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.08)
    };

    let cell_btn = |content: Element<'a, Message>, w: Length, msg: Message| -> Element<'a, Message> {
        widget::button::custom(widget::container(content).width(w).height(22).center_x(w).center_y(22))
            .padding(0)
            .class(cosmic::style::Button::Custom {
                active: Box::new(move |_, _| {
                    let mut s = widget::button::Style::new();
                    s.text_color = Some(fg);
                    s
                }),
                disabled: Box::new(move |_| widget::button::Style::new()),
                hovered: Box::new(move |_, _| {
                    let mut s = widget::button::Style::new();
                    s.background = Some(Background::Color(hover_bg));
                    s.text_color = Some(fg);
                    s
                }),
                pressed: Box::new(move |_, _| {
                    let mut s = widget::button::Style::new();
                    s.background = Some(Background::Color(press_bg));
                    s.text_color = Some(fg);
                    s
                }),
            })
            .on_press(msg)
            .into()
    };

    let vdiv = || -> Element<'a, Message> {
        widget::container(widget::Space::new())
            .width(1)
            .height(22)
            .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
                background: Some(Background::Color(div_col)),
                ..Default::default()
            })))
            .into()
    };

    let pill = widget::container(
        widget::row::with_children(vec![
            cell_btn(lume_ui::text::body("−").into(), Length::Fixed(24.0), Message::Zoom(-1)),
            vdiv(),
            cell_btn(
                lume_ui::text::emphasized(format!("{pct}%"), lume_ui::text::Style::Subheadline).into(),
                Length::Fixed(44.0),
                Message::Zoom(0),
            ),
            vdiv(),
            cell_btn(lume_ui::text::body("+").into(), Length::Fixed(24.0), Message::Zoom(1)),
        ])
        .align_y(Alignment::Center),
    )
    .clip(true)
    .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
        background: Some(Background::Color(pill_bg)),
        border: Border { radius: 7.0.into(), width: 0.5, color: pill_edge },
        ..Default::default()
    })));

    let left = widget::row::with_children(vec![
        widget::container(
            icon::icon(icon_zoom())
                .size(13)
                .class(cosmic::theme::Svg::custom(move |_| iced::widget::svg::Style { color: Some(fg_icon) })),
        )
        .width(14)
        .center_x(14)
        .center_y(30)
        .into(),
        lume_ui::text::body("Zoom").class(cosmic::style::Text::Color(fg)).into(),
    ])
    .spacing(8)
    .align_y(Alignment::Center);

    widget::container(
        widget::row::with_children(vec![
            left.into(),
            widget::Space::new().width(Length::Fill).into(),
            pill.into(),
        ])
        .align_y(Alignment::Center),
    )
    .height(30)
    .padding(Padding { top: 0.0, right: 6.0, bottom: 0.0, left: 9.0 })
    .into()
}

fn sym_svg(bytes: &'static [u8]) -> icon::Handle {
    let mut h = icon::from_svg_bytes(bytes);
    h.symbolic = true;
    h
}

fn icon_zoom() -> icon::Handle {
    sym_svg(br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round"><circle cx="11" cy="11" r="7"/><path d="M11 8v6M8 11h6M20 20l-3.6-3.6"/></svg>"##)
}

fn icon_keyboard() -> icon::Handle {
    sym_svg(br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="5" width="20" height="14" rx="2.5"/><path d="M6 9.5h.01M10 9.5h.01M14 9.5h.01M18 9.5h.01M7 14.5h10"/></svg>"##)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layered;
    use cosmic::iced::advanced::layout::{self, Layout};
    use cosmic::iced::advanced::renderer;
    use cosmic::iced::advanced::widget::{Tree, Widget, tree};
    use cosmic::iced::{Rectangle, Size, mouse};

    /// A widget whose tree state is a number: it survives a diff only if
    /// the tree keeps the widget's place.
    struct Stateful;
    struct Mark(u32);

    impl Widget<Message, cosmic::Theme, cosmic::Renderer> for Stateful {
        fn tag(&self) -> tree::Tag {
            tree::Tag::of::<Mark>()
        }
        fn state(&self) -> tree::State {
            tree::State::new(Mark(0))
        }
        fn size(&self) -> Size<Length> {
            Size::new(Length::Fill, Length::Fill)
        }
        fn layout(&mut self, _: &mut Tree, _: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
            layout::Node::new(limits.max())
        }
        fn draw(
            &self,
            _: &Tree,
            _: &mut cosmic::Renderer,
            _: &cosmic::Theme,
            _: &renderer::Style,
            _: Layout<'_>,
            _: mouse::Cursor,
            _: &Rectangle,
        ) {
        }
    }

    /// The window's content as `view` builds it: a container over a column
    /// whose first child (the header, here) has state of its own.
    fn content<'a>() -> Element<'a, Message> {
        widget::container(widget::column::with_children(vec![
            Element::new(Stateful),
            widget::Space::new().width(Length::Fill).height(Length::Fill).into(),
        ]))
        .into()
    }

    fn marks(tree: &mut Tree, out: &mut Vec<u32>) {
        if tree.tag == tree::Tag::of::<Mark>() {
            out.push(tree.state.downcast_ref::<Mark>().0);
        }
        for child in &mut tree.children {
            marks(child, out);
        }
    }

    fn set_marks(tree: &mut Tree, value: u32) {
        if tree.tag == tree::Tag::of::<Mark>() {
            tree.state.downcast_mut::<Mark>().0 = value;
        }
        for child in &mut tree.children {
            set_marks(child, value);
        }
    }

    fn menu<'a>() -> Element<'a, Message> {
        widget::container(lume_ui::text::body("Nova aba")).into()
    }

    #[test]
    fn opening_and_closing_the_menu_keeps_the_window_state() {
        let mut closed = layered(content(), None);
        let mut tree = Tree::new(closed.as_widget());
        set_marks(&mut tree, 7);

        let mut open = layered(content(), Some(menu()));
        tree.diff(open.as_widget_mut());
        let mut seen = Vec::new();
        marks(&mut tree, &mut seen);
        assert_eq!(seen, vec![7], "the content's state must survive the menu opening");

        closed = layered(content(), None);
        tree.diff(closed.as_widget_mut());
        seen.clear();
        marks(&mut tree, &mut seen);
        assert_eq!(seen, vec![7], "and the menu closing");
    }

    /// The shape `view` had: the content alone when closed, a stack of it and
    /// the menu when open. Kept to show what the test above guards against.
    #[test]
    fn swapping_the_root_for_a_stack_drops_the_window_state() {
        let closed = content();
        let mut tree = Tree::new(closed.as_widget());
        set_marks(&mut tree, 7);

        let mut open: Element<'_, Message> = iced::widget::Stack::with_children(vec![content(), menu()]).into();
        tree.diff(open.as_widget_mut());
        let mut seen = Vec::new();
        marks(&mut tree, &mut seen);
        assert_eq!(seen, vec![0], "the old shape rebuilds the content's state");
    }
}
