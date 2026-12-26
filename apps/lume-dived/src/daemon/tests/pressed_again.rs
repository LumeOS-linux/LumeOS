// SPDX-License-Identifier: GPL-3.0-or-later
//! When the same request may press again. The whole way: a request, a model that answers by script, pages that
//! follow each other as they are clicked, and what lume-comp was told to press.

use super::*;
use crate::actions::tests::{RULED, describe_screen};
use crate::scene::tests::{ABOUT, ADDRESS, FIELD, WORDS, element, says};
use crate::scene::{About, Element, Scene};

const PLACE: (i32, i32, i32, i32) = (0, 0, 800, 600);

thread_local! {
    /// The program of the pages. What is pressed again is not about what is asked of the user first, so this one lets
    /// every click go.
    static APP: std::cell::Cell<&'static str> = const { std::cell::Cell::new(RULED) };
}

fn showing_page(title: &str) -> WmState {
    let shown = lume_wm::WmWindow { title: title.into(), ..window("1", APP.get(), PLACE, true) };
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

/// How long the app of a scene called "slow" takes to tell what has the keyboard.
const SLOW_APP: Duration = Duration::from_millis(150);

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
    let (gone, back, slow) = (name.starts_with("gone"), name.starts_with("back"), name.contains("slow"));
    // The page after a Tab is the one where the next field has the keyboard.
    let tabs = name == "back-tab" || name == "back-keys";
    FIELD.set(Some(Box::new(move || Some(texts(&log).pop().filter(|_| !gone).unwrap_or_default()))));
    let log = Arc::clone(&seen);
    let turns = tokio::spawn(async move {
        let mut at = 0;
        loop {
            let turns = |r: &&Value| { let ops = r["ops"].to_string(); back && ops.contains("Return") || tabs && ops.contains("Tab") };
            let enters = log.lock().unwrap().iter().filter(turns).count();
            let now = (presses(&log).len() + enters).min(pages.len() - 1);
            if now != at {
                at = now;
                if slow {
                    tokio::time::sleep(SLOW_APP).await;
                }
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
#[test]
fn two_seats_in_one_row_are_two_seats() {
    crate::daemon::tests::stack::stays_within("daemon::tests::pressed_again::two_seats_in_one_row_are_two_seats", two_seats_in_one_row_are_two_seats_now);
}

async fn two_seats_in_one_row_are_two_seats_now() {
    let room = || ("Sessão das 20h", vec![("button", "Voltar", 20.0, 20.0)]);
    let (pressed, said) = clicks("seats", "reserva os lugares F5 e F6", vec![room()], &[point(200.0, 300.0), point(240.0, 300.0)]).await;
    assert_eq!(pressed, [(200.0, 300.0), (240.0, 300.0)], "{said}");
    // the same seat is the same one, by whatever point of it
    let (pressed, said) = clicks("seat", "reserva o lugar F5", vec![room()], &[point(200.0, 300.0), point(204.0, 306.0)]).await;
    assert_eq!(pressed, [(200.0, 300.0)], "{said}");
}

/// M1: a click by its place on a button that is known.
#[test]
fn a_known_button_beside_another_is_another_one() {
    crate::daemon::tests::stack::stays_within("daemon::tests::pressed_again::a_known_button_beside_another_is_another_one", a_known_button_beside_another_is_another_one_now);
}

async fn a_known_button_beside_another_is_another_one_now() {
    let photo = ("Foto", vec![("button", "Curtir", 200.0, 290.0), ("button", "Compartilhar", 250.0, 290.0)]);
    let (pressed, said) = clicks("photo", "curte e compartilha a foto", vec![photo], &[point(220.0, 300.0), point(270.0, 300.0)]).await;
    assert_eq!(pressed, [(220.0, 300.0), (270.0, 300.0)], "{said}");
}

/// M3: back on the list, the button that opens the next one is pressed, and so is a link of the menu on every page.
#[test]
fn what_only_opens_is_pressed_again_after_another_page() {
    crate::daemon::tests::stack::stays_within("daemon::tests::pressed_again::what_only_opens_is_pressed_again_after_another_page", what_only_opens_is_pressed_again_after_another_page_now);
}

async fn what_only_opens_is_pressed_again_after_another_page_now() {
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
#[test]
fn what_may_send_is_pressed_once_on_every_page() {
    crate::daemon::tests::stack::stays_within("daemon::tests::pressed_again::what_may_send_is_pressed_once_on_every_page", what_may_send_is_pressed_once_on_every_page_now);
}

async fn what_may_send_is_pressed_once_on_every_page_now() {
    for (i, name) in ["Enviar", "Pagar", "Confirmar", "Excluir", "OK", "Continuar"].into_iter().enumerate() {
        for role in ["button", "link"] {
            let page = |title| (title, vec![(role, name, 200.0, 300.0)]);
            let (pressed, said) = clicks(&format!("once-{role}-{i}"), "faz o que falta", vec![page("Pedido"), page("Pedido, 2")], &[target(name), target(name)]).await;
            assert_eq!(pressed.len(), 1, "{role} {name}: {said}");
        }
    }
}

/// Both rules at once, in a browser: what the user asked for goes out, and the next page does not make it another one. What
/// they did not ask for does not go out at all.
#[test]
fn what_buys_is_pressed_once_and_only_for_who_asked() {
    crate::daemon::tests::stack::stays_within("daemon::tests::pressed_again::what_buys_is_pressed_once_and_only_for_who_asked", what_buys_is_pressed_once_and_only_for_who_asked_now);
}

async fn what_buys_is_pressed_once_and_only_for_who_asked_now() {
    let page = |title| (title, vec![("button", "Comprar", 200.0, 300.0)]);
    APP.set("firefox");
    // it can be asked which site it is, and nobody is at the HUD
    ADDRESS.set(Some(SHOP));
    for (name, prompt, times, why) in [("both-asked", "compra o livro", 1, "parecia repetir"), ("both-not-asked", "vê o livro", 0, "isso faz uma compra")] {
        let (pressed, said) = clicks(name, prompt, vec![page("Livro"), page("Livro, 2")], &[target("Comprar"), target("Comprar")]).await;
        assert_eq!((pressed.len(), said.contains(why)), (times, true), "{name}: {said}");
    }
    ADDRESS.set(None);
    APP.set(RULED);
}

/// M4: asked for by its name, as what is below the fold has to be, or by its place.
#[test]
fn next_is_pressed_on_the_next_page_however_it_is_asked_for() {
    crate::daemon::tests::stack::stays_within("daemon::tests::pressed_again::next_is_pressed_on_the_next_page_however_it_is_asked_for", next_is_pressed_on_the_next_page_however_it_is_asked_for_now);
}

async fn next_is_pressed_on_the_next_page_however_it_is_asked_for_now() {
    let page = |title| (title, vec![("button", "Próximo", 200.0, 500.0)]);
    let pages = || vec![page("Etapa 1"), page("Etapa 2"), page("Etapa 3"), page("Etapa 4")];
    for (name, step) in [("next-name", target("Próximo")), ("next-place", point(220.0, 510.0))] {
        let (pressed, said) = clicks(name, "avança até o fim", pages(), &[step.clone(), step.clone(), step]).await;
        assert_eq!(pressed.len(), 3, "{name}: {said}");
    }
}

/// Most assistants keep the title of their window. The next page has other things to fill in; the same one with a notice, a
/// clock or another advertisement is still the same.
#[test]
fn next_is_pressed_on_the_next_page_of_the_same_title() {
    crate::daemon::tests::stack::stays_within("daemon::tests::pressed_again::next_is_pressed_on_the_next_page_of_the_same_title", next_is_pressed_on_the_next_page_of_the_same_title_now);
}

async fn next_is_pressed_on_the_next_page_of_the_same_title_now() {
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
#[test]
fn one_thing_goes_into_the_cart_once() {
    crate::daemon::tests::stack::stays_within("daemon::tests::pressed_again::one_thing_goes_into_the_cart_once", one_thing_goes_into_the_cart_once_now);
}

async fn one_thing_goes_into_the_cart_once_now() {
    let page = |title| (title, vec![("button", "Adicionar ao carrinho", 200.0, 300.0)]);
    let listed = json!({ "type": "click", "element": 1, "name": "Adicionar ao carrinho" });
    for (name, step) in [("cart-name", target("Adicionar ao carrinho")), ("cart-place", point(220.0, 310.0)), ("cart-listed", listed)] {
        let (pressed, said) = clicks(name, "põe o feijão no carrinho", vec![page("Feijão"), page("Feijão adicionado ao carrinho")], &[step.clone(), step.clone(), step]).await;
        assert_eq!(pressed.len(), 1, "{name}: {said}");
    }
}

/// Two things, each on its own page.
#[test]
fn another_thing_goes_into_the_cart_too() {
    crate::daemon::tests::stack::stays_within("daemon::tests::pressed_again::another_thing_goes_into_the_cart_too", another_thing_goes_into_the_cart_too_now);
}

async fn another_thing_goes_into_the_cart_too_now() {
    let page = |title| (title, vec![("button", "Adicionar ao carrinho", 200.0, 300.0), ("link", "Arroz integral", 200.0, 400.0)]);
    let add = || target("Adicionar ao carrinho");
    let pages = vec![page("Arroz"), page("Arroz adicionado ao carrinho"), page("Arroz integral")];
    let (pressed, said) = clicks("cart-two", "põe os dois tipos de arroz no carrinho", pages, &[add(), target("Arroz integral"), add(), add()]).await;
    assert_eq!(pressed.len(), 3, "{said}: {pressed:?}");
}

/// N1: a link of whatever name may do something, and the title that says so makes it no new one.
#[test]
fn a_link_that_does_something_does_it_once() {
    crate::daemon::tests::stack::stays_within("daemon::tests::pressed_again::a_link_that_does_something_does_it_once", a_link_that_does_something_does_it_once_now);
}

async fn a_link_that_does_something_does_it_once_now() {
    for (i, name) in ["Reenviar convite", "Candidatar-se", "Votar", "Adicionar Feijão ao carrinho"].into_iter().enumerate() {
        let page = |title| (title, vec![("link", name, 200.0, 300.0)]);
        let step = json!({ "type": "click", "element": 1, "name": name });
        let (pressed, said) = clicks(&format!("link-{i}"), "faz isso uma vez", vec![page("Convite"), page("Convite enviado")], &[step.clone(), step.clone(), step]).await;
        assert_eq!(pressed.len(), 1, "{name}: {said}");
    }
}

/// N2: a step in the middle that was done already goes back to the model, which plans what is left.
#[test]
fn what_was_done_already_ends_no_request() {
    crate::daemon::tests::stack::stays_within("daemon::tests::pressed_again::what_was_done_already_ends_no_request", what_was_done_already_ends_no_request_now);
}

async fn what_was_done_already_ends_no_request_now() {
    let page = |title| (title, vec![("button", "Adicionar ao carrinho", 200.0, 300.0), ("button", "1 kg", 200.0, 200.0), ("button", "Fechar", 200.0, 400.0)]);
    let steps = [target("Adicionar ao carrinho"), json!([target("1 kg"), target("Adicionar ao carrinho"), target("Fechar")]), target("Fechar")];
    let (pressed, said) = clicks("half-done", "põe 1 kg de feijão no carrinho e fecha", vec![page("Feijão"), page("Feijão adicionado")], &steps).await;
    assert_eq!(pressed, [(220.0, 310.0), (220.0, 210.0), (220.0, 410.0)], "{said}");
}

/// N3: put away one, go back, open the next, put away that one.
#[test]
fn each_mail_is_put_away() {
    crate::daemon::tests::stack::stays_within("daemon::tests::pressed_again::each_mail_is_put_away", each_mail_is_put_away_now);
}

async fn each_mail_is_put_away_now() {
    let list = || ("Entrada", vec![("link", "Boleto", 200.0, 100.0), ("link", "Convite", 200.0, 200.0)]);
    let mail = |title| (title, vec![("button", "Arquivar", 200.0, 300.0)]);
    let pages = vec![list(), mail("Boleto"), list(), mail("Convite"), list()];
    let (pressed, said) = clicks("mails", "arquiva os dois primeiros e-mails", pages, &[target("Boleto"), target("Arquivar"), target("Convite"), target("Arquivar")]).await;
    assert_eq!(pressed.len(), 4, "{said}: {pressed:?}");
    let (pressed, said) = clicks("mail", "arquiva este e-mail", vec![mail("Boleto"), mail("Boleto arquivado")], &[target("Arquivar"), target("Arquivar")]).await;
    assert_eq!(pressed.len(), 1, "{said}: {pressed:?}");
}

/// The same words on two sites, and in two fields of one name. In one field they go once.
#[test]
fn the_same_words_go_wherever_they_were_asked_for() {
    crate::daemon::tests::stack::stays_within("daemon::tests::pressed_again::the_same_words_go_wherever_they_were_asked_for", the_same_words_go_wherever_they_were_asked_for_now);
}

async fn the_same_words_go_wherever_they_were_asked_for_now() {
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
#[test]
fn a_text_that_was_sent_by_a_key_or_a_button_is_not_sent_again() {
    crate::daemon::tests::stack::stays_within("daemon::tests::pressed_again::a_text_that_was_sent_by_a_key_or_a_button_is_not_sent_again", a_text_that_was_sent_by_a_key_or_a_button_is_not_sent_again_now);
}

async fn a_text_that_was_sent_by_a_key_or_a_button_is_not_sent_again_now() {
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
#[test]
fn a_text_belongs_to_the_field_it_was_typed_in() {
    crate::daemon::tests::stack::stays_within("daemon::tests::pressed_again::a_text_belongs_to_the_field_it_was_typed_in", a_text_belongs_to_the_field_it_was_typed_in_now);
}

async fn a_text_belongs_to_the_field_it_was_typed_in_now() {
    let page = |search, message| ("Conversa", vec![(search, "Buscar", 200.0, 100.0), (message, "Mensagem", 200.0, 200.0)]);
    let write = json!({ "type": "type_text", "text": "bom dia" });
    let steps = [json!([target("Mensagem"), write]), json!({ "type": "type_text", "element": 2, "text": "bom dia" })];
    for name in ["gone-focus", "kept-focus"] {
        let (seen, said, _) = follows(name, "manda bom dia", vec![page("entry", "text"), page("text", "entry")], &steps).await;
        assert_eq!(texts(&seen).len(), 1, "{name}: {said}");
    }
}

/// The app is busy: right after the click it still says that the search has the keyboard, and the text was taken for one of the
/// search. The next one, for the message, was then another one, and the message went out twice.
#[test]
fn a_text_after_a_click_is_for_that_field_also_in_a_slow_app() {
    crate::daemon::tests::stack::stays_within("daemon::tests::pressed_again::a_text_after_a_click_is_for_that_field_also_in_a_slow_app", a_text_after_a_click_is_for_that_field_also_in_a_slow_app_now);
}

async fn a_text_after_a_click_is_for_that_field_also_in_a_slow_app_now() {
    let page = |search, message, more: &[(&'static str, &'static str, f64, f64)]| ("Conversa", [&[(search, "Buscar", 200.0, 100.0), (message, "Mensagem", 200.0, 200.0)][..], more].concat());
    let sent = [("button", "Apagar mensagem", 300.0, 300.0)];
    let place = |x: f64| json!({ "type": "type_text", "x": x, "y": 210.0, "text": "bom dia", "submit": true });
    let write = json!({ "type": "type_text", "text": "bom dia", "submit": true });
    // it tells late, or it never tells: the search keeps the keyboard as far as anybody can see, and only by its name does the
    // message get a text
    for (name, first, again, stuck) in [
        ("own-place", place(220.0), place(230.0), 0),
        ("click", json!([point(220.0, 210.0), write]), json!([point(230.0, 210.0), write]), 0),
        ("named", json!([point(220.0, 210.0), write]), json!([target("Mensagem"), write]), 1),
    ] {
        for (tells, clicked, times) in [("slow", page("text", "entry", &[]), 1), ("stuck", page("entry", "text", &[]), stuck)] {
            let pages = vec![page("entry", "text", &[]), clicked, page("entry", "text", &sent)];
            let (seen, said, _) = follows(&format!("back-{tells}-{name}"), "manda bom dia", pages, &[first.clone(), again.clone()]).await;
            assert_eq!(texts(&seen).len(), times, "{tells}, {name}: {said}");
        }
    }
}

/// C1: the page gives the keyboard back to its search once the message is sent. The same batch again is for the field that
/// it clicks, and not for the one that has the keyboard when it is planned.
#[test]
fn a_text_after_a_click_is_for_the_field_of_that_click() {
    crate::daemon::tests::stack::stays_within("daemon::tests::pressed_again::a_text_after_a_click_is_for_the_field_of_that_click", a_text_after_a_click_is_for_the_field_of_that_click_now);
}

async fn a_text_after_a_click_is_for_the_field_of_that_click_now() {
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
    let pages = vec![page("entry", "text", &[]), page("entry", "text", &[]), page("text", "entry", &[]), page("entry", "text", &sent)];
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
    let pages = vec![form("text", "entry", &[]), form("text", "entry", &[]), form("entry", "text", &[]), form("entry", "text", &sent)];
    let (seen, said, _) = follows("back-keys", "paga com este cartão", pages, &batches).await;
    assert_eq!(seen.lock().unwrap().iter().filter(|r| r["ops"].to_string().contains("Return")).count(), 1, "{said}");
    // another field is still another one
    let pages = vec![page("entry", "text", &[]), page("text", "entry", &[]), page("entry", "text", &[]), page("entry", "text", &[])];
    let steps = [json!([target("Mensagem"), write(true)]), json!([target("Buscar"), write(true)])];
    let (seen, said, _) = follows("back-other", "manda bom dia e procura bom dia", pages, &steps).await;
    assert_eq!(texts(&seen).len(), 2, "{said}");
}

/// C3: the button that added is called otherwise by now, and adds one more. D1: so does the same page under another address.
#[test]
fn a_button_that_added_is_not_another_one_for_its_new_name() {
    crate::daemon::tests::stack::stays_within("daemon::tests::pressed_again::a_button_that_added_is_not_another_one_for_its_new_name", a_button_that_added_is_not_another_one_for_its_new_name_now);
}

async fn a_button_that_added_is_not_another_one_for_its_new_name_now() {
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
#[test]
fn the_next_step_of_a_form_has_a_button_of_its_own() {
    crate::daemon::tests::stack::stays_within("daemon::tests::pressed_again::the_next_step_of_a_form_has_a_button_of_its_own", the_next_step_of_a_form_has_a_button_of_its_own_now);
}

async fn the_next_step_of_a_form_has_a_button_of_its_own_now() {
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
#[test]
fn a_text_that_is_gone_is_told_at_the_end() {
    crate::daemon::tests::stack::stays_within("daemon::tests::pressed_again::a_text_that_is_gone_is_told_at_the_end", a_text_that_is_gone_is_told_at_the_end_now);
}

async fn a_text_that_is_gone_is_told_at_the_end_now() {
    let chat = |title, more: &[(&'static str, &'static str, f64, f64)]| (title, [&[("entry", "Mensagem", 200.0, 100.0), ("button", "Ver detalhes", 300.0, 300.0)][..], more].concat());
    let write = json!({ "type": "type_text", "element": 1, "text": "bom dia", "submit": true });
    for (name, steps) in [("gone-end", vec![write.clone()]), ("gone-click", vec![write, target("Ver detalhes")])] {
        let pages = vec![chat("Conversa", &[]), chat("Conversa", &[]), chat("Conversa", &[("button", "Fechar", 300.0, 400.0)])];
        let (seen, said, ok) = follows(name, "manda bom dia na conversa", pages, &steps).await;
        assert_eq!((texts(&seen).len(), ok, said.matches("confira se foi enviado").count()), (1, false, 1), "{name}: {said}");
        assert!(said.to_lowercase().contains("digitei o texto, e o campo está vazio agora; confira se foi enviado"), "{name}: {said}");
    }
}

/// What the VM showed: the page that a link opened has its button where the link was.
#[test]
fn another_button_in_the_same_place_is_another_one() {
    crate::daemon::tests::stack::stays_within("daemon::tests::pressed_again::another_button_in_the_same_place_is_another_one", another_button_in_the_same_place_is_another_one_now);
}

async fn another_button_in_the_same_place_is_another_one_now() {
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
/// was pressed, the last word, and what the user was asked. What comes at once comes with the click. `yes`: they are at the HUD,
/// and say it to each question; without it nobody is there.
#[allow(clippy::too_many_arguments)]
async fn pressed_in(name: &str, prompt: &str, button: &'static str, held: WmState, news: Vec<(u64, WmState)>, goes: &str, asks: bool, yes: bool) -> (usize, String, Vec<String>) {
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
        let last = news.len();
        for (nth, (after, wm)) in (1..).zip(news).filter(|_| !at_once) {
            later(&mut *there.lock().await, Duration::from_secs(after - 1));
            let mut st = there.lock().await;
            after_inputs(&comp, 1, wm.clone());
            // What is on the last window is told together with it. Between the two the screen would describe a window that is gone, and a
            // box for a file is looked at as soon as it is there: the same button in the same window, which is turned down.
            if nth == last {
                describe_screen(Some(then.clone()));
            }
            update_wm_state(&mut st, wm);
            drop(st);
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
        st.events_tx = broadcast::channel(4096).0;
        st.events_tx.subscribe()
    };
    let read = if yes { says_yes(&shared).await } else { Arc::default() };
    ADDRESS.set(yes.then_some(SHOP));
    picture_taken(&shared).await;
    assert!(start_prompt_turn(&shared, prompt.into(), None, None).await.ok);
    let (_, said) = finished(&mut events).await;
    moves.abort();
    describe_screen(None);
    ADDRESS.set(None);
    let read = read.lock().unwrap().clone();
    (presses(&seen).len(), said, read)
}

/// `wm` with `id` in front, or nobody.
fn led_by(wm: &WmState, id: Option<&str>) -> WmState {
    let mut wm = wm.clone();
    wm.windows.iter_mut().for_each(|w| w.focused = Some(w.id.as_str()) == id);
    wm.focused_window = id.map(String::from);
    wm
}

/// B1: a window that is dragged is the same one, with the button that was pressed: in another size when it is let go at the edge,
/// under another title, after however long, and with one like it beside it. That one has a button of its own.
#[test]
fn a_window_that_was_dragged_has_the_same_buttons() {
    crate::daemon::tests::stack::stays_within("daemon::tests::pressed_again::a_window_that_was_dragged_has_the_same_buttons", a_window_that_was_dragged_has_the_same_buttons_now);
}

async fn a_window_that_was_dragged_has_the_same_buttons_now() {
    let at = |rect: (i32, i32, i32, i32), title: &str| WmState {
        windows: vec![WmWindow { floating: true, title: title.into(), ..window("held", "gimp", rect, true) }, window("behind", "firefox", PLACE, false)],
        focused_window: Some("held".into()),
        ..WmState::default()
    };
    const FIRST: (i32, i32, i32, i32) = (100, 100, 200, 200);
    const HERE: (i32, i32, i32, i32) = (500, 300, 200, 200);
    const HALF: (i32, i32, i32, i32) = (0, 0, 400, 600);
    let twin = |wm: WmState, front: &str| {
        let mut wm = wm;
        wm.windows.push(WmWindow { title: "Pedido".into(), floating: true, ..window("twin", "gimp", FIRST, false) });
        led_by(&wm, Some(front))
    };
    for (name, news, goes, times) in [
        ("drag-same", vec![(1, at(HERE, "Pedido"))], "held", 1),
        ("drag-at-once", vec![(0, at(HERE, "Pedido"))], "held", 1),
        ("drag-half-news", vec![(1, at(HALF, "(1) Pedido"))], "held", 1),
        ("drag-late", vec![(11, at(HALF, "Pedido"))], "held", 1),
        ("drag-twice", vec![(1, at(HERE, "Pedido")), (1, at(HALF, "Pedido"))], "held", 1),
        ("drag-twin", vec![(1, twin(at(HERE, "Pedido"), "twin")), (1, twin(at(HERE, "Pedido"), "held"))], "held", 1),
        ("drag-other", vec![(1, twin(at(HERE, "Pedido"), "twin"))], "twin", 2),
    ] {
        // the order was for one, so the button of the twin is asked about
        let (pressed, said, read) = pressed_in(name, "compra o livro", "Comprar", at(FIRST, "Pedido"), news, goes, true, times == 2).await;
        assert_eq!((pressed, said.contains("parecia repetir")), (times, times == 1), "{name}: {said}");
        assert_eq!(read, vec!["Clico em «Comprar»? · loja.test"; times - 1], "{name}: {said}");
    }
}

/// An assistant with a window for each page, which is there before the Dive looks: what goes on does, and what buys does not.
#[test]
fn next_is_pressed_in_the_next_window_that_comes_at_once() {
    crate::daemon::tests::stack::stays_within("daemon::tests::pressed_again::next_is_pressed_in_the_next_window_that_comes_at_once", next_is_pressed_in_the_next_window_that_comes_at_once_now);
}

async fn next_is_pressed_in_the_next_window_that_comes_at_once_now() {
    for (name, prompt, button, times) in [("window-next", "avança até o fim", "Avançar", 2), ("window-buys", "compra o livro", "Comprar", 1)] {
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
            st.events_tx = broadcast::channel(4096).0;
            st.events_tx.subscribe()
        };
        // on the page of the payment what goes on is asked about; for what buys nobody is at the HUD
        let read = if times == 2 { says_yes(&shared).await } else { Arc::default() };
        ADDRESS.set((times == 2).then_some(SHOP));
        picture_taken(&shared).await;
        assert!(start_prompt_turn(&shared, prompt.into(), None, None).await.ok);
        let (_, said) = finished(&mut events).await;
        turns.abort();
        describe_screen(None);
        ADDRESS.set(None);
        assert_eq!(presses(&seen).len(), times, "{name}: {said}");
        assert_eq!(*read.lock().unwrap(), vec!["Clico em «Avançar»? · loja.test"; times - 1], "{name}: {said}");
    }
}

/// B2: a box closes, its program is in front, and another one like it opens, also in one go. Its id
/// tells it from a window that was dragged.
#[test]
fn the_button_of_the_next_box_is_another_one() {
    crate::daemon::tests::stack::stays_within("daemon::tests::pressed_again::the_button_of_the_next_box_is_another_one", the_button_of_the_next_box_is_another_one_now);
}

async fn the_button_of_the_next_box_is_another_one_now() {
    let mut portal = start(Path::new("/usr/bin/cat"), &[]);
    for (name, prompt, button, of_portal, between, times) in [
        ("box-save", "salva os dois gráficos", "Salvar", false, true, 2),
        ("box-ok", "fecha os dois avisos", "OK", false, true, 2),
        ("box-delete", "exclui os dois arquivos", "Excluir", false, true, 2),
        ("box-portal", "salva os dois gráficos", "Salvar", true, true, 2),
        ("box-swapped", "salva os dois gráficos", "Salvar", false, false, 2),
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
        // which file it is the button does not say, so each of the two is asked about
        let erases = button == "Excluir";
        let (pressed, said, read) = pressed_in(name, prompt, button, with("first"), news, "second", true, erases).await;
        PORTAL.set(None);
        assert_eq!(pressed, times, "{name}: {said}");
        assert_eq!(read.len(), if erases { 2 } else { 0 }, "{name}: {read:?}");
        assert!(read.iter().all(|line| line.starts_with("Clico em «Excluir»?") && line.ends_with(" · loja.test")), "{name}: {read:?}");
    }
    let _ = (portal.kill(), portal.wait());
}
