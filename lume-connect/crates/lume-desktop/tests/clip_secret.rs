//! The clipboard against a relay that keeps everything it is given: the real `lumed`, with
//! `wl-paste`, `wl-copy` and `python3` of our own in front of the PATH, in a runtime directory
//! of its own. No compositor, no clipboard and no device of this machine is touched.

use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use futures_util::{SinkExt, StreamExt};
use lume_protocol::{MAX_CLIP_CHARS, MAX_IMAGE_BYTES, content_hash};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream, UnixStream};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message as Ws;

const HINT: &str = "x-kde-passwordManagerHint";
const TEXT: &str = "text/plain;charset=utf-8";
/// The password of every test: found anywhere it should not be, the test fails.
const MARK: &str = "MARK-hunter2-f92";

const WL_PASTE: &str = r#"#!/bin/sh
d="$XDG_RUNTIME_DIR/fake"
case "$1" in
--watch)
    shift; last=$(cat "$d/seq")
    while [ -d "$d" ]; do
        now=$(cat "$d/seq" 2>/dev/null)
        if [ "$now" != "$last" ]; then
            last=$now
            for _ in $(cat "$d/told" 2>/dev/null || echo once); do "$@" </dev/null; done
        fi
        sleep 0.05
    done ;;
--list-types) echo looked >> "$XDG_RUNTIME_DIR/looks"; cat "$d/types" ;;
*)
    cat "$d/data"
    # The same text offered again a moment later, marked this time.
    if [ -e "$d/later-data" ]; then
        (sleep 0.05; mv "$d/later-data" "$d/data"; echo later > "$d/seq") >/dev/null 2>&1 &
    fi
    if [ -e "$d/later" ]; then
        (sleep 0.05; mv "$d/later" "$d/types"; echo later > "$d/seq") >/dev/null 2>&1 &
    fi ;;
esac
"#;
const WL_COPY: &str = r#"#!/bin/sh
d="$XDG_RUNTIME_DIR/copies"
n=$(ls "$d" | wc -l)
cat > "$d/$n.tmp"
echo "$*" > "$XDG_RUNTIME_DIR/copy-args"
mv "$d/$n.tmp" "$d/$n"
"#;
const PYTHON: &str = "#!/bin/sh\necho called >> \"$XDG_RUNTIME_DIR/python-called\"\n[ -e \"$XDG_RUNTIME_DIR/fake/python\" ] && . \"$XDG_RUNTIME_DIR/fake/python\"\nexit 1\n";

type Frames = Arc<Mutex<Vec<String>>>;

