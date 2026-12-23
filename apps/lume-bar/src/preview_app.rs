//! `lume-bar --preview <surface|overlay> [--light|--dark] [--size WxH]
//! [--screen WxH]`: one surface's card, or one overlay, drawn in an ordinary
//! window, for a visual check where layer surfaces cannot be shot (weston
//! headless). The live services feed it as in the bar; it makes no layer,
//! no scrim, takes no shortcut and does not bind the bar's socket, so it
//! runs next to the real bar. The services that act on their own only watch
//! here (lume_shell_core::observer). Every piece counts as Rust's here.

use cosmic::app::{Core, Settings, Task};
use cosmic::iced::{Color, Length, Size, Subscription};
use cosmic::widget::{container, text};
use cosmic::{Application, Element, executor};

use crate::surfaces::{self, Registry, Screen, Shared};
use crate::{Look, MEDIA_TX, Message, media_stream, read_animations, services};

/// How many times the demo opens the card.
const DEMO_OPENS: u32 = 12;

fn later(ms: u64, msg: Message) -> Task<Message> {
    cosmic::task::future(async move {
        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
        msg
    })
}

pub struct Flags {
    pub name: String,
    /// Forced light (false) or dark (true); None follows the system.
    pub dark: Option<bool>,
    /// Keep libcosmic's header bar: its theme and the palette side by side.
    pub header: bool,
    pub screen: Screen,
    /// Draw the window off screen at `scale` once it settled, write it
    /// there (a PAM file), and leave.
    pub shot: Option<String>,
    pub scale: f32,
    pub size: Size,
}

/// Parses the arguments after `--preview`; None prints the usage.
pub fn flags(args: &[String]) -> Option<Flags> {
    let mut it = args.iter();
    let name = it.next()?.clone();
    let mut dark = None;
    let mut header = false;
    let mut size = Size::new(560.0, 820.0);
    let mut screen = (1920.0, 1080.0);
    let mut scale = 1.0;
    let mut shot = None;
    let pair = |v: Option<&String>| -> Option<(f32, f32)> {
        let (w, h) = v?.split_once('x')?;
        Some((w.parse().ok()?, h.parse().ok()?))
    };
    while let Some(a) = it.next() {
        match a.as_str() {
            "--light" => dark = Some(false),
            "--dark" => dark = Some(true),
            "--header" => header = true,
            "--size" => {
                let (w, h) = pair(it.next())?;
                size = Size::new(w, h);
            }
            "--screen" => screen = pair(it.next())?,
            // The shot's: libcosmic does not give an app's scale to iced,
            // and a headless weston has only whole ones.
            "--scale" => scale = it.next()?.parse().ok().filter(|s| (0.5..=4.0).contains(s))?,
            "--shot" => shot = Some(it.next()?.clone()),
            _ => return None,
        }
    }
    let screen = Screen { name: "preview".into(), width: screen.0, height: screen.1, bar: true, focused: true };
    Some(Flags { name, dark, header, screen, shot, scale, size })
}

pub fn usage() -> String {
    let mut names: Vec<&str> = surfaces::NAMES.to_vec();
    names.extend_from_slice(surfaces::OVERLAY_NAMES);
    names.push("bar");
    names.push("glass");
    names.push("symbols");
    names.push("switches");
    format!(
        "usage: lume-bar --preview <name> [--light|--dark] [--header] [--size WxH] [--screen WxH] [--shot FILE.pam [--scale N]]\nnames: {}",
        names.join(", ")
    )
}

pub fn run(flags: Flags) -> cosmic::iced::Result {
    lume_shell_core::observer::set();
    let settings = lume_ui::settings(Settings::default().size(flags.size).exit_on_close(true).load_driver_ahead(false));
    cosmic::app::run::<Preview>(settings, flags)
}

pub struct Preview {
    core: Core,
    flags: Flags,
    sv: services::Services,
    media: lume_shell_core::media::State,
    look: Look,
    animations: bool,
    surfaces: Registry,
    /// `--preview bar`: the topbar itself, drawn, never acting.
    topbar: Option<crate::topbar::Topbar>,
}

