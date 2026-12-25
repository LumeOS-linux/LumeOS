// SPDX-License-Identifier: GPL-3.0-only
//! lume Routines: what the PC does by itself when something happens, and puts
//! back after. The list of them, each with its switch, and the making of one in
//! three steps, written as a sentence.
//!
//! `lume-routined` runs them and keeps them: this window only asks it, over
//! its socket (link.rs), and draws what it says. What there is to choose from
//! is its catalogue. The phone's own four are told of by lumed, and are only
//! turned on and off here.

mod art;
mod draft;
mod link;
mod maker;
mod now;
mod sentence;
mod steps;
mod view;

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use cosmic::app::{Core, Settings, Task};
use cosmic::iced::futures::SinkExt;
use cosmic::iced::keyboard::{self, Key, key::Named};
use cosmic::iced::{self, Color, Event as IcedEvent, Size, Subscription, event, window};
use cosmic::{Element, executor};
use lume_routines::catalog::Catalog;
use lume_routines::pick::{self, Asks};
use lume_routines::routine::{Routine, Routines};
use lume_routines::state::{self, State};
use lume_routines::texts;
use lume_ui::lights::{self, Light};
use lume_ui::palette::Palette;
use serde_json::{Value, json};

use draft::Drafts;
use link::{Choice, News, Refusal};
use maker::{Asked, Edit, Maker, Page};
use sentence::Lists;

const APP_ID: &str = "org.lumeos.Routines";
const SIZE: Size = Size::new(1100.0, 740.0);
const LEAST: Size = Size::new(480.0, 420.0);
/// How often what is said of the time is said again.
const MINUTE: Duration = Duration::from_secs(20);
/// From a change to its being on the disk.
const KEEP: Duration = Duration::from_millis(500);

fn main() -> iced::Result {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let settings = lume_ui::settings(Settings::default());
    let settings = settings.size(SIZE).size_limits(iced::Limits::NONE.min_width(LEAST.width).min_height(LEAST.height));
    // What is being made is kept first: see `App::close`.
    let settings = settings.exit_on_close(false);
    lume_ui::sidebar::init(APP_ID);
    cosmic::app::run::<App>(settings, draft::folder().map_or_else(Drafts::default, |folder| Drafts::open(&folder)))
}

/// The engine, as far as this window knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Engine {
    Asked,
    Up,
    Down,
}

#[derive(Debug, Clone)]
enum Message {
    Look(Palette),
    Lights(lights::Event),
    Drag,
    WindowMenu,
    Sized(window::Id, Size),
    Fullscreen(bool),
    News(News),
    Devices(State),
    Minute,
    Choices(String, Result<Vec<Choice>, Refusal>),
    /// To ask again what a parameter may be.
    Again,
    /// Turns one of this PC's on or off.
    Switch(String, bool),
    Switched(String, Result<Value, Refusal>),
    Stop(String),
    /// All of them stopped, or let go on.
    Pause(bool),
    Done(Result<Value, Refusal>),
    /// One of a device's: `<device>/<id>`.
    Ask(String, bool),
    Answered(String, u64, bool),
    Rest(String, u64),
    Devs,
    New,
    Open(String),
    Edit(Edit),
    Back,
    /// The window's, by its button or by the compositor.
    Close,
    /// What is being made is put on the disk.
    Keep,
    Try,
    /// Of the maker of this number, as the two under it.
    Tried(u64, Result<Value, Refusal>),
    Save,
    Saved(u64, Result<Routine, Refusal>),
    Delete,
    /// With the `id` of what was to be erased.
    Deleted(u64, String, Result<Value, Refusal>),
    /// What was asked in a dialog: go on with it, or not.
    Yes,
    No,
    /// Of a routine changed somewhere else: what is there now.
    UseThat,
    Escape,
}

struct App {
    core: Core,
    look: Palette,
    lights: lights::State,
    size: Size,
    engine: Engine,
    catalog: Catalog,
    pc: now::Pc,
    routines: Routines,
    /// The routines came, as they are.
    listed: bool,
    /// They came, and not as a list this window knows.
    unread: bool,
    /// Being turned on or off.
    going: HashMap<String, bool>,
    devices: State,
    asks: Asks,
    lists: Lists,
    /// What did not come when it was asked for.
    unlisted: HashSet<String>,
    /// How many makers there were.
    makers: u64,
    maker: Option<Maker>,
    trouble: Option<String>,
    drafts: Drafts,
    /// A change is about to be put on the disk.
    keeping: bool,
    /// The window goes once the engine has answered.
    closing: bool,
}

fn after<M: Send + 'static>(time: Duration, message: M) -> Task<M> {
    cosmic::task::future(async move {
        tokio::time::sleep(time).await;
        message
    })
}

impl App {
    fn ask(request: Value, then: impl FnOnce(Result<Value, Refusal>) -> Message + Send + 'static) -> Task<Message> {
        cosmic::task::future(async move { then(link::ask(request).await) })
    }

    /// What a parameter may be is asked for once it can be chosen.
    fn choices(&self) -> Task<Message> {
        let mut kinds: Vec<&String> = self.catalog.triggers.iter().chain(&self.catalog.actions).flat_map(|e| &e.params).map(|p| &p.kind).filter(|kind| ["app", "display"].contains(&kind.as_str())).collect();
        kinds.sort_unstable();
        kinds.dedup();
        Task::batch(kinds.into_iter().cloned().map(|kind| {
            cosmic::task::future(async move {
                let list = link::choices(kind.clone()).await;
                Message::Choices(kind, list)
            })
        }))
    }

