// SPDX-License-Identifier: GPL-3.0-or-later
//! The one door that every act of the direct Dive goes out by, and every program that either Dive opens. What goes to lume-comp or to a
//! program takes a [`Passe`], and only [`passes`] makes one.
//!
//! The way out has seven ends: `daemon::send_direct`, `daemon::drag_direct`, `daemon::launch`, and in `sistema.rs` the acts on windows, on
//! their monitor, on a process and on the brightness. The clipboard has none of its own: to copy and to paste are keys.

use std::sync::Arc;

use lume_wm::{DiveInputOp, WmAction, WmWindow};
use tokio::sync::Mutex;

use crate::daemon::SharedState;
use crate::scene::Scene;
use crate::trava;

/// What is held down right now.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Presas {
    pub(crate) teclas: Vec<String>,
    pub(crate) botao: bool,
    /// Where the pointer was put last.
    pub(crate) ponteiro: Option<(f64, f64)>,
    /// Alt is down, and nothing was pressed, turned or dragged since: to let go of it is to press it alone.
    pub(crate) alt_so: bool,
}

impl Presas {
    /// A key that makes a command of a letter.
    pub(crate) fn com_atalho(&self) -> bool {
        self.teclas.iter().any(|key| trava::with_others(key) && !key.to_lowercase().starts_with("shift"))
    }

    /// These went out.
    pub(crate) fn follows(&mut self, ops: &[DiveInputOp]) {
        for op in ops {
            match op {
                DiveInputOp::KeySym { keysym, pressed } if trava::is_alt(keysym) => self.alt_so = *pressed,
                DiveInputOp::KeySym { keysym, .. } if trava::with_others(keysym) => {}
                DiveInputOp::PointerMoveAbs { .. } | DiveInputOp::PointerButton { pressed: false, .. } => {}
                _ => self.alt_so = false,
            }
            match op {
                DiveInputOp::KeySym { keysym, pressed } => {
                    self.teclas.retain(|key| key != keysym);
                    if *pressed {
                        self.teclas.push(keysym.clone());
                    }
                }
                DiveInputOp::PointerButton { pressed, .. } => self.botao = *pressed,
                DiveInputOp::PointerMoveAbs { x, y } | DiveInputOp::PointerClick { x: Some(x), y: Some(y), .. } => self.ponteiro = Some((*x, *y)),
                _ => {}
            }
        }
    }
}

