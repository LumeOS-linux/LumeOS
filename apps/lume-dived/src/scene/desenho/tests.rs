// SPDX-License-Identifier: GPL-3.0-or-later
//! The rules of drawings on pages that a test made up: an accessibility bus with one browser on it, read as any other is. No page here is
//! the real one of its name: what WhatsApp, Teams, Gmail, Movidesk or a remote screen do themselves is not proved here.

use std::collections::HashMap;
use std::sync::Arc;

use lume_wm::{DiveInputOp, DiveMouseButton};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::sync::Mutex;
use zbus::zvariant::OwnedObjectPath;

use super::*;
use crate::daemon::SharedState;
use crate::daemon::tests::{acting, fake_comp};
use crate::pergunta::{self, tests::asked_about};
use crate::porta::{Presas, Vai};

const FRAME: u32 = 23;
const CANVAS: u32 = 6;
const IMAGE: u32 = 27;
const BUTTON: u32 = 43;
const PARAGRAPH: u32 = 73;
const ENTRY: u32 = 79;
const PART: u32 = 85;
const LINK: u32 = 88;
const PAGE: u32 = 95;
const VIDEO: u32 = 107;

const BOARD: &str = "https://excalidraw.com/";
const DRAWS: &str = "desenha um gato";
const WHOLE: Box4 = (0, 80, 800, 520);
/// On the one thing of `one`, and on nothing that lies elsewhere.
const ON: (f64, f64) = (400.0, 300.0);

#[derive(Clone)]
struct Thing {
    path: String,
    up: String,
    role: u32,
    name: String,
    at: Box4,
    address: String,
    focused: bool,
}

/// `path` says what it is in: "/page/link/image".
fn thing(path: &str, role: u32, name: &str, at: Box4) -> Thing {
    let up = path.rsplit_once('/').map(|(up, _)| up).filter(|up| !up.is_empty()).unwrap_or("/frame").to_string();
    Thing { path: path.into(), up, role, name: name.into(), at, address: String::new(), focused: false }
}

fn page(path: &str, address: &str, at: Box4) -> Thing {
    Thing { address: address.into(), ..thing(path, PAGE, "", at) }
}

fn focused(thing: Thing) -> Thing {
    Thing { focused: true, ..thing }
}