struct Bench {
    dir: PathBuf,
    lumed: Child,
    /// What the relay was given, as it came.
    relay: Frames,
    to_lumed: mpsc::UnboundedSender<String>,
    direct: u16,
    seq: u32,
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = self.lumed.kill();
        let _ = self.lumed.wait();
        // The fake watcher ends with its directory.
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn until(what: &str, mut ok: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !ok() {
        assert!(Instant::now() < end, "never happened: {what}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// One connection of lumed's to a relay with a phone on it, which writes down every frame.
async fn relay(listener: TcpListener, frames: Frames, mut out: mpsc::UnboundedReceiver<String>) {
    let (stream, _) = listener.accept().await.unwrap();
    let ws = tokio_tungstenite::accept_async(stream).await.unwrap();
    let (mut tx, mut rx) = ws.split();
    let phone = json!({"device_id": "phone", "name": "Phone", "role": "android"});
    loop {
        tokio::select! {
            frame = rx.next() => match frame {
                Some(Ok(Ws::Text(t))) => {
                    if t.contains("\"t\":\"hello\"") {
                        let hi = json!({"t": "welcome", "peer_id": "relay", "online": [phone]});
                        tx.send(Ws::Text(hi.to_string().into())).await.unwrap();
                    }
                    frames.lock().unwrap().push(t.to_string());
                }
                Some(Ok(_)) => {}
                _ => return,
            },
            Some(raw) = out.recv() => tx.send(Ws::Text(raw.into())).await.unwrap(),
        }
    }
}

impl Bench {
    async fn new(name: &str, fake_python: bool) -> Self {
        Self::after(name, fake_python, |_| {}).await
    }

    /// [`Self::new`], with what `before` leaves in the runtime directory already there.
    async fn after(name: &str, fake_python: bool, before: impl FnOnce(&Path)) -> Self {
        let dir = std::env::temp_dir().join(format!("lume-clip-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for d in ["bin", "fake", "copies", "home"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        let mut tools = vec![("wl-paste", WL_PASTE), ("wl-copy", WL_COPY)];
        if fake_python {
            tools.push(("python3", PYTHON));
        }
        for (tool, script) in tools {
            let path = dir.join("bin").join(tool);
            std::fs::write(&path, script).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        for f in ["seq", "types", "data"] {
            std::fs::write(dir.join("fake").join(f), "").unwrap();
        }
        before(&dir);
        // What lumed takes for a compositor: a socket by that name, and no more.
        drop(UnixListener::bind(dir.join("wayland-9")).unwrap());

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let direct = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let relay_frames = Frames::default();
        let (to_lumed, out) = mpsc::unbounded_channel();
        tokio::spawn(relay(listener, relay_frames.clone(), out));

        let log = std::fs::File::create(dir.join("log")).unwrap();
        let lumed = Command::new(env!("CARGO_BIN_EXE_lumed"))
            .args(["--token", "t0ken", "--relay-url", &url])
            .args(["--direct-bind", &format!("127.0.0.1:{direct}")])
            .env_clear()
            .env("PATH", format!("{}:/usr/local/bin:/usr/bin:/bin", dir.join("bin").display()))
            .env("HOME", dir.join("home"))
            .env("XDG_RUNTIME_DIR", &dir)
            .env("LUME_UNIVERSAL", "0")
            .env("RUST_LOG", "debug")
            .stdin(Stdio::null())
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap();
        let bench = Self { dir, lumed, relay: relay_frames, to_lumed, direct, seq: 0 };
        until("lumed watches the clipboard and is on the relay", || {
            bench.read("log").contains("starting wl-paste --watch") && bench.read("lume-devices.json").contains("phone")
        })
        .await;
        // lumed takes what it sees in its first moment for what was already there.
        tokio::time::sleep(Duration::from_millis(1500)).await;
        bench
    }

    fn read(&self, file: &str) -> String {
        std::fs::read(self.dir.join(file)).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default()
    }

    fn history(&self) -> Vec<Value> {
        serde_json::from_str::<Value>(&self.read("clipsync-historico.json"))
            .ok()
            .and_then(|v| v["itens"].as_array().cloned())
            .unwrap_or_default()
    }

    fn event(&self) -> Value {
        serde_json::from_str(&self.read("clipsync-event.json")).unwrap_or_default()
    }

    /// The user copies: `types` offered, `data` behind them.
    fn offer(&mut self, types: &[&str], data: &[u8]) {
        let fake = self.dir.join("fake");
        std::fs::write(fake.join("data"), data).unwrap();
        std::fs::write(fake.join("types"), types.join("\n") + "\n").unwrap();
        self.seq += 1;
        std::fs::write(fake.join("seq"), self.seq.to_string()).unwrap();
    }

    /// [`Self::offer`], and lumed is done with it.
    async fn copy(&mut self, types: &[&str], data: &[u8]) {
        let before = self.history().len();
        self.offer(types, data);
        until("lumed deals with the copy", || self.history().len() > before).await;
    }

    fn copies(&self) -> Vec<Vec<u8>> {
        (0..).map_while(|n| std::fs::read(self.dir.join(format!("copies/{n}"))).ok()).collect()
    }

    /// Text from the phone, through the relay, that must arrive.
    async fn phone_says(&self, text: &str) {
        let before = self.copies().len();
        self.push(json!({"t": "clip", "from": "phone", "kind": "text", "text": text, "hash": content_hash(text.as_bytes())}));
        until("the phone's text is on the clipboard", || self.copies().len() > before).await;
        assert_eq!(self.copies().last().unwrap(), text.as_bytes());
    }

    fn push(&self, m: Value) {
        self.to_lumed.send(m.to_string()).unwrap();
    }

    async fn ask(&self, req: Value) -> Value {
        let s = UnixStream::connect(self.dir.join("lume-connect.sock")).await.unwrap();
        let (r, mut w) = s.into_split();
        w.write_all(format!("{req}\n").as_bytes()).await.unwrap();
        let mut line = String::new();
        BufReader::new(r).read_line(&mut line).await.unwrap();
        serde_json::from_str(&line).unwrap()
    }

    /// Neither the password, nor its hash (enough to find a short one), nor its base64.
    fn no_secret_in(&self, place: &str, all: &str, secrets: &[&[u8]]) {
        for s in secrets {
            let b64 = B64.encode(s);
            for (what, needle) in [
                ("the text", String::from_utf8_lossy(s).into_owned()),
                ("the hash", content_hash(s)),
                ("the base64", b64),
            ] {
                assert!(!all.contains(&needle), "{what} of a secret is in {place}");
            }
        }
    }

    /// Nothing of `secrets` in the log, or in a file lumed wrote for the shell.
    fn no_secret_left(&self, secrets: &[&[u8]]) {
        for f in walk(&self.dir) {
            let name = f.strip_prefix(&self.dir).unwrap().to_string_lossy().into_owned();
            // What the test itself put there, and the clipboard's own end.
            if !["fake/", "bin/", "copies/"].iter().any(|d| name.starts_with(d)) {
                self.no_secret_in(&name, &self.read(&name), secrets);
            }
        }
    }
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        match e.file_type() {
            Ok(t) if t.is_dir() => out.extend(walk(&e.path())),
            Ok(t) if t.is_file() => out.push(e.path()),
            _ => {}
        }
    }
    out
}

fn has(frames: &Frames, needle: &str) -> bool {
    frames.lock().unwrap().iter().any(|f| f.contains(needle))
}

/// A PNG as far as its head goes, `tail` after it.
fn png(w: u32, h: u32, tail: &[u8]) -> Vec<u8> {
    [b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".as_slice(), &w.to_be_bytes(), &h.to_be_bytes(), &[8, 6, 0, 0, 0], tail].concat()
}

async fn direct_peer(port: u16) -> Frames {
    let stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let (ws, _) = tokio_tungstenite::client_async(format!("ws://127.0.0.1:{port}/ws"), stream).await.unwrap();
    let (mut tx, mut rx) = ws.split();
    let hello = json!({"t": "hello", "token": "t0ken", "device_id": "s22", "name": "S22", "role": "android"});
    tx.send(Ws::Text(hello.to_string().into())).await.unwrap();
    let frames = Frames::default();
    let kept = frames.clone();
    tokio::spawn(async move {
        let _tx = tx;
        while let Some(Ok(f)) = rx.next().await {
            if let Ws::Text(t) = f {
                kept.lock().unwrap().push(t.to_string());
            }
        }
    });
    until("the direct peer is welcome", || has(&frames, "\"welcome\"")).await;
    frames
}

/// Text, rich text, a file's path and a QR code, all marked: none reaches the relay or the
/// direct peer, none is left in a file or in the log, and what is not marked still goes.
#[tokio::test]
async fn a_secret_copy_stays_on_this_computer() {
    let mut b = Bench::new("out", true).await;
    let direct = direct_peer(b.direct).await;
    let qr = png(300, 300, MARK.as_bytes());
    let (rich, path) = (format!("{MARK}-rich"), format!("/home/x/{MARK}.txt"));
    let secrets = [MARK.as_bytes(), qr.as_slice(), rich.as_bytes(), path.as_bytes()];

    // Each kind of copy first, and what the shell was told of it.
    b.copy(&[TEXT, "UTF8_STRING", HINT], secrets[0]).await;
    let told_text = b.event();
    b.copy(&["image/png", HINT], secrets[1]).await;
    let told_image = b.event();
    b.copy(&["text/html", TEXT, HINT], secrets[2]).await;
    b.copy(&["text/uri-list", "text/plain", HINT], secrets[3]).await;

    // What is no secret goes as before, text and image; it also closes the traffic to look at.
    b.copy(&[TEXT], b"plain-one").await;
    assert_eq!(b.event()["state"], "sent");
    let photo = png(200, 100, b"photo");
    b.copy(&["image/png"], &photo).await;
    for frames in [&b.relay, &direct] {
        until("the plain copies arrive", || has(frames, "plain-one") && has(frames, &B64.encode(&photo))).await;
    }

    // All of them, not the first found: a failure says which kinds got out.
    let (relay, direct) = (b.relay.lock().unwrap().join("\n"), direct.lock().unwrap().join("\n"));
    let out = |all: &str| {
        let kinds = ["text", "QR code", "rich text", "file path"].iter().zip(&secrets);
        kinds.filter(|(_, s)| all.contains(&content_hash(s))).map(|(k, _)| *k).collect::<Vec<_>>()
    };
    let none: [&str; 0] = [];
    assert_eq!((out(&relay), out(&direct)), (none.to_vec(), none.to_vec()), "secrets given to (the relay, the direct peer)");
    b.no_secret_in("the relay", &relay, &secrets);
    b.no_secret_in("the direct link", &direct, &secrets);
    b.no_secret_left(&secrets);
    for e in [&told_text, &told_image] {
        assert_eq!((&e["state"], &e["reason"], &e["size"], &e["image"]), (&json!("local"), &json!("sensitive"), &json!(0), &json!("")), "{e}");
    }
    for item in &b.history()[2..] {
        assert_eq!((&item["segredo"], &item["size"], &item["para"]), (&json!(true), &json!(0), &json!([])), "{item}");
    }
}

/// The mark comes in a second offer, right after the text: the text does not go by the first.
#[tokio::test]
async fn a_mark_that_comes_after_the_text_counts() {
    let mut b = Bench::new("late", true).await;
    std::fs::write(b.dir.join("fake/later"), format!("{TEXT}\n{HINT}\n")).unwrap();
    b.copy(&[TEXT], MARK.as_bytes()).await;
    b.copy(&[TEXT], b"plain-two").await;
    until("the plain copy arrives", || has(&b.relay, "plain-two")).await;
    b.no_secret_in("the relay", &b.relay.lock().unwrap().join("\n"), &[MARK.as_bytes()]);
    b.no_secret_left(&[MARK.as_bytes()]);
}

#[tokio::test]
async fn lume_ctl_does_not_send_a_secret_either() {
    let b = Bench::new("ctl", true).await;
    for to in [Value::Null, json!("phone")] {
        let got = b.ask(json!({"cmd": "clip_send", "text": MARK, "secret": true, "to": to})).await;
        assert_eq!(got["ok"], false, "{got}");
        assert!(!got.to_string().contains(MARK));
    }
    let got = b.ask(json!({"cmd": "clip_send", "text": "plain-three", "to": null})).await;
    assert_eq!(got["ok"], true);
    until("the plain text arrives", || has(&b.relay, "plain-three")).await;
    b.no_secret_in("the relay", &b.relay.lock().unwrap().join("\n"), &[MARK.as_bytes()]);
}

/// A phone with the older app still sends its passwords: they are taken as before, marked, and
/// nothing about them is said back.
#[tokio::test]
async fn a_secret_from_an_older_app_is_applied_marked() {
    let b = Bench::new("old", true).await;
    b.push(json!({"t": "clip", "kind": "text", "text": MARK, "hash": content_hash(MARK.as_bytes()), "secret": true}));
    until("the password is on the clipboard", || b.copies().len() == 1).await;
    assert_eq!(b.copies()[0], MARK.as_bytes());
    assert!(b.read("copy-args").contains("--sensitive"));
    b.phone_says("plain-four").await;
    assert!(!b.read("copy-args").contains("--sensitive"));
    until("the plain text is answered", || has(&b.relay, "clip_ack")).await;
    b.no_secret_in("the relay", &b.relay.lock().unwrap().join("\n"), &[MARK.as_bytes()]);
    b.no_secret_left(&[MARK.as_bytes()]);
}

/// Too big, too many pixels, no image, not even JSON: each is left out before anything decodes
/// it, and lumed goes on.
#[tokio::test]
async fn what_comes_in_wrong_is_refused_and_lumed_goes_on() {
    let b = Bench::new("in", true).await;
    let pid = b.lumed.id();
    b.phone_says("before").await;

    let image = |mime: &str, bytes: &[u8]| {
        json!({"t": "clip", "from": "phone", "kind": "image", "mime": mime, "data_b64": B64.encode(bytes), "hash": content_hash(bytes)})
    };
    let clip = |fields: Value| {
        let mut m = json!({"t": "clip", "from": "phone", "hash": "x"});
        m.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
        m
    };
    let jpeg_bomb = b"\xff\xd8\xff\xc0\0\x0b\x08\xff\xff\xff\xff\x01\x01\x11\0";
    let refused = [
        ("too-big", clip(json!({"kind": "text", "text": "a".repeat(MAX_CLIP_CHARS + 1)}))),
        ("invalid", clip(json!({"kind": "text", "text": ""}))),
        ("invalid", clip(json!({"kind": "text"}))),
        ("too-big", image("image/png", &png(100, 100, &vec![0; MAX_IMAGE_BYTES]))),
        ("too-big", image("image/png", &png(60_000, 60_000, b""))),
        ("too-big", image("image/gif", b"GIF89a\xff\xff\xff\xff")),
        ("too-big", image("image/jpeg", jpeg_bomb)),
        // Said to be one thing and another inside: what counts is what is inside.
        ("too-big", image("image/webp", &png(60_000, 60_000, b""))),
        ("unsupported", image("image/png", b"%!PS-Adobe-3.0 EPSF-3.0")),
        ("invalid", clip(json!({"kind": "image", "mime": "image/png", "data_b64": "%%%"}))),
        ("invalid", clip(json!({"kind": "image", "mime": "image/png"}))),
    ];
    // All at once, each in turn: none is copied, none is decoded.
    for (_, m) in &refused {
        b.push(m.clone());
    }
    b.push(json!({"t": "clip", "from": "phone", "kind": "text", "text": "between", "hash": "between"}));
    until("what comes after the wrong ones is on the clipboard", || b.copies().last().is_some_and(|c| c == b"between")).await;
    let sizes: Vec<usize> = b.copies().iter().map(Vec::len).collect();
    assert_eq!(sizes, ["before".len(), "between".len()], "the size of each thing put on the clipboard");
    assert_eq!(b.read("python-called"), "", "a decoder was given something refused");
    // And each says why.
    for (i, (reason, m)) in refused.iter().enumerate() {
        std::fs::remove_file(b.dir.join("clipsync-event.json")).unwrap();
        b.push(m.clone());
        until(&format!("clip {i} is refused as {reason}"), || {
            let e = b.event();
            e["state"] == "refused" && e["reason"] == *reason
        })
        .await;
    }
    // Frames that are no message: a value of the wrong type is not quoted in the log.
    b.push(clip(json!({"kind": "text", "text": "x", "secret": MARK})));
    b.push(clip(json!({"kind": MARK, "text": "x"})));
    b.to_lumed.send(format!("{{\"t\":\"clip\",{MARK}")).unwrap();
    b.to_lumed.send("[]".into()).unwrap();

    b.phone_says("after").await;
    assert_eq!(b.copies(), [b"before".to_vec(), b"between".to_vec(), b"after".to_vec()]);
    assert_eq!(b.read("python-called"), "", "a decoder was given something refused");
    assert_eq!(b.lumed.id(), pid);
    until("lumed still answers", || has(&b.relay, "clip_ack")).await;
    assert_eq!(b.ask(json!({"cmd": "status"})).await["ok"], true);
    b.no_secret_left(&[MARK.as_bytes()]);
}

/// What Pillow refuses, or fails at, stays out; without Pillow an image goes as what it is, never
/// as what the sender says.
#[tokio::test]
async fn an_image_that_cannot_be_converted_stays_out() {
    let b = Bench::new("convert", true).await;
    let jpeg = b"\xff\xd8\xff\xc0\0\x0b\x08\0\x30\0\x40\x01\x01\x11\0".to_vec();
    let heic = [b"\0\0\0\x18ftypheic".as_slice(), b"ispe\0\0\0\0", &64u32.to_be_bytes(), &48u32.to_be_bytes()].concat();
    let cases: [(&str, &str, &[u8]); 8] = [
        ("too-big", "exit 3", &jpeg),
        ("invalid", "exit 1", &jpeg),
        ("invalid", "kill -9 $$", &jpeg),
        ("invalid", "echo no picture; exit 0", &jpeg),
        ("too-big", "head -c 70000000 /dev/zero; exit 0", &jpeg),
        ("unsupported", "exit 5", &heic),
        // No Pillow: nobody can look at this one, and few programs could read it.
        ("unsupported", "exit 4", &heic),
        ("", "exit 4", &jpeg),
    ];
    for (i, (reason, python, bytes)) in cases.into_iter().enumerate() {
        std::fs::write(b.dir.join("fake/python"), python).unwrap();
        let _ = std::fs::remove_file(b.dir.join("clipsync-event.json"));
        b.push(json!({"t": "clip", "from": "phone", "kind": "image", "mime": "text/plain", "data_b64": B64.encode(bytes), "hash": format!("case-{i}")}));
        until(&format!("case {i} is told of"), || b.event()["state"] != Value::Null).await;
        let e = b.event();
        if reason.is_empty() {
            assert_eq!(e["state"], "received", "{python}: {e}");
            assert_eq!(b.copies(), [bytes.to_vec()]);
            assert_eq!(b.read("copy-args").trim(), "--type image/jpeg");
        } else {
            let sizes: Vec<usize> = b.copies().iter().map(Vec::len).collect();
            assert_eq!(sizes, [0; 0], "{python}: put on the clipboard as {}", b.read("copy-args"));
            assert_eq!((&e["state"], &e["reason"]), (&json!("refused"), &json!(reason)), "{python}: {e}");
        }
    }
}

/// An older lumed kept the size of a password, and a secret image whole. What it left goes when
/// this one starts; what is not lumed's stays, also behind a link.
#[tokio::test]
async fn what_an_older_lumed_left_goes_at_the_start() {
    let b = Bench::after("last-run", true, |d| {
        for f in ["clipsync-historico.json", "clipsync-event.json", "clipsync-event.json.tmp", "clipsync-img-17.png"] {
            std::fs::write(d.join(f), MARK).unwrap();
        }
        for f in ["clipsync-img-.png", "clipsync-img-1x.png", "clipsync-img-1.png.txt", "other.png", "home/kept.png"] {
            std::fs::write(d.join(f), "not lumed's").unwrap();
        }
        std::os::unix::fs::symlink(d.join("home/kept.png"), d.join("clipsync-img-18.png")).unwrap();
        std::fs::create_dir(d.join("clipsync-img-19.png")).unwrap();
    })
    .await;
    let there = |f: &str| b.dir.join(f).symlink_metadata().is_ok();
    for f in ["clipsync-historico.json", "clipsync-event.json", "clipsync-event.json.tmp", "clipsync-img-17.png", "clipsync-img-18.png"] {
        assert!(!there(f), "{f} is still there");
    }
    for f in ["clipsync-img-.png", "clipsync-img-1x.png", "clipsync-img-1.png.txt", "other.png", "home/kept.png", "clipsync-img-19.png"] {
        assert!(there(f), "{f} is gone");
    }
}

/// Another text offered in the same way right after: the one that goes is the one that stayed.
#[tokio::test]
async fn a_text_replaced_at_once_does_not_go() {
    let mut b = Bench::new("replaced", true).await;
    std::fs::write(b.dir.join("fake/later-data"), "the-second").unwrap();
    b.offer(&[TEXT], b"the-first");
    until("the second text arrives", || has(&b.relay, "the-second")).await;
    assert!(!has(&b.relay, "the-first"), "a text no longer on the clipboard was sent");
}

/// Twenty changes told at once are one look at the clipboard or two, not twenty in a row.
#[tokio::test]
async fn changes_that_come_together_are_looked_at_together() {
    let mut b = Bench::new("burst", true).await;
    let _ = std::fs::remove_file(b.dir.join("looks"));
    std::fs::write(b.dir.join("fake/told"), "1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20").unwrap();
    b.copy(&[TEXT], b"told-often").await;
    until("the text arrives", || has(&b.relay, "told-often")).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let looks = b.read("looks").lines().count();
    assert!(looks <= 8, "{looks} looks at the clipboard for one copy");
}

/// A photo from the phone still becomes a PNG, by the real Pillow.
#[tokio::test]
async fn a_jpeg_from_the_phone_still_becomes_a_png() {
    let made = Command::new("python3")
        .args(["-c", "import sys,io;from PIL import Image;o=io.BytesIO();Image.new('RGB',(64,48),'red').save(o,'JPEG');sys.stdout.buffer.write(o.getvalue())"])
        .output();
    let Some(jpeg) = made.ok().filter(|o| o.status.success()).map(|o| o.stdout) else {
        eprintln!("SKIPPED: no Pillow here");
        return;
    };
    let b = Bench::new("jpeg", false).await;
    b.push(json!({"t": "clip", "from": "phone", "kind": "image", "mime": "image/jpeg", "data_b64": B64.encode(&jpeg), "hash": content_hash(&jpeg)}));
    until("the photo is on the clipboard", || b.copies().len() == 1).await;
    let got = &b.copies()[0];
    assert!(got.starts_with(b"\x89PNG\r\n\x1a\n"), "not a PNG");
    assert_eq!((&got[16..20], &got[20..24]), (&64u32.to_be_bytes()[..], &48u32.to_be_bytes()[..]));
    assert_eq!(b.read("copy-args").trim(), "--type image/png");

    // A photo cut short is refused by it, and stays out.
    let cut = &jpeg[..jpeg.len() / 2];
    b.push(json!({"t": "clip", "from": "phone", "kind": "image", "mime": "image/jpeg", "data_b64": B64.encode(cut), "hash": "cut"}));
    until("the broken photo is refused", || b.event()["state"] == "refused").await;
    assert_eq!(b.copies().len(), 1);
}
