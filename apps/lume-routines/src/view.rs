// SPDX-License-Identifier: GPL-3.0-only
//! The window: its bar and its sidebar, the list, and what is asked over it.

use cosmic::Element;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Border, Color, Length, Padding};
use cosmic::widget::{self, container, icon};
use lume_routines::pick;
use lume_routines::routine::Routine;
use lume_routines::state::{Device, Routine as Theirs};
use lume_routines::texts;
use lume_routines::words::{self, Icon, Press, Tone};
use lume_ui::lights::{self, Light};
use lume_ui::palette::{Palette, READS};
use lume_ui::shell::button::{Kind, Size as ButtonSize, button};
use lume_ui::shell::dialog::{dialog, notice, scrim};
use lume_ui::shell::fast_wheel::fast_wheel;
use lume_ui::shell::group::{Row, group, row};
use lume_ui::shell::segmented::segmented;
use lume_ui::shell::switch::switch;
use lume_ui::shell::window::{self as frame, Event as Bar};
use lume_ui::shell::{focus, melt, side};
use lume_ui::text::{self, Style};
use lume_ui::{sidebar, tokens};
use serde_json::Value;

use crate::art::{art, handle};
use crate::maker::{Asked, Page};
use crate::{App, Engine, Message, now, sentence};

/// Around the page.
pub const PAD: f32 = 28.0;
pub const GAP: f32 = 12.0;
/// A routine's icon, an action's, and the drawing in it.
const TILE: f32 = 36.0;
const DRAWN: f32 = 20.0;
const MARK: f32 = 17.0;
const DOT: f32 = 7.0;
/// The page narrower than this has the sidebar's room too, and a row what it
/// is doing under its name.
const NARROW: f32 = 560.0;
const EMPTY_W: f32 = 340.0;

pub fn ink(color: Color) -> cosmic::theme::Text {
    cosmic::style::Text::Color(color)
}

/// An icon on its plate; an app's own has none.
pub fn tile<'a>(drawn: &str, app: Option<&icon::Handle>, p: &Palette) -> Element<'a, Message> {
    if let Some(app) = app {
        return widget::icon::icon(app.clone()).size(TILE as u16).into();
    }
    let (fill, radius) = (p.control.fill, tokens::now().control.radius);
    container(art(drawn, DRAWN, p.fg))
        .center(TILE)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(fill)),
            border: Border { radius: radius.into(), ..Border::default() },
            ..Default::default()
        })))
        .into()
}

impl App {
    /// The letters are larger, the room is less.
    pub fn room(&self, whole: f32) -> f32 {
        whole / text::scale().max(1.0)
    }

    fn sided(&self) -> bool {
        self.room(self.size.width - tokens::now().side.width) >= NARROW
    }

    /// The width of what is in the page.
    pub fn page_w(&self) -> f32 {
        self.size.width - if self.sided() { tokens::now().side.width } else { 0.0 } - 2.0 * PAD
    }

    pub fn narrow(&self) -> bool {
        self.room(self.page_w()) < NARROW
    }