    fn news(&mut self, news: News) -> Task<Message> {
        match news {
            News::Up(catalog) => {
                (self.engine, self.catalog, self.trouble) = (Engine::Up, *catalog, None);
                return self.choices();
            }
            News::Down => {
                self.engine = Engine::Down;
                // What the maker asked ends by itself, with no answer.
                self.going.clear();
            }
            News::Now(pc) => self.pc = now::Pc { h24: texts::h24(), ..pc },
            News::Routines(routines) => {
                (self.routines, self.listed, self.unread) = (routines, true, false);
                self.settle();
            }
            News::Unread => {
                self.unread = true;
            }
        }
        Task::none()
    }

    /// The routines are there and could not be read, by the engine or here:
    /// that is not to have none.
    fn unreadable(&self) -> bool {
        self.engine == Engine::Up && (self.unread || !self.pc.available)
    }

    /// Whether the engine may be asked to change something.
    fn ready(&self) -> bool {
        self.engine == Engine::Up && !self.unreadable()
    }

    /// Has on the disk what would be lost with the window; whether it is.
    fn keep(&mut self) -> bool {
        let kept = self.drafts.keep(self.maker.as_ref().and_then(Maker::draft));
        if let Err(e) = &kept {
            log::warn!("the draft was not kept: {e}");
        }
        kept.is_ok()
    }

    /// Closes the window. What was not saved is there when it opens again;
    /// only what could not be kept is asked about.
    fn close(&mut self) -> Task<Message> {
        let kept = self.keep();
        if let Some(maker) = &mut self.maker {
            // Kept now and saved a moment later, it would be there twice.
            if maker.busy && !self.closing {
                self.closing = true;
                return Task::none();
            }
            if !kept && maker.changed() {
                self.closing = false;
                maker.asked = Some(Asked::Leave { close: true });
                return Task::none();
            }
        }
        self.drafts.sync();
        // The next window may have the place: the process may end later.
        self.drafts = Drafts::default();
        self.maker = None;
        iced::exit()
    }

    /// The engine has answered of what was saved or erased.
    fn answered(&mut self) -> Task<Message> {
        if self.closing { self.close() } else { Task::none() }
    }

    /// Goes back to the list, or asks first when something would be lost.
    fn leave(&mut self) {
        match &mut self.maker {
            // It may be saved already: leaving it could promise what is not so.
            Some(maker) if maker.busy => {}
            Some(maker) if maker.changed() && maker.asked.is_none() => maker.asked = Some(Asked::Leave { close: false }),
            _ => self.maker = None,
        }
    }

    fn save(&mut self) -> Task<Message> {
        let ready = self.ready();
        let Some(maker) = self.maker.as_mut().filter(|maker| !maker.busy) else { return Task::none() };
        if !ready || !maker.open(Page::Check, &self.catalog) {
            return Task::none();
        }
        let (nth, routine) = (maker.nth, maker.finished(&self.catalog, &self.lists));
        let routine = maker.send(routine);
        cosmic::task::future(async move { Message::Saved(nth, link::save(routine).await) })
    }

    /// Erases it as it is at `rev`, and at no other.
    fn delete(&mut self, rev: u64) -> Task<Message> {
        let Some(maker) = self.maker.as_mut().filter(|maker| !maker.busy) else { return Task::none() };
        (maker.busy, maker.trouble) = (true, None);
        let (nth, id) = (maker.nth, maker.routine.id.clone());
        Self::ask(json!({ "cmd": "delete", "id": id, "base_rev": rev }), move |done| Message::Deleted(nth, id, done))
    }

    /// Opens `maker`, as one of its own.
    fn make(&mut self, mut maker: Maker) {
        self.makers += 1;
        maker.nth = self.makers;
        self.maker = Some(maker);
    }

    /// The maker an answer is of, which waits for it no more.
    fn waiting(&mut self, nth: u64) -> Option<&mut Maker> {
        let maker = self.maker.as_mut().filter(|maker| maker.nth == nth)?;
        maker.busy = false;
        Some(maker)
    }

    /// `routine` in the list, before the engine tells of all of it.
    fn listed_now(&mut self, routine: Routine) {
        match self.routines.routines.iter_mut().find(|r| r.id == routine.id) {
            Some(old) => *old = routine,
            None => self.routines.routines.push(routine),
        }
    }

    /// Saved with no answer, it may be in the list that came.
    fn settle(&mut self) {
        if self.maker.as_mut().is_some_and(|maker| maker.settled(&self.routines.routines)) {
            self.maker = None;
        }
    }

