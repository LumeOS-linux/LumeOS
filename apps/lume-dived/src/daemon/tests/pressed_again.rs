// SPDX-License-Identifier: GPL-3.0-or-later
//! When the same request may press again. The whole way: a request, a model that answers by script, pages that
//! follow each other as they are clicked, and what lume-comp was told to press.

use super::*;
use crate::actions::tests::describe_screen;
use crate::scene::tests::{WORDS, element, says};
use crate::scene::{Element, Scene};

const PLACE: (i32, i32, i32, i32) = (0, 0, 800, 600);

fn showing_page(title: &str) -> WmState {
    let shown = lume_wm::WmWindow { title: title.into(), ..window("1", "firefox", PLACE, true) };
    WmState { windows: vec![shown], focused_window: Some("1".into()), ..WmState::default() }
}

/// A title, and what is on that page: role, name, and where.
type Page = (&'static str, Vec<(&'static str, &'static str, f64, f64)>);

fn scene_of((title, parts): &Page) -> Scene {
    let mut scene = Scene::empty(1, Some(&showing_page(title).windows[0]), "");
    scene.elements = parts.iter().zip(1..).map(|((role, name, x, y), id)| Element { id, role, ..element(name, *x, *y, false) }).collect();
    scene
}

fn presses(seen: &std::sync::Mutex<Vec<Value>>) -> Vec<(f64, f64)> {
    let seen = seen.lock().unwrap();
    let ops = seen.iter().filter(|r| r["op"] == "dive_input").flat_map(|r| r["ops"].as_array().unwrap());
    ops.filter(|op| op["type"] == "pointer_click").map(|op| (op["x"].as_f64().unwrap(), op["y"].as_f64().unwrap())).collect()
}

/// Each step is an answer of the model of its own. The page after n clicks is the n-th, and then the last one.
async fn clicks(name: &str, prompt: &str, pages: Vec<Page>, steps: &[Value]) -> (Vec<(f64, f64)>, String) {
    let (sock, seen) = fake_comp_showing(&format!("again-{name}"), "ok", vec![Some(showing_page(pages[0].0))]);
    let shared = acting(&sock);
    shared.lock().await.wm_state = showing_page(pages[0].0);
    for (n, page) in pages.iter().enumerate().skip(1) {
        after_inputs(&sock, n, showing_page(page.0));
    }
    describe_screen(Some(scene_of(&pages[0])));
    WORDS.set(Some(Box::new(|| vec![says("Loja", false)])));
    let log = Arc::clone(&seen);
    let turns = tokio::spawn(async move {
        let mut at = 0;
        loop {
            let now = presses(&log).len().min(pages.len() - 1);
            if now != at {
                at = now;
                describe_screen(Some(scene_of(&pages[at])));
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    });
    let line = |plan: Value| format!("cat <<'END'\n{}\nEND\n", json!({ "type": "result", "result": plan.to_string() }));
    let mut model = String::new();
    for step in steps {
        model += &format!("read -r l\n{}", line(json!({ "ops": [step], "continue_loop": true })));
    }
    let claude = FakeCli::saying(&format!("again-{name}"), &format!("{model}while read -r l; do\n{}done", line(json!({ "say": "Parei.", "done": true }))));
    let mut events = {
        let mut st = shared.lock().await;
        st.config.claude_bin = Some(claude.bin.clone());
        st.events_tx = broadcast::channel(4096).0;
        st.events_tx.subscribe()
    };
    picture_taken(&shared).await;
    assert!(start_prompt_turn(&shared, prompt.into(), None, None).await.ok);
    let (_, said) = finished(&mut events).await;
    turns.abort();
    describe_screen(None);
    WORDS.set(None);
    (presses(&seen), said)
}

fn target(name: &str) -> Value {
    json!({ "type": "click", "target": name })
}

fn point(x: f64, y: f64) -> Value {
    json!({ "type": "click", "x": x, "y": y })
}

/// M1: a page that describes itself tells its buttons apart, also the ones without a name.
#[tokio::test]
async fn two_seats_in_one_row_are_two_seats() {
    let room = || ("Sessão das 20h", vec![("button", "Voltar", 20.0, 20.0)]);
    let (pressed, said) = clicks("seats", "reserva os lugares F5 e F6", vec![room()], &[point(200.0, 300.0), point(240.0, 300.0)]).await;
    assert_eq!(pressed, [(200.0, 300.0), (240.0, 300.0)], "{said}");
    // the same seat is the same one, by whatever point of it
    let (pressed, said) = clicks("seat", "reserva o lugar F5", vec![room()], &[point(200.0, 300.0), point(204.0, 306.0)]).await;
    assert_eq!(pressed, [(200.0, 300.0)], "{said}");
}

/// M1: a click by its place on a button that is known.
#[tokio::test]
async fn a_known_button_beside_another_is_another_one() {
    let photo = ("Foto", vec![("button", "Curtir", 200.0, 290.0), ("button", "Compartilhar", 250.0, 290.0)]);
    let (pressed, said) = clicks("photo", "curte e compartilha a foto", vec![photo], &[point(220.0, 300.0), point(270.0, 300.0)]).await;
    assert_eq!(pressed, [(220.0, 300.0), (270.0, 300.0)], "{said}");
}

/// M3: back on the list, the button that opens the next one is pressed, and so is a link of the menu on every page.
#[tokio::test]
async fn what_only_opens_is_pressed_again_after_another_page() {
    let list = || ("Produtos", vec![("button", "Editar", 200.0, 100.0), ("button", "Editar", 200.0, 200.0), ("link", "Produtos", 20.0, 20.0)]);
    let one = |title| (title, vec![("button", "Fechar", 200.0, 400.0), ("link", "Produtos", 20.0, 20.0)]);
    let steps = [point(220.0, 110.0), target("Fechar"), point(220.0, 210.0), target("Fechar")];
    let pages = vec![list(), one("Editar Feijão"), list(), one("Editar Arroz"), list()];
    let (pressed, said) = clicks("edits", "edita o preço dos dois primeiros produtos", pages, &steps).await;
    assert_eq!(pressed.len(), 4, "{said}: {pressed:?}");
    let pages = vec![one("Feijão"), list(), one("Arroz"), list()];
    let (pressed, said) = clicks("links", "olha os produtos", pages, &[target("Produtos"), point(220.0, 210.0), target("Produtos")]).await;
    assert_eq!(pressed.len(), 3, "{said}: {pressed:?}");
}

/// What sends, buys, confirms or erases is pressed once, whatever page is there, and be it a link.
#[tokio::test]
async fn what_may_send_is_pressed_once_on_every_page() {
    for (i, name) in ["Enviar", "Pagar", "Confirmar", "Excluir", "OK", "Continuar"].into_iter().enumerate() {
        for role in ["button", "link"] {
            let page = |title| (title, vec![(role, name, 200.0, 300.0)]);
            let (pressed, said) = clicks(&format!("once-{role}-{i}"), "faz o que falta", vec![page("Pedido"), page("Pedido, 2")], &[target(name), target(name)]).await;
            assert_eq!(pressed.len(), 1, "{role} {name}: {said}");
        }
    }
}

/// M4: asked for by its name, as what is below the fold has to be, or by its place.
#[tokio::test]
async fn next_is_pressed_on_the_next_page_however_it_is_asked_for() {
    let page = |title| (title, vec![("button", "Próximo", 200.0, 500.0)]);
    let pages = || vec![page("Etapa 1"), page("Etapa 2"), page("Etapa 3"), page("Etapa 4")];
    for (name, step) in [("next-name", target("Próximo")), ("next-place", point(220.0, 510.0))] {
        let (pressed, said) = clicks(name, "avança até o fim", pages(), &[step.clone(), step.clone(), step]).await;
        assert_eq!(pressed.len(), 3, "{name}: {said}");
    }
}

/// M5: the title says that it was added, and the button is still there. A model that insists adds nothing more.
#[tokio::test]
async fn one_thing_goes_into_the_cart_once() {
    let page = |title| (title, vec![("button", "Adicionar ao carrinho", 200.0, 300.0)]);
    for (name, step) in [("cart-name", target("Adicionar ao carrinho")), ("cart-place", point(220.0, 310.0))] {
        let (pressed, said) = clicks(name, "põe o feijão no carrinho", vec![page("Feijão"), page("Feijão adicionado ao carrinho")], &[step.clone(), step.clone(), step]).await;
        assert_eq!(pressed.len(), 1, "{name}: {said}");
    }
}

/// M2: whole words, with their forms, and not whatever begins like one.
#[test]
fn a_word_that_begins_like_a_deed_is_none() {
    for prompt in ["joga o jogo da página aberta", "vai até a página 3", "open the next page", "vê o comprimento da mesa", "abre o comprovante", "acha um posto aqui perto", "lê o capítulo posterior",
        "o que significa isso", "abre os bookmarks", "transforma a foto em preto e branco", "assinale a letra b"] {
        assert!(!asks_for_a_deed(prompt), "{prompt}");
    }
    for prompt in ["paga a conta", "pague o boleto", "faz o pagamento", "compra o feijão", "comprar passagem", "confirme a reserva", "apaga a foto", "exclua o pedido", "remove o item", "cancela a assinatura",
        "transfere 10 reais", "reserva o lugar F5", "assina a revista", "compartilha a foto", "publica o texto", "buy it", "checkout", "delete the file"] {
        assert!(asks_for_a_deed(prompt), "{prompt}");
    }
}

/// Minor 5: "fala" and "diz" are also what somebody else says.
#[test]
fn a_speech_is_no_message() {
    for prompt in ["pesquisa a fala do presidente", "o que diz a notícia", "what does it say"] {
        assert!(!asks_to_send(prompt), "{prompt}");
    }
    for prompt in ["fala pro João que eu vou", "diz oi para a Ana", "diz que eu vou", "say hi to John", "manda bom dia"] {
        assert!(asks_to_send(prompt), "{prompt}");
    }
}