/// What is about to go out.
#[allow(dead_code)]
pub(crate) enum Vai<'a> {
    Entrada { ops: &'a [DiveInputOp], presas: &'a Presas, janela: &'a str },
    Arrasto { pontos: &'a [(f64, f64)], presas: &'a Presas, janela: &'a str },
    /// All of a text, once, before its first part.
    Texto { tudo: &'a str, presas: &'a Presas, janela: &'a str },
    Janela(&'a WmAction),
    Programa { bin: &'a str, args: &'a [String] },
    Mata { janelas: &'a [WmWindow] },
    Brilho,
    /// Only what `lapis.rs` draws by itself, and never a click of the model.
    Cena { janela: &'a str },
}

/// Whose act it is, for what has a window.
#[derive(Clone, Copy)]
pub(crate) enum De<'a> {
    Ia,
    /// Of the Dive itself: a scene, and what it puts in order for one.
    Cena,
    /// A part of a text that has its pass.
    Texto(&'a Passe),
    /// The same of a text in a scene.
    TextoDaCena(&'a Passe),
}

pub(crate) enum Resposta {
    /// Nobody has to be asked.
    Livre,
    #[allow(dead_code)]
    Sim,
}

/// One act may go out, or one text, to one window.
#[derive(Debug)]
pub(crate) struct Passe {
    janela: Option<String>,
}

impl Passe {
    /// Whether it is for the window `id`.
    pub(crate) fn serve(&self, id: &str) -> bool {
        self.janela.as_deref().is_none_or(|janela| janela == id)
    }
}

/// Whether all of `ops` only lets go. That goes out always: nothing may stay down.
fn solta(ops: &[DiveInputOp]) -> bool {
    !ops.is_empty() && ops.iter().all(|op| matches!(op, DiveInputOp::KeySym { pressed: false, .. } | DiveInputOp::PointerButton { pressed: false, .. }))
}

/// First what the screen shows, then the question, and what the screen shows once more when somebody had to answer it.
pub(crate) async fn passes(shared: &Arc<Mutex<SharedState>>, vai: &Vai<'_>) -> Result<Passe, String> {
    let de = if matches!(vai, Vai::Cena { .. }) { De::Cena } else { De::Ia };
    trava::deixa(shared, vai, de).await?;
    let janela = match vai {
        Vai::Entrada { janela, .. } | Vai::Arrasto { janela, .. } | Vai::Texto { janela, .. } | Vai::Cena { janela } => Some(janela.to_string()),
        _ => None,
    };
    if !matches!(vai, Vai::Entrada { ops, .. } if solta(ops)) {
        match antes(shared, vai, None).await? {
            Resposta::Livre => {}
            // The question had the keyboard, and what is compared is still what was there before it.
            Resposta::Sim => trava::volta(shared, vai, de).await?,
        }
    }
    // What takes the controls first says so when it goes, see `trava::ainda`.
    if matches!(vai, Vai::Janela(_) | Vai::Programa { .. } | Vai::Mata { .. }) {
        trava::sai(&mut *shared.lock().await, vai, de);
    }
    Ok(Passe { janela })
}

const SEM_PERGUNTA: &str = "não foi feito: esta versão ainda não sabe perguntar antes, e sem isso não age";

/// In the place of `pergunta::antes`, until that is there.
async fn antes(_: &Arc<Mutex<SharedState>>, _: &Vai<'_>, _: Option<Arc<Scene>>) -> Result<Resposta, String> {
    sem_pergunta(option_env!("LUME_DIVE_PROVA"), cfg!(test))
}

/// Nothing goes out, but in a test and in a build that was made to measure what is around the question. That one is never handed over.
fn sem_pergunta(prova: Option<&str>, testa: bool) -> Result<Resposta, String> {
    if testa || prova == Some("trava") { Ok(Resposta::Livre) } else { Err(SEM_PERGUNTA.into()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_build_that_cannot_ask_does_nothing() {
        for prova in [None, Some(""), Some("1"), Some("nevoa")] {
            assert!(sem_pergunta(prova, false).is_err_and(|why| why.starts_with("não foi feito")), "{prova:?}");
        }
        assert!(sem_pergunta(Some("trava"), false).is_ok());
    }

    #[test]
    fn what_is_down_is_known_and_what_lets_go_is_told() {
        let key = |name: &str, pressed| DiveInputOp::KeySym { keysym: name.into(), pressed };
        let mut presas = Presas::default();
        presas.follows(&[key("Shift_L", true), key("Shift_L", true), key("Alt_L", true)]);
        assert_eq!(presas.teclas, ["Shift_L", "Alt_L"]);
        presas.follows(&[key("Shift_L", false)]);
        assert_eq!(presas.teclas, ["Alt_L"]);
        presas.follows(&[DiveInputOp::PointerMoveAbs { x: 3.0, y: 4.0 }]);
        assert_eq!(presas.ponteiro, Some((3.0, 4.0)));
        assert!(solta(&[key("a", false)]) && !solta(&[key("a", false), key("b", true)]) && !solta(&[]));
    }

    /// Where something goes out without a pass, or by a way that nobody wrote down.
    #[test]
    fn there_is_no_other_way_out() {
        let ways: &[(&str, &[(&str, usize)])] = &[
            // how often each file of the direct Dive may say it
            ("daemon::send_direct(", &[("direct.rs", 2)]),
            ("daemon::drag_direct(", &[("direct.rs", 1), ("lapis.rs", 1)]),
            ("Passe {", &[("porta.rs", 3)]),
            (".window_to_output(", &[("sistema.rs", 1)]),
            ("daemon::send_admitted(", &[("sistema.rs", 1)]),
            ("kill_process(pid, ", &[("sistema.rs", 1)]),
        ];
        let sources = crate::sources::code_in("src");
        for (says, wanted) in ways {
            let mut found: Vec<(&str, usize)> = sources.iter().map(|(name, code)| (name.as_str(), code.matches(says).count())).filter(|(_, count)| *count > 0).collect();
            found.sort_unstable();
            assert_eq!(found, *wanted, "{says}");
        }
        let door = |file: &str| sources.iter().find(|(name, _)| name == file).unwrap().1.matches("porta::passes(").count();
        // a program, and: a window, its monitor, a process, the brightness of the panel and of a monitor
        assert_eq!((door("daemon.rs"), door("sistema.rs")), (1, 5));
        let of_the_direct = ["direct.rs", "direto.rs", "lapis.rs", "cena.rs", "quadro.rs", "sistema.rs", "volta.rs"];
        for (name, code) in sources.iter().filter(|(name, _)| of_the_direct.contains(&name.as_str())) {
            assert!(!code.contains("lease.send(") && !code.contains("send_input("), "{name}");
        }
    }
}