    fn told(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Look(look) => {
                self.look = look;
                lume_ui::sidebar::reload();
            }
            Message::Lights(event) => match self.lights.update(event) {
                Some(Light::Close) => return self.close(),
                Some(Light::Minimize) => {
                    self.lights.hovered = false;
                    lights::minimize();
                }
                Some(Light::Zoom) => lights::zoom(),
                None => {}
            },
            Message::Drag => return self.core.drag(None),
            Message::WindowMenu => return lume_ui::shell::window::menu(self.core.main_window_id()),
            Message::Sized(id, size) => {
                if self.core.main_window_id() == Some(id) {
                    self.size = size;
                }
            }
            Message::Fullscreen(on) => lume_ui::sidebar::set_fullscreen(on),
            Message::News(news) => return self.news(news),
            Message::Devices(devices) => self.devices = devices,
            // Drawn again, it says the time there is by now.
            Message::Minute => {}
            Message::Choices(kind, Ok(list)) => {
                self.unlisted.remove(&kind);
                self.lists.insert(kind, list);
            }
            Message::Choices(kind, Err(_)) => {
                self.unlisted.insert(kind);
            }
            Message::Again => {
                self.unlisted.clear();
                return self.choices();
            }
            Message::Switch(id, on) => {
                self.trouble = None;
                self.going.insert(id.clone(), on);
                let request = json!({ "cmd": "set", "id": id, "on": on });
                return Self::ask(request, move |done| Message::Switched(id, done));
            }
            Message::Switched(id, done) => {
                let on = self.going.remove(&id);
                match done {
                    // The list with it may come a moment later than the answer.
                    Ok(_) => {
                        if let (Some(on), Some(routine)) = (on, self.routines.routines.iter_mut().find(|r| r.id == id)) {
                            routine.enabled = on;
                        }
                    }
                    Err(refusal) => self.trouble = Some(refusal.says),
                }
            }
            Message::Stop(id) => return Self::ask(json!({ "cmd": "stop", "id": id }), Message::Done),
            Message::Pause(on) => {
                self.trouble = None;
                return Self::ask(json!({ "cmd": if on { "stop_all" } else { "resume" } }), Message::Done);
            }
            Message::Done(done) => {
                if let Err(refusal) = done {
                    self.trouble = Some(refusal.says);
                }
            }
            Message::Ask(key, on) => {
                let Some((device, routine)) = pick::find(&self.devices, &key).map(|(d, r)| (d.id.clone(), r.id.clone())) else { return Task::none() };
                let n = self.asks.go(&key);
                return cosmic::task::future(async move {
                    let ok = lume_routines::ask::set(&device, &routine, on).await.is_ok();
                    Message::Answered(key, n, ok)
                });
            }
            Message::Answered(key, n, ok) => {
                if let Some(failed) = self.asks.end(&key, n, ok) {
                    return after(lume_routines::ask::FAILED, Message::Rest(key, failed));
                }
            }
            Message::Rest(key, n) => self.asks.rest(&key, n),
            Message::Devs => {
                std::thread::spawn(|| {
                    if let Err(e) = std::process::Command::new(ours("lume-settings")).arg("devices").status() {
                        log::warn!("lume-settings: {e}");
                    }
                });
            }
            Message::New if !self.ready() => {}
            Message::New => {
                self.make(Maker::new(&self.catalog));
                // An app put in since the window opened.
                return self.choices();
            }
            Message::Open(id) => {
                let Some(routine) = self.routines.routines.iter().find(|r| r.id == id) else { return Task::none() };
                let maker = Maker::of(routine.clone());
                self.make(maker);
                return self.choices();
            }
            Message::Edit(edit) => {
                if let Some(maker) = self.maker.as_mut().filter(|maker| !maker.busy) {
                    maker.update(edit, &self.catalog);
                }
            }
            Message::Back => self.leave(),
            Message::Close => return self.close(),
            Message::Keep => {
                self.keeping = false;
                self.keep();
            }
            Message::Try => {
                let Some(maker) = self.maker.as_mut().filter(|maker| !maker.trying) else { return Task::none() };
                maker.trying = true;
                maker.trouble = None;
                let (nth, routine) = (maker.nth, maker.finished(&self.catalog, &self.lists));
                return Self::ask(json!({ "cmd": "try", "routine": routine }), move |done| Message::Tried(nth, done));
            }
            Message::Tried(nth, done) => {
                if let Some(maker) = self.maker.as_mut().filter(|maker| maker.nth == nth) {
                    maker.trying = false;
                    maker.trouble = done.err().map(|refusal| refusal.says);
                }
            }
            Message::Save => return self.save(),
            Message::Saved(nth, Ok(routine)) => {
                self.listed_now(routine);
                if self.waiting(nth).is_some() {
                    self.maker = None;
                    return self.answered();
                }
            }
            Message::Saved(nth, Err(refusal)) => {
                let Some(maker) = self.waiting(nth) else {
                    self.trouble = Some(refusal.says);
                    return Task::none();
                };
                if let Some(newer) = refusal.newer {
                    let new = maker.is_new();
                    if maker.settled(std::slice::from_ref(&newer)) {
                        // It was saved the time before, with no answer.
                        self.listed_now(*newer);
                        self.maker = None;
                    } else if new && !maker.is_new() {
                        // What was saved then is an older one of this.
                        let again = self.save();
                        if self.maker.as_ref().is_some_and(|maker| maker.busy) {
                            return again;
                        }
                    } else {
                        maker.not_saved();
                        maker.asked = Some(Asked::Stale(newer));
                    }
                } else if refusal.is_unknown() {
                    maker.trouble = Some("The routines service didn’t answer. It may have been saved. You can save it again: it won’t be there twice.".into());
                    self.settle();
                } else {
                    maker.not_saved();
                    if refusal.code == "unknown_routine" {
                        maker.asked = Some(Asked::Gone);
                    } else {
                        maker.trouble = Some(refusal.says);
                    }
                }
                return self.answered();
            }
            Message::Deleted(nth, id, done) => {
                let refusal = match done {
                    // Gone already, it is as it was asked to be.
                    Err(refusal) if refusal.code != "unknown_routine" => Some(refusal),
                    _ => None,
                };
                if refusal.is_none() {
                    self.routines.routines.retain(|r| r.id != id);
                }
                match (self.waiting(nth), refusal) {
                    (Some(_), None) => self.maker = None,
                    (Some(maker), Some(refusal)) => match refusal.newer {
                        Some(newer) => maker.asked = Some(Asked::DeleteNewer(newer.rev)),
                        None => maker.trouble = Some(refusal.says),
                    },
                    (None, Some(refusal)) => {
                        self.trouble = Some(refusal.says);
                        return Task::none();
                    }
                    (None, None) => return Task::none(),
                }
                // It is still there: the window does not go without saying it.
                if self.maker.is_some() {
                    self.closing = false;
                }
                return self.answered();
            }
            Message::Delete => {
                if let Some(maker) = &mut self.maker {
                    maker.asked = Some(Asked::Delete);
                }
            }
            Message::Yes => match self.maker.as_mut().and_then(|maker| maker.asked.take()) {
                Some(Asked::Leave { close }) => {
                    self.maker = None;
                    return if close { self.close() } else { Task::none() };
                }
                Some(Asked::Delete) => {
                    let rev = self.maker.as_ref().map_or(0, |maker| maker.routine.rev);
                    return self.delete(rev);
                }
                Some(Asked::DeleteNewer(rev)) => return self.delete(rev),
                Some(Asked::Gone) => {
                    if let Some(maker) = &mut self.maker {
                        maker.renew();
                    }
                    return self.save();
                }
                Some(Asked::Stale(newer)) => {
                    if let Some(maker) = &mut self.maker {
                        maker.routine.rev = newer.rev;
                    }
                    return self.save();
                }
                None => {}
            },
            Message::UseThat => {
                if let Some(Asked::Stale(newer)) = self.maker.as_mut().and_then(|maker| maker.asked.take()) {
                    self.make(Maker::of(*newer));
                }
            }
            Message::No => {
                if let Some(maker) = &mut self.maker {
                    maker.asked = None;
                }
            }
            Message::Escape => match &mut self.maker {
                Some(maker) if maker.asked.is_some() => maker.asked = None,
                Some(_) => self.leave(),
                None => {}
            },
        }
        Task::none()
    }
}