impl Preview {
    fn look_for(dark: Option<bool>) -> Look {
        match dark {
            Some(dark) => {
                let i = lume_ui::theme::read();
                // The accent of the theme asked for: the session's own may be
                // the other one.
                let chosen = lume_ui::theme::settings();
                let chosen = chosen.as_ref().and_then(|v| v.get("accent")?.as_str());
                Look::new(dark, lume_ui::theme::accent(chosen, dark), i.shell_opacity)
            }
            None => lume_ui::theme::current(),
        }
    }

    fn ctx(&self) -> crate::topbar::Ctx<'_> {
        crate::topbar::Ctx {
            sv: &self.sv,
            media: &self.media,
            island: self.surfaces.island.surface.pill_state(),
            island_open: false,
            applet_open: false,
            open: Vec::new(),
            island_morph: None,
            look: self.look,
            off: self.look.fg_subtle,
            mark: self.look.accent,
            least: 0.0,
            base_look: self.look,
            config: crate::topbar::TopbarConfig::default(),
            now: chrono::Local::now(),
        }
    }

    /// The topbar's drawn glyphs follow the services and the look.
    fn rebuild_bar(&mut self) {
        if let Some(mut bar) = self.topbar.take() {
            bar.rebuild_glyphs(&self.ctx());
            self.topbar = Some(bar);
        }
    }

    fn shared(&self) -> Shared<'_> {
        Shared {
            look: self.look,
            animations: self.animations,
            config: crate::topbar::TopbarConfig::default(),
            sv: &self.sv,
            media: &self.media,
        }
    }
}

impl Preview {
    /// The view, laid out and drawn by a renderer of its own, at any scale:
    /// what a monitor of that scale gets, pixel for pixel.
    fn shoot(&self, path: &str) -> Result<(), String> {
        use cosmic::iced::core::renderer::{Headless, Style};
        use cosmic::iced::runtime::user_interface::{Cache, UserInterface};

        let scale = self.flags.scale;
        let size = self.flags.size;
        let font = cosmic::font::default();
        let new = <cosmic::Renderer as Headless>::new(font, 14.0.into(), None);
        let mut renderer = cosmic::iced::futures::executor::block_on(new).ok_or("no renderer")?;
        let mut ui = UserInterface::build(self.view(), size, Cache::default(), &mut renderer);
        let theme = cosmic::theme::active();
        let ink = self.look.fg;
        let style = Style { icon_color: ink, text_color: ink, scale_factor: f64::from(scale) };
        let px = Size::new((size.width * scale).round() as u32, (size.height * scale).round() as u32);
        // Images load off the thread and come a draw later.
        let mut rgba = Vec::new();
        for _ in 0..5 {
            ui.draw(&mut renderer, &theme, &style, cosmic::iced::mouse::Cursor::Unavailable);
            rgba = renderer.screenshot(px, scale, self.look.panel);
            std::thread::sleep(std::time::Duration::from_millis(60));
        }
        let mut pam = format!(
            "P7\nWIDTH {}\nHEIGHT {}\nDEPTH 4\nMAXVAL 255\nTUPLTYPE RGB_ALPHA\nENDHDR\n",
            px.width, px.height
        )
        .into_bytes();
        pam.extend_from_slice(&rgba);
        std::fs::write(path, pam).map_err(|e| e.to_string())
    }
}

