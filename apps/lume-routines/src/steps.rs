// SPDX-License-Identifier: GPL-3.0-only
//! The three steps a routine is made in: its sentence over them, what there is
//! to choose, and what goes on with it.

use cosmic::Element;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Color, Length};
use cosmic::widget::{self, container};
use lume_routines::catalog::{ANSWER_MAX, Entry, Param};
use lume_routines::routine::Step;
use lume_ui::palette::{Palette, atop};
use lume_ui::shell::button::{Kind, Size as ButtonSize, button, icon_button};
use lume_ui::shell::dialog::notice;
use lume_ui::shell::field::field;
use lume_ui::shell::slider::tahoe::slider;
use lume_ui::shell::switch::switch;
use lume_ui::shell::{focus, sheet};
use lume_ui::text::{self, Style};
use lume_ui::tokens;
use serde_json::Value;

use crate::art::{art, handle};
use crate::maker::{Answer, Edit, Maker, Page, Spot, durations, matches};
use crate::sentence::{self, Icon, Part, Piece};
use crate::view::{GAP, PAD, ink, tile};
use crate::{App, Message};

/// The least a card is wide, and the most of them side by side.
const CARD_W: f32 = 230.0;
const ACROSS: usize = 3;
const SEARCH_W: f32 = 250.0;
const SLIDER_W: f32 = 260.0;
const FIELD_W: f32 = 420.0;
const CHECK: f32 = 18.0;

type View<'a> = Element<'a, Message>;

fn edit(edit: Edit) -> Message {
    Message::Edit(edit)
}

fn quiet<'a>(words: impl Into<std::borrow::Cow<'a, str>> + 'a, p: &Palette) -> View<'a> {
    text::subheadline(words).class(ink(p.fg_subtle)).into()
}

/// Something to press, on a plate: a card of the page's, or a word of the
/// sentence. The one in use has the accent around it.
fn plate<'a>(content: View<'a>, card: bool, on: bool, radius: f32, p: &Palette, message: Message) -> View<'a> {
    let (set, c) = (tokens::now(), p.control);
    let (rest, hover, held) = if card {
        let ground = p.sheet.card_solid;
        (ground, atop(c.fill, ground), atop(c.fill_2, ground))
    } else {
        (c.fill, c.fill_2, p.row_pressed())
    };
    let (width, line) = match (on, card) {
        (true, _) => (set.control.focus_w, p.mark()),
        (false, true) => (set.sheet.line_w, c.line),
        (false, false) => (0.0, Color::TRANSPARENT),
    };
    let fg = p.fg;
    let style = move |ground: Color| {
        let mut style = widget::button::Style::new();
        style.background = Some(Background::Color(ground));
        style.border_radius = radius.into();
        (style.border_width, style.border_color) = (width, line);
        (style.text_color, style.icon_color) = (Some(fg), Some(fg));
        style
    };
    let button = widget::button::custom(content).padding(0).width(if card { Length::Fill } else { Length::Shrink }).on_press(message).class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| style(rest)),
        disabled: Box::new(move |_| style(rest)),
        hovered: Box::new(move |_, _| style(hover)),
        pressed: Box::new(move |_, _| style(held)),
    });
    focus::ring(button, radius, p).into()
}

/// `cards` side by side, `across` of them, all as wide.
fn grid<'a>(cards: Vec<View<'a>>, across: usize) -> View<'a> {
    let mut rows = widget::column::with_capacity(cards.len().div_ceil(across)).spacing(GAP);
    let mut cards = cards.into_iter().peekable();
    while cards.peek().is_some() {
        let row = (0..across).map(|_| cards.next().unwrap_or_else(|| widget::Space::new().width(Length::Fill).into()));
        rows = rows.push(widget::row::with_children(row.collect::<Vec<_>>()).spacing(GAP));
    }
    rows.into()
}

/// Small buttons, on as many lines as they take.
fn chips<'a>(all: Vec<View<'a>>) -> View<'a> {
    widget::row::with_children(all).spacing(6).align_y(Alignment::Center).wrap().vertical_spacing(6.0).into()
}