fn answer(call: &zbus::Message, all: &[Thing], searches: bool) -> zbus::Message {
    let header = call.header();
    let h = &header;
    let (path, method) = (h.path().unwrap().to_string(), h.member().unwrap().to_string());
    let refs = |paths: Vec<&str>| -> Vec<(String, OwnedObjectPath)> { paths.into_iter().map(|p| (":1.7".into(), OwnedObjectPath::try_from(p).unwrap())).collect() };
    fn reply<B: serde::Serialize + zbus::zvariant::DynamicType>(h: &zbus::message::Header<'_>, body: &B) -> zbus::Message {
        zbus::Message::method_return(h).unwrap().build(body).unwrap()
    }
    let refuse = || zbus::Message::error(h, "org.freedesktop.DBus.Error.Failed").unwrap().build(&"no").unwrap();
    let below = |up: &str| all.iter().filter(|t| t.up == up).map(|t| t.path.as_str()).collect::<Vec<_>>();
    match (method.as_str(), path.as_str()) {
        ("Hello", _) => return reply(h, &":1.9"),
        ("GetChildren", "/org/a11y/atspi/accessible/root") => return reply(h, &refs(vec!["/app"])),
        ("GetChildren", "/app") => return reply(h, &refs(vec!["/frame"])),
        _ => {}
    }
    let Some(this) = all.iter().find(|t| t.path == path) else { return refuse() };
    let states = |t: &Thing| {
        let field = if t.role == ENTRY { 1u64 << 7 | 1 << 17 } else { 0 };
        1u64 << 25 | 1 << 30 | field | if t.focused { 1 << 12 } else { 0 } | if t.role == FRAME { 1 << 1 } else { 0 }
    };
    match method.as_str() {
        "GetChildren" => reply(h, &refs(below(&path))),
        "GetRole" => reply(h, &this.role),
        "GetExtents" => reply(h, &(this.at,)),
        "GetState" => reply(h, &vec![states(this) as u32, 0]),
        "GetAttributes" => reply(h, &HashMap::<&str, &str>::new()),
        "GetAttributeValue" if !this.address.is_empty() => reply(h, &this.address),
        "Get" => {
            let (_, what): (String, String) = call.body().deserialize().unwrap();
            match what.as_str() {
                "Name" => reply(h, &zbus::zvariant::Value::from(this.name.as_str())),
                "Parent" => reply(h, &zbus::zvariant::Value::from(refs(vec![if this.role == FRAME { "/app" } else { &this.up }]).remove(0))),
                _ => refuse(),
            }
        }
        "GetMatches" if searches => {
            type Rule = (Vec<i32>, i32, HashMap<String, String>, i32, Vec<i32>, i32, Vec<String>, i32, bool);
            let (rule, ..): (Rule, u32, i32, bool) = call.body().deserialize().unwrap();
            let is_one = |t: &Thing| rule.4[(t.role / 32) as usize] as u32 >> (t.role % 32) & 1 == 1 && states(t) as u32 & rule.0[0] as u32 == rule.0[0] as u32;
            // It stops at the border of a page.
            let (mut found, mut left) = (Vec::new(), below(&path));
            while let Some(next) = left.pop() {
                let t = all.iter().find(|t| t.path == next).unwrap();
                found.extend(is_one(t).then_some(next));
                if t.role != PAGE {
                    left.extend(below(next));
                }
            }
            found.sort_unstable();
            reply(h, &refs(found))
        }
        "GetAccessibleAtPoint" => {
            let (x, y, _): (i32, i32, u32) = call.body().deserialize().unwrap();
            // The last one lies on top.
            let hit = all.iter().rfind(|t| t.up == path && holds(t.at, (x, y))).map_or("/org/a11y/atspi/null", |t| t.path.as_str());
            reply(h, &refs(vec![hit]).remove(0))
        }
        _ => refuse(),
    }
}

/// zbus reads whole messages from this.
#[derive(Debug)]
struct Calls(BufReader<tokio::net::unix::OwnedReadHalf>);

type Read<'c> = std::pin::Pin<Box<dyn Future<Output = std::io::Result<(usize, Vec<std::os::fd::OwnedFd>)>> + Send + 'c>>;

impl zbus::connection::socket::ReadHalf for Calls {
    fn recvmsg<'a, 'b, 'c>(&'a mut self, buf: &'b mut [u8]) -> Read<'c>
    where
        'a: 'c,
        'b: 'c,
        Self: 'c,
    {
        Box::pin(async move { Ok((self.0.read(buf).await?, Vec::new())) })
    }
}

/// A browser with `things` in its window, and the request that the user made.
async fn browser(asked: &str, title: &str, things: Vec<Thing>) -> Arc<Mutex<SharedState>> {
    app(asked, title, things, true).await
}