impl cosmic::Application for App {
    type Executor = executor::Default;
    type Flags = Drafts;
    type Message = Message;
    const APP_ID: &'static str = APP_ID;

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(mut core: Core, drafts: Drafts) -> (Self, Task<Message>) {
        core.window.content_container = false;
        // The window's bar is ours, with its frame in it.
        core.window.show_headerbar = false;
        lume_ui::shell::window::own_frame(&mut core.window);
        let app = App {
            core,
            look: lume_ui::theme::current(),
            lights: lights::State::default(),
            size: SIZE,
            engine: Engine::Asked,
            catalog: Catalog::get().clone(),
            pc: now::Pc::default(),
            routines: Routines::default(),
            listed: false,
            unread: false,
            going: HashMap::new(),
            devices: State::default(),
            asks: Asks::default(),
            lists: Lists::new(),
            unlisted: HashSet::new(),
            makers: 0,
            maker: drafts.kept().cloned().map(Maker::back),
            trouble: None,
            drafts,
            keeping: false,
            closing: false,
        };
        (app, Task::none())
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        let tried = matches!(message, Message::Keep);
        let task = self.told(message);
        if tried || self.keeping || self.closing {
            return task;
        }
        match self.maker.as_ref().and_then(Maker::draft) {
            // Saved or left, it is not to come back.
            None => {
                self.keep();
                task
            }
            Some(draft) if self.drafts.kept() == Some(&draft) => task,
            Some(_) => {
                self.keeping = true;
                Task::batch([task, after(KEEP, Message::Keep)])
            }
        }
    }

    /// The window is gone without having asked.
    fn on_close_requested(&self, id: window::Id) -> Option<Message> {
        (self.core.main_window_id() == Some(id)).then_some(Message::Close)
    }

    fn on_app_exit(&mut self) -> Option<Message> {
        Some(Message::Close)
    }

    fn style(&self) -> Option<iced::theme::Style> {
        // In the new look the bar, which may be clear, and the page paint all
        // of the window.
        lume_ui::tokens::now().nevoa().then_some(iced::theme::Style { background_color: Color::TRANSPARENT, text_color: self.look.fg, icon_color: self.look.fg })
    }

    fn view(&self) -> Element<'_, Message> {
        self.window()
    }

    fn subscription(&self) -> Subscription<Message> {
        let mut all = vec![
            lume_ui::theme::subscription().map(Message::Look),
            lights::focus().map(|on| Message::Lights(lights::Event::Focus(on))),
            Subscription::run(link::engine_news).map(Message::News),
            Subscription::run(devices),
            event::listen_with(|event, status, id| match event {
                IcedEvent::Window(window::Event::Resized(size)) => Some(Message::Sized(id, size)),
                IcedEvent::Keyboard(keyboard::Event::KeyPressed { key: Key::Named(Named::Escape), .. }) if status == event::Status::Ignored => Some(Message::Escape),
                // The compositor's: libcosmic tells only of the window's end.
                IcedEvent::Window(window::Event::CloseRequested) => Some(Message::Close),
                _ => lume_ui::sidebar::fullscreen_event(&event).map(Message::Fullscreen),
            }),
        ];
        if self.pc.routines.iter().any(|r| r.active) {
            all.push(Subscription::run(minutes));
        }
        Subscription::batch(all)
    }
}

/// One of our programs: beside this one, or where the session finds its own.
fn ours(name: &str) -> std::path::PathBuf {
    let home = std::env::var_os("HOME").map(|home| std::path::Path::new(&home).join(".local/bin"));
    let beside = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.to_path_buf()));
    beside.into_iter().chain(home).map(|dir| dir.join(name)).find(|path| path.is_file()).unwrap_or_else(|| name.into())
}

/// Each device's routines, now and as they change.
fn devices() -> impl iced::futures::Stream<Item = Message> {
    iced::stream::channel(4, async |mut out: iced::futures::channel::mpsc::Sender<Message>| {
        let mut all = state::spawn();
        loop {
            let now = all.borrow_and_update().clone();
            if out.send(Message::Devices(now)).await.is_err() || all.changed().await.is_err() {
                return;
            }
        }
    })
}

