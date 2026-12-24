// SPDX-License-Identifier: GPL-3.0-or-later
//! Two files have the name that the user said. The direct Dive asks which, the user reads the question whatever the model says
//! after it, and what they answer is for that question.

use super::*;
use crate::direct::tests::{STANDS_IN, writes};
use crate::direto::REST_IS_LEFT;

#[tokio::test]
async fn a_question_about_two_files_of_one_name_is_read_and_answered() {
    let home = fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("lume-dived-which-one-{}", std::process::id()));
    for folder in ["contas", "notas"] {
        fs::create_dir_all(home.join("Documents").join(folder)).unwrap();
        fs::write(home.join("Documents").join(folder).join("provadois.txt"), "x").unwrap();
    }
    HOME.set(Some(home.clone()));
    STANDS_IN.set(true);
    crate::capture::PICTURE.set(Some(crate::capture::CapturedFrame { width: 400, height: 300, logical_width: 800, logical_height: 600, ..Default::default() }));
    let (sock, seen) = fake_comp("turn-which-one", "ok");
    let shared = acting(&sock);
    let (cli, _) = writes("which-one", &[&["open \"provadois\"\n", "type \"oi\"\n"], &["say \"Pronto.\"\n"]], false);
    shared.lock().await.config.claude_bin = Some(cli.bin.clone());
    let mut events = shared.lock().await.events_tx.subscribe();
    let questions = || fs::read_to_string(format!("{}.asked", cli.bin)).unwrap_or_default().lines().filter(|line| !line.is_empty()).count();
    let mut ends = async |prompt: &str| {
        assert!(start_prompt_turn(&shared, prompt.into(), None, None).await.ok);
        finished(&mut events).await
    };
    for (answer, reads) in [("nenhum dos dois", Some("Certo, não abri nada.")), ("o de notas", None)] {
        // The search has 300 ms, and the machine of the tests may be busy.
        let mut said = (true, String::new());
        for _ in 0..20 {
            let before = questions();
            said = ends("abre o arquivo provadois").await;
            if said.1.contains("Achei 2") {
                assert_eq!(questions(), before + 1, "the model is asked nothing more");
                break;
            }
        }
        assert!(!said.0 && !said.1.ends_with(REST_IS_LEFT) && said.1.contains("Qual abro? 1) ") && said.1.contains("contas") && said.1.contains("notas"), "{said:?}");
        assert!(shared.lock().await.ear.is_none(), "the next Esc is for the app");
        // The answer goes to no model. No program opens in a test, and why is no word of one either.
        let before = questions();
        let (_, answered) = ends(answer).await;
        assert_eq!(questions(), before, "{answer}: {answered}");
        assert!(reads.is_none_or(|reads| answered == reads) && !answered.contains("Pronto"), "{answer}: {answered}");
        assert!(shared.lock().await.name_asked.until().is_none() && shared.lock().await.ear.is_none(), "{answer}");
    }
    // The answer opens the file and does nothing else, so whoever asked for more reads that. A new request right after the
    // question is one for the model.
    let mut said = String::new();
    for _ in 0..20 {
        said = ends("abre o arquivo provadois e escreve a data").await.1;
        if said.contains("Achei 2") {
            break;
        }
    }
    assert!(said.contains("Qual abro? 1) ") && said.ends_with(REST_IS_LEFT), "{said}");
    let before = questions();
    ends("clica em Salvar").await;
    assert!(questions() > before);
    assert_eq!(inputs(&seen), 0, "nothing is typed after a question");
    HOME.set(None);
    let _ = fs::remove_dir_all(home);
}

/// What no file has is no question: the model hears it and goes on.
#[tokio::test]
async fn a_name_that_nothing_has_asks_nobody() {
    let home = fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("lume-dived-no-such-{}", std::process::id()));
    fs::create_dir_all(home.join("Documents")).unwrap();
    HOME.set(Some(home.clone()));
    STANDS_IN.set(true);
    crate::capture::PICTURE.set(Some(crate::capture::CapturedFrame { width: 400, height: 300, logical_width: 800, logical_height: 600, ..Default::default() }));
    let (sock, _seen) = fake_comp("turn-no-such", "ok");
    let shared = acting(&sock);
    let (cli, _) = writes("no-such", &[&["open \"nada.txt\"\n"], &["say \"Esse arquivo não existe.\"\n"]], false);
    shared.lock().await.config.claude_bin = Some(cli.bin.clone());
    let mut events = shared.lock().await.events_tx.subscribe();
    assert!(start_prompt_turn(&shared, "abre o arquivo nada.txt".into(), None, None).await.ok);
    let (ok, said) = finished(&mut events).await;
    assert!(!ok && said.ends_with("Esse arquivo não existe."), "{said}");
    HOME.set(None);
    let _ = fs::remove_dir_all(home);
}
