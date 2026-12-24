// SPDX-License-Identifier: GPL-3.0-or-later
//! When the same request may press again. The whole way: a request, a model that answers by script, pages that
//! follow each other as they are clicked, and what lume-comp was told to press.

use super::*;
use crate::actions::tests::describe_screen;
use crate::scene::tests::{ABOUT, FIELD, WORDS, element, says};
use crate::scene::{About, Element, Scene};

const PLACE: (i32, i32, i32, i32) = (0, 0, 800, 600);

fn showing_page(title: &str) -> WmState {
    let shown = lume_wm::WmWindow { title: title.into(), ..window("1", "firefox", PLACE, true) };
    WmState { windows: vec![shown], focused_window: Some("1".into()), ..WmState::default() }
}

/// A title, and what is on that page: role, name, and where. An "entry" has the keyboard, and a "text" is a field without it.
type Page = (&'static str, Vec<(&'static str, &'static str, f64, f64)>);

fn scene_of((title, parts): &Page) -> Scene {
    let mut scene = Scene::empty(1, Some(&showing_page(title).windows[0]), "");
    scene.elements = parts.iter().zip(1..).map(|((role, name, x, y), id)| Element { id, role, states: match *role { "entry" => 1 << 7 | 1 << 12 | 1 << 26, "text" => 1 << 7 | 1 << 26, _ => 0 }, page: Some(1.0), ..element(name, *x, *y, false) }).collect();
    scene
}

/// What tells the pages apart: a title that says that something was done is of the same one.
fn shows(page: &Page) {
    let about = [" adicionado", " enviado"].iter().find_map(|done| page.0.split_once(done)).map_or(page.0, |(about, _)| about);
    // An address may come with the heading of its page.
    let (address, heading) = if about.starts_with("http") {
        let (address, heading) = about.split_once(' ').unwrap_or((about, about));
        (address.to_string(), heading)
    } else {
        (format!("http://loja.test/{about}"), about)
    };
    ABOUT.set(Some(About { address: Some(address), heading: Some(heading.into()) }));
    describe_screen(Some(scene_of(page)));
}

fn presses(seen: &std::sync::Mutex<Vec<Value>>) -> Vec<(f64, f64)> {
    let seen = seen.lock().unwrap();
    let ops = seen.iter().filter(|r| r["op"] == "dive_input").flat_map(|r| r["ops"].as_array().unwrap());
    ops.filter(|op| op["type"] == "pointer_click").map(|op| (op["x"].as_f64().unwrap(), op["y"].as_f64().unwrap())).collect()
}

/// Each step is an answer of the model of its own. The page after n clicks is the n-th, and then the last one.
async fn clicks(name: &str, prompt: &str, pages: Vec<Page>, steps: &[Value]) -> (Vec<(f64, f64)>, String) {
    let (seen, said, _) = follows(name, prompt, pages, steps).await;
    (presses(&seen), said)
}

/// The texts that went out, in order.
fn texts(seen: &std::sync::Mutex<Vec<Value>>) -> Vec<String> {
    let seen = seen.lock().unwrap();
    let ops = seen.iter().filter(|r| r["op"] == "dive_input").flat_map(|r| r["ops"].as_array().unwrap());
    ops.filter_map(|op| op["text"].as_str().map(String::from)).collect()
}

/// The page of a name that begins with "gone" takes every text, and its field is empty right after. The one of "back" goes
/// on to the next page with each Enter too.
async fn follows(name: &str, prompt: &str, pages: Vec<Page>, steps: &[Value]) -> (Arc<std::sync::Mutex<Vec<Value>>>, String, bool) {
    let (sock, seen) = fake_comp_showing(&format!("again-{name}"), "ok", vec![Some(showing_page(pages[0].0))]);
    let shared = acting(&sock);
    shared.lock().await.wm_state = showing_page(pages[0].0);
    for (n, page) in pages.iter().enumerate().skip(1) {
        after_inputs(&sock, n, showing_page(page.0));
    }
    shows(&pages[0]);
    WORDS.set(Some(Box::new(|| vec![says("Loja", false)])));
    let log = Arc::clone(&seen);
    let (gone, back) = (name.starts_with("gone"), name.starts_with("back"));
    FIELD.set(Some(Box::new(move || Some(texts(&log).pop().filter(|_| !gone).unwrap_or_default()))));
    let log = Arc::clone(&seen);
    let turns = tokio::spawn(async move {
        let mut at = 0;
        loop {
            let enters = log.lock().unwrap().iter().filter(|r| back && r["ops"].to_string().contains("Return")).count();
            let now = (presses(&log).len() + enters).min(pages.len() - 1);
            if now != at {
                at = now;
                shows(&pages[at]);
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    });
    let line = |plan: Value| format!("cat <<'END'\n{}\nEND\n", json!({ "type": "result", "result": plan.to_string() }));
    let mut model = String::new();
    for step in steps {
        let ops = if step.is_array() { step.clone() } else { json!([step]) };
        model += &format!("read -r l\n{}", line(json!({ "ops": ops, "continue_loop": true })));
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
    let (ok, said) = finished(&mut events).await;
    turns.abort();
    describe_screen(None);
    ABOUT.set(None);
    WORDS.set(None);
    FIELD.set(None);
    (seen, said, ok)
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

/// Most assistants keep the title of their window. The next page has other things to fill in; the same one with a notice, a
/// clock or another advertisement is still the same.
#[tokio::test]
async fn next_is_pressed_on_the_next_page_of_the_same_title() {
    type Parts = Vec<(&'static str, &'static str)>;
    let page = |button: &'static str, parts: Parts| {
        let rest = parts.into_iter().zip(0u8..).map(|((role, name), i)| (role, name, 200.0, 100.0 + 50.0 * f64::from(i)));
        ("Cadastro", std::iter::once(("button", button, 200.0, 500.0)).chain(rest).collect::<Vec<_>>())
    };
    let pages = |button| vec![page(button, vec![("entry", "Nome")]), page(button, vec![("entry", "Rua")]), page(button, vec![("check box", "Aceito")]), page(button, vec![("button", "Imprimir")])];
    let still = |then: Parts| vec![page("Avançar", vec![("entry", "Nome"), ("button", "Faltam 9 min"), ("link", "Oferta de tênis")]), page("Avançar", then)];
    let clock: Parts = vec![("entry", "Nome"), ("button", "Faltam 8 min"), ("link", "Oferta de bolsa")];
    let notice: Parts = vec![("entry", "Nome"), ("button", "Faltam 9 min"), ("link", "Oferta de tênis"), ("button", "Preencha o nome")];
    for (name, button, pages, times) in [
        ("same-title", "Avançar", pages("Avançar"), 3),
        ("same-title-page", "Avançar", still(vec![("entry", "Nome"), ("button", "Faltam 9 min"), ("link", "Oferta de tênis")]), 1),
        ("same-title-clock", "Avançar", still(clock), 1),
        ("same-title-notice", "Avançar", still(notice), 1),
        ("same-title-goes-on", "Continuar", pages("Continuar"), 1),
        ("same-title-buys", "Comprar", pages("Comprar"), 1),
        ("same-title-sends", "Enviar", pages("Enviar"), 1),
    ] {
        let (pressed, said) = clicks(name, "avança até o fim", pages, &[target(button), target(button), target(button)]).await;
        assert_eq!(pressed.len(), times, "{name}: {said}");
    }
}

/// M5: the title says that it was added, and the button is still there. A model that insists adds nothing more.
#[tokio::test]
async fn one_thing_goes_into_the_cart_once() {
    let page = |title| (title, vec![("button", "Adicionar ao carrinho", 200.0, 300.0)]);
    let listed = json!({ "type": "click", "element": 1, "name": "Adicionar ao carrinho" });
    for (name, step) in [("cart-name", target("Adicionar ao carrinho")), ("cart-place", point(220.0, 310.0)), ("cart-listed", listed)] {
        let (pressed, said) = clicks(name, "põe o feijão no carrinho", vec![page("Feijão"), page("Feijão adicionado ao carrinho")], &[step.clone(), step.clone(), step]).await;
        assert_eq!(pressed.len(), 1, "{name}: {said}");
    }
}

/// Two things, each on its own page.
#[tokio::test]
async fn another_thing_goes_into_the_cart_too() {
    let page = |title| (title, vec![("button", "Adicionar ao carrinho", 200.0, 300.0), ("link", "Arroz integral", 200.0, 400.0)]);
    let add = || target("Adicionar ao carrinho");
    let pages = vec![page("Arroz"), page("Arroz adicionado ao carrinho"), page("Arroz integral")];
    let (pressed, said) = clicks("cart-two", "põe os dois tipos de arroz no carrinho", pages, &[add(), target("Arroz integral"), add(), add()]).await;
    assert_eq!(pressed.len(), 3, "{said}: {pressed:?}");
}

/// N1: a link of whatever name may do something, and the title that says so makes it no new one.
#[tokio::test]
async fn a_link_that_does_something_does_it_once() {
    for (i, name) in ["Reenviar convite", "Candidatar-se", "Votar", "Adicionar Feijão ao carrinho"].into_iter().enumerate() {
        let page = |title| (title, vec![("link", name, 200.0, 300.0)]);
        let step = json!({ "type": "click", "element": 1, "name": name });
        let (pressed, said) = clicks(&format!("link-{i}"), "faz isso uma vez", vec![page("Convite"), page("Convite enviado")], &[step.clone(), step.clone(), step]).await;
        assert_eq!(pressed.len(), 1, "{name}: {said}");
    }
}

/// N2: a step in the middle that was done already goes back to the model, which plans what is left.
#[tokio::test]
async fn what_was_done_already_ends_no_request() {
    let page = |title| (title, vec![("button", "Adicionar ao carrinho", 200.0, 300.0), ("button", "1 kg", 200.0, 200.0), ("button", "Fechar", 200.0, 400.0)]);
    let steps = [target("Adicionar ao carrinho"), json!([target("1 kg"), target("Adicionar ao carrinho"), target("Fechar")]), target("Fechar")];
    let (pressed, said) = clicks("half-done", "põe 1 kg de feijão no carrinho e fecha", vec![page("Feijão"), page("Feijão adicionado")], &steps).await;
    assert_eq!(pressed, [(220.0, 310.0), (220.0, 210.0), (220.0, 410.0)], "{said}");
}

/// N3: put away one, go back, open the next, put away that one.
#[tokio::test]
async fn each_mail_is_put_away() {
    let list = || ("Entrada", vec![("link", "Boleto", 200.0, 100.0), ("link", "Convite", 200.0, 200.0)]);
    let mail = |title| (title, vec![("button", "Arquivar", 200.0, 300.0)]);
    let pages = vec![list(), mail("Boleto"), list(), mail("Convite"), list()];
    let (pressed, said) = clicks("mails", "arquiva os dois primeiros e-mails", pages, &[target("Boleto"), target("Arquivar"), target("Convite"), target("Arquivar")]).await;
    assert_eq!(pressed.len(), 4, "{said}: {pressed:?}");
    let (pressed, said) = clicks("mail", "arquiva este e-mail", vec![mail("Boleto"), mail("Boleto arquivado")], &[target("Arquivar"), target("Arquivar")]).await;
    assert_eq!(pressed.len(), 1, "{said}: {pressed:?}");
}

/// The same words on two sites, and in two fields of one name. In one field they go once.
#[tokio::test]
async fn the_same_words_go_wherever_they_were_asked_for() {
    let types = |id: u32, submit: bool| json!({ "type": "type_text", "element": id, "text": "tinta azul", "submit": submit });
    // a click gives the field the keyboard, and turns no page
    let site = |title| (title, vec![("entry", "Buscar", 200.0, 100.0), ("link", "Loja B", 200.0, 300.0)]);
    let pages = vec![site("http://a.test"), site("http://a.test"), site("http://b.test"), site("http://b.test")];
    let (seen, said, _) = follows("two-sites", "procura tinta azul no site A e no site B", pages, &[types(1, true), target("Loja B"), types(1, true)]).await;
    assert_eq!(texts(&seen).len(), 2, "{said}");
    let form = || ("Cadastro", vec![("entry", "Endereço", 200.0, 100.0), ("entry", "Endereço", 200.0, 200.0)]);
    let (seen, said, _) = follows("two-fields", "põe o mesmo endereço nos dois campos", vec![form()], &[types(1, false), types(2, false), types(1, false)]).await;
    // each of them once, and the first one not again
    assert_eq!((texts(&seen).len(), presses(&seen)), (2, vec![(220.0, 110.0), (220.0, 210.0)]), "{said}");
}

/// B1: a conversation that gets an address of its own with the first message. What sent the text was another step.
#[tokio::test]
async fn a_text_that_was_sent_by_a_key_or_a_button_is_not_sent_again() {
    let chat = |title| (title, vec![("entry", "Mensagem", 200.0, 100.0), ("button", "Enviar", 300.0, 100.0)]);
    let write = |submit: bool| json!({ "type": "type_text", "element": 1, "text": "oi, tudo bem?", "submit": submit });
    for (name, sends) in [("sent-key", json!({ "type": "key", "key": "Return" })), ("sent-button", target("Enviar"))] {
        // the click on the field, the one on the button, and by then it is another address
        let pages = if name == "sent-key" { vec![chat("Conversa"), chat("Conversa nova")] } else { vec![chat("Conversa"), chat("Conversa"), chat("Conversa nova")] };
        let (seen, said, _) = follows(name, "manda oi, tudo bem? na conversa", pages, &[json!([write(false), sends]), write(true)]).await;
        assert_eq!(texts(&seen).len(), 1, "{name}: {said}");
    }
}

/// B2: the keyboard was in another field when the plan was made. What was typed is known by the field it went to.
#[tokio::test]
async fn a_text_belongs_to_the_field_it_was_typed_in() {
    let page = |search, message| ("Conversa", vec![(search, "Buscar", 200.0, 100.0), (message, "Mensagem", 200.0, 200.0)]);
    let write = json!({ "type": "type_text", "text": "bom dia" });
    let steps = [json!([target("Mensagem"), write]), json!({ "type": "type_text", "element": 2, "text": "bom dia" })];
    for name in ["gone-focus", "kept-focus"] {
        let (seen, said, _) = follows(name, "manda bom dia", vec![page("entry", "text"), page("text", "entry")], &steps).await;
        assert_eq!(texts(&seen).len(), 1, "{name}: {said}");
    }
}

/// C1: the page gives the keyboard back to its search once the message is sent. The same batch again is for the field that
/// it clicks, and not for the one that has the keyboard when it is planned.
#[tokio::test]
async fn a_text_after_a_click_is_for_the_field_of_that_click() {
    let page = |search, message, more: &[(&'static str, &'static str, f64, f64)]| ("Conversa", [&[(search, "Buscar", 200.0, 100.0), (message, "Mensagem", 200.0, 200.0)][..], more].concat());
    let sent = [("button", "Apagar mensagem", 300.0, 300.0)];
    let write = |submit: bool| json!({ "type": "type_text", "text": "bom dia", "submit": submit });
    let enter = json!({ "type": "key", "key": "Return" });
    for (name, last) in [("back-named", target("Mensagem")), ("back-place", point(220.0, 210.0)), ("back-unknown", point(700.0, 500.0))] {
        for (name, first, again) in [
            (name.to_string(), json!([target("Mensagem"), write(true)]), json!([last, write(true)])),
            (format!("{name}-key"), json!([target("Mensagem"), write(false), enter]), json!([last, write(false), enter])),
        ] {
            let pages = vec![page("entry", "text", &[]), page("text", "entry", &[]), page("entry", "text", &sent)];
            let (seen, said, _) = follows(&name, "manda bom dia", pages, &[first, again]).await;
            assert_eq!(texts(&seen).len(), 1, "{name}: {said}");
        }
    }
    // a key between the click and the text goes on to the next field, which nobody knows when it is planned
    let tab = json!({ "type": "key", "key": "Tab" });
    // asked for otherwise the second time, or the screen that is the same holds it back already
    let batches = [json!([target("Buscar"), tab, write(true)]), json!([point(220.0, 110.0), tab, write(true)])];
    let pages = vec![page("entry", "text", &[]), page("text", "entry", &[]), page("entry", "text", &sent)];
    let (seen, said, _) = follows("back-tab", "manda bom dia", pages, &batches).await;
    assert_eq!(texts(&seen).len(), 1, "{said}");
    // the text says itself where it goes, by its place
    let place = |x: f64| json!({ "type": "type_text", "x": x, "y": 210.0, "text": "bom dia", "submit": true });
    let pages = vec![page("entry", "text", &[]), page("text", "entry", &[]), page("entry", "text", &sent)];
    let (seen, said, _) = follows("back-own-place", "manda bom dia", pages, &[place(220.0), place(230.0)]).await;
    assert_eq!(texts(&seen).len(), 1, "{said}");
    // a key after a key counts by the click: the focus that the plan was made with is no answer
    let form = |search, code, more: &[(&'static str, &'static str, f64, f64)]| ("Pagamento", [&[(search, "Buscar", 200.0, 100.0), (code, "CVV", 200.0, 200.0)][..], more].concat());
    let batches = [json!([target("CVV"), tab, enter]), json!([point(220.0, 210.0), tab, enter])];
    let pages = vec![form("text", "entry", &[]), form("text", "entry", &[]), form("entry", "text", &sent)];
    let (seen, said, _) = follows("back-keys", "paga com este cartão", pages, &batches).await;
    assert_eq!(seen.lock().unwrap().iter().filter(|r| r["ops"].to_string().contains("Return")).count(), 1, "{said}");
    // another field is still another one
    let pages = vec![page("entry", "text", &[]), page("text", "entry", &[]), page("entry", "text", &[]), page("entry", "text", &[])];
    let steps = [json!([target("Mensagem"), write(true)]), json!([target("Buscar"), write(true)])];
    let (seen, said, _) = follows("back-other", "manda bom dia e procura bom dia", pages, &steps).await;
    assert_eq!(texts(&seen).len(), 2, "{said}");
}

/// C3: the button that added is called otherwise by now, and adds one more. D1: so does the same page under another address.
#[tokio::test]
async fn a_button_that_added_is_not_another_one_for_its_new_name() {
    let page = |title, name| (title, vec![("button", name, 200.0, 300.0)]);
    let listed = |name: &str| json!({ "type": "click", "element": 1, "name": name });
    for (i, name) in ["Adicionar mais um", "Adicionado", "Adicionado ao carrinho", "Added", "✓ Adicionado"].into_iter().enumerate() {
        for (how, step) in [("place", point(220.0, 310.0)), ("listed", listed(name))] {
            let pages = vec![page("Feijão", "Adicionar ao carrinho"), page("Feijão adicionado", name)];
            let (pressed, said) = clicks(&format!("more-{how}-{i}"), "põe o feijão no carrinho", pages, &[target("Adicionar ao carrinho"), step]).await;
            assert_eq!(pressed.len(), 1, "{name} by {how}: {said}");
        }
    }
    let pages = vec![page("Feijão", "Adicionar ao carrinho"), page("Feijão adicionado", "Finalizar compra")];
    let (pressed, said) = clicks("then-pay", "compra o feijão", pages, &[target("Adicionar ao carrinho"), target("Finalizar compra")]).await;
    assert_eq!(pressed.len(), 2, "{said}");
    for (name, then, times) in [("variant", "http://loja.test/p?variant=2 Feijão", 1), ("other-id", "http://loja.test/p?variant=2 Arroz", 2), ("other-path", "http://loja.test/q?variant=2 Feijão", 2)] {
        // a link in between, or the very same step again would be held back by the screen alone
        let shop = |title| (title, vec![("button", "Adicionar ao carrinho", 200.0, 300.0), ("link", "Outra opção", 200.0, 400.0)]);
        let first = "http://loja.test/p?variant=1 Feijão";
        let add = || target("Adicionar ao carrinho");
        let (pressed, said) = clicks(name, "põe no carrinho", vec![shop(first), shop(first), shop(then)], &[add(), target("Outra opção"), add()]).await;
        assert_eq!(pressed.len(), times + 1, "{name}: {said}");
    }
}

/// D2: a form in steps has the next button where the last one was. At another address it is another one, unless its name
/// says that it does the same once more.
#[tokio::test]
async fn the_next_step_of_a_form_has_a_button_of_its_own() {
    let form = |title, name| (title, vec![("button", name, 200.0, 300.0)]);
    for (i, (first, then, title, times)) in [
        ("Continuar", "Finalizar", "Revisão", 2), ("Continuar", "Finalizar", "Dados enviado", 1), ("Enviar", "Enviar de novo", "Pronto", 1), ("Enviar", "Reenviar", "Pronto", 1),
        ("Enviar", "Tentar novamente", "Falhou", 1), ("Pagar", "Tentar outra vez", "Falhou", 1), ("Confirmar", "Confirmar", "Revisão", 1), ("Send", "Try again", "Failed", 1),
    ].into_iter().enumerate() {
        let (pressed, said) = clicks(&format!("form-{i}"), "preenche o formulário", vec![form("Dados", first), form(title, then)], &[target(first), target(then)]).await;
        assert_eq!(pressed.len(), times, "{first}, {then} on {title}: {said}");
    }
}

/// M1: nobody knows what became of the text, so the request did not end well, whatever worked after it.
#[tokio::test]
async fn a_text_that_is_gone_is_told_at_the_end() {
    let chat = |title, more: &[(&'static str, &'static str, f64, f64)]| (title, [&[("entry", "Mensagem", 200.0, 100.0), ("button", "Ver detalhes", 300.0, 300.0)][..], more].concat());
    let write = json!({ "type": "type_text", "element": 1, "text": "bom dia", "submit": true });
    for (name, steps) in [("gone-end", vec![write.clone()]), ("gone-click", vec![write, target("Ver detalhes")])] {
        let pages = vec![chat("Conversa", &[]), chat("Conversa", &[]), chat("Conversa", &[("button", "Fechar", 300.0, 400.0)])];
        let (seen, said, ok) = follows(name, "manda bom dia na conversa", pages, &steps).await;
        assert_eq!((texts(&seen).len(), ok, said.matches("confira se foi enviado").count()), (1, false, 1), "{name}: {said}");
        assert!(said.starts_with("Digitei o texto, e o campo está vazio agora"), "{name}: {said}");
    }
}

/// What the VM showed: the page that a link opened has its button where the link was.
#[tokio::test]
async fn another_button_in_the_same_place_is_another_one() {
    let list = || ("Entrada", vec![("link", "Boleto", 200.0, 100.0)]);
    let mail = |name| ("Boleto", vec![("button", name, 200.0, 100.0)]);
    let (pressed, said) = clicks("same-place", "arquiva o boleto", vec![list(), mail("Arquivar")], &[target("Boleto"), target("Arquivar")]).await;
    assert_eq!(pressed.len(), 2, "{said}");
    // it sent something, and calls itself otherwise now
    let form = |title, name| (title, vec![("button", name, 200.0, 100.0)]);
    let (pressed, said) = clicks("renamed", "envia o convite", vec![form("Convite", "Enviar"), form("Convite enviado", "Enviar de novo")], &[target("Enviar"), target("Enviar de novo")]).await;
    assert_eq!(pressed.len(), 1, "{said}");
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

/// The Dive clicks `button` in the first window of `held`, then the windows change as in `news`, each so many seconds after the
/// one before, and the model asks for the button again in the window `goes`, which it goes to first if it is told to. How often it
/// was pressed, and the last word. What comes at once comes with the click.
async fn pressed_in(name: &str, prompt: &str, button: &'static str, held: WmState, news: Vec<(u64, WmState)>, goes: &str, asks: bool) -> (usize, String) {
    let shop = |wm: &WmState, id: &str, y: f64, more: &[&str]| {
        let on = wm.windows.iter().find(|w| w.id == id).unwrap();
        let mut scene = Scene::empty(1, Some(on), "");
        let parts = std::iter::once(&button).chain(more).zip(0u8..);
        scene.elements = parts.map(|(name, i)| Element { id: u32::from(i) + 1, ..element(name, f64::from(on.x) + 50.0, y + 40.0 * f64::from(i), false) }).collect();
        scene
    };
    let (sock, seen) = fake_comp_showing(&format!("again-{name}"), "ok", vec![Some(held.clone())]);
    let shared = acting(&sock);
    shared.lock().await.wm_state = held.clone();
    describe_screen(Some(shop(&held, &held.windows[0].id, 150.0, &[])));
    let at_once = news[0].0 == 0;
    if at_once {
        after_inputs(&sock, 1, news[0].1.clone());
    }
    let (log, there, comp) = (Arc::clone(&seen), Arc::clone(&shared), sock.clone());
    // another screen, or what is the same on it would hold the step back
    let then = shop(&news.last().unwrap().1, goes, 350.0, &["Ajuda"]);
    let moves = tokio::spawn(async move {
        while presses(&log).is_empty() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        // A page that is there as the Dive looks for the first time would be the screen that the click left: the same button on it,
        // one that buys, is turned down as done, here and on the main branch before.
        tokio::time::sleep(Duration::from_millis(300)).await;
        for (after, wm) in news.into_iter().filter(|_| !at_once) {
            later(&mut *there.lock().await, Duration::from_secs(after - 1));
            after_inputs(&comp, 1, wm.clone());
            update_wm_state(&mut *there.lock().await, wm);
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        describe_screen(Some(then));
    });
    let line = |plan: Value| format!("cat <<'END'\n{}\nEND\n", json!({ "type": "result", "result": plan.to_string() }));
    let mut again = json!({ "ops": [target(button)], "continue_loop": true });
    let first = line(again.clone());
    if asks {
        again["window"] = json!({ "type": "focus_window", "id": goes });
    }
    let end = line(json!({ "say": "Parei.", "done": true }));
    let claude = FakeCli::saying(&format!("again-{name}"), &format!("read -r l\n{first}read -r l\nsleep 2.5\n{}while read -r l; do\n{end}done", line(again)));
    let mut events = {
        let mut st = shared.lock().await;
        st.config.claude_bin = Some(claude.bin.clone());
        st.events_tx.subscribe()
    };
    picture_taken(&shared).await;
    assert!(start_prompt_turn(&shared, prompt.into(), None, None).await.ok);
    let (_, said) = finished(&mut events).await;
    moves.abort();
    describe_screen(None);
    (presses(&seen).len(), said)
}

/// `wm` with `id` in front, or nobody.
fn led_by(wm: &WmState, id: Option<&str>) -> WmState {
    let mut wm = wm.clone();
    wm.windows.iter_mut().for_each(|w| w.focused = Some(w.id.as_str()) == id);
    wm.focused_window = id.map(String::from);
    wm
}

/// B1: lume-comp gives a window that was dragged another id, and it has the button that was pressed all the same: in another
/// size when it was let go at the edge, after however long, and once more with the next drag. The next page of an assistant
/// takes the place of the one before too, and has a button of its own.
#[tokio::test]
async fn a_window_that_got_another_id_has_the_same_buttons() {
    const HERE: (i32, i32, i32, i32) = (500, 300, 200, 200);
    const HALF: (i32, i32, i32, i32) = (0, 0, 400, 600);
    const WHOLE: (i32, i32, i32, i32) = (0, 0, 800, 600);
    // what the window is called, and then for every time it comes back how long it was away, where it is and what it is
    // called by then; whether the model goes to it first, and how many clicks go out
    for (name, first, back, goes, times) in [
        ("moved-same", "Pedido", vec![(1, HERE, "Pedido")], false, 1),
        ("moved-at-once", "Pedido", vec![(0, HERE, "Pedido")], false, 1),
        ("moved-news", "Pedido", vec![(1, HERE, "(1) Pedido")], true, 1),
        ("moved-half", "Pedido", vec![(1, HALF, "Pedido")], true, 1),
        ("moved-whole", "Pedido", vec![(1, WHOLE, "Pedido")], true, 1),
        ("moved-late", "Pedido", vec![(11, HERE, "Pedido")], true, 1),
        ("moved-late-news", "Pedido 10:01", vec![(11, HALF, "Pedido 10:02")], true, 1),
        ("moved-twice", "Pedido", vec![(1, HERE, "Pedido"), (1, HALF, "Pedido")], true, 1),
        ("moved-other", "Pedido 12", vec![(1, HERE, "Pedido 13")], true, 2),
        ("moved-next", "Pedido", vec![(0, HERE, "Pagamento")], false, 2),
        ("moved-next-goes", "Pedido", vec![(1, HERE, "Pagamento")], true, 2),
    ] {
        let [mut held, out, dropped] = dragged("behind");
        held.windows[0].title = first.into();
        let mut news = Vec::new();
        for ((away, rect, title), i) in back.into_iter().zip(1..) {
            let mut wm = dropped.clone();
            let window = &mut wm.windows[0];
            (window.id, window.title) = (format!("dropped-{i}"), title.into());
            (window.x, window.y, window.width, window.height) = rect;
            wm.focused_window = Some(window.id.clone());
            if away > 0 {
                news.push((1, out.clone()));
            }
            news.push((away, wm));
        }
        let last = news.last().unwrap().1.windows[0].id.clone();
        let (pressed, said) = pressed_in(name, "compra o livro", "Comprar", held, news, &last, goes).await;
        assert_eq!((pressed, said.contains("parecia repetir")), (times, times == 1), "{name}: {said}");
    }
}

/// What comes to the front while a window is in the hand, or once it was let go, makes the button no other one. `None`: the
/// request may end first, for the user went to another window.
#[tokio::test]
async fn a_button_is_the_same_whatever_comes_to_the_front_meanwhile() {
    let mut other = start(Path::new("/usr/bin/cat"), &[]);
    let pid = other.id();
    let [held, out, dropped] = dragged("behind");
    let of_another = |wm: &WmState| {
        let mut wm = wm.clone();
        wm.windows.iter_mut().filter(|w| w.id == "behind").for_each(|w| w.pid = pid);
        wm
    };
    let with = |wm: &WmState, id: &str, title: &str| {
        let mut wm = wm.clone();
        wm.windows.push(WmWindow { title: title.into(), floating: true, ..window(id, "gimp", (100, 100, 200, 200), false) });
        wm
    };
    let front = |wm: &WmState| led_by(wm, Some("dropped"));
    let twin = held.windows[0].title.clone();
    for (name, held, news, times, repeats) in [
        ("front-after", held.clone(), vec![(1, out.clone()), (1, dropped.clone()), (1, led_by(&dropped, Some("behind")))], 1, None),
        ("front-with", held.clone(), vec![(1, out.clone()), (1, led_by(&dropped, Some("behind")))], 1, None),
        ("front-in-hand", of_another(&held), vec![(1, out.clone()), (1, led_by(&out, Some("behind"))), (1, dropped.clone())].into_iter().map(|(s, wm)| (s, of_another(&wm))).collect(), 1, Some(true)),
        // one that opens meanwhile, and stays, also with the name of the one in the hand
        ("front-new", held.clone(), vec![(1, out.clone()), (1, led_by(&with(&out, "new", "Aviso"), Some("new"))), (1, led_by(&with(&out, "new", "Aviso 2"), Some("new"))), (1, front(&with(&dropped, "new", "Aviso 2")))], 1, Some(true)),
        ("front-twin", held.clone(), vec![(1, out.clone()), (1, led_by(&with(&out, "twin", &twin), Some("twin"))), (1, front(&with(&dropped, "twin", &twin)))], 1, Some(true)),
        // What is left: another window of the same program came to the front, as when a box closes.
        ("front-its-own", held.clone(), vec![(1, out.clone()), (1, led_by(&out, Some("behind"))), (1, dropped.clone())], 2, Some(false)),
    ] {
        let (pressed, said) = pressed_in(name, "compra o livro", "Comprar", held, news, "dropped", true).await;
        assert_eq!(pressed, times, "{name}: {said}");
        assert!(repeats.is_none_or(|repeats| said.contains("parecia repetir") == repeats), "{name}: {said}");
    }
    let _ = (other.kill(), other.wait());
}

/// An assistant with a window for each page, which is there before the Dive looks: what goes on does, and what buys does not.
#[tokio::test]
async fn next_is_pressed_in_the_next_window_that_comes_at_once() {
    for (name, button, times) in [("window-next", "Avançar", 2), ("window-buys", "Comprar", 1)] {
        let [mut held, _, mut dropped] = dragged("behind");
        (held.windows[0].title, dropped.windows[0].title) = ("Passo".into(), "Pagamento".into());
        let page = |wm: &WmState, x: f64| {
            let mut scene = Scene::empty(1, Some(&wm.windows[0]), "");
            scene.elements = vec![Element { id: 1, ..element(button, x, 150.0, false) }];
            scene
        };
        let (sock, seen) = fake_comp_showing(&format!("again-{name}"), "ok", vec![Some(held.clone())]);
        let shared = acting(&sock);
        shared.lock().await.wm_state = held.clone();
        describe_screen(Some(page(&held, 150.0)));
        let then = page(&dropped, 550.0);
        after_inputs(&sock, 1, dropped);
        let log = Arc::clone(&seen);
        let turns = tokio::spawn(async move {
            while presses(&log).is_empty() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            describe_screen(Some(then));
        });
        let line = |plan: Value| format!("cat <<'END'\n{}\nEND\n", json!({ "type": "result", "result": plan.to_string() }));
        let asks = line(json!({ "ops": [target(button)], "continue_loop": true }));
        let claude = FakeCli::saying(&format!("again-{name}"), &format!("read -r l\n{asks}read -r l\n{asks}while read -r l; do\n{}done", line(json!({ "say": "Parei.", "done": true }))));
        let mut events = {
            let mut st = shared.lock().await;
            st.config.claude_bin = Some(claude.bin.clone());
            st.events_tx.subscribe()
        };
        picture_taken(&shared).await;
        assert!(start_prompt_turn(&shared, "avança até o fim".into(), None, None).await.ok);
        let (_, said) = finished(&mut events).await;
        turns.abort();
        describe_screen(None);
        assert_eq!(presses(&seen).len(), times, "{name}: {said}");
    }
}

/// B2: a box closes, its program is in front, and another one like it opens. Swapped for the first in one go nobody can tell it
/// from a window that was dragged.
#[tokio::test]
async fn the_button_of_the_next_box_is_another_one() {
    let mut portal = start(Path::new("/usr/bin/cat"), &[]);
    for (name, prompt, button, of_portal, between, times) in [
        ("box-save", "salva os dois gráficos", "Salvar", false, true, 2),
        ("box-ok", "fecha os dois avisos", "OK", false, true, 2),
        ("box-delete", "exclui os dois arquivos", "Excluir", false, true, 2),
        ("box-portal", "salva os dois gráficos", "Salvar", true, true, 2),
        ("box-swapped", "salva os dois gráficos", "Salvar", false, false, 1),
    ] {
        let with = |id: &str| {
            let mut own = WmWindow { title: "Caixa".into(), floating: true, ..window(id, "gimp", (100, 100, 200, 200), true) };
            if of_portal {
                own.pid = portal.id();
            }
            WmState { windows: vec![own, window("program", "gimp", PLACE, false)], focused_window: Some(id.into()), ..WmState::default() }
        };
        PORTAL.set(of_portal.then(|| fs::canonicalize("/usr/bin/cat").unwrap()));
        let program = WmState { windows: vec![window("program", "gimp", PLACE, true)], focused_window: Some("program".into()), ..WmState::default() };
        let news = if between { vec![(1, program), (1, with("second"))] } else { vec![(1, with("second"))] };
        let (pressed, said) = pressed_in(name, prompt, button, with("first"), news, "second", true).await;
        PORTAL.set(None);
        assert_eq!(pressed, times, "{name}: {said}");
    }
    let _ = (portal.kill(), portal.wait());
}
#[test] fn neg_90() { crate::actions::NEG.set(90); two_seats_in_one_row_are_two_seats() }
#[test] fn neg_91() { crate::actions::NEG.set(91); a_word_that_begins_like_a_deed_is_none() }
#[test] fn neg_92() { crate::actions::NEG.set(92); what_only_opens_is_pressed_again_after_another_page() }
#[test] fn neg_93() { crate::actions::NEG.set(93); next_is_pressed_on_the_next_page_however_it_is_asked_for() }
#[test] fn neg_94() { crate::actions::NEG.set(94); one_thing_goes_into_the_cart_once() }
#[test] fn neg_95() { crate::actions::NEG.set(95); a_link_that_does_something_does_it_once() }
#[test] fn neg_96() { crate::actions::NEG.set(96); what_was_done_already_ends_no_request() }
#[test] fn neg_97() { crate::actions::NEG.set(97); each_mail_is_put_away() }
#[test] fn neg_99() { crate::actions::NEG.set(99); the_same_words_go_wherever_they_were_asked_for() }
#[test] fn neg_100() { crate::actions::NEG.set(100); the_same_words_go_wherever_they_were_asked_for() }
#[test] fn neg_103() { crate::actions::NEG.set(103); another_button_in_the_same_place_is_another_one() }
#[test] fn neg_104() { crate::actions::NEG.set(104); a_text_that_was_sent_by_a_key_or_a_button_is_not_sent_again() }
#[test] fn neg_105() { crate::actions::NEG.set(105); a_text_belongs_to_the_field_it_was_typed_in() }
#[test] fn neg_107() { crate::actions::NEG.set(107); a_text_that_is_gone_is_told_at_the_end() }
#[test] fn neg_127() { crate::actions::NEG.set(127); a_text_that_is_gone_is_told_at_the_end() }
#[test] fn neg_113() { crate::actions::NEG.set(113); a_text_after_a_click_is_for_the_field_of_that_click() }
#[test] fn neg_114() { crate::actions::NEG.set(114); a_text_after_a_click_is_for_the_field_of_that_click() }
#[test] fn neg_115() { crate::actions::NEG.set(115); a_text_after_a_click_is_for_the_field_of_that_click() }
#[test] fn neg_130() { crate::actions::NEG.set(130); a_text_after_a_click_is_for_the_field_of_that_click() }
#[test] fn neg_120() { crate::actions::NEG.set(120); a_button_that_added_is_not_another_one_for_its_new_name() }
#[test] fn neg_121() { crate::actions::NEG.set(121); a_button_that_added_is_not_another_one_for_its_new_name() }
#[test] fn neg_122() { crate::actions::NEG.set(122); a_button_that_added_is_not_another_one_for_its_new_name() }
#[test] fn neg_123() { crate::actions::NEG.set(123); the_next_step_of_a_form_has_a_button_of_its_own() }
#[test] fn neg_124() { crate::actions::NEG.set(124); the_next_step_of_a_form_has_a_button_of_its_own() }
#[test] fn neg_125() { crate::actions::NEG.set(125); the_next_step_of_a_form_has_a_button_of_its_own() }
#[test] fn neg_126() { crate::actions::NEG.set(126); the_next_step_of_a_form_has_a_button_of_its_own() }
#[test] fn neg_140() { crate::actions::NEG.set(140); a_window_that_got_another_id_has_the_same_buttons() }
#[test] fn neg_141() { crate::actions::NEG.set(141); a_window_that_got_another_id_has_the_same_buttons() }
#[test] fn neg_142() { crate::actions::NEG.set(142); a_window_that_got_another_id_has_the_same_buttons() }
#[test] fn neg_143() { crate::actions::NEG.set(143); a_window_that_got_another_id_has_the_same_buttons() }
#[test] fn neg_144() { crate::actions::NEG.set(144); a_window_that_got_another_id_has_the_same_buttons() }
#[test] fn neg_145() { crate::actions::NEG.set(145); a_window_that_got_another_id_has_the_same_buttons() }
#[test] fn neg_151() { crate::actions::NEG.set(151); the_button_of_the_next_box_is_another_one() }
#[test] fn neg_153() { crate::actions::NEG.set(153); the_button_of_the_next_box_is_another_one() }
#[test] fn neg_152() { crate::actions::NEG.set(152); a_button_is_the_same_whatever_comes_to_the_front_meanwhile() }
#[test] fn neg_154() { crate::actions::NEG.set(154); a_button_is_the_same_whatever_comes_to_the_front_meanwhile() }
#[test] fn neg_155() { crate::actions::NEG.set(155); a_button_is_the_same_whatever_comes_to_the_front_meanwhile() }
#[test] fn neg_160() { crate::actions::NEG.set(160); next_is_pressed_on_the_next_page_of_the_same_title() }
#[test] fn neg_161() { crate::actions::NEG.set(161); next_is_pressed_on_the_next_page_of_the_same_title() }
#[test] fn neg_162() { crate::actions::NEG.set(162); next_is_pressed_on_the_next_page_of_the_same_title() }
#[test] fn neg_163() { crate::actions::NEG.set(163); next_is_pressed_on_the_next_page_of_the_same_title() }
#[test] fn neg_165() { crate::actions::NEG.set(165); next_is_pressed_on_the_next_page_of_the_same_title() }
#[test] fn neg_166() { crate::actions::NEG.set(166); next_is_pressed_on_the_next_page_of_the_same_title() }
#[test] fn neg_167() { crate::actions::NEG.set(167); next_is_pressed_on_the_next_page_of_the_same_title() }
#[test] fn neg_164() { crate::actions::NEG.set(164); next_is_pressed_in_the_next_window_that_comes_at_once() }
