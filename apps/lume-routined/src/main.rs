// SPDX-License-Identifier: GPL-3.0-only
//! `lume-routined`             the service
//! `lume-routined pay`         gives back what a run left owed, and leaves (the unit's ExecStopPost)
//! `lume-routined catalog`     prints the catalog
//! `lume-routined filter [f]`  says the screen filter (and whether inverted), or sets it from outside (for the tests)

use std::process::ExitCode;
use std::time::Duration;

use lume_routined::daemon::{self, Input};
use lume_routined::engine::Engine;
use lume_routined::hands::RealHands;
use lume_routined::store::{self, FileStore, Paths};
use lume_routines::routine::Routines;

fn main() -> ExitCode {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    match std::env::args().nth(1).as_deref() {
        None => run(),
        Some("pay") => pay(),
        Some("filter") => {
            let mut f = lume_routined::gray::ScreenFilter::default();
            let r = match std::env::args().nth(2) {
                Some(to) => f.write(&to),
                None => f.read().map(|(name, inverted)| println!("{name} {}", if inverted { "inverted" } else { "-" })),
            };
            match r {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("lume-routined: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        Some("catalog") => {
            println!("{}", lume_routines::catalog::JSON);
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("lume-routined: unknown {other}");
            ExitCode::from(2)
        }
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("tokio")
}

/// The lock of the only one that pays and changes, held until it is dropped.
fn alone(paths: &Paths) -> Option<std::fs::File> {
    match store::alone(&paths.lock) {
        Ok(Some(f)) => Some(f),
        Ok(None) => {
            log::error!("another lume-routined runs: it keeps the debts");
            None
        }
        Err(e) => {
            log::error!("{}: {e}", paths.lock.display());
            None
        }
    }
}

fn run() -> ExitCode {
    let paths = Paths::of_session();
    let Some(_alone) = alone(&paths) else { return ExitCode::FAILURE };
    // 0700 before the watch makes it with the usual mode.
    if let Some(Err(e)) = paths.routines.parent().map(store::make_dir) {
        log::warn!("the settings folder: {e}");
    }
    let rt = runtime();
    let (tx, rx) = std::sync::mpsc::channel::<Input>();
    let (fx_tx, fx_rx) = tokio::sync::mpsc::unbounded_channel();
    rt.spawn(daemon::serve(paths.socket.clone(), tx.clone()));
    rt.spawn(daemon::effects(fx_rx, tx.clone()));
    rt.spawn(daemon::watch_lock(tx.clone()));
    rt.spawn(daemon::watch_routines(paths.routines.clone(), tx.clone()));
    {
        let tx = tx.clone();
        rt.spawn(async move {
            use tokio::signal::unix::{SignalKind, signal};
            let (Ok(mut term), Ok(mut int)) = (signal(SignalKind::terminate()), signal(SignalKind::interrupt())) else { return };
            tokio::select! { _ = term.recv() => {}, _ = int.recv() => {} }
            log::info!("asked to leave: giving everything back");
            let _ = tx.send(Input::Quit);
        });
    }
    // lume-comp's subscription spawns on the runtime: start it from inside.
    rt.spawn(daemon::watch_front(tx.clone()));
    let handle = rt.handle().clone();
    let socket = paths.socket.clone();
    let engine = std::thread::Builder::new()
        .name("engine".into())
        .spawn(move || daemon::engine_loop(handle, paths, rx, fx_tx))
        .expect("engine thread");
    let ok = engine.join().is_ok();
    let _ = std::fs::remove_file(&socket);
    rt.shutdown_timeout(Duration::from_secs(1));
    if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

/// Pays what `owed.json` says, without looking at any routine.
fn pay() -> ExitCode {
    let paths = Paths::of_session();
    let Some(_alone) = alone(&paths) else { return ExitCode::FAILURE };
    let rt = runtime();
    let owed = store::load_owed(&paths.owed);
    if owed.owed.is_empty() {
        return ExitCode::SUCCESS;
    }
    let e = Engine::new(RealHands::new(rt.handle().clone()), FileStore { paths }, Some(Routines::default()), owed, daemon::now());
    let left = e.owed().owed.len();
    if left == 0 {
        log::info!("everything given back");
        ExitCode::SUCCESS
    } else {
        log::warn!("{left} debts could not be paid now: the next start pays them");
        ExitCode::FAILURE
    }
}
