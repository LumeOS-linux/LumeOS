// SPDX-License-Identifier: GPL-3.0-or-later
//! lume-shell-core: the shell's services, as a library.
//!
//! Each service runs as a tokio task and publishes its whole state through a
//! `tokio::sync::watch` channel: a frontend keeps the receiver and repaints
//! on `changed()`. Nothing here draws; the bar, the control center and the
//! popups are frontends over these.

pub mod airplane;
pub mod alerts;
pub mod autolock;
pub mod audio;
pub mod bluelight;
pub mod bluetooth;
pub mod buds;
pub mod caffeine;
pub mod captive;
pub mod cast;
pub mod clip_events;
pub mod clipsync;
pub mod dbus;
pub mod dbusmenu;
pub mod decorations;
pub mod brightness;
pub mod capture;
pub mod desks;
pub mod dim;
pub mod detached;
pub mod display_profiles;
pub mod dock;
pub mod edge_barrier;
pub mod edid;
pub mod fan;
pub mod file_watch;
pub mod focus;
pub mod fps;
pub mod hypr;
pub mod icons;
pub mod insert;
pub mod launchpad;
pub mod lidswitch;
pub mod media;
pub mod monitor_heuristics;
pub mod monitor_solver;
pub mod monitors;
pub mod net;
pub mod notifications;
pub mod outcap;
pub mod observer;
pub mod overview;
pub mod phones;
pub mod power;
pub mod procmon;
pub mod proctable;
pub mod shell;
pub mod pieces;
pub mod island_glass;
pub mod popup_glass;
pub mod shortcuts;
pub mod shot;
pub mod switcher;
pub mod unsaved;
pub mod system;
pub mod tailscale;
pub mod tied;
pub mod tray;
pub mod uplink;
pub mod universal;
pub mod vpn;
pub mod voice;
pub mod winmenu;