impl Application for Preview {
    type Executor = executor::Default;
    type Flags = Flags;
    type Message = Message;
    const APP_ID: &'static str = "org.lumeos.BarPreview";

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(mut core: Core, flags: Flags) -> (Self, Task<Message>) {
        // Only the content (the header follows the system theme, not
        // --light/--dark), unless --header asks to compare the two.
        core.window.show_headerbar = flags.header;
        let mut surfaces = Registry::default();
        surfaces.preview_init();
        let mut preview = Preview {
            core,
            look: Self::look_for(flags.dark),
            flags,
            sv: Default::default(),
            media: Default::default(),
            animations: read_animations(),
            surfaces,
            topbar: None,
        };
        crate::hover::set_animated(preview.animations);
        if preview.flags.name == "bar" {
            preview.topbar = Some(crate::topbar::Topbar::new(preview.look));
        }
        let screen = preview.flags.screen.clone();
        let name = preview.flags.name.clone();
        let shared = Shared {
            look: preview.look,
            animations: preview.animations,
            config: crate::topbar::TopbarConfig::default(),
            sv: &preview.sv,
            media: &preview.media,
        };
        if crate::profile::demo() {
            return (preview, later(1500, Message::Demo(0)));
        }
        let mut task = preview.surfaces.preview_open(&name, &shared, &screen);
        if preview.flags.shot.is_some() {
            task = Task::batch([task, later(5000, Message::Shot)]);
        }
        (preview, task)
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Service(update) => {
                let icons = match (&mut self.topbar, &update) {
                    (Some(bar), services::Update::hypr(state)) => bar.sync_icons(state),
                    _ => Task::none(),
                };
                let changed = update.name();
                self.sv.apply(update);
                self.rebuild_bar();
                let shared = Shared {
                    look: self.look,
                    animations: self.animations,
                    config: crate::topbar::TopbarConfig::default(),
                    sv: &self.sv,
                    media: &self.media,
                };
                return Task::batch([icons, self.surfaces.preview_event(surfaces::Event::Services(changed), &shared)]);
            }
            Message::Media(state) => {
                self.media = state;
                let shared = Shared {
                    look: self.look,
                    animations: self.animations,
                    config: crate::topbar::TopbarConfig::default(),
                    sv: &self.sv,
                    media: &self.media,
                };
                return self.surfaces.preview_event(surfaces::Event::Services("media"), &shared);
            }
            Message::MediaCmd(c) => {
                if let Some(tx) = MEDIA_TX.get() {
                    let _ = tx.send(c);
                }
            }
            Message::Look(look) if self.flags.dark.is_none() => {
                self.look = look;
                self.rebuild_bar();
            }
            // Only what the pointer shows (hover) and the icons; a click acts on nothing.
            Message::Topbar(m) => {
                use crate::topbar::Msg;
                if matches!(m, Msg::Hover(_) | Msg::HoverExit(_) | Msg::WsHover(..) | Msg::PointerLeft | Msg::Icons(_))
                    && let Some(mut bar) = self.topbar.take()
                {
                    let _ = bar.update(m, &self.ctx());
                    self.topbar = Some(bar);
                }
            }
            // Open, wait, close, wait: DEMO_OPENS times, then the marks out.
            Message::Demo(step) => {
                if step >= 2 * DEMO_OPENS {
                    crate::profile::flush();
                    std::process::exit(0);
                }
                let open = step % 2 == 0;
                let shared = Shared {
                    look: self.look,
                    animations: self.animations,
                    config: crate::topbar::TopbarConfig::default(),
                    sv: &self.sv,
                    media: &self.media,
                };
                let screen = self.flags.screen.clone();
                let name = self.flags.name.clone();
                let task = self.surfaces.preview_cycle(&name, open, &shared, &screen);
                return task.chain(later(if open { 500 } else { 350 }, Message::Demo(step + 1)));
            }
            Message::Shot => {
                let Some(path) = &self.flags.shot else { return Task::none() };
                if let Err(e) = self.shoot(path) {
                    eprintln!("{path}: {e}");
                    std::process::exit(1);
                }
                std::process::exit(0);
            }
            Message::Surfaces(event) => {
                let shared = Shared {
                    look: self.look,
                    animations: self.animations,
                    config: crate::topbar::TopbarConfig::default(),
                    sv: &self.sv,
                    media: &self.media,
                };
                return self.surfaces.preview_event(event, &shared);
            }
            _ => {}
        }
        Task::none()
    }

    fn view(&self) -> Element<'_, Message> {
        crate::profile::mark("view");
        let shared = self.shared();
        let content = match &self.topbar {
            Some(bar) => container(bar.view(&self.ctx()).map(Message::Topbar))
                .height(crate::BAR_H)
                .padding([0, 12])
                .into(),
            None if self.flags.name == "glass" => glass_sample(self.look.dark),
            None if self.flags.name == "symbols" => symbol_sheet(self.look),
            None if self.flags.name == "switches" => switch_sheet(self.look),
            None => self
                .surfaces
                .preview_view(&self.flags.name, &self.flags.screen, &shared)
                .unwrap_or_else(|| text(usage()).into()),
        };
        crate::profile::mark("view-end");
        // Draw marks around the whole window: under it and over it.
        let content: Element<'_, Message> = if crate::profile::on() {
            cosmic::iced::widget::Stack::new()
                .push(content)
                .push(crate::profile::probe("layout-end", "draw-end"))
                .push_under(crate::profile::probe("layout", "draw-start"))
                .into()
        } else {
            content
        };
        // The desktop behind: the bar's plate, so the card's edge and shadow read.
        let backdrop = Color { a: 1.0, ..self.look.panel };
        container(content)
            .width(Length::Fill)
            .height(Length::Fill)
            .class(cosmic::theme::Container::custom(move |_| cosmic::iced::widget::container::Style {
                background: Some(backdrop.into()),
                ..Default::default()
            }))
            .into()
    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            self.sv.subscription().map(Message::Service),
            Subscription::run(media_stream),
            lume_ui::theme::subscription().map(Message::Look),
            self.surfaces.preview_subscription(),
        ])
    }
}

