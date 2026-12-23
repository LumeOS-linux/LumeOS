// SPDX-License-Identifier: GPL-3.0-only

//! `--show <state>`: the dialog in one of the states of the approved drawing,
//! with an invented user. It is no agent: nothing is registered, no helper is
//! run and what is typed goes nowhere. Escape and Cancel end it.

use std::collections::HashMap;
use std::sync::Arc;

use cosmic::app::Settings;
use tokio::sync::mpsc;

use crate::dialog::{Dialog, Note};
use crate::manager::{FromUi, ToUi};
use crate::request::{Identity, Requester, Shown};

fn state() -> String {
    std::env::args().nth(2).unwrap_or_default()
}

fn shown(state: &str) -> Shown {
    let user = |uid, name: &str, real: &str| Identity { uid, name: name.into(), real_name: real.into() };
    let mut users = vec![user(60001, "ana", "ana")];
    if matches!(state, "several" | "users" | "all") {
        users.push(user(60002, "rui", if state == "all" { "Rui Tavares de Almeida" } else { "rui" }));
    }
    if state == "many" {
        users.extend(["bia", "caio", "davi", "eva", "gil"].iter().zip(60003..).map(|(n, uid)| user(uid, n, n)));
    }
    let known = state == "known";
    let message = match state {
        "known" => "Authentication is needed to run a program as the super user",
        "all" => {
            "Authentication is required to install software updates from every source that is \
             turned on in this computer, and to restart the services that use them once they are in place"
        }
        _ => "Authentication is required to install software updates",
    };
    let requester = Requester {
        name: if known { "Terminal".into() } else { String::new() },
        // The drawing's icons, given by the script that takes the picture.
        icon: std::env::var("LUME_DEMO_ICON").ok(),
        chain: "lume-settings".into(),
        ..Requester::default()
    };
    let mut s = Shown::new("org.freedesktop.packagekit.system-update", message, "", &HashMap::new(), users, requester);
    s.vendor = Some("The PackageKit Project".into());
    s
}

/// Puts the dialog in the state asked for.
pub fn pose(d: &mut Dialog) {
    match state().as_str() {
        "typing" => {
            d.password.push_str("invented");
        }
        "checking" => {
            d.checking = 8;
            d.busy = true;
        }
        "wrong" => d.note = Some(Note::Refused(None)),
        "unavailable" => d.note = Some(Note::Unavailable),
        "users" => d.users_open = true,
        "many" => {
            d.users_open = true;
            d.details_open = true;
        }
        "details" => d.details_open = true,
        "all" => {
            d.users_open = true;
            d.details_open = true;
            d.note = Some(Note::Pam {
                text: "Touch the reader with the finger you registered, or type the password instead.".into(),
                error: false,
            });
        }
        _ => {}
    }
}

/// `--draw <state> <dark|light> <scale> <file>`: the same dialog drawn with no window,
/// by the processor, over a plain ground: raw RGBA, for its places and its sizes.
pub fn draw() {
    use cosmic::iced::core::renderer::{Headless, Style};
    use cosmic::iced::core::{Font, Size, mouse};
    use cosmic::iced::runtime::user_interface::{Cache, UserInterface};

    let arg = |n| std::env::args().nth(n).unwrap_or_default();
    let dark = arg(3) == "dark";
    let scale: f32 = arg(4).parse().unwrap_or(1.0);
    let theme = if dark { cosmic::theme::system_dark() } else { cosmic::theme::system_light() };
    let set = lume_ui::tokens::now();
    let accent = match set.palette.accent.get(dark) {
        lume_tokens::Paint::Color { opaque, .. } => lume_ui::tokens::color(opaque),
        _ => unreachable!("the accent is a colour"),
    };
    let look = lume_ui::palette::Palette::new(dark, accent, 1.0);
    let mut dialog = Dialog::new(1, Arc::new(shown(&state())), 0);
    pose(&mut dialog);
    let new = <cosmic::Renderer as Headless>::new(Font::DEFAULT, 14.0.into(), Some("tiny-skia"));
    let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("a renderer");
    let (w, h) = crate::dialog::surface();
    let size = Size::new(w as f32, h as f32);
    let mut ui = UserInterface::build(dialog.view(&look, 0.0), size, Cache::default(), &mut renderer);
    let style = Style { icon_color: look.fg, text_color: look.fg, scale_factor: f64::from(scale) };
    ui.draw(&mut renderer, &theme, &style, mouse::Cursor::Unavailable);
    let real = Size::new((size.width * scale) as u32, (size.height * scale) as u32);
    let picture = renderer.screenshot(real, scale, look.panel);
    std::fs::write(arg(5), picture).expect("the file");
    println!("{} {}", real.width, real.height);
}

pub fn run() -> cosmic::iced::Result {
    let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
    let (to_ui, inbox) = mpsc::unbounded_channel();
    let _ = to_ui.send(ToUi::Show { serial: 1, shown: Arc::new(shown(&state())), picked: 0 });
    *crate::INBOX.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(inbox);
    std::thread::spawn(move || {
        while let Some(m) = ui_rx.blocking_recv() {
            if matches!(m, FromUi::Cancel { .. }) {
                std::process::exit(0);
            }
        }
    });
    let settings = lume_ui::settings(Settings::default().no_main_window(true).exit_on_close(false).transparent(true));
    let result = cosmic::app::run::<crate::App>(settings, crate::Flags { to_manager: ui_tx });
    drop(to_ui);
    result
}