impl App {
    pub fn steps<'a>(&'a self, maker: &'a Maker) -> View<'a> {
        let mut page = widget::column::with_capacity(6).spacing(22).push(self.sentence(maker));
        page = match maker.page {
            Page::When => page.push(self.when(maker)),
            Page::Do => page.push(self.does(maker)),
            Page::Check => page.push(self.check(maker)),
        };
        widget::column::with_capacity(2).push(self.scrolled(page)).push(self.foot(maker)).into()
    }

    fn sentence<'a>(&'a self, maker: &'a Maker) -> View<'a> {
        let p = self.look;
        let style = if self.narrow() { Style::Title2 } else { Style::LargeTitle };
        let radius = tokens::now().control.radius;
        let pieces = sentence::pieces(&maker.routine, &self.catalog, &self.lists).into_iter().map(|piece| {
            let (part, says, icon, blank) = match piece {
                Piece::Word(says) => return text::text(says, style).class(ink(p.fg_subtle)).wrapping(Wrapping::None).into(),
                Piece::Part { part, says, icon } => (part, says, icon, false),
                Piece::Blank { part, says } => (part, says, None, true),
            };
            let on = match &part {
                Part::When => maker.page == Page::When,
                Part::Do(i) => maker.page == Page::Do && (maker.at == Some(*i) || blank),
                Part::End => false,
            };
            let across = style.size();
            let icon = icon.map(|icon| match icon {
                Icon::Drawn(name) => art(&name, across, p.fg),
                Icon::Of(kind, value) => match self.app_icon(&kind, &value) {
                    Some(icon) => widget::icon::icon(icon.clone()).size(across.round() as u16).into(),
                    None => art("app-window", across, p.fg),
                },
            });
            let says = text::styled(says, style, !blank)
                .class(ink(if blank { p.fg_subtle } else { p.fg }))
                .wrapping(Wrapping::None)
                .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)));
            let content = widget::row::with_capacity(2).spacing(8).align_y(Alignment::Center).push_maybe(icon).push(says);
            plate(container(content).padding([2.0, 12.0]).into(), false, on, radius, &p, edit(Edit::Part(part)))
        });
        widget::row::with_children(pieces.collect::<Vec<View<'a>>>()).spacing(9).align_y(Alignment::Center).wrap().vertical_spacing(10.0).into()
    }

    /// How many cards are side by side.
    fn across(&self) -> usize {
        ((self.room(self.page_w()) / CARD_W) as usize).clamp(1, ACROSS)
    }

    fn card<'a>(&self, icon: View<'a>, name: &'a str, detail: &'a str, on: bool, message: Message) -> View<'a> {
        let p = self.look;
        let mut words = widget::column::with_capacity(2).spacing(1).width(Length::Fill);
        let line = |words: widget::Text<'a, cosmic::Theme, cosmic::Renderer>| words.wrapping(Wrapping::None).ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)));
        words = words.push(line(text::text(name, Style::Row)).class(ink(p.fg)));
        if !detail.is_empty() {
            words = words.push(line(text::subheadline(detail)).class(ink(p.fg_subtle)));
        }
        let check = on.then(|| art("check", CHECK, p.fg));
        let content = widget::row::with_capacity(3).spacing(GAP).align_y(Alignment::Center).push(icon).push(words).push_maybe(check);
        plate(container(content).padding([12.0, 14.0]).width(Length::Fill).into(), true, on, tokens::now().sheet.card_radius, &p, message)
    }

    fn search<'a>(&self, hint: &'static str, query: &'a str) -> View<'a> {
        let input = widget::text_input(hint, query).on_input(|query| edit(Edit::Query(query)));
        let input = field(input, false, self.look).leading_icon(container(art("search", 14.0, self.look.fg_subtle)).padding([0.0, 0.0, 0.0, 8.0]).into());
        input.width(SEARCH_W * text::scale()).into()
    }

    /// The search and the groups of `entries`, those there is something of.
    fn filters<'a>(&'a self, maker: &'a Maker, entries: &[Entry]) -> View<'a> {
        let p = self.look;
        let chip = |label: &'a str, group: Option<String>| {
            let on = maker.group == group;
            button(label, p).kind(if on { Kind::Chosen } else { Kind::Neutral }).size(ButtonSize::Small).on_press(edit(Edit::Group(group))).view()
        };
        let mut all = vec![self.search("Search actions", &maker.query), chip("All", None)];
        let groups = self.catalog.groups.iter().filter(|group| entries.iter().any(|e| e.group == group.id));
        all.extend(groups.map(|group| chip(&group.name.en, Some(group.id.clone()))));
        chips(all)
    }

    fn nothing<'a>(&self) -> View<'a> {
        container(text::text("No Results", Style::Body).class(ink(self.look.fg_subtle))).center_x(Length::Fill).padding([24.0, 0.0]).into()
    }

    fn when<'a>(&'a self, maker: &'a Maker) -> View<'a> {
        let step = &maker.routine.when;
        let mut page = widget::column::with_capacity(4).spacing(GAP);
        let cards = self.catalog.triggers.iter().map(|entry| {
            let on = entry.id == step.id;
            self.card(tile(&entry.icon, None, &self.look), &entry.name.en, "PC", on, edit(Edit::Trigger(entry.id.clone())))
        });
        page = page.push(grid(cards.collect(), self.across()));
        let Some(entry) = self.catalog.trigger(&step.id) else { return page.into() };
        let (apps, rest): (Vec<&Param>, Vec<&Param>) = entry.params.iter().partition(|p| p.kind == "app");
        for param in apps {
            page = page.push(widget::Space::new().height(2)).push(self.search("Search apps", &maker.query)).push(self.apps(maker, param, step));
        }
        if !rest.is_empty() {
            page = page.push(self.panel(maker, &Spot::When, step, rest));
        }
        page.into()
    }

    fn apps<'a>(&'a self, maker: &'a Maker, param: &'a Param, step: &'a Step) -> View<'a> {
        let now = step.params.get(&param.id);
        let Some(list) = self.lists.get(&param.kind) else {
            let p = self.look;
            if !self.unlisted.contains(&param.kind) {
                return widget::Space::new().into();
            }
            let again = button("Try Again", p).on_press(Message::Again).view();
            return notice("The list of apps didn’t come.", p).action(again).view();
        };
        let cards: Vec<View<'a>> = list
            .iter()
            .filter(|choice| matches(&maker.query, &[&choice.name, &choice.detail]))
            .map(|choice| {
                let message = edit(Edit::Set(Spot::When, param.id.clone(), choice.value.clone()));
                self.card(tile("app-window", choice.icon.as_ref(), &self.look), &choice.name, &choice.detail, now == Some(&choice.value), message)
            })
            .collect();
        if cards.is_empty() { self.nothing() } else { grid(cards, self.across()) }
    }

    fn does<'a>(&'a self, maker: &'a Maker) -> View<'a> {
        let mut page = widget::column::with_capacity(3).spacing(GAP + 2.0);
        if let Some((i, step)) = maker.at.and_then(|i| Some((i, maker.routine.steps.get(i)?))) {
            page = page.push(self.action(maker, i, step));
        }
        let here = |entry: &&Entry| entry.r#where.iter().any(|place| place == "routine");
        let all: Vec<Entry> = self.catalog.actions.iter().filter(here).cloned().collect();
        page = page.push(self.filters(maker, &all));
        let cards: Vec<View<'a>> = maker
            .found(&self.catalog.actions)
            .into_iter()
            .filter(here)
            .map(|entry| {
                let on = maker.routine.steps.iter().any(|step| step.id == entry.id);
                self.card(tile(&entry.icon, None, &self.look), &entry.name.en, "PC", on, edit(Edit::Act(entry.id.clone())))
            })
            .collect();
        page.push(if cards.is_empty() { self.nothing() } else { grid(cards, self.across()) }).into()
    }

    /// The action chosen in the sentence: what can be said of it.
    fn action<'a>(&'a self, maker: &'a Maker, i: usize, step: &'a Step) -> View<'a> {
        let p = self.look;
        let entry = self.catalog.action(&step.id);
        let name = entry.map_or("Update Lume to use this", |entry| &entry.name.en);
        let head = widget::row::with_capacity(3)
            .spacing(GAP)
            .align_y(Alignment::Center)
            .push(art(entry.map_or("", |entry| &entry.icon), CHECK, p.fg))
            .push(text::emphasized(name, Style::Body).class(ink(p.fg)).width(Length::Fill))
            .push(button("Remove", p).size(ButtonSize::Small).on_press(edit(Edit::Remove(i))).view());
        let mut all = widget::column::with_capacity(8).spacing(14).push(head);
        for param in entry.into_iter().flat_map(|entry| &entry.params) {
            all = all.push(self.param(maker, &Spot::Do(i), param, step.params.get(&param.id)));
        }
        self.carded(all.into())
    }

    fn carded<'a>(&self, content: View<'a>) -> View<'a> {
        let pad = tokens::now().group.row_pad;
        sheet::card(self.look, |_| content).padding([pad[0] + 2.0, pad[1]]).width(Length::Fill).view()
    }

    fn panel<'a>(&'a self, maker: &'a Maker, spot: &Spot, step: &'a Step, params: Vec<&'a Param>) -> View<'a> {
        let all = params.into_iter().map(|param| self.param(maker, spot, param, step.params.get(&param.id)));
        self.carded(widget::column::with_children(all.collect::<Vec<_>>()).spacing(14).into())
    }

    /// A parameter: its name, and the control of its type under it.
    fn param<'a>(&'a self, maker: &'a Maker, spot: &Spot, param: &'a Param, value: Option<&'a Value>) -> View<'a> {
        let p = self.look;
        let label = text::subheadline(sentence::label(param)).class(ink(p.fg_subtle));
        let control = self.control(maker, spot, param, value);
        if param.kind == "bool" {
            return widget::row::with_capacity(2).align_y(Alignment::Center).push(label.width(Length::Fill)).push(control).into();
        }
        widget::column::with_capacity(2).spacing(6).push(label).push(control).into()
    }

    fn control<'a>(&'a self, maker: &'a Maker, spot: &Spot, param: &'a Param, value: Option<&'a Value>) -> View<'a> {
        let p = self.look;
        let value = value.or(param.default.as_ref());
        let (spot, id) = (spot.clone(), param.id.clone());
        let choose = |label: String, on: bool, value: Value| {
            let message = edit(Edit::Set(spot.clone(), id.clone(), value));
            button(label, p).kind(if on { Kind::Chosen } else { Kind::Neutral }).size(ButtonSize::Small).on_press(message).view()
        };
        match param.kind.as_str() {
            "bool" => {
                let on = value.and_then(Value::as_bool).unwrap_or_default();
                switch(on, move |on| edit(Edit::Set(spot.clone(), id.clone(), on.into())), p).view()
            }
            "percent" => {
                let now = value.and_then(Value::as_u64).unwrap_or_default();
                let ends = param.min.unwrap_or(0) as f32..=param.max.unwrap_or(100) as f32;
                let slide = slider(ends, now as f32, move |to| edit(Edit::Set(spot.clone(), id.clone(), (to.round() as u64).into())), p);
                let slide = container(Element::from(slide.step(param.step.unwrap_or(1) as f32))).max_width(SLIDER_W);
                let now = text::text(format!("{now}%"), Style::Readout).class(ink(p.fg)).wrapping(Wrapping::None);
                widget::row::with_capacity(2).spacing(GAP).align_y(Alignment::Center).push(slide).push(now).into()
            }
            "duration" => {
                let now = value.and_then(Value::as_u64).unwrap_or_default();
                chips(durations(param.min, param.max, now).into_iter().map(|ms| choose(sentence::duration(ms), ms == now, ms.into())).collect())
            }
            "text" => {
                let words = value.and_then(sentence::text).unwrap_or_default();
                let input = widget::text_input("", words).on_input(move |text| edit(Edit::Text(spot.clone(), id.clone(), text)));
                container(field(input, false, p).width(Length::Fill)).max_width(FIELD_W * text::scale()).into()
            }
            "display" => {
                let all = [choose("All displays".into(), value.is_some_and(|v| v == "all"), "all".into())];
                let each = self.lists.get(&param.kind).into_iter().flatten().filter(|choice| choice.value != "all");
                chips(all.into_iter().chain(each.map(|c| choose(c.name.clone(), value == Some(&c.value), c.value.clone()))).collect())
            }
            "answers" => match spot {
                Spot::Do(act) => self.answers(maker, act, param, value),
                _ => quiet("Update Lume to use this", &p),
            },
            _ => quiet("Update Lume to use this", &p),
        }
    }

    /// The question's answers: the words of each, and what it does.
    fn answers<'a>(&'a self, maker: &'a Maker, act: usize, param: &'a Param, value: Option<&'a Value>) -> View<'a> {
        let p = self.look;
        let list: &'a [Value] = value.and_then(Value::as_array).map_or(&[], Vec::as_slice);
        let mut all = widget::column::with_capacity(list.len() + 1).spacing(GAP);
        for (nth, of) in list.iter().enumerate() {
            let answer = Answer { act, param: param.id.clone(), nth };
            let says = answer.clone();
            let input = widget::text_input(format!("Up to {ANSWER_MAX} letters"), of["text"].as_str().unwrap_or_default()).on_input(move |text| edit(Edit::AnswerSays(says.clone(), text)));
            let mut line = widget::row::with_capacity(2).spacing(8).align_y(Alignment::Center).push(field(input, false, p).width(Length::Fill));
            if list.len() as u64 > param.min.unwrap_or(0) {
                line = line.push(icon_button(handle("trash"), "Remove Answer", p).on_press(edit(Edit::AnswerRemove(answer.clone()))).view());
            }
            all = all.push(widget::column::with_capacity(2).spacing(6).push(line).push(self.then(maker, answer, &of["do"])));
        }
        if param.max.is_none_or(|most| (list.len() as u64) < most) {
            all = all.push(button("Add Answer", p).size(ButtonSize::Small).icon(handle("plus")).on_press(edit(Edit::AnswerAdd(act, param.id.clone()))).view());
        }
        container(all).max_width(FIELD_W * text::scale()).into()
    }

    fn then<'a>(&'a self, maker: &'a Maker, answer: Answer, steps: &'a Value) -> View<'a> {
        let p = self.look;
        let open = maker.then.as_ref() == Some(&answer);
        let mut all = widget::column::with_capacity(4).spacing(6);
        let mut line = vec![quiet("Then", &p)];
        let steps = steps.as_array().map_or(&[][..], Vec::as_slice);
        let mut params = Vec::new();
        for (i, step) in steps.iter().enumerate() {
            let entry = step["id"].as_str().and_then(|id| self.catalog.action(id));
            let name = entry.map_or("Update Lume to use this", |entry| &entry.name.en);
            line.push(button(name, p).size(ButtonSize::Small).trailing(handle("trash")).on_press(edit(Edit::ThenRemove(answer.clone(), i))).view());
            let spot = Spot::Then(answer.clone(), i);
            params.extend(entry.into_iter().flat_map(|entry| &entry.params).map(|param| self.param(maker, &spot, param, step["params"].get(&param.id))));
        }
        if steps.is_empty() {
            line.push(quiet("go on, and nothing else", &p));
        }
        let toggle = edit(Edit::Then((!open).then(|| answer.clone())));
        line.push(icon_button(handle(if open { "minus" } else { "plus" }), "Add an Action", p).size(ButtonSize::Small).on_press(toggle).view());
        all = all.push(chips(line));
        if open {
            let may = self.catalog.actions.iter().filter(|entry| entry.r#where.iter().any(|place| place == "answer"));
            let each = may.map(|entry| button(&*entry.name.en, p).icon(handle(&entry.icon)).size(ButtonSize::Small).on_press(edit(Edit::ThenAdd(answer.clone(), entry.id.clone()))).view());
            all = all.push(chips(each.collect()));
        }
        all.extend(params).into()
    }

    fn check<'a>(&'a self, maker: &'a Maker) -> View<'a> {
        let p = self.look;
        let hint = sentence::suggested(&maker.routine, &self.catalog, &self.lists);
        let name = widget::text_input(hint, &maker.routine.name).on_input(|name| edit(Edit::Name(name)));
        let name = container(field(name, false, p).width(Length::Fill)).max_width(FIELD_W * text::scale());
        let mut all = widget::column::with_capacity(3).spacing(16).push(widget::column::with_capacity(2).spacing(6).push(quiet("Name", &p)).push(name));
        if sentence::ends(&maker.routine, &self.catalog) {
            let back = switch(maker.routine.end.restore, |on| edit(Edit::Restore(on)), p).view();
            let words = text::text("Put everything back when it ends", Style::Body).class(ink(p.fg)).width(Length::Fill);
            all = all.push(widget::row::with_capacity(2).align_y(Alignment::Center).push(words).push(back));
            if maker.routine.end.restore {
                let usual = self.catalog.trigger(&maker.routine.when.id).and_then(|t| t.end_after_ms).unwrap_or_default();
                let now = maker.routine.end.after_ms.unwrap_or(usual);
                let each = durations(None, Some(600_000), now).into_iter().map(|ms| {
                    let kind = if ms == now { Kind::Chosen } else { Kind::Neutral };
                    button(sentence::duration(ms), p).kind(kind).size(ButtonSize::Small).on_press(edit(Edit::After(ms))).view()
                });
                all = all.push(widget::column::with_capacity(2).spacing(6).push(quiet("Only after it has been over for", &p)).push(chips(each.collect())));
            }
        }
        let page = widget::column::with_capacity(2).spacing(16).push(self.carded(all.into()));
        if maker.is_new() {
            return page.into();
        }
        page.push(button("Delete Routine", p).kind(Kind::Danger).icon(handle("trash")).on_press_maybe((!maker.busy).then_some(Message::Delete)).view()).into()
    }

    /// Under the page: to try it, and to go on.
    fn foot<'a>(&'a self, maker: &'a Maker) -> View<'a> {
        let p = self.look;
        let up = self.ready();
        let whole = maker.open(Page::Check, &self.catalog);
        let next = match maker.page {
            Page::When => Some(Page::Do),
            Page::Do => Some(Page::Check),
            Page::Check => None,
        };
        let (label, message) = match next {
            Some(page) => ("Next", maker.open(page, &self.catalog).then_some(edit(Edit::Page(page)))),
            None if maker.busy => ("Saving…", None),
            None => (if maker.is_new() { "Turn It On" } else { "Save" }, (up && whole).then_some(Message::Save)),
        };
        let go = button(label, p).kind(Kind::Primary).size(ButtonSize::Large).on_press_maybe(message).view();
        let try_it = button(if maker.trying { "Trying…" } else { "Try It" }, p).size(ButtonSize::Large).icon(handle("play"));
        let try_it = try_it.on_press_maybe((up && whole && !maker.trying && !maker.busy).then_some(Message::Try)).view();
        let says = match (up, maker.page) {
            (false, _) if self.unreadable() => "Your routines couldn’t be read.",
            (false, _) => "The routines service isn’t running.",
            (true, Page::When) if maker.open(Page::Do, &self.catalog) => "Next, choose what it does.",
            (true, Page::When) => "Choose what starts it.",
            (true, _) if !whole => "Choose at least one thing to do.",
            _ => "Does it for 5 seconds, then puts it back. Nothing is saved.",
        };
        let says = text::text(says, Style::Callout).class(ink(p.fg_subtle)).width(Length::Fill);
        let row = widget::row::with_capacity(3).spacing(GAP).align_y(Alignment::Center);
        let row = if maker.page == Page::When { row } else { row.push(try_it) };
        let row = container(row.push(says).push(go)).padding([12.0, PAD]);
        let line = container(widget::Space::new().width(Length::Fill).height(tokens::now().sheet.line_w)).class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(p.control.line)),
            ..Default::default()
        })));
        let trouble = maker.trouble.as_ref().map(|says| container(notice(says.as_str(), p).danger().view()).padding([0.0, PAD, 12.0, PAD]));
        widget::column::with_capacity(3).push_maybe(trouble).push(line).push(row).into()
    }
}