/// `--preview glass`: lume_ui's capsules on a unified toolbar strip, as an
/// app shows them (the lights would be hyprbars', over the left end).
fn glass_sample<'a>(dark: bool) -> Element<'a, Message> {
    use lume_ui::glass;
    let look = glass::Look::new(dark, glass::Material::current());
    let label = |s: &'static str| text(s).size(lume_ui::text::px(13.0));
    let bar = lume_ui::Toolbar {
        title: "Documents".into(),
        subtitle: None,
        lights: true,
        lights_view: Some(lume_ui::lights::view(lume_ui::lights::State { active: true, hovered: dark }, dark, |_| Message::Noop)),
        start: Vec::new(),
        leading: vec![
            glass::group(
                vec![glass::button(label("\u{2039}"), Some(Message::Noop), look), glass::button(label("\u{203A}"), None, look)],
                look,
            )
            .into(),
        ],
        trailing: vec![
            glass::group(
                vec![
                    glass::toggle_button(label("Grid"), true, Some(Message::Noop), look),
                    glass::button(label("List"), Some(Message::Noop), look),
                    glass::button(label("Columns"), Some(Message::Noop), look),
                ],
                look,
            )
            .into(),
            glass::capsule(glass::button(label("Share"), Some(Message::Noop), look), look).into(),
            glass::capsule(glass::button(label("\u{2315}"), Some(Message::Noop), look), look).into(),
        ],
        colors: lume_ui::unified::Colors::new(dark),
    };
    let body = if dark { Color::from_rgb8(0x1E, 0x1E, 0x1E) } else { Color::from_rgb8(0xF5, 0xF5, 0xF7) };
    cosmic::widget::column::with_children(vec![
        lume_ui::unified_toolbar(bar, Message::Noop, Message::Noop),
        container(cosmic::widget::Space::new())
            .width(Length::Fill)
            .height(Length::Fill)
            .class(cosmic::theme::Container::custom(move |_| cosmic::iced::widget::container::Style {
                background: Some(body.into()),
                ..Default::default()
            }))
            .into(),
    ])
    .into()
}