fn minutes() -> impl iced::futures::Stream<Item = Message> {
    iced::stream::channel(1, async |mut out: iced::futures::channel::mpsc::Sender<Message>| {
        loop {
            tokio::time::sleep(MINUTE).await;
            if out.send(Message::Minute).await.is_err() {
                return;
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::maker::Spot;

    fn app() -> App {
        with(Drafts::default())
    }

    fn with(drafts: Drafts) -> App {
        let mut app = <App as cosmic::Application>::init(Core::default(), drafts).0;
        tell(&mut app, Message::News(News::Up(Box::new(Catalog::get().clone()))));
        tell(&mut app, Message::News(News::Routines(serde_json::from_str(include_str!("../tests/contrato/routines.json")).unwrap())));
        tell(&mut app, Message::News(News::Now(serde_json::from_str(include_str!("../tests/contrato/state-pc.json")).unwrap())));
        app
    }

    fn tell(app: &mut App, message: Message) {
        let _ = cosmic::Application::update(app, message);
    }

    fn newer(app: &App) -> Box<Routine> {
        Box::new(Routine { rev: 9, name: "Theirs".into(), ..app.routines.routines[0].clone() })
    }

    fn opened() -> App {
        let mut app = app();
        tell(&mut app, Message::Open("r-7f3a90c2".into()));
        tell(&mut app, Message::Edit(Edit::Name("Mine".into())));
        app
    }

    #[test]
    fn what_was_not_saved_is_asked_about_before_it_is_lost() {
        let mut app = opened();
        tell(&mut app, Message::Back);
        assert_eq!(app.maker.as_ref().unwrap().asked, Some(Asked::Leave { close: false }));
        tell(&mut app, Message::Escape);
        assert!(app.maker.as_ref().is_some_and(|m| m.asked.is_none() && m.routine.name == "Mine"));
        tell(&mut app, Message::Back);
        tell(&mut app, Message::Yes);
        assert!(app.maker.is_none());
        // With nothing changed there is nothing to ask.
        tell(&mut app, Message::Open("r-7f3a90c2".into()));
        tell(&mut app, Message::Back);
        assert!(app.maker.is_none());
    }

    /// The engine's answer of the maker that is open.
    fn answer(app: &mut App, done: Result<Routine, Refusal>) {
        let nth = app.maker.as_ref().unwrap().nth;
        tell(app, Message::Saved(nth, done));
    }

    /// Two routines, and the second being changed, with an answer of the
    /// first still to come.
    fn late() -> (App, u64, Routine) {
        let mut app = app();
        let first = app.routines.routines[0].clone();
        app.routines.routines.push(Routine { id: "r-00000002".into(), name: "Second".into(), ..first.clone() });
        tell(&mut app, Message::Open(first.id.clone()));
        let nth = app.maker.as_ref().unwrap().nth;
        app.maker = None;
        tell(&mut app, Message::Open("r-00000002".into()));
        tell(&mut app, Message::Edit(Edit::Name("Mine".into())));
        (app, nth, first)
    }

    #[test]
    fn an_answer_of_another_routine_leaves_this_one_alone() {
        let stale = |first: &Routine| Refusal { newer: Some(Box::new(first.clone())), ..Refusal::of("stale") };
        let answers: [fn(u64, Routine, Refusal) -> Message; 8] = [
            |nth, first, _| Message::Saved(nth, Ok(Routine { rev: 5, ..first })),
            |nth, _, _| Message::Saved(nth, Err(Refusal::of("failed"))),
            |nth, _, stale| Message::Saved(nth, Err(stale)),
            |nth, _, _| Message::Saved(nth, Err(Refusal::unknown())),
            |nth, first, _| Message::Deleted(nth, first.id, Ok(Value::Null)),
            |nth, first, stale| Message::Deleted(nth, first.id, Err(stale)),
            |nth, first, _| Message::Deleted(nth, first.id, Err(Refusal::of("failed"))),
            |nth, _, _| Message::Tried(nth, Err(Refusal::of("failed"))),
        ];
        for (i, of) in answers.into_iter().enumerate() {
            let (mut app, nth, first) = late();
            let stale = stale(&first);
            // The one open is waiting for its own.
            tell(&mut app, Message::Save);
            tell(&mut app, of(nth, first, stale));
            let maker = app.maker.as_ref().unwrap();
            assert_eq!((maker.routine.id.as_str(), maker.routine.name.as_str(), maker.busy), ("r-00000002", "Mine", true), "{i}");
            assert!(maker.asked.is_none() && maker.trouble.is_none(), "{i}");
            assert!(app.routines.routines.iter().any(|r| r.id == "r-00000002"), "{i}");
        }
    }

    #[test]
    fn while_it_is_saved_it_is_not_left() {
        let mut app = opened();
        tell(&mut app, Message::Save);
        for message in [Message::Back, Message::Escape] {
            tell(&mut app, message);
            assert!(app.maker.as_ref().is_some_and(|maker| maker.busy && maker.asked.is_none()));
        }
        // Not even with the engine gone: its answer ends by itself.
        tell(&mut app, Message::News(News::Down));
        assert!(app.maker.as_ref().unwrap().busy);
    }

    /// Erasing one changed somewhere else is asked again, and never saves.
    #[test]
    fn erasing_what_changed_erases_it_as_it_is_now() {
        let mut app = opened();
        tell(&mut app, Message::Delete);
        tell(&mut app, Message::Yes);
        let nth = app.maker.as_ref().unwrap().nth;
        let stale = Refusal { newer: Some(newer(&app)), ..Refusal::of("stale") };
        tell(&mut app, Message::Deleted(nth, "r-7f3a90c2".into(), Err(stale)));
        assert_eq!(app.maker.as_ref().unwrap().asked, Some(Asked::DeleteNewer(9)));
        // Not erased, it goes on from its own version: to save it asks too.
        let mut kept = copy(&app);
        tell(&mut kept, Message::No);
        assert_eq!(kept.maker.as_ref().unwrap().routine.rev, 4);
        tell(&mut app, Message::Yes);
        let maker = app.maker.as_ref().unwrap();
        assert!(maker.busy && !maker.sends(), "it is erased, not saved");
        tell(&mut app, Message::Deleted(nth, "r-7f3a90c2".into(), Ok(Value::Null)));
        assert!(app.maker.is_none() && app.routines.routines.is_empty());
    }

    #[test]
    fn one_erased_somewhere_else_is_saved_as_a_new_one() {
        let mut app = opened();
        tell(&mut app, Message::Save);
        answer(&mut app, Err(Refusal::of("unknown_routine")));
        assert_eq!(app.maker.as_ref().unwrap().asked, Some(Asked::Gone));
        tell(&mut app, Message::Yes);
        let maker = app.maker.as_ref().unwrap();
        assert!(maker.busy && maker.is_new() && maker.routine.rev == 0 && maker.routine.name == "Mine");
        // To erase it, there is nothing left to do.
        let mut app = opened();
        tell(&mut app, Message::Delete);
        tell(&mut app, Message::Yes);
        let nth = app.maker.as_ref().unwrap().nth;
        tell(&mut app, Message::Deleted(nth, "r-7f3a90c2".into(), Err(Refusal::of("unknown_routine"))));
        assert!(app.maker.is_none());
    }

    #[test]
    fn a_save_with_no_answer_is_looked_for_in_the_list() {
        for (saved, changed) in [(true, false), (true, true), (false, false)] {
            let mut app = app();
            let all = app.routines.clone();
            tell(&mut app, Message::New);
            app.maker.as_mut().unwrap().routine = Routine { id: String::new(), rev: 0, name: "Mine".into(), ..all.routines[0].clone() };
            tell(&mut app, Message::Save);
            let maker = app.maker.as_ref().unwrap();
            let sent = Routine { id: maker.fresh.clone(), ..maker.routine.clone() };
            let id = sent.id.clone();
            answer(&mut app, Err(Refusal::unknown()));
            assert!(app.maker.as_ref().is_some_and(|maker| !maker.busy && maker.trouble.is_some()));
            if changed {
                tell(&mut app, Message::Edit(Edit::Name("Later".into())));
            }
            let mut now = all.clone();
            if saved {
                now.routines.push(Routine { rev: 1, ..sent });
            }
            tell(&mut app, Message::News(News::Routines(now)));
            match (saved, changed) {
                (true, false) => assert!(app.maker.is_none()),
                // What was changed since is saved over it, and not beside it.
                (true, true) => {
                    let maker = app.maker.as_ref().unwrap();
                    assert_eq!((maker.routine.id.as_str(), maker.routine.rev, mine(&app)), (id.as_str(), 1, Some("Later")));
                }
                (false, _) => assert!(app.maker.as_ref().is_some_and(Maker::is_new)),
            }
        }
    }

    /// Saved again after no answer, and it was there: it is one routine.
    #[test]
    fn a_new_one_saved_twice_is_there_once() {
        for changed in [false, true] {
            let mut app = app();
            tell(&mut app, Message::New);
            app.maker.as_mut().unwrap().routine = Routine { id: String::new(), rev: 0, name: "Mine".into(), ..app.routines.routines[0].clone() };
            tell(&mut app, Message::Save);
            let maker = app.maker.as_ref().unwrap();
            let id = maker.fresh.clone();
            assert!(lume_routines::routine::good_id(&id) && id.len() == 10 && id.starts_with("r-"), "{id}");
            let first = Routine { id: id.clone(), rev: 1, ..maker.routine.clone() };
            answer(&mut app, Err(Refusal::unknown()));
            if changed {
                tell(&mut app, Message::Edit(Edit::Name("Later".into())));
            }
            tell(&mut app, Message::Save);
            assert_eq!(app.maker.as_ref().unwrap().fresh, id, "the same as before");
            answer(&mut app, Err(Refusal { newer: Some(Box::new(first)), ..Refusal::of("stale") }));
            if changed {
                // It goes over the first, with nothing asked.
                let maker = app.maker.as_ref().unwrap();
                assert!(maker.busy && maker.asked.is_none());
                assert_eq!((maker.routine.id.as_str(), maker.routine.rev, maker.routine.name.as_str()), (id.as_str(), 1, "Later"));
            } else {
                assert!(app.maker.is_none());
                assert_eq!(app.routines.routines.iter().filter(|r| r.id == id).count(), 1);
            }
            // Another one has a name of its own.
            app.maker = None;
            tell(&mut app, Message::New);
            assert_ne!(app.maker.as_ref().unwrap().fresh, id);
        }
    }

    #[test]
    fn a_change_saved_with_no_answer_is_not_of_somebody_else() {
        let mut app = opened();
        tell(&mut app, Message::Save);
        let saved = Routine { rev: 5, ..app.maker.as_ref().unwrap().routine.clone() };
        answer(&mut app, Err(Refusal::unknown()));
        tell(&mut app, Message::Save);
        answer(&mut app, Err(Refusal { newer: Some(Box::new(saved)), ..Refusal::of("stale") }));
        assert!(app.maker.is_none() && app.routines.routines[0].name == "Mine");
    }

    #[test]
    fn a_list_that_did_not_come_is_no_trouble_of_the_routine() {
        let mut app = opened();
        tell(&mut app, Message::Save);
        tell(&mut app, Message::Choices("app".into(), Err(Refusal::of("failed"))));
        let maker = app.maker.as_ref().unwrap();
        assert!(maker.busy && maker.trouble.is_none() && app.unlisted.contains("app"));
        tell(&mut app, Message::Choices("app".into(), Ok(Vec::new())));
        assert!(app.unlisted.is_empty());
    }

    #[test]
    fn a_file_that_cannot_be_read_is_not_to_have_none() {
        let page = |app: &App| {
            let laid = App { size: SIZE, ..copy(app) };
            lume_ui::shell::window::words(laid.window(), SIZE).into_iter().map(|(word, _)| word).collect::<Vec<_>>().join("|")
        };
        // As the engine says it: a list with nothing, and why.
        let mut app = app();
        let state = json!({ "v": 1, "available": false, "why": "unreadable", "paused": false, "routines": [] });
        tell(&mut app, Message::News(News::Now(serde_json::from_value(state).unwrap())));
        tell(&mut app, Message::News(News::Routines(Routines::default())));
        let says = page(&app);
        assert!(says.contains("couldn’t be read") && !says.contains("No Routines Yet") && !says.contains("Stop All"), "{says}");
        tell(&mut app, Message::New);
        assert!(app.maker.is_none(), "there is nothing to save it over");
        // Or in a form this window does not know.
        let mut other = with(Drafts::default());
        tell(&mut other, Message::News(News::Unread));
        assert!(page(&other).contains("couldn’t be read"));
        // Nothing is sent of one that was open.
        let mut open = opened();
        open.pc.available = false;
        tell(&mut open, Message::Save);
        assert!(!open.maker.as_ref().unwrap().busy);
        // Read at last, all is as it was.
        tell(&mut app, Message::News(News::Now(now::Pc { v: 1, ..now::Pc::default() })));
        let says = page(&app);
        assert!(says.contains("No Routines Yet") && !says.contains("couldn’t be read"), "{says}");
    }

    #[test]
    fn a_routine_that_rests_says_until_when_and_can_go_on_at_once() {
        let mut state: Value = serde_json::from_str(include_str!("../tests/contrato/state-pc.json")).unwrap();
        state["routines"][0]["active"] = json!(false);
        state["routines"][0]["resting_until_ms"] = json!(1_798_145_520_000_u64);
        let mut app = app();
        tell(&mut app, Message::News(News::Now(serde_json::from_value(state).unwrap())));
        let page = |app: &App, size| {
            let laid = App { size, ..copy(app) };
            lume_ui::shell::window::words(laid.window(), size).into_iter().map(|(word, _)| word).collect::<Vec<_>>().join("|")
        };
        let time = texts::resting(1_798_145_520_000, app.pc.h24);
        assert!(page(&app, SIZE).contains(&time), "{}", page(&app, SIZE));
        for size in [SIZE, LEAST] {
            let says = page(&app, size);
            assert!(says.contains("Resting until") && says.contains("Resume Now"), "{says}");
            assert!(!says.contains("On now") && !says.contains("kept starting itself"), "{says}");
        }
        // Turned off a moment ago, and the engine has not said so yet.
        app.going.insert("r-7f3a90c2".into(), false);
        assert!(!page(&app, SIZE).contains("Resume Now"));
    }

    #[test]
    fn a_window_closed_while_erasing_says_that_it_was_not() {
        for (done, stays) in [(Err(Refusal::of("failed")), true), (Ok(Value::Null), false)] {
            let mut app = app();
            tell(&mut app, Message::Open("r-7f3a90c2".into()));
            tell(&mut app, Message::Delete);
            tell(&mut app, Message::Yes);
            tell(&mut app, Message::Close);
            assert!(app.closing);
            let nth = app.maker.as_ref().unwrap().nth;
            tell(&mut app, Message::Deleted(nth, "r-7f3a90c2".into(), done));
            assert_eq!(app.maker.as_ref().is_some_and(|maker| maker.trouble.is_some()), stays);
            assert!(!stays || !app.closing);
        }
    }

    /// Where to press, for the proof in a virtual machine: see its script.
    #[test]
    #[ignore = "says it, and proves nothing"]
    fn where_things_are() {
        let say = |page: &str, app: &App| {
            let laid = App { size: SIZE, ..copy(app) };
            for (word, at) in lume_ui::shell::window::words(laid.window(), SIZE) {
                println!("LUGAR {}", json!({ "page": page, "word": word, "x": at.center_x(), "y": at.center_y(), "w": at.width }));
            }
        };
        let youtube = json!({ "kind": "site", "name": "YouTube", "title": "YouTube" });
        let mut app = app();
        say("one", &app);
        app.pc = now::Pc::default();
        say("idle", &app);
        app.routines.routines.clear();
        say("none", &app);
        app.lists.insert("app".into(), vec![Choice { value: youtube.clone(), name: "YouTube".into(), detail: "Website".into(), icon: None }]);
        tell(&mut app, Message::New);
        say("when", &app);
        tell(&mut app, Message::Edit(Edit::Set(Spot::When, "app".into(), youtube)));
        say("when-chosen", &app);
        tell(&mut app, Message::Edit(Edit::Page(Page::Do)));
        say("do", &app);
        tell(&mut app, Message::Edit(Edit::Act("screen.gray".into())));
        say("do-chosen", &app);
        tell(&mut app, Message::Edit(Edit::Page(Page::Check)));
        say("check", &app);
        let made = Routine { id: "r-00000001".into(), rev: 1, ..app.maker.as_ref().unwrap().finished(&app.catalog, &app.lists) };
        app.maker = Some(Maker::of(made));
        tell(&mut app, Message::Edit(Edit::Page(Page::Check)));
        say("check-old", &app);
    }

    fn mine(app: &App) -> Option<&str> {
        app.maker.as_ref().map(|maker| maker.routine.name.as_str())
    }

    #[test]
    fn a_window_opens_on_what_was_not_saved() {
        let folder = draft::tests::place("window");
        for close in [Message::Close, Message::Lights(lights::Event::Press(Light::Close))] {
            let mut app = with(Drafts::open(&folder));
            tell(&mut app, Message::Open("r-7f3a90c2".into()));
            tell(&mut app, Message::Edit(Edit::Page(Page::Check)));
            tell(&mut app, Message::Edit(Edit::Name("Mine".into())));
            tell(&mut app, close);
            assert!(app.maker.is_none(), "nothing is asked");
            // The one that closed may not have ended yet.
            let mut next = with(Drafts::open(&folder));
            assert_eq!((mine(&next), next.maker.as_ref().unwrap().page), (Some("Mine"), Page::Check));
            // It is still a change, and left it does not come back.
            tell(&mut next, Message::Back);
            assert!(next.maker.as_ref().unwrap().asked.is_some());
            tell(&mut next, Message::Yes);
            drop(next);
            assert!(with(Drafts::open(&folder)).maker.is_none());
        }
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_change_is_kept_before_the_window_closes() {
        let folder = draft::tests::place("killed");
        let mut app = with(Drafts::open(&folder));
        tell(&mut app, Message::New);
        tell(&mut app, Message::Edit(Edit::Name("Mine".into())));
        assert!(app.keeping);
        tell(&mut app, Message::Keep);
        drop(app);
        let mut app = with(Drafts::open(&folder));
        assert!(mine(&app) == Some("Mine") && app.maker.as_ref().unwrap().is_new());
        // Saved, it is no draft any more.
        let saved = app.routines.routines[0].clone();
        answer(&mut app, Ok(saved));
        drop(app);
        assert!(with(Drafts::open(&folder)).maker.is_none());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_window_closed_while_saving_waits_for_the_answer() {
        let folder = draft::tests::place("saving");
        for done in [true, false] {
            let mut app = with(Drafts::open(&folder));
            tell(&mut app, Message::Open("r-7f3a90c2".into()));
            tell(&mut app, Message::Edit(Edit::Name("Mine".into())));
            tell(&mut app, Message::Save);
            tell(&mut app, Message::Close);
            assert!(app.closing && app.maker.is_some());
            let saved = app.maker.as_ref().unwrap().routine.clone();
            answer(&mut app, if done { Ok(saved) } else { Err(Refusal::of("failed")) });
            assert!(app.maker.is_none());
            assert_eq!(mine(&with(Drafts::open(&folder))), if done { None } else { Some("Mine") });
        }
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn what_could_not_be_kept_is_asked_about() {
        let mut app = opened();
        tell(&mut app, Message::Close);
        assert_eq!(app.maker.as_ref().unwrap().asked, Some(Asked::Leave { close: true }));
        tell(&mut app, Message::No);
        assert_eq!(mine(&app), Some("Mine"));
        tell(&mut app, Message::Close);
        tell(&mut app, Message::Yes);
        assert!(app.maker.is_none());
    }

    #[test]
    fn one_changed_somewhere_else_is_theirs_or_mine() {
        for theirs in [true, false] {
            let mut app = opened();
            tell(&mut app, Message::Save);
            assert!(app.maker.as_ref().unwrap().busy);
            let newer = newer(&app);
            answer(&mut app, Err(Refusal { newer: Some(newer), ..Refusal::of("stale") }));
            tell(&mut app, if theirs { Message::UseThat } else { Message::Yes });
            let maker = app.maker.as_ref().unwrap();
            assert_eq!((maker.routine.rev, maker.routine.name.as_str(), maker.busy), (9, if theirs { "Theirs" } else { "Mine" }, !theirs));
        }
    }

    #[test]
    fn a_switch_is_as_it_was_asked_until_the_answer() {
        let mut app = app();
        let id = "r-7f3a90c2".to_string();
        tell(&mut app, Message::Switch(id.clone(), false));
        assert_eq!(app.going.get(&id), Some(&false));
        tell(&mut app, Message::Switched(id.clone(), Err(Refusal::of("failed"))));
        assert!(app.going.is_empty() && app.routines.routines[0].enabled && app.trouble.is_some());
        tell(&mut app, Message::Switch(id.clone(), false));
        tell(&mut app, Message::Switched(id, Ok(Value::Null)));
        assert!(!app.routines.routines[0].enabled && app.trouble.is_none());
    }

    /// Every page of it is laid out, in a wide window and in the narrowest,
    /// with the engine there or not.
    #[test]
    fn every_page_is_laid_out() {
        let mut app = app();
        tell(&mut app, Message::Devices(State { devices: vec![state::parse("s22", include_str!("../../../crates/lume-routines/tests/state-s22.json")).unwrap()] }));
        let words = |app: &App| -> String {
            [SIZE, LEAST]
                .map(|size| {
                    let laid = App { size, ..copy(app) };
                    lume_ui::shell::window::words(laid.window(), size).into_iter().map(|(word, _)| word).collect::<Vec<_>>().join("|")
                })
                .join("||")
        };
        let list = words(&app);
        for word in ["On now", "Ready", "YouTube with a purpose", "Airplane mode", "New Routine", "Stop All"] {
            assert!(list.contains(word), "{word} in {list}");
        }
        tell(&mut app, Message::New);
        assert!(words(&app).contains("choose an app") && words(&app).contains("Choose what starts it."));
        tell(&mut app, Message::Choices("app".into(), Err(Refusal::of("failed"))));
        assert!(words(&app).contains("Try Again"));
        tell(&mut app, Message::Edit(Edit::Set(Spot::When, "app".into(), json!({ "kind": "site", "name": "YouTube", "title": "YouTube" }))));
        assert!(!words(&app).contains("Choose what starts it."));
        for page in [Page::Do, Page::Check] {
            tell(&mut app, Message::Edit(Edit::Act("ask".into())));
            tell(&mut app, Message::Edit(Edit::Page(page)));
            assert!(words(&app).contains("YouTube"));
        }
        app.maker = None;
        app.routines.routines.clear();
        app.devices = State::default();
        assert!(words(&app).contains("No Routines Yet"));
        tell(&mut app, Message::News(News::Down));
        assert!(words(&app).contains("isn’t running"));
        // What did not come is not said to be none.
        app.listed = false;
        assert!(!words(&app).contains("No Routines Yet"));
    }

    fn copy(app: &App) -> App {
        App {
            core: Core::default(),
            look: app.look,
            lights: app.lights,
            size: app.size,
            engine: app.engine,
            catalog: app.catalog.clone(),
            pc: app.pc.clone(),
            routines: app.routines.clone(),
            listed: app.listed,
            unread: app.unread,
            going: app.going.clone(),
            devices: app.devices.clone(),
            asks: app.asks.clone(),
            lists: app.lists.clone(),
            unlisted: app.unlisted.clone(),
            makers: app.makers,
            maker: app.maker.clone(),
            trouble: app.trouble.clone(),
            drafts: Drafts::default(),
            keeping: false,
            closing: false,
        }
    }
}
