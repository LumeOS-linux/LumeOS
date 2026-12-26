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
const EMBEDDED: u32 = 78;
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
        // What is in "/page/campo" says its name as its text.
        "GetText" if path.starts_with("/page/campo") && this.role != IMAGE => reply(h, &this.name),
        "GetExtents" => reply(h, &(this.at,)),
        // To take the keyboard.
        method if method.starts_with("Grab") => {
            GRABBED.lock().unwrap().push(path);
            reply(h, &true)
        }
        "GetState" => reply(h, &vec![states(this) as u32, 0]),
        "GetAttributes" => reply(h, &HashMap::<&str, &str>::new()),
        "GetAttributeValue" if !this.address.is_empty() => reply(h, &this.address),
        "Get" => {
            let (_, what): (String, String) = call.body().deserialize().unwrap();
            match what.as_str() {
                "Name" => reply(h, &zbus::zvariant::Value::from(this.name.as_str())),
                "ToolkitName" => reply(h, &zbus::zvariant::Value::from(this.name.as_str())),
                // What has parts has a sign for each of them.
                "CharacterCount" => reply(h, &zbus::zvariant::Value::from(match below(&path).len() {
                    0 => this.name.chars().count() as i32,
                    parts => parts as i32,
                })),
                "Parent" => reply(h, &zbus::zvariant::Value::from(refs(vec![match this.role {
                    FRAME => "/app",
                    // Found from the window of the browser, and in another one that says nothing.
                    _ if this.address.starts_with("chrome://omnibox-popup") => "/fora",
                    _ => &this.up,
                }]).remove(0))),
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
#[tokio::test]
async fn a_click_on_a_drawing_is_always_asked_about() {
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
#[tokio::test]
async fn the_right_button_goes_where_the_page_tells_what_is_there() {
    let shared = browser("", "Loja", vec![page("/page", "https://a.com/", WHOLE), thing("/page/l", LINK, "Ofertas", (0, 100, 300, 40)), thing("/page/p", PARAGRAPH, "Bom dia", (0, 200, 300, 40))]).await;
    for at in [(20.0, 110.0), (20.0, 210.0)] {
        assert_eq!(click(&shared, at, DiveMouseButton::Right, 1).await, None, "{at:?}");
    }
    assert!(click(&shared, (700.0, 500.0), DiveMouseButton::Right, 1).await.is_some(), "nobody tells what is there");
}

#[tokio::test]
async fn a_drag_is_asked_about_when_it_begins_or_ends_on_a_drawing() {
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
#[tokio::test]
async fn the_drawing_site_takes_a_drawing_that_the_user_asked_for() {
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
#[tokio::test]
async fn another_address_is_not_the_drawing_site() {
    for address in ["https://excalidraw.com.outro.net/", "https://outro.net/excalidraw.com", "http://excalidraw.com/", "https://www.excalidraw.com/", "https://excalidraw.com:8443/", "https://ana@excalidraw.com/", "https://sessao.remota.net/"] {
        let shared = browser(DRAWS, "Excalidraw Whiteboard - Chromium", vec![page("/page", address, WHOLE), focused(remote())]).await;
        assert!(left(&shared, ON).await.is_some() && text(&shared, "gato").await.unwrap().is_some(), "{address}");
        assert!(asked_about(&shared, &Vai::Cena { janela: "1" }).await.is_err(), "{address}: a scene");
    }
    let shared = one(DRAWS, BOARD, remote()).await;
    assert_eq!(asked_about(&shared, &Vai::Cena { janela: "1" }).await, Ok(None), "a scene");
}

/// What counts is the page under the pointer, and the board only as the outer one.
#[tokio::test]
async fn a_page_in_a_page_is_judged_by_what_is_under_the_pointer() {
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
#[tokio::test]
async fn an_image_counts_as_the_link_or_the_button_that_it_is_in() {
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
#[tokio::test]
async fn keys_and_texts_for_a_drawing_are_asked_about_and_the_text_is_all_there() {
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
#[tokio::test]
async fn the_field_of_a_message_is_a_field() {
    let field = |name: &str, at| focused(thing("/page/campo", ENTRY, name, at));
    let image = |path: &str, at| thing(path, IMAGE, "Foto", at);
    for (site, things) in [
        ("whatsapp", vec![image("/page/a", (300, 100, 400, 380)), field("Digite uma mensagem", (320, 540, 400, 40))]),
        ("teams", vec![thing("/page/v", VIDEO, "Reunião", (0, 80, 400, 520)), field("Digite uma mensagem", (420, 540, 360, 40))]),
        // The letter that is written lies over the one that is read, and that one is an image.
        ("gmail", vec![image("/page/a", WHOLE), field("Corpo da mensagem", (380, 300, 400, 260))]),
        ("movidesk", vec![image("/page/a", (0, 80, 240, 160)), field("", (260, 300, 500, 200))]),
    ] {
        // The line of a talk has the photo of who writes beside the name, and what came with a letter is called something.
        let talks = vec![thing("/page/ana", 32, "Ana Souza, bom dia", (0, 80, 240, 60)), thing("/page/ana/foto", IMAGE, "", (8, 88, 40, 40)), thing("/page/ana/nome", PARAGRAPH, "Ana Souza", (60, 88, 160, 40)), thing("/page/anexo", LINK, "contrato.pdf", (0, 150, 240, 80)), thing("/page/anexo/figura", IMAGE, "contrato.pdf", (0, 150, 240, 80))];
        let shared = browser("", "Conversa", [vec![page("/page", "https://a.com/", WHOLE)], things, talks].concat()).await;
        assert_eq!((left(&shared, (120.0, 110.0)).await, left(&shared, (120.0, 190.0)).await), (None, None), "{site}: a line of a talk, and what came with a letter");
        assert_eq!((text(&shared, "bom dia, Ana").await, press(&shared, &["a"]).await, press(&shared, &["pgdn"]).await), (Ok(None), None, None), "{site}");
    }
    let bar = browser("", "Sessão", vec![focused(thing("/barra", ENTRY, "Endereço", (100, 10, 500, 30))), page("/page", "https://sessao.remota.net/", WHOLE), remote()]).await;
    assert_eq!(text(&bar, "a.com").await, Ok(None), "the bar of the browser");
}

/// And the other way round: a remote screen takes the keys in a field that nobody is meant to see.
#[tokio::test]
async fn a_field_laid_over_a_drawing_is_the_drawing() {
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

/// An editor that calls itself an application, as CKEditor does: its field and its buttons are what they are, however large it is. The box where it keeps
/// its menus covers no field beside it.
#[tokio::test]
async fn an_editor_that_calls_itself_an_application_is_no_drawing() {
    let menus = |at| thing("/page/menus", EMBEDDED, "", at);
    let of = async |on_the_subject: bool, tall: i32, menus: Thing| {
        let has = |thing: Thing, it: bool| if it { focused(thing) } else { thing };
        browser("", "Mensagem", vec![
            page("/page", "https://a.com/", WHOLE), has(thing("/page/assunto", ENTRY, "Assunto", (20, 100, 700, 30)), on_the_subject),
            thing("/page/e", EMBEDDED, "Rich Text Editor", (20, 150, 700, 40 + tall)), thing("/page/e/b", BUTTON, "Negrito", (20, 150, 40, 40)), thing("/page/e/b/i", IMAGE, "", (25, 155, 20, 20)),
            has(thing("/page/e/campo", ENTRY, "Mensagem", (20, 190, 700, tall)), !on_the_subject), thing("/page/e/campo/p", PARAGRAPH, "Bom dia", (30, 200, 600, 30)), menus,
        ]).await
    };
    for tall in [80, 380] {
        for at in [(720, 580, 120, 16), (-9990, -9903, 11225, 10739)] {
            for on_the_subject in [false, true] {
                let shared = of(on_the_subject, tall, menus(at)).await;
                let name = format!("{tall}, {at:?}, {on_the_subject}");
                assert_eq!((text(&shared, "bom dia, Ana").await, press(&shared, &["pgdn"]).await), (Ok(None), None), "{name}: the keys");
                assert_eq!((left(&shared, (100.0, 215.0)).await, left(&shared, (100.0, 190.0 + f64::from(tall) - 5.0)).await), (None, None), "{name}: in the field");
                assert_eq!((left(&shared, (30.0, 160.0)).await, left(&shared, (100.0, 110.0)).await), (None, None), "{name}: a button, and the field beside it");
            }
        }
    }
}

/// What a page calls an application is a drawing still, unless all of that is there: a field in it, a name and a frame around it prove nothing.
#[tokio::test]
async fn any_other_application_of_a_page_is_a_drawing() {
    let button = || thing("/page/x/b", BUTTON, "Tela cheia", (0, 80, 100, 30));
    let field = |at| focused(thing("/page/x/campo", ENTRY, "", at));
    let low = (100, 400, 600, 100);
    for (name, inside) in [
        ("alone", vec![]), ("with-a-button", vec![button()]), ("hidden-field", vec![button(), field((400, 300, 1, 1))]), ("field-out-of-it", vec![button(), field((-900, 80, 100, 30))]),
        ("no-button", vec![field(low)]), ("button-without-a-name", vec![thing("/page/x/b", BUTTON, "", (0, 80, 100, 30)), field(low)]),
        ("canvas", vec![button(), thing("/page/x/t", CANVAS, "", WHOLE), field(low)]), ("video", vec![button(), thing("/page/x/t", VIDEO, "", WHOLE), field(low)]), ("image", vec![button(), thing("/page/x/t", IMAGE, "", WHOLE), field(low)]),
        ("frame", vec![button(), thing("/page/x/t", FRAMED, "", WHOLE), field(low)]), ("another-one", vec![button(), thing("/page/x/t", EMBEDDED, "", WHOLE), field(low)]),
    ] {
        let shared = browser("", "Sessão", [vec![page("/page", "https://sessao.remota.net/", WHOLE), thing("/page/x", EMBEDDED, "Sessão", WHOLE)], inside].concat()).await;
        assert!(left(&shared, ON).await.is_some() && text(&shared, "ls").await.unwrap().is_some() && press(&shared, &["enter"]).await.is_some(), "{name}");
    }
    // An editor too, where the pointer is on nothing that it tells of.
    let shared = browser("", "Mensagem", vec![page("/page", "https://a.com/", WHOLE), thing("/page/x", EMBEDDED, "", WHOLE), button(), field(low)]).await;
    assert!(left(&shared, (400.0, 200.0)).await.is_some());
}

#[tokio::test]
async fn a_wheel_is_asked_about_only_with_a_key_down_over_a_drawing() {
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
    // One beside it and then one over it, in one step.
    let half = browser("", "Sessão", vec![page("/page", "https://a.com/", WHOLE), thing("/page/p", PARAGRAPH, "Bom dia", (0, 80, 400, 520)), thing("/page/tela", CANVAS, "", (400, 80, 400, 520))]).await;
    let both = [turn(Some("ctrl")), turn(Some("ctrl"))].concat().into_iter().enumerate().map(|(i, op)| if i == 0 { DiveInputOp::PointerMoveAbs { x: 100.0, y: 300.0 } } else if matches!(op, DiveInputOp::PointerMoveAbs { .. }) { DiveInputOp::PointerMoveAbs { x: 600.0, y: 300.0 } } else { op }).collect::<Vec<_>>();
    assert!(goes(&half, &both).await.is_some(), "the second of two");
    // Held since before.
    let held = Presas { teclas: vec!["Control_L".into()], ponteiro: Some(ON), ..Presas::default() };
    let asks = asked_about(&shared, &Vai::Entrada { ops: &[DiveInputOp::PointerScroll { dx: 0.0, dy: 9.0 }], presas: &held, janela: "1" }).await.unwrap();
    assert!(asks.is_some_and(|line| line.contains("Ctrl")));
}

/// Where every part has to be asked for by itself, the same comes of it.
#[tokio::test]
async fn an_app_that_does_not_search_is_read_part_by_part() {
    let of = |name, at, over: Vec<Thing>| [vec![page("/page", "https://a.com/", WHOLE), focused(thing("/page/campo", ENTRY, name, at))], over].concat();
    let talk = app("", "Conversa", of("Digite uma mensagem", (320, 540, 400, 40), vec![thing("/page/a", IMAGE, "Foto", (300, 100, 400, 380))]), false).await;
    assert_eq!(text(&talk, "bom dia, Ana").await, Ok(None));
    let hidden = app("", "Sessão", of("", (0, 80, 1, 1), vec![remote()]), false).await;
    assert!(text(&hidden, "ls").await.unwrap().is_some() && left(&hidden, ON).await.is_some());
}

/// A window of which nothing is on the bus: a browser may show the screen of another computer, and another program is what it was.
#[tokio::test]
async fn a_browser_that_tells_nothing_is_a_drawing_and_another_program_is_not() {
    let untold = async |app_id: &str| {
        let shared = one("", "https://a.com/", thing("/page/p", PARAGRAPH, "Bom dia", WHOLE)).await;
        let mut st = shared.lock().await;
        // Without the rule of terminals, which asks about every page that is not told.
        st.config.asks = lume_dive_core::config::Asks::Always;
        (st.wm_state.windows[0].title, st.wm_state.windows[0].app_id) = ("Outra".into(), app_id.into());
        drop(st);
        shared
    };
    let shared = untold("firefox").await;
    assert!(press(&shared, &["escape"]).await.is_some(), "a browser: a key");
    assert!(text(&shared, "bom dia").await.unwrap().is_some() && click(&shared, ON, DiveMouseButton::Right, 1).await.is_some(), "a browser");
    let shared = untold("md.obsidian.Obsidian").await;
    // It tells of no field, so a text is asked about as a letter is.
    assert!(text(&shared, "bom dia").await.unwrap().is_some_and(|line| line.contains("Não vejo um campo ali")), "a program: a text");
    assert_eq!((press(&shared, &["escape"]).await, click(&shared, ON, DiveMouseButton::Right, 1).await), (None, None), "a program: as it was");
    assert!(press(&shared, &["enter"]).await.is_some() && press(&shared, &["a"]).await.is_some() && left(&shared, ON).await.is_some(), "a program: what was asked about before");
}

/// One that describes itself and has a drawing in its window is judged as a page is, and beside the drawing as it was.
#[tokio::test]
async fn a_program_with_a_drawing_in_it_is_asked_about() {
    let with = async |things: Vec<Thing>| {
        let shared = browser("", "Máquina virtual", things).await;
        shared.lock().await.wm_state.windows[0].app_id = "com.exemplo.Maquinas".into();
        shared
    };
    let shared = with(vec![thing("/b", BUTTON, "Fotos", (0, 0, 200, 40)), focused(thing("/tela", CANVAS, "", WHOLE))]).await;
    assert!(text(&shared, "ls").await.unwrap().is_some() && press(&shared, &["escape"]).await.is_some(), "the keyboard");
    assert!(left(&shared, ON).await.is_some() && click(&shared, ON, DiveMouseButton::Right, 1).await.is_some(), "the pointer");
    assert_eq!(click(&shared, (20.0, 10.0), DiveMouseButton::Right, 1).await, None);
}

/// What has the keyboard may be a part of the page with the drawing in it, which says no more than that it can be pressed.
#[tokio::test]
async fn what_is_around_a_drawing_and_has_the_keyboard_is_the_drawing() {
    let of = |at| browser("", "Sessão", vec![page("/page", "https://a.com/", WHOLE), focused(thing("/page/b", BUTTON, "Tela", WHOLE)), thing("/page/b/tela", CANVAS, "", at)]);
    assert!(press(&of((100, 100, 600, 400)).await, &["pgdn"]).await.is_some());
    assert_eq!(press(&of((100, 100, 60, 40)).await, &["pgdn"]).await, None, "a small one in a button");
}

/// Where nobody says what has the keyboard, only what may be a screen counts: by its size, and an image by how much of the page it is.
#[tokio::test]
async fn how_big_a_drawing_is_tells_whether_it_may_be_a_screen() {
    for (role, at, asks) in [
        (CANVAS, (0, 80, 200, 150), true), (CANVAS, (0, 80, 199, 150), false), (CANVAS, (0, 80, 200, 149), false),
        // 800 by 520 is the page, and 40 of 100 of it are 208 lines.
        (IMAGE, (0, 80, 800, 208), true), (IMAGE, (0, 80, 800, 207), false),
    ] {
        let shared = one("", "https://a.com/", thing("/page/x", role, "", at)).await;
        assert_eq!(press(&shared, &["pgdn"]).await.is_some(), asks, "{role} {at:?}");
    }
}

/// The paper of a document of Google and the cells of a table are drawings, and the keys go to a field in a page of its own.
#[tokio::test]
async fn on_a_document_of_google_the_request_ends_at_the_first_act() {
    let of = async |address: &str, has: bool| {
        let field = if has { focused(thing("/page/f/in/campo", ENTRY, "", (0, 80, 1, 1))) } else { thing("/page/f/in/campo", ENTRY, "", (0, 80, 1, 1)) };
        let things = vec![page("/page", address, WHOLE), thing("/page/menu", BUTTON, "Arquivo", (0, 80, 100, 30)), thing("/page/folha", CANVAS, "", (0, 120, 800, 480)), thing("/page/f", FRAMED, "", (0, 80, 1, 1)), page("/page/f/in", "about:blank", (0, 80, 1, 1)), field];
        browser("escreve a ata", "Ata", things).await
    };
    let end = async |shared: &Arc<Mutex<SharedState>>, vai: Vai<'_>| asked_about(shared, &vai).await.err().and_then(|why| pergunta::nobody_can(&why));
    let click = |at: (f64, f64)| [DiveInputOp::PointerClick { x: Some(at.0), y: Some(at.1), button: DiveMouseButton::Left, count: 1 }];
    let key = |name: &str| [DiveInputOp::KeyCombo { keys: vec![name.into()] }];
    for (address, says) in [
        ("https://docs.google.com/document/d/1/edit", Some("Ainda não sei escrever no Google Docs.")),
        ("https://docs.google.com/spreadsheets/d/1/edit", Some("Ainda não sei escrever nas Planilhas Google.")),
        ("https://docs.google.com.outro.net/document/d/1/edit", None),
        ("http://docs.google.com/document/d/1/edit", None),
    ] {
        let shared = of(address, true).await;
        assert_eq!(end(&shared, Vai::Entrada { ops: &click(ON), presas: &NOBODY_HOLDS, janela: "1" }).await, says, "{address}: a click");
        assert_eq!(end(&shared, Vai::Texto { tudo: "bom dia", presas: &NOBODY_HOLDS, janela: "1" }).await, says, "{address}: a text");
        assert_eq!(end(&shared, Vai::Entrada { ops: &key("enter"), presas: &NOBODY_HOLDS, janela: "1" }).await, says, "{address}: Enter");
        // To read on, and the buttons above it.
        assert_eq!(end(&shared, Vai::Entrada { ops: &key("pgdn"), presas: &NOBODY_HOLDS, janela: "1" }).await, None, "{address}: to look");
        assert_eq!(left(&shared, (20.0, 90.0)).await, None, "{address}: a menu");
    }
}

#[test]
fn a_part_is_a_drawing_by_what_it_is_and_what_it_is_in() {
    let part = |role, named| Part { role, named };
    assert!(is_drawn(&[part(PART, false), part(CANVAS, false), part(LINK, true)], true) && is_drawn(&[part(18, true)], false));
    assert!(is_drawn(&[part(IMAGE, true)], true) && !is_drawn(&[part(IMAGE, true)], false), "the pictures of a folder");
    assert!(!is_drawn(&[part(IMAGE, true), part(PART, false), part(LINK, true)], true) && !is_drawn(&[], true));
    assert!(is_drawn(&[part(IMAGE, true), part(LINK, false)], true), "a link that is not called anything");
}

/// The «Excluir» of the first line of a list: what its question says, or why there is none.
async fn erases(lines: Vec<Thing>, first: &str) -> Result<Option<String>, String> {
    let mut things = vec![page("/page", "https://padaria.test/", WHOLE), thing("/page/lista", 31, "", WHOLE)];
    things.extend(lines);
    let shared = browser("", "Padaria", things.clone()).await;
    let at = things.iter().find(|thing| thing.path == first).unwrap().at;
    let click = [DiveInputOp::PointerClick { x: Some(f64::from(at.0 + at.2 / 2)), y: Some(f64::from(at.1 + at.3 / 2)), button: DiveMouseButton::Left, count: 1 }];
    asked_about(&shared, &Vai::Entrada { ops: &click, presas: &NOBODY_HOLDS, janela: "1" }).await
}

/// Of buttons of one name only what stands in the line of each tells which it is. What the others are called does not, and neither does what
/// every line has.
#[tokio::test]
async fn a_line_that_the_page_does_not_tell_is_none() {
    const ITEM: u32 = 32;
    let line = |i: i32, name: Option<(&str, u32)>, buttons: &[&str]| {
        let (up, y) = (format!("/page/lista/l{i}"), 100 + 50 * i);
        let mut all = vec![thing(&up, ITEM, "", (0, y, 800, 40))];
        all.extend(name.map(|(name, role)| thing(&format!("{up}/nome"), role, name, (0, y, 300, 40))));
        all.extend(buttons.iter().enumerate().map(|(n, name)| thing(&format!("{up}/b{n}"), BUTTON, name, (400 + 120 * n as i32, y, 100, 40))));
        all
    };
    let list = |names: [Option<(&str, u32)>; 3], buttons: &[&str]| (0..3).flat_map(|i| line(i, names[i as usize], buttons)).collect::<Vec<_>>();
    let none = [None; 3];
    for (name, lines, button, says) in [
        ("nothing", list(none, &["Excluir"]), 0, None),
        ("another-button", list(none, &["Editar", "Excluir"]), 1, None),
        ("the-same-in-each", list([Some(("Pão", PARAGRAPH)); 3], &["Excluir"]), 0, None),
        ("names", list([Some(("Ana", PARAGRAPH)), Some(("Bia", PARAGRAPH)), Some(("Caio", PARAGRAPH))], &["Editar", "Excluir"]), 1, Some("Ana")),
        ("links", list([Some(("Ana", LINK)), Some(("Bia", LINK)), Some(("Caio", LINK))], &["Excluir"]), 0, Some("Ana")),
    ] {
        let went = erases(lines, &format!("/page/lista/l0/b{button}")).await;
        match says {
            Some(says) => assert!(went.as_ref().is_ok_and(|line| line.as_ref().is_some_and(|line| line.contains("«Excluir»") && line.contains(says) && !line.contains("Bia"))), "{name}: {went:?}"),
            None => assert_eq!(went, Err(pergunta::NO_LINE.into()), "{name}"),
        }
    }
    // One that is out of sight has its name too, and what holds both is no line of either.
    let away = Thing { at: (400, 900, 100, 40), ..thing("/page/lista/l1/b0", BUTTON, "Excluir", WHOLE) };
    let went = erases(vec![thing("/page/lista/l0", ITEM, "", (0, 100, 800, 40)), thing("/page/lista/l0/b0", BUTTON, "Excluir", (400, 100, 100, 40)), thing("/page/lista/l1", ITEM, "", (0, 900, 800, 40)), away], "/page/lista/l0/b0").await;
    assert!(went.as_ref().is_ok_and(|line| line.as_ref().is_some_and(|line| line.contains("«Excluir»") && !line.contains("ao lado"))), "{went:?}");
    // The only one of its name is asked about as ever.
    let went = erases(line(0, None, &["Excluir"]), "/page/lista/l0/b0").await;
    assert!(went.as_ref().is_ok_and(|line| line.as_ref().is_some_and(|line| line.contains("«Excluir»"))), "{went:?}");
}

/// The same where nothing is asked: with no line to tell two apart, the lists say that they do not know, and the picture decides.
#[tokio::test]
async fn the_lists_do_not_tell_lines_that_the_page_does_not() {
    let things = |names: [&str; 2]| {
        let mut all = vec![page("/page", "https://padaria.test/", WHOLE), thing("/page/lista", 31, "", WHOLE)];
        for (i, name) in names.iter().enumerate() {
            let (up, y) = (format!("/page/lista/l{i}"), 100 + 50 * i as i32);
            all.push(thing(&up, 32, "", (0, y, 800, 40)));
            all.push(thing(&format!("{up}/nome"), PARAGRAPH, name, (0, y, 300, 40)));
            all.extend(["Editar", "Abrir"].iter().enumerate().map(|(n, name)| thing(&format!("{up}/b{n}"), BUTTON, name, (400 + 120 * n as i32, y, 100, 40))));
        }
        all
    };
    for (names, tells) in [(["", ""], false), (["Ana", "Bia"], true)] {
        let shared = browser("", "Padaria", things(names)).await;
        let wm = shared.lock().await.wm_state.clone();
        let list = crate::alvo::Lista::le(&shared, &wm).await.expect("it is read");
        assert_eq!(list.lines(), if tells { 4 } else { 0 }, "{names:?}");
        assert_eq!(list.viu_at(&list, (570.0, 120.0)), if tells { crate::alvo::Viu::Mesmo } else { crate::alvo::Viu::NaoDiz }, "{names:?}");
    }
}

/// The button that closes a tab and the one of the window are called the same, and the page is below the first. What the page says is no line of
/// that button, and it still is of a button in the page.
#[tokio::test]
async fn a_page_that_changes_is_no_other_line_for_a_button_beside_it() {
    let of = async |clock: &str, name: &str| {
        let mut all = vec![thing("/janela", 39, "", (0, 80, 800, 60)), thing("/janela/fecha", BUTTON, "Close", (700, 90, 40, 40)), thing("/tudo", 39, "", WHOLE), thing("/tudo/abas", 39, "", (0, 80, 600, 60)),
            thing("/tudo/abas/fecha", BUTTON, "Close", (400, 90, 40, 40)), thing("/tudo/diz", PARAGRAPH, "Barra", (500, 90, 60, 40)), page("/tudo/page", "https://padaria.test/", (0, 200, 800, 400)), thing("/tudo/page/hora", PARAGRAPH, clock, (0, 200, 300, 40))];
        for (i, name) in [name, "Bia"].iter().enumerate() {
            let (up, y) = (format!("/tudo/page/l{i}"), 300 + 50 * i as i32);
            all.extend([thing(&up, 32, "", (0, y, 800, 40)), thing(&format!("{up}/nome"), PARAGRAPH, name, (0, y, 300, 40)), thing(&format!("{up}/b"), BUTTON, "Excluir", (400, y, 100, 40))]);
        }
        let shared = browser("", "Padaria", all).await;
        let wm = shared.lock().await.wm_state.clone();
        crate::alvo::Lista::le(&shared, &wm).await.expect("it is read")
    };
    use crate::alvo::Viu;
    let (tab, row) = ((420.0, 110.0), (450.0, 320.0));
    let (before, later, other) = (of("10 décimos", "Ana").await, of("11 décimos", "Ana").await, of("10 décimos", "Caio").await);
    assert_eq!((later.viu_at(&before, tab), later.viu_at(&before, row)), (Viu::Mesmo, Viu::Mesmo));
    assert_eq!((other.viu_at(&before, tab), other.viu_at(&before, row)), (Viu::Mesmo, Viu::Outro));
}

/// What was asked to take the keyboard, of all tests.
static GRABBED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// The page takes the keyboard, and no other one that the window has, or the address bar does, and no field of the page. Only Chromium is asked,
/// and what it says of the one is not said of the other.
#[tokio::test]
async fn the_page_or_the_bar_is_asked_to_take_the_keyboard() {
    use crate::scene::{Exit, NoExit};
    let clear = crate::brake::Clear::to_leave;
    for (name, toolkit, has, no) in [
        ("chromium", "Chromium", None, None),
        ("chromium_page", "Chromium", Some(Exit::Page), None),
        ("chromium_bar", "Chromium", Some(Exit::Bar), None),
        ("chromium_app", "Chromium", None, None),
        ("firefox", "Gecko", None, Some(NoExit::Another)),
        ("untold", "", None, Some(NoExit::NotThere)),
    ] {
        let (path, bar, field) = (format!("/{name}/page"), format!("/{name}/tools/bar"), format!("/{name}/page/campo"));
        let on = |thing: Thing, exit: Exit| if has == Some(exit) { focused(thing) } else { thing };
        let mut all = vec![
            Thing { up: "/".into(), ..thing("/app", 75, toolkit, WHOLE) },
            thing(&format!("/{name}"), 39, "", (0, 0, 800, 600)),
            on(page(&path, "https://padaria.test/", WHOLE), Exit::Page),
            Thing { name: "Omnibox Popup".into(), ..page("/lista", "chrome://omnibox-popup.top-chrome/", WHOLE) },
            thing(&field, ENTRY, "Mensagem", (100, 300, 400, 40)),
            thing(&format!("{path}/ok"), 43, "Aceitar", (100, 100, 80, 20)),
        ];
        let is_an_app = name == "chromium_app";
        if !is_an_app {
            all.extend([thing(&format!("/{name}/tools"), 63, "", (0, 0, 800, 40)), on(thing(&bar, ENTRY, "Address and search bar", (100, 5, 400, 30)), Exit::Bar)]);
        }
        let shared = browser("", "Padaria", all).await;
        let (client, wm) = {
            let st = shared.lock().await;
            (st.scene_client.clone(), st.wm_state.clone())
        };
        let exits = client.exits(&wm.windows[0], &wm).await;
        let mut wanted = Vec::new();
        match (&exits, no) {
            (Err(why), Some(no)) => assert_eq!(*why, no, "{name}"),
            (Ok(exits), None) => {
                assert_eq!((exits.has(Exit::Page).await, exits.has(Exit::Bar).await), (has == Some(Exit::Page), has == Some(Exit::Bar)), "{name}");
                assert_eq!(exits.takes(Exit::Page, clear()).await, Ok(Some(true)), "{name}");
                assert_eq!(exits.takes(Exit::Bar, clear()).await, Ok((!is_an_app).then_some(true)), "{name}");
                wanted = if is_an_app { vec![path.clone()] } else { vec![path.clone(), bar] };
            }
            _ => panic!("{name}: {:?}", exits.err()),
        }
        let grabbed: Vec<String> = GRABBED.lock().unwrap().iter().filter(|grabbed| grabbed.starts_with(&format!("/{name}/")) || *grabbed == "/lista").cloned().collect();
        assert_eq!(grabbed, wanted, "{name}");
    }
}

/// What is in a field is read by its parts, in their order. Where the whole says more than its parts do nobody knows it by them.
#[tokio::test]
async fn a_field_is_read_by_its_parts_unless_it_says_more_itself() {
    let part = |path: &str, role: u32, name: &str| thing(&format!("/page/campo{path}"), role, name, (100, 100, 400, 40));
    for (name, whole, parts, says) in [
        ("alone", "oi, tudo bem", vec![], Some("oi, tudo bem")),
        // What is deeper in stays where it stands.
        ("parts", "\u{fffc}", vec![part("/a", PARAGRAPH, "oi"), part("/b", PART, "\u{fffc}"), part("/b/c", PARAGRAPH, "tudo"), part("/d", PARAGRAPH, "bem")], Some("oi\ntudo\nbem")),
        ("the-same-twice", "oi tudo bem", vec![part("/a", PARAGRAPH, "oi tudo"), part("/b", PARAGRAPH, "bem")], Some("oi tudo\nbem")),
        ("a-picture", "\u{fffc}", vec![part("/a", PARAGRAPH, "chego já"), part("/b", IMAGE, "sorriso")], Some("chego já \u{fffc}")),
        ("more-itself", "oi \u{fffc} tudo bem", vec![part("/a", LINK, "Ana")], None),
    ] {
        let mut all = vec![page("/page", "https://conversa.com/a", WHOLE), focused(thing("/page/campo", ENTRY, whole, (100, 100, 400, 40)))];
        all.extend(parts);
        let shared = browser("", "Conversa", all).await;
        let olhar = crate::trava::Antes::le(&shared).await.olhar().expect("it tells");
        let client = shared.lock().await.scene_client.clone();
        assert_eq!(client.text_at(&olhar).await.as_deref(), says, "{name}");
        assert_eq!(client.text_at(&crate::scene::tests::of_a_password(olhar)).await, None, "{name}: of a password nothing is read");
    }
}

/// What the browser lists below its address bar is a page beside the page. Another site may take its name, and is a second page all the same.
#[tokio::test]
async fn the_list_of_the_address_bar_hides_no_page() {
    for (name, address, wanted) in [("Omnibox Popup", "chrome://omnibox-popup.top-chrome/", true), ("Omnibox Popup", "https://outro.net/", false), ("Notícias", "https://outro.net/", false)] {
        let beside = Thing { name: name.into(), ..page("/lista", address, (0, 60, 400, 100)) };
        let shared = browser("", "Padaria", vec![page("/page", "https://padaria.test/", WHOLE), beside]).await;
        let (client, wm) = { let st = shared.lock().await; (st.scene_client.clone(), st.wm_state.clone()) };
        let found = client.page_in(&wm.windows[0], &wm).await.map(|page| page.address);
        assert_eq!(found, wanted.then(|| "https://padaria.test/".into()), "{name} {address}");
    }
}

/// An editor has a paragraph for each line, and only what is in them are letters: a new line is one or two more, and never three.
#[tokio::test]
async fn only_the_letters_of_a_field_are_counted() {
    let shared = browser("", "Conversa", vec![page("/page", "https://padaria.test/", WHOLE), focused(thing("/page/campo", ENTRY, "", (0, 500, 800, 60))), thing("/page/campo/p", PARAGRAPH, "", (0, 500, 800, 20)), thing("/page/campo/p/t", 116, "bom dia", (0, 500, 60, 20)), thing("/page/campo/q", PARAGRAPH, "", (0, 520, 800, 20)), thing("/page/campo/q/t", 116, "\n", (0, 520, 1, 20))]).await;
    let (client, wm) = { let st = shared.lock().await; (st.scene_client.clone(), st.wm_state.clone()) };
    let olhar = client.olha(&wm.windows[0], &wm).await.expect("it tells of itself");
    assert_eq!(client.letters_at(&olhar).await, Some(8));
}
