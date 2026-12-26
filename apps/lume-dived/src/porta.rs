// SPDX-License-Identifier: GPL-3.0-or-later
//! The one door that every act of the direct Dive goes out by, and every program that either Dive opens. What goes to lume-comp or to a
//! program takes a [`Passe`], and only [`passes`] makes one.
//!
//! The way out has seven ends: `daemon::send_direct`, `daemon::drag_direct`, `daemon::launch`, and in `sistema.rs` the acts on windows, on
//! their monitor, on a process and on the brightness. The clipboard has none of its own: to copy and to paste are keys.

use std::sync::Arc;
use std::time::Instant;

use lume_wm::{DiveInputOp, WmAction, WmWindow};
use tokio::sync::Mutex;

use crate::daemon::SharedState;
use crate::{escrito, espaco, muda, pergunta, trava};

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
    pub(crate) fn is_empty(&self) -> bool {
        self.teclas.is_empty() && !self.botao
    }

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
    /// Lets go of the space of a text, see `direct::space`.
    Larga(&'a Passe),
}

/// Why an act may go out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Resposta {
    /// Nothing about it has to be asked.
    Livre,
    /// The user said yes to exactly this.
    Sim,
}

/// One act may go out, or one text, to one window.
#[derive(Debug)]
pub(crate) struct Passe {
    janela: Option<String>,
    /// What the next question goes by once all of it went out.
    depois: Option<pergunta::Hands>,
    /// The user was asked, and said yes.
    pub(crate) sim: bool,
}

impl Passe {
    /// Whether it is for the window `id`.
    pub(crate) fn serve(&self, id: &str) -> bool {
        self.janela.as_deref().is_none_or(|janela| janela == id)
    }

    /// All of it went out. Until then what the act would make harmless is still asked about.
    pub(crate) async fn foi(&self, shared: &Arc<Mutex<SharedState>>) {
        if let Some(depois) = &self.depois {
            pergunta::foi(shared, depois.clone()).await;
        }
    }
}

/// Whether all of `ops` only lets go. That goes out always: nothing may stay down.
pub(crate) fn solta(ops: &[DiveInputOp]) -> bool {
    !ops.is_empty() && ops.iter().all(|op| matches!(op, DiveInputOp::KeySym { pressed: false, .. } | DiveInputOp::PointerButton { pressed: false, .. }))
}

/// What has to be so for a yes to be good. The question had the keyboard, and what is compared is still what was there before it.
async fn depois_do_sim(shared: &Arc<Mutex<SharedState>>, vai: &Vai<'_>, de: De<'_>, sends: bool) -> Result<(), String> {
    // Before the window is back as well: a page that sent the text may have another field there by now.
    escrito::mudou(shared).await?;
    trava::volta(shared, vai, de).await?;
    let began = Instant::now();
    escrito::mudou(shared).await?;
    if sends {
        escrito::inteiro(shared, None).await?;
        escrito::confere(shared).await?;
    }
    // Something may have come up while the field was read.
    if began.elapsed() > trava::AT_ONCE {
        trava::volta(shared, vai, de).await?;
    }
    Ok(())
}

/// First what the screen shows, then the question, and what the screen shows once more when somebody had to answer it.
pub(crate) async fn passes(shared: &Arc<Mutex<SharedState>>, vai: &Vai<'_>) -> Result<Passe, String> {
    let de = if matches!(vai, Vai::Cena { .. }) { De::Cena } else { De::Ia };
    crate::como_texto::may_go(&shared.lock().await.wm_state, vai)?;
    espaco::confere(shared, vai).await?;
    muda::confere(shared, vai).await?;
    trava::deixa(shared, vai, de).await?;
    crate::como_texto::may_touch(&*shared.lock().await, vai)?;
    let janela = match vai {
        Vai::Entrada { janela, .. } | Vai::Arrasto { janela, .. } | Vai::Texto { janela, .. } | Vai::Cena { janela } => Some(janela.to_string()),
        _ => None,
    };
    let mut sim = false;
    if !matches!(vai, Vai::Entrada { ops, .. } if solta(ops)) {
        let began = Instant::now();
        let sends = matches!(vai, Vai::Entrada { ops, .. } if escrito::envia(ops));
        if sends {
            escrito::inteiro(shared, None).await?;
        }
        let lida = trava::leitura(shared, vai).await;
        match pergunta::antes(shared, vai, lida).await? {
            // To find out that nobody has to be asked may take a while too.
            Resposta::Livre if began.elapsed() <= trava::AT_ONCE => {}
            Resposta::Livre => trava::deixa(shared, vai, de).await?,
            Resposta::Sim => {
                sim = true;
                if let Err(why) = Box::pin(depois_do_sim(shared, vai, de, sends)).await {
                    return Err(pergunta::nao_saiu(shared, why).await);
                }
                // Nothing of the user's text is kept any longer than that.
                shared.lock().await.mostrado = None;
            }
        }
    }
    // What takes the controls first says so when it goes, see `trava::ainda`.
    if matches!(vai, Vai::Janela(_) | Vai::Programa { .. } | Vai::Mata { .. }) {
        trava::sai(&mut *shared.lock().await, vai, de);
    }
    Ok(Passe { janela, depois: pergunta::remembers(shared, vai).await, sim })
}

#[cfg(test)]
mod tests {
    use super::*;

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
            // What is no key goes out behind the same looks.
            ("lease.insert_text(", &[("daemon.rs", 1)]),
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
