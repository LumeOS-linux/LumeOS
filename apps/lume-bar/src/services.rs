//! The services the bar subscribes to, ONE line each in the `services!`
//! list below: `field: module`, where `lume_shell_core::module` has
//! `spawn() -> tokio::sync::watch::Receiver<State>` and `State: Clone +
//! Default`. The line gives the bar a `Services::field` (read by the topbar
//! and every surface through `Shared`), its subscription, and its updates.
//! Each service is subscribed to once, here: never `spawn()` one elsewhere
//! (each call starts a watcher of its own).
//!
//! `field: module if "piece"`: a service that is a shell piece
//! (docs/pieces.md) runs only while settings.json `rust_owns` lists it. Off,
//! its subscription goes, its receiver drops (the service must then stop and
//! let go of what it holds) and its field is back to Default.

use cosmic::iced::Subscription;
use lume_shell_core::*;

macro_rules! services {
    ($($field:ident: $module:ident $(if $piece:literal)?),* $(,)?) => {
        /// The services' latest states.
        #[derive(Default)]
        pub struct Services {
            $(pub $field: $module::State,)*
        }

        /// A new state from one service.
        #[allow(non_camel_case_types)]
        #[derive(Debug, Clone)]
        pub enum Update {
            $($field($module::State),)*
        }

        impl Update {
            /// The service's field name (`audio`).
            pub fn name(&self) -> &'static str {
                match self {
                    $(Update::$field(_) => stringify!($field),)*
                }
            }
        }

        impl Services {
            pub fn apply(&mut self, update: Update) {
                match update {
                    $(Update::$field(s) => self.$field = s,)*
                }
                // A piece's service that is off keeps no stale state.
                $($(if !self.pieces.owns($piece) {
                    self.$field = Default::default();
                })?)*
            }

            /// Every service, but a piece's only while Rust runs it.
            pub fn subscription(&self) -> Subscription<Update> {
                Subscription::batch([$({
                    let on = true $(&& self.pieces.owns($piece))?;
                    if on { Subscription::run(streams::$field) } else { Subscription::none() }
                }),*])
            }
        }

        mod streams {
            use super::*;
            $(
                pub fn $field() -> impl cosmic::iced::futures::Stream<Item = Update> {
                    cosmic::iced::stream::channel(4, async |mut out| {
                        use cosmic::iced::futures::SinkExt;
                        let mut rx = $module::spawn();
                        loop {
                            let state = rx.borrow_and_update().clone();
                            if out.send(Update::$field(state)).await.is_err() {
                                return;
                            }
                            if rx.changed().await.is_err() {
                                return;
                            }
                        }
                    })
                }
            )*
        }
    };
}

// The media service also takes commands (main.rs: media_stream, MEDIA_TX),
// so it is not on this list.
services! {
    hypr: hypr,
    power: power,
    audio: audio,
    net: net,
    bt: bluetooth,
    buds: buds,
    sys: system,
    phones: phones,
    tray: tray,
    cast: cast,
    backlight: brightness,
    // settings.json rust_owns: the pieces Rust runs (docs/pieces.md).
    pieces: pieces,
    notifications: notifications if "notifications",
    alerts: alerts if "alerts",
    bluelight: bluelight,
    caffeine: caffeine,
    // settings.json hypr_decorations re-applied on every Hyprland reload; Super+W.
    decorations: decorations,
    // Software dimming (gamma) below the backlight's floor.
    dim: dim,
    // The lid: the internal panel off while an external is lit (energy).
    lidswitch: lidswitch,
    airplane: airplane,
    // The windows' recent-use order, for the window switcher.
    focus: focus,
}