    pub fn window(&self) -> Element<'_, Message> {
        let p = self.look;
        let sided = self.sided();
        if let Some(id) = self.core.main_window_id() {
            if sided {
                sidebar::declare(id, tokens::now().side.width, self.lights.active);
            } else {
                sidebar::declare_bar(id, self.lights.active);
            }
        }
        let bar = frame::bar(self.lights, p, |event| match event {
            Bar::Lights(event) => Message::Lights(event),
            Bar::Menu => Message::WindowMenu,
            Bar::Drag => Message::Drag,
            Bar::Zoom => Message::Lights(lights::Event::Press(Light::Zoom)),
        })
        .maximized(self.core.window.is_maximized);
        let bar = if sided { bar.side(side::title("Routines", sidebar::on_glass(&p))) } else { bar };
        let (bar, page) = match &self.maker {
            None => (bar, self.list()),
            Some(maker) => {
                let steps = Page::ALL.map(|(page, name)| (name.into(), page == maker.page, Message::Edit(crate::Edit::Page(page))));
                let steps = container(segmented(steps.into(), p).small().view()).center_x(Length::Fill);
                let back = button("Routines", p).icon(handle("back")).on_press(Message::Back).view();
                (bar.start(back).tabs(steps), self.steps(maker))
            }
        };
        let page = frame::page(page, sided, &p);
        let mut under = widget::row::with_capacity(2);
        if sided {
            under = under.push(self.side());
        }
        let under = under.push(page).width(Length::Fill).height(Length::Fill);
        let window: Element<'_, Message> = widget::column::with_capacity(2).push(bar.view()).push(under).into();
        match self.maker.as_ref().and_then(|maker| maker.asked.as_ref()) {
            Some(asked) => cosmic::iced::widget::Stack::with_children(vec![window, scrim(self.question(asked), Some(Message::No), p)]).into(),
            None => window,
        }
    }

    fn question(&self, asked: &Asked) -> Element<'_, Message> {
        let p = self.look.on_sheet();
        let put = |label, kind, message| button(label, p).kind(kind).size(ButtonSize::Large).on_press(message).view();
        let says = |words| text::text(words, Style::Body).class(ink(p.fg_subtle));
        let cancel = put("Cancel", Kind::Neutral, Message::No);
        match asked {
            Asked::Leave { .. } => dialog("Leave without saving?", p)
                .body(says("What you changed in this routine will be lost."))
                .action(cancel)
                .action(put("Don’t Save", Kind::Danger, Message::Yes)),
            Asked::Delete => dialog("Delete this routine?", p)
                .body(says("If it is on now, it is put back first."))
                .action(cancel)
                .action(put("Delete", Kind::Danger, Message::Yes)),
            Asked::DeleteNewer(_) => dialog("This routine was changed somewhere else", p)
                .body(says("Delete it all the same, as it is now?"))
                .action(cancel)
                .action(put("Delete", Kind::Danger, Message::Yes)),
            Asked::Gone => dialog("This routine was deleted somewhere else", p)
                .body(says("Yours can be saved as a new one."))
                .action(cancel)
                .action(put("Save as New", Kind::Primary, Message::Yes)),
            Asked::Stale(_) => dialog("This routine was changed somewhere else", p)
                .body(says("Yours has what you changed here. The other one is what it is now."))
                .action(put("Use That One", Kind::Neutral, Message::UseThat))
                .action(put("Keep Mine", Kind::Primary, Message::Yes)),
        }
        .view()
    }

    fn side(&self) -> Element<'_, Message> {
        let (p, active) = (sidebar::on_glass(&self.look), self.lights.active);
        let count = self.routines.routines.len() + self.theirs().count();
        let count = text::subheadline(count.to_string()).class(ink(p.fg_subtle));
        let all = side::item("Routines", Message::Back).icon(art("list", MARK, p.fg)).trailing(count).chosen(true).focused(active);
        let mut column = widget::column::with_capacity(3).push(side::list(vec![all], self.look)).push(widget::Space::new().height(Length::Fill));
        if self.ready() {
            let (label, drawn) = if self.paused() { ("Resume", "play") } else { ("Stop All", "stop") };
            let stop = side::item(label, Message::Pause(!self.paused())).icon(art(drawn, MARK, p.fg));
            column = column.push(side::list(vec![stop], self.look));
        }
        let bg = sidebar::sheet(&self.look, active);
        container(column.width(Length::Fill).height(Length::Fill))
            .padding([4.0, 10.0, 12.0, 10.0])
            .width(tokens::now().side.width)
            .height(Length::Fill)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(Background::Color(bg)),
                // On whole pixels, as the bar over it ends.
                snap: true,
                ..Default::default()
            })))
            .into()
    }

    fn paused(&self) -> bool {
        self.pc.paused || self.routines.paused
    }

    /// The other devices' routines, with whose they are.
    fn theirs(&self) -> impl Iterator<Item = (&Device, &Theirs)> {
        self.devices.devices.iter().filter(|d| d.id != "pc" && words::is_shown(d)).flat_map(|d| d.routines.iter().map(move |r| (d, r)))
    }

    /// `content` scrolled, going into the bar over it.
    pub fn scrolled<'a>(&self, content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
        let content = container(content).padding(Padding { top: 8.0, right: PAD, bottom: PAD, left: PAD }).width(Length::Fill);
        melt::melting(fast_wheel(content).width(Length::Fill).height(Length::Fill), self.look.window.page)
    }

    fn list(&self) -> Element<'_, Message> {
        let p = self.look;
        let new = button("New Routine", p).kind(Kind::Primary).size(ButtonSize::Large).icon(handle("plus")).on_press_maybe(self.ready().then_some(Message::New));
        let mut head = widget::row::with_capacity(3).spacing(GAP).align_y(Alignment::Center);
        head = head.push(text::emphasized("Routines", Style::LargeTitle).class(ink(p.fg)).wrapping(Wrapping::None).width(Length::Fill));
        if !self.sided() && self.ready() && !self.paused() {
            head = head.push(button("Stop All", p).size(ButtonSize::Large).icon(handle("stop")).on_press(Message::Pause(true)).view());
        }
        let mut page = widget::column::with_capacity(6).spacing(18).push(head.push(new.view()));
        if let Some(trouble) = &self.trouble {
            page = page.push(notice(trouble.as_str(), p).danger().view());
        }
        if self.engine == Engine::Down {
            page = page.push(notice("The routines service isn’t running. Your routines are kept, and nothing happens until it is back.", p).icon(art("away", MARK, p.fg)).view());
        } else if self.unreadable() {
            page = page.push(notice("Your routines couldn’t be read. Nothing in them was changed, and none of them runs until they can be.", p).danger().view());
        } else if self.paused() {
            let resume = button("Resume", p).on_press(Message::Pause(false)).view();
            page = page.push(notice("All routines are stopped.", p).icon(art("stop", MARK, p.fg)).action(resume).view());
        }
        let (mut active, mut ready) = (Vec::new(), Vec::new());
        // What was there before the engine went is not said to be on.
        let up = self.ready();
        for routine in &self.routines.routines {
            let on = up && self.pc.of(&routine.id).is_some_and(|now| now.active);
            if on { &mut active } else { &mut ready }.push(self.mine(routine));
        }
        for (device, routine) in self.theirs() {
            let on = words::said(device, routine, None, false, false).tone == Tone::Now;
            if on { &mut active } else { &mut ready }.push(self.of(device, routine));
        }
        if active.is_empty() && ready.is_empty() {
            // There are none only when the engine said so.
            return self.scrolled(if self.listed && !self.unreadable() { page.push(self.empty()) } else { page });
        }
        if !active.is_empty() {
            page = page.push(group("On now", active, p).view());
        }
        if !ready.is_empty() {
            page = page.push(group("Ready", ready, p).view());
        }
        self.scrolled(page)
    }

    fn empty(&self) -> Element<'_, Message> {
        let p = self.look;
        let words = widget::column::with_capacity(3)
            .spacing(8)
            .align_x(Alignment::Center)
            .push(tile("", None, &p))
            .push(text::emphasized("No Routines Yet", Style::Title3).class(ink(p.fg)))
            .push(
                text::text("When something happens, do something, and put it back after. Start with an app: when it is in front, turn the screen gray.", Style::Body)
                    .align_x(Alignment::Center)
                    .class(ink(p.fg_subtle)),
            )
            .max_width(EMPTY_W * text::scale());
        container(words).center_x(Length::Fill).padding([64.0, 0.0]).into()
    }

    /// What it does now, in its colour, with a mark before it.
    fn doing<'a>(&self, words: String, color: Color, drawn: Option<&str>) -> Element<'a, Message> {
        let mark: Element<'a, Message> = match drawn {
            Some(drawn) => art(drawn, Style::Row.size(), color),
            None => container(widget::Space::new().width(DOT).height(DOT))
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(Background::Color(color)),
                    border: Border { radius: (DOT / 2.0).into(), ..Border::default() },
                    ..Default::default()
                })))
                .into(),
        };
        let words = text::text(words, Style::Callout).class(ink(color)).wrapping(Wrapping::None);
        widget::row::with_capacity(2).spacing(6).align_y(Alignment::Center).push(mark).push(words).into()
    }

    /// On which device it runs.
    fn device(&self, drawn: &str, name: &str) -> Option<Element<'_, Message>> {
        (!self.narrow()).then(|| focus::tip(art(drawn, MARK, self.look.fg_subtle), name.to_string(), self.look))
    }

    /// The app's own icon, of a routine about one.
    pub fn app_icon(&self, kind: &str, value: &Value) -> Option<&icon::Handle> {
        self.lists.get(kind)?.iter().find(|choice| choice.value == *value)?.icon.as_ref()
    }

    fn mine(&self, routine: &Routine) -> Row<'_, Message> {
        let p = self.look;
        let up = self.ready();
        let trigger = self.catalog.trigger(&routine.when.id);
        let app = trigger.and_then(|t| t.params.iter().find_map(|param| self.app_icon(&param.kind, routine.when.params.get(&param.id)?)));
        let now = self.pc.of(&routine.id).filter(|_| up);
        let on = self.going.get(&routine.id).copied().unwrap_or(routine.enabled);
        let mut end = widget::row::with_capacity(4).spacing(GAP).align_y(Alignment::Center);
        let mut says = sentence::whole(routine, &self.catalog, &self.lists);
        if let Some(code) = now.and_then(|now| now.error.as_deref()) {
            says = format!("{}. {says}", crate::link::said(code));
            end = end.push(art("away", MARK, p.on_row(p.danger, READS)));
        }
        if let Some(now) = now.filter(|now| now.active) {
            let time = now.since_ms.map_or_else(|| "On now".into(), |since| now::lasting(since, now::now_ms()));
            if self.narrow() {
                says = format!("{time}. {says}");
            } else {
                end = end.push(self.doing(time, p.on_row(p.success, READS), None));
            }
            end = end.push(button("Stop", p).size(ButtonSize::Small).on_press(Message::Stop(routine.id.clone())).view());
        } else if let Some(until) = now.and_then(|now| now.resting_until_ms).filter(|_| on) {
            let time = texts::resting(until, self.pc.h24);
            if self.narrow() {
                says = format!("{time}. {says}");
            } else {
                end = end.push(self.doing(time, p.on_row(p.warn, READS), Some("clock")));
            }
            // Turned on, though it is on already: that ends the rest.
            end = end.push(button("Resume Now", p).size(ButtonSize::Small).on_press(Message::Switch(routine.id.clone(), true)).view());
        }
        let id = routine.id.clone();
        let knob = switch(on, move |on| Message::Switch(id.clone(), on), p);
        let knob = if up && !self.going.contains_key(&routine.id) { knob } else { knob.disabled() };
        end = end.push_maybe(self.device("pc", "This PC")).push(knob.view());
        let line = row(routine.name.clone()).detail(says).leading(tile(trigger.map_or("", |t| &t.icon), app, &p)).trailing(end);
        if up { line.on_press(Message::Open(routine.id.clone())) } else { line }
    }

    fn of<'a>(&'a self, device: &'a Device, routine: &'a Theirs) -> Row<'a, Message> {
        let p = self.look;
        let key = pick::key(device, routine);
        let asked = self.asks.get(&key);
        let said = words::said(device, routine, asked, false, false);
        let (color, drawn) = match said.tone {
            Tone::Plain => (p.fg_subtle, Some("")),
            Tone::Now => (p.on_row(p.success, READS), None),
            Tone::Waits => (p.on_row(p.warn, READS), Some("clock")),
        };
        // On and off are the switch's to say.
        let quiet = asked.is_none() && said.tone == Tone::Plain && matches!(said.press, Press::Set(_));
        let mut end = widget::row::with_capacity(3).spacing(GAP).align_y(Alignment::Center);
        let mut says = now::own(&routine.id).to_string();
        if !quiet && self.narrow() {
            says = if says.is_empty() { said.words.into() } else { format!("{}. {says}", said.words) };
        } else if !quiet {
            end = end.push(match drawn {
                Some("") => text::text(said.words, Style::Callout).class(ink(color)).wrapping(Wrapping::None).into(),
                drawn => self.doing(said.words.into(), color, drawn),
            });
        }
        let knob = switch(said.lit, move |on| Message::Ask(key.clone(), on), p);
        let knob = if matches!(said.press, Press::Set(_)) { knob } else { knob.disabled() };
        end = end.push_maybe(self.device("phone", &device.name)).push(knob.view());
        let drawn = match words::icon(&routine.id) {
            Icon::Airplane => "airplane",
            Icon::Battery => "battery",
            Icon::Speed => "gauge",
            Icon::Wallpaper => "picture",
            Icon::Routine => "",
        };
        let line = row(words::name(routine, false, false)).leading(tile(drawn, None, &p)).trailing(end);
        let line = if says.is_empty() { line } else { line.detail(says) };
        if said.press == Press::Pair { line.on_press(Message::Devs) } else { line }
    }
}