/// `--preview symbols`: every SF Symbol of lume_ui::symbol, each in SF Pro
/// Text 13 and SF Pro Display 22, regular, semibold and bold, with its name
/// and code, to check the table against the font where SF Pro is installed.
fn symbol_sheet<'a>(look: Look) -> Element<'a, Message> {
    use cosmic::iced::font::Weight;
    use lume_ui::symbol::{sym, symbol};
    const PER_ROW: usize = 4;
    let ink = cosmic::style::Text::Color(look.fg);
    let dim = cosmic::style::Text::Color(look.fg_subtle);
    let weights = [Weight::Normal, Weight::Semibold, Weight::Bold];
    let cell = |name: &'static str, s: lume_ui::symbol::Symbol| -> Element<'a, Message> {
        let mut glyphs: Vec<Element<'a, Message>> = Vec::new();
        for size in [13.0, 22.0] {
            for w in weights {
                glyphs.push(
                    container(symbol(s, size, w).class(ink.clone()))
                        .width(if size < 20.0 { 24.0 } else { 42.0 })
                        .center_x(if size < 20.0 { 24.0 } else { 42.0 })
                        .into(),
                );
            }
        }
        cosmic::widget::column::with_children(vec![
            cosmic::widget::row::with_children(glyphs).align_y(cosmic::iced::Alignment::Center).height(34).into(),
            text(name).size(lume_ui::text::px(10.0)).class(ink.clone()).into(),
            text(format!("U+{:X}", s.char() as u32)).size(lume_ui::text::px(9.0)).class(dim.clone()).into(),
        ])
        .width(214)
        .padding(6)
        .into()
    };
    let rows: Vec<Element<'a, Message>> = sym::ALL
        .chunks(PER_ROW)
        .map(|chunk| cosmic::widget::row::with_children(chunk.iter().map(|&(n, s)| cell(n, s)).collect::<Vec<_>>()).into())
        .collect();
    let head = text(format!(
        "{} symbols. Each: SF Pro Text 13 regular, semibold, bold | SF Pro Display 22 regular, semibold, bold",
        sym::ALL.len()
    ))
    .size(lume_ui::text::px(12.0))
    .class(dim);
    cosmic::widget::scrollable(
        cosmic::widget::column::with_children(std::iter::once::<Element<'a, Message>>(head.into()).chain(rows).collect::<Vec<_>>())
            .padding(12)
            .spacing(2),
    )
    .into()
}

/// `--preview switches`: the round switch (SettingsSwitch.qml) beside
/// Tahoe's, off and on, enabled and not, at each size, on a card; then the
/// round slider and Tahoe's (continuous, stepped with dots, disabled).
fn switch_sheet<'a>(look: Look) -> Element<'a, Message> {
    use lume_ui::shell::switch::switch;
    let ink = cosmic::style::Text::Color(look.fg);
    let sw = |on: bool, tahoe: bool, size: u8, enabled: bool| -> Element<'a, Message> {
        let mut s = switch(on, |_| Message::Noop, look);
        s = match size {
            1 => s.compact(),
            2 => s.mini(),
            _ => s,
        };
        if tahoe {
            s = s.tahoe();
        }
        if !enabled {
            s = s.disabled();
        }
        s.into()
    };
    let line = |label: &'static str, tahoe: bool, size: u8| -> Element<'a, Message> {
        let mut items: Vec<Element<'a, Message>> =
            vec![container(text(label).size(lume_ui::text::px(13.0)).class(ink.clone())).width(150).into()];
        for (on, enabled) in [(false, true), (true, true), (false, false), (true, false)] {
            items.push(container(sw(on, tahoe, size, enabled)).width(64).center_x(64).into());
        }
        cosmic::widget::row::with_children(items).align_y(cosmic::iced::Alignment::Center).height(35).into()
    };
    use lume_ui::shell::slider::tahoe;
    let slide = |label: &'static str, s: Element<'a, Message>| -> Element<'a, Message> {
        cosmic::widget::row::with_children(vec![
            container(text(label).size(lume_ui::text::px(13.0)).class(ink.clone())).width(150).into(),
            container(s).width(256).into(),
        ])
        .align_y(cosmic::iced::Alignment::Center)
        .height(35)
        .into()
    };
    let head = text("off · on · disabled off · disabled on").size(lume_ui::text::px(11.0)).class(cosmic::style::Text::Color(look.fg_subtle));
    let card = container(cosmic::widget::column::with_children(vec![
        head.into(),
        line("Round", false, 0),
        line("Round compact", false, 1),
        line("Round mini", false, 2),
        line("Tahoe", true, 0),
        line("Tahoe compact", true, 1),
        line("Tahoe mini", true, 2),
        slide("Round slider", lume_ui::shell::slider::settings_slider(0.0..=1.0, 0.7, 0.0, |_| Message::Noop, None, look)),
        slide("Tahoe slider", tahoe::slider(0.0..=1.0, 0.7, |_| Message::Noop, look).into()),
        slide("Tahoe stepped", tahoe::slider(0.0..=6.0, 2.0, |_| Message::Noop, look).step(1.0).ticks().into()),
        slide("Tahoe disabled", tahoe::slider(0.0..=1.0, 0.4, |_| Message::Noop, look).disabled().into()),
    ]))
    .padding(14)
    .class(cosmic::style::Container::custom(move |_| cosmic::iced::widget::container::Style {
        background: Some(cosmic::iced::Background::Color(look.card.bg)),
        border: cosmic::iced::Border { radius: 12.0.into(), ..Default::default() },
        ..Default::default()
    }));
    container(card).padding(16).into()
}