/// `searches`: it finds its parts by itself when it is asked.
async fn app(asked: &str, title: &str, things: Vec<Thing>, searches: bool) -> Arc<Mutex<SharedState>> {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    use zbus::connection::socket::ReadHalf;
    let name = format!("drawing-{}", NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    let (sock, _) = fake_comp(&name, "ok");
    let path = sock.with_file_name("bus");
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).unwrap();
    let all: Arc<Vec<Thing>> = Arc::new(std::iter::once(Thing { path: "/frame".into(), up: "/app".into(), ..thing("/frame", FRAME, title, (0, 0, 800, 600)) }).chain(things).collect());
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (read, mut write) = stream.into_split();
            let (mut calls, all) = (Calls(BufReader::new(read)), Arc::clone(&all));
            tokio::spawn(async move {
                loop {
                    let mut line = Vec::new();
                    if calls.0.read_until(b'\n', &mut line).await.unwrap_or(0) == 0 {
                        return;
                    }
                    let line = String::from_utf8_lossy(&line);
                    let said: &[u8] = match () {
                        () if line.contains("AUTH") => b"OK 0123456789abcdef0123456789abcdef\r\n",
                        () if line.contains("NEGOTIATE_UNIX_FD") => b"AGREE_UNIX_FD\r\n",
                        () if line.contains("BEGIN") => break,
                        () => b"ERROR\r\n",
                    };
                    write.write_all(said).await.unwrap();
                }
                let mut seq = 0;
                while let Ok(call) = calls.receive_message(seq, &mut Vec::new(), &mut Vec::new()).await {
                    seq += 1;
                    if call.message_type() == zbus::message::Type::MethodCall && write.write_all(answer(&call, &all, searches).data()).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    let shared = acting(&sock);
    {
        let mut st = shared.lock().await;
        st.scene_client = SceneClient::on_bus(&format!("unix:path={}", path.display())).await;
        st.config.asks = lume_dive_core::config::Asks::AlwaysNeverTerminal;
        st.asked = asked.into();
        st.wm_state.windows[0].title = title.into();
        // A program that is there, and is no terminal.
        st.wm_state.windows[0].pid = std::process::id();
    }
    shared
}

/// The page `address` with one thing over most of it.
async fn one(asked: &str, address: &str, over: Thing) -> Arc<Mutex<SharedState>> {
    browser(asked, "Sessão", vec![page("/page", address, WHOLE), over]).await
}

fn remote() -> Thing {
    thing("/page/tela", CANVAS, "", WHOLE)
}

const NOBODY_HOLDS: Presas = Presas { teclas: Vec::new(), botao: false, ponteiro: None, alt_so: false };

async fn goes(shared: &Arc<Mutex<SharedState>>, ops: &[DiveInputOp]) -> Option<String> {
    asked_about(shared, &Vai::Entrada { ops, presas: &NOBODY_HOLDS, janela: "1" }).await.unwrap()
}

async fn click(shared: &Arc<Mutex<SharedState>>, at: (f64, f64), button: DiveMouseButton, count: u32) -> Option<String> {
    let click = DiveInputOp::PointerClick { x: Some(at.0), y: Some(at.1), button, count: count.try_into().unwrap() };
    goes(shared, &[click]).await
}

async fn left(shared: &Arc<Mutex<SharedState>>, at: (f64, f64)) -> Option<String> {
    click(shared, at, DiveMouseButton::Left, 1).await
}

async fn press(shared: &Arc<Mutex<SharedState>>, keys: &[&str]) -> Option<String> {
    goes(shared, &[DiveInputOp::KeyCombo { keys: keys.iter().map(|key| key.to_string()).collect() }]).await
}

async fn text(shared: &Arc<Mutex<SharedState>>, text: &str) -> Result<Option<String>, String> {
    asked_about(shared, &Vai::Texto { tudo: text, presas: &NOBODY_HOLDS, janela: "1" }).await
}

async fn drag(shared: &Arc<Mutex<SharedState>>, from: (f64, f64), to: (f64, f64)) -> Option<String> {
    asked_about(shared, &Vai::Arrasto { pontos: &[from, to], presas: &NOBODY_HOLDS, janela: "1" }).await.unwrap()
}

/// Everything that a pointer does, on the page of a remote screen in a common tab.
#[test]
fn a_click_on_a_drawing_is_always_asked_about() {
    crate::daemon::tests::stack::stays_within("scene::desenho::tests::a_click_on_a_drawing_is_always_asked_about", a_click_on_a_drawing_is_always_asked_about_now);
}

async fn a_click_on_a_drawing_is_always_asked_about_now() {
    for asked in ["clica no botão de reiniciar", DRAWS] {
        let shared = one(asked, "https://sessao.remota.net/", remote()).await;
        for (button, count) in [(DiveMouseButton::Left, 1), (DiveMouseButton::Left, 2), (DiveMouseButton::Middle, 1), (DiveMouseButton::Right, 1)] {
            assert!(click(&shared, ON, button, count).await.is_some(), "{asked}: {button:?} {count}");
        }
    }
    // A name, or a button around it, makes no other thing of it.
    let named = one("", "https://a.com/", thing("/page/tela", CANVAS, "Área de trabalho", WHOLE)).await;
    assert!(left(&named, ON).await.is_some());
    let inside = browser("", "Sessão", vec![page("/page", "https://a.com/", WHOLE), thing("/page/b", BUTTON, "Tela", WHOLE), thing("/page/b/tela", CANVAS, "", WHOLE)]).await;
    assert!(left(&inside, ON).await.is_some() && click(&inside, ON, DiveMouseButton::Right, 1).await.is_some());
}

/// Where a common page opens its menu it goes as ever.
#[test]
fn the_right_button_goes_where_the_page_tells_what_is_there() {
    crate::daemon::tests::stack::stays_within("scene::desenho::tests::the_right_button_goes_where_the_page_tells_what_is_there", the_right_button_goes_where_the_page_tells_what_is_there_now);
}

async fn the_right_button_goes_where_the_page_tells_what_is_there_now() {
    let shared = browser("", "Loja", vec![page("/page", "https://a.com/", WHOLE), thing("/page/l", LINK, "Ofertas", (0, 100, 300, 40)), thing("/page/p", PARAGRAPH, "Bom dia", (0, 200, 300, 40))]).await;
    for at in [(20.0, 110.0), (20.0, 210.0)] {
        assert_eq!(click(&shared, at, DiveMouseButton::Right, 1).await, None, "{at:?}");
    }
    assert!(click(&shared, (700.0, 500.0), DiveMouseButton::Right, 1).await.is_some(), "nobody tells what is there");
}

#[test]
fn a_drag_is_asked_about_when_it_begins_or_ends_on_a_drawing() {
    crate::daemon::tests::stack::stays_within("scene::desenho::tests::a_drag_is_asked_about_when_it_begins_or_ends_on_a_drawing", a_drag_is_asked_about_when_it_begins_or_ends_on_a_drawing_now);
}

async fn a_drag_is_asked_about_when_it_begins_or_ends_on_a_drawing_now() {
    let half = || vec![page("/page", "https://a.com/", WHOLE), thing("/page/tela", CANVAS, "", (0, 80, 400, 520)), thing("/page/p", PARAGRAPH, "Bom dia", (400, 80, 400, 520))];
    let shared = browser("", "Sessão", half()).await;
    let (on, off, beside) = ((200.0, 300.0), (500.0, 300.0), (600.0, 300.0));
    assert!(drag(&shared, on, off).await.is_some(), "it begins there");
    assert!(drag(&shared, off, on).await.is_some(), "it ends there");
    assert_eq!(drag(&shared, off, beside).await, None, "over a text");
    // The three that judge it say the same.
    assert!(pergunta::nao_se_sabe(&shared, (on, off), "1").await && pergunta::nao_se_sabe(&shared, (off, on), "1").await && !pergunta::nao_se_sabe(&shared, (off, beside), "1").await);
    assert!(pergunta::solta(&shared, on, "1").await.is_err() && pergunta::solta(&shared, beside, "1").await.is_ok());
}

/// The board itself, and the request to draw: only with both nobody is asked.
#[test]
fn the_drawing_site_takes_a_drawing_that_the_user_asked_for() {
    crate::daemon::tests::stack::stays_within("scene::desenho::tests::the_drawing_site_takes_a_drawing_that_the_user_asked_for", the_drawing_site_takes_a_drawing_that_the_user_asked_for_now);
}

async fn the_drawing_site_takes_a_drawing_that_the_user_asked_for_now() {
    let shared = one(DRAWS, BOARD, focused(remote())).await;
    assert_eq!((left(&shared, ON).await, drag(&shared, ON, (500.0, 400.0)).await), (None, None));
    assert_eq!((press(&shared, &["r"]).await, press(&shared, &["enter"]).await, text(&shared, "gato").await), (None, None, Ok(None)));
    assert!(!pergunta::nao_se_sabe(&shared, (ON, ON), "1").await && pergunta::solta(&shared, ON, "1").await.is_ok());
    assert!(press(&shared, &["delete"]).await.is_some(), "to erase is no drawing");
    for asked in ["apaga o desenho", "manda o desenho para a Ana", "clica no meio", ""] {
        let shared = one(asked, BOARD, focused(remote())).await;
        assert!(left(&shared, ON).await.is_some() && drag(&shared, ON, (500.0, 400.0)).await.is_some(), "{asked}: the pointer");
        assert!(press(&shared, &["r"]).await.is_some() && text(&shared, "gato").await.unwrap().is_some(), "{asked}: the keyboard");
    }
}

/// By the address, and never by the title.
#[test]
fn another_address_is_not_the_drawing_site() {
    crate::daemon::tests::stack::stays_within("scene::desenho::tests::another_address_is_not_the_drawing_site", another_address_is_not_the_drawing_site_now);
}

async fn another_address_is_not_the_drawing_site_now() {
    for address in ["https://excalidraw.com.outro.net/", "https://outro.net/excalidraw.com", "http://excalidraw.com/", "https://www.excalidraw.com/", "https://excalidraw.com:8443/", "https://ana@excalidraw.com/", "https://sessao.remota.net/"] {
        let shared = browser(DRAWS, "Excalidraw Whiteboard - Chromium", vec![page("/page", address, WHOLE), focused(remote())]).await;
        assert!(left(&shared, ON).await.is_some() && text(&shared, "gato").await.unwrap().is_some(), "{address}");
        assert!(asked_about(&shared, &Vai::Cena { janela: "1" }).await.is_err(), "{address}: a scene");
    }
    let shared = one(DRAWS, BOARD, remote()).await;
    assert_eq!(asked_about(&shared, &Vai::Cena { janela: "1" }).await, Ok(None), "a scene");
}

/// What counts is the page under the pointer, and the board only as the outer one.
#[test]
fn a_page_in_a_page_is_judged_by_what_is_under_the_pointer() {
    crate::daemon::tests::stack::stays_within("scene::desenho::tests::a_page_in_a_page_is_judged_by_what_is_under_the_pointer", a_page_in_a_page_is_judged_by_what_is_under_the_pointer_now);
}

async fn a_page_in_a_page_is_judged_by_what_is_under_the_pointer_now() {
    for (outer, inner) in [("https://outro.net/", BOARD), (BOARD, "https://outro.net/"), (BOARD, BOARD)] {
        let things = vec![page("/page", outer, WHOLE), thing("/page/f", FRAMED, "", WHOLE), page("/page/f/in", inner, WHOLE), focused(thing("/page/f/in/tela", CANVAS, "", WHOLE))];
        let shared = browser(DRAWS, "Excalidraw", things).await;
        assert!(left(&shared, ON).await.is_some() && text(&shared, "gato").await.unwrap().is_some(), "{inner} in {outer}");
    }
    let told = browser("", "Loja", vec![page("/page", "https://a.com/", WHOLE), thing("/page/f", FRAMED, "", WHOLE), page("/page/f/in", "https://b.com/", WHOLE), thing("/page/f/in/l", LINK, "Ofertas", WHOLE)]).await;
    assert_eq!(left(&told, ON).await, None, "a link in a page in a page");
    let untold = one("", "https://a.com/", thing("/page/f", FRAMED, "Sessão", WHOLE)).await;
    assert!(left(&untold, ON).await.is_some() && press(&untold, &["escape"]).await.is_some(), "a page that nobody can read");
}

/// The same image twice: in a link it is the link, and alone it is a drawing.
#[test]
fn an_image_counts_as_the_link_or_the_button_that_it_is_in() {
    crate::daemon::tests::stack::stays_within("scene::desenho::tests::an_image_counts_as_the_link_or_the_button_that_it_is_in", an_image_counts_as_the_link_or_the_button_that_it_is_in_now);
}

async fn an_image_counts_as_the_link_or_the_button_that_it_is_in_now() {
    let with = |role, around: u32, name: &str| vec![page("/page", "https://a.com/", WHOLE), thing("/page/l", around, name, WHOLE), thing("/page/l/i", role, "Praia", WHOLE)];
    for role in [IMAGE, VIDEO] {
        assert_eq!(left(&browser("", "Fotos", with(role, LINK, "Praia do norte")).await, ON).await, None, "{role} in a link");
        assert!(left(&browser("", "Fotos", with(role, LINK, "")).await, ON).await.is_some(), "{role} in a link without a name");
        assert!(left(&browser("", "Fotos", with(role, PART, "Praia do norte")).await, ON).await.is_some(), "{role} in a part of the page with a name");
        assert!(left(&browser("", "Loja", with(role, BUTTON, "Comprar agora")).await, ON).await.is_some(), "{role} in a button that buys");
        let alone = one("", "https://a.com/", thing("/page/i", role, "Praia", WHOLE)).await;
        assert!(left(&alone, ON).await.is_some() && drag(&alone, ON, (500.0, 400.0)).await.is_some(), "{role} alone");
    }
}

/// With the keyboard on a drawing, or nobody knows where on a page that has one.
#[test]
fn keys_and_texts_for_a_drawing_are_asked_about_and_the_text_is_all_there() {
    crate::daemon::tests::stack::stays_within("scene::desenho::tests::keys_and_texts_for_a_drawing_are_asked_about_and_the_text_is_all_there", keys_and_texts_for_a_drawing_are_asked_about_and_the_text_is_all_there_now);
}

async fn keys_and_texts_for_a_drawing_are_asked_about_and_the_text_is_all_there_now() {
    for (what, tela) in [("it has it", focused(remote())), ("nobody has it", remote()), ("a small one has it", focused(thing("/page/tela", CANVAS, "", (0, 80, 60, 40))))] {
        let shared = one("", "https://sessao.remota.net/", tela).await;
        for keys in [&["a"][..], &["escape"], &["down"], &["pgdn"], &["f5"], &["ctrl", "a"], &["ctrl", "v"], &["ctrl", "w"], &["enter"], &["delete"]] {
            assert!(press(&shared, keys).await.is_some(), "{what}: {keys:?}");
        }
        let said = "reinicia o servidor e apaga o que sobrar da pasta de ontem";
        assert!(text(&shared, said).await.unwrap().is_some_and(|line| line.contains(said)), "{what}");
        assert!(text(&shared, &"a".repeat(400)).await.is_err(), "{what}: one that the question cannot show");
    }
    // Without one nothing changed: a page scrolls, and a letter is a shortcut.
    let plain = one("", "https://a.com/", thing("/page/p", PARAGRAPH, "Bom dia", WHOLE)).await;
    assert_eq!((press(&plain, &["pgdn"]).await, press(&plain, &["escape"]).await), (None, None));
    assert!(press(&plain, &["a"]).await.is_some());
    let small = one("", "https://a.com/", thing("/page/g", CANVAS, "", (0, 80, 120, 40))).await;
    assert_eq!(press(&small, &["pgdn"]).await, None, "a graph beside a number");
}

/// Pages like those of WhatsApp, Teams, Gmail and Movidesk: images around the field, and a letter below it.
#[test]
fn the_field_of_a_message_is_a_field() {
    crate::daemon::tests::stack::stays_within("scene::desenho::tests::the_field_of_a_message_is_a_field", the_field_of_a_message_is_a_field_now);
}

async fn the_field_of_a_message_is_a_field_now() {
    let field = |name: &str, at| focused(thing("/page/campo", ENTRY, name, at));
    let image = |path: &str, at| thing(path, IMAGE, "Foto", at);
    for (site, things) in [
        ("whatsapp", vec![image("/page/a", (300, 100, 400, 380)), field("Digite uma mensagem", (320, 540, 400, 40))]),
        ("teams", vec![thing("/page/v", VIDEO, "Reunião", (0, 80, 400, 520)), field("Digite uma mensagem", (420, 540, 360, 40))]),
        // The letter that is written lies over the one that is read, and that one is an image.
        ("gmail", vec![image("/page/a", WHOLE), field("Corpo da mensagem", (380, 300, 400, 260))]),
        ("movidesk", vec![image("/page/a", (0, 80, 240, 160)), field("", (260, 300, 500, 200))]),
    ] {
        let shared = browser("", "Conversa", [vec![page("/page", "https://a.com/", WHOLE)], things].concat()).await;
        assert_eq!((text(&shared, "bom dia, Ana").await, press(&shared, &["a"]).await, press(&shared, &["pgdn"]).await), (Ok(None), None, None), "{site}");
    }
    let bar = browser("", "Sessão", vec![focused(thing("/barra", ENTRY, "Endereço", (100, 10, 500, 30))), page("/page", "https://sessao.remota.net/", WHOLE), remote()]).await;
    assert_eq!(text(&bar, "a.com").await, Ok(None), "the bar of the browser");
}

/// And the other way round: a remote screen takes the keys in a field that nobody is meant to see.
#[test]
fn a_field_laid_over_a_drawing_is_the_drawing() {
    crate::daemon::tests::stack::stays_within("scene::desenho::tests::a_field_laid_over_a_drawing_is_the_drawing", a_field_laid_over_a_drawing_is_the_drawing_now);
}

async fn a_field_laid_over_a_drawing_is_the_drawing_now() {
    for (what, name, at) in [("all over it", "", WHOLE), ("with a name", "Entrada", (300, 300, 200, 40)), ("a point of it", "", (400, 300, 1, 1)), ("in a corner", "Teclado", (0, 80, 2, 2)), ("out of the page", "", (-900, 80, 100, 30))] {
        let shared = browser("", "Sessão", vec![page("/page", "https://sessao.remota.net/", WHOLE), remote(), focused(thing("/page/campo", ENTRY, name, at))]).await;
        assert!(text(&shared, "ls").await.unwrap().is_some() && press(&shared, &["enter"]).await.is_some(), "{what}");
    }
    let covers = browser("", "Sessão", vec![page("/page", "https://sessao.remota.net/", WHOLE), remote(), thing("/page/campo", ENTRY, "", WHOLE)]).await;
    assert!(left(&covers, ON).await.is_some(), "a click on that field");
    let image = browser("", "Sessão", vec![page("/page", "https://sessao.remota.net/", WHOLE), thing("/page/i", IMAGE, "", WHOLE), focused(thing("/page/campo", ENTRY, "", (400, 300, 1, 1)))]).await;
    assert!(text(&image, "ls").await.unwrap().is_some(), "over an image that is the screen");
    // What a page of maps lays over its map to search with.
    let search = browser("", "Mapa", vec![page("/page", "https://a.com/", WHOLE), remote(), focused(thing("/page/campo", ENTRY, "Pesquisar", (20, 100, 300, 40)))]).await;
    assert_eq!(text(&search, "padaria").await, Ok(None));
}

#[test]
fn a_wheel_is_asked_about_only_with_a_key_down_over_a_drawing() {
    crate::daemon::tests::stack::stays_within("scene::desenho::tests::a_wheel_is_asked_about_only_with_a_key_down_over_a_drawing", a_wheel_is_asked_about_only_with_a_key_down_over_a_drawing_now);
}

async fn a_wheel_is_asked_about_only_with_a_key_down_over_a_drawing_now() {
    let shared = one("", "https://sessao.remota.net/", remote()).await;
    let plain = one("", "https://a.com/", thing("/page/p", PARAGRAPH, "Bom dia", WHOLE)).await;
    let turn = |key: Option<&str>| {
        let key = |pressed| key.map(|key| DiveInputOp::KeySym { keysym: key.into(), pressed });
        [vec![DiveInputOp::PointerMoveAbs { x: ON.0, y: ON.1 }], Vec::from_iter(key(true)), vec![DiveInputOp::PointerScroll { dx: 0.0, dy: 9.0 }], Vec::from_iter(key(false))].concat()
    };
    assert_eq!((goes(&shared, &turn(None)).await, goes(&plain, &turn(Some("ctrl"))).await), (None, None));
    for key in ["ctrl", "shift", "alt"] {
        assert!(goes(&shared, &turn(Some(key))).await.is_some(), "{key}");
    }
    // Held since before.
    let held = Presas { teclas: vec!["Control_L".into()], ponteiro: Some(ON), ..Presas::default() };
    let asks = asked_about(&shared, &Vai::Entrada { ops: &[DiveInputOp::PointerScroll { dx: 0.0, dy: 9.0 }], presas: &held, janela: "1" }).await.unwrap();
    assert!(asks.is_some_and(|line| line.contains("Ctrl")));
}

/// Where every part has to be asked for by itself, the same comes of it.
#[test]
fn an_app_that_does_not_search_is_read_part_by_part() {
    crate::daemon::tests::stack::stays_within("scene::desenho::tests::an_app_that_does_not_search_is_read_part_by_part", an_app_that_does_not_search_is_read_part_by_part_now);
}

async fn an_app_that_does_not_search_is_read_part_by_part_now() {
    let of = |name, at, over: Vec<Thing>| [vec![page("/page", "https://a.com/", WHOLE), focused(thing("/page/campo", ENTRY, name, at))], over].concat();
    let talk = app("", "Conversa", of("Digite uma mensagem", (320, 540, 400, 40), vec![thing("/page/a", IMAGE, "Foto", (300, 100, 400, 380))]), false).await;
    assert_eq!(text(&talk, "bom dia, Ana").await, Ok(None));
    let hidden = app("", "Sessão", of("", (0, 80, 1, 1), vec![remote()]), false).await;
    assert!(text(&hidden, "ls").await.unwrap().is_some() && left(&hidden, ON).await.is_some());
}

/// An app that says nothing of itself may show anything, and nobody knows where the keyboard is in it.
#[test]
fn an_app_that_tells_nothing_is_asked_about_as_a_drawing_is() {
    crate::daemon::tests::stack::stays_within("scene::desenho::tests::an_app_that_tells_nothing_is_asked_about_as_a_drawing_is", an_app_that_tells_nothing_is_asked_about_as_a_drawing_is_now);
}

async fn an_app_that_tells_nothing_is_asked_about_as_a_drawing_is_now() {
    let shared = one("", "https://a.com/", thing("/page/p", PARAGRAPH, "Bom dia", WHOLE)).await;
    assert_eq!(press(&shared, &["escape"]).await, None);
    // Nothing on the bus is this window.
    shared.lock().await.wm_state.windows[0].title = "Outra".into();
    assert!(press(&shared, &["escape"]).await.is_some() && text(&shared, "bom dia").await.unwrap().is_some() && left(&shared, ON).await.is_some());
}

#[test]
fn a_part_is_a_drawing_by_what_it_is_and_what_it_is_in() {
    let part = |role, named| Part { role, named };
    assert!(is_drawn(&[part(PART, false), part(CANVAS, false), part(LINK, true)], true) && is_drawn(&[part(18, true)], false));
    assert!(is_drawn(&[part(IMAGE, true)], true) && !is_drawn(&[part(IMAGE, true)], false), "the pictures of a folder");
    assert!(!is_drawn(&[part(IMAGE, true), part(PART, false), part(LINK, true)], true) && !is_drawn(&[], true));
    assert!(is_drawn(&[part(IMAGE, true), part(LINK, false)], true), "a link that is not called anything");
}
