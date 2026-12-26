//! Plays the device: opens a Sidecar session as the app does (same handshake, sealed), says what
//! comes, and sends what it reads. For proofs with a real compositor and no tablet.
//!
//! `LUME_TOKEN=… like_a_device --width 1920 --height 1200 --scale 1.5 [--first f.h264] [--video v.h264]`
//!
//! One line for each thing that happens, with the time. It reads, one by line:
//! `wait SECONDS`, `touch X Y` (0 to 1), `key CODE` (Linux, 30 is A), `resize W H SCALE`,
//! `keyframe`, `say WORDS`, `close`. Without `close` it stays for `--seconds`.
//! What is saved is H.264 as it came: `ffmpeg -i f.h264 f.png`.
//!
//! Ends with 0 when it closed the session itself with at least one picture seen; 1 not let in;
//! 2 no picture; 3 ended by the desktop.

use std::io::Write;
use std::time::Duration;

use clap::Parser;
use lume_protocol::{SidecarCodec, SidecarMode, SidecarPlacement};
use lume_sidecar::auth;
use lume_sidecar::crypt::{SealedReader, SealedWriter, SessionKeys};
use lume_sidecar::protocol::{
    AuthChallenge, AuthProof, ClientAuth, ClientHello, FLAG_VIDEO_KEYFRAME, FrameType, KeyPacket, ResizeRequest,
    ServerHello, TouchAction, TouchPoint, encode_key_packet, encode_touch_frame, read_frame, read_preamble,
    write_frame, write_preamble,
};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::time::{Instant, sleep, sleep_until};

#[derive(Parser)]
struct Args {
    #[arg(long, default_value = "127.0.0.1:4785")]
    host: String,
    /// Not on the command line, where any program could read it.
    #[arg(long, env = "LUME_TOKEN", hide_env_values = true)]
    token: String,
    #[arg(long)]
    width: u32,
    #[arg(long)]
    height: u32,
    #[arg(long)]
    scale: f32,
    #[arg(long, default_value_t = 60)]
    fps: u32,
    #[arg(long)]
    mirror: bool,
    #[arg(long, default_value = "like-a-device")]
    device: String,
    /// At most this long.
    #[arg(long, default_value_t = 30.0)]
    seconds: f32,
    /// The first picture alone.
    #[arg(long)]
    first: Option<std::path::PathBuf>,
    /// All that comes; the lines `picture` say which is which.
    #[arg(long)]
    video: Option<std::path::PathBuf>,
}

fn say(what: impl std::fmt::Display) {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let secs = now.as_secs() as libc::time_t;
    // SAFETY: both point to what lives through the call; an all-zero `tm` is a valid one.
    let tm = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&secs, &mut tm);
        tm
    };
    println!("{:02}:{:02}:{:02}.{:03} {what}", tm.tm_hour, tm.tm_min, tm.tm_sec, now.subsec_millis());
}

/// As the app: proves the token, and has the desktop prove it too, before anything sealed.
async fn shake<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    r: &mut R,
    w: &mut W,
    token: &str,
    mut hello: ClientHello,
) -> Result<SessionKeys, String> {
    let io = |e: std::io::Error| e.to_string();
    write_preamble(w).await.map_err(io)?;
    w.flush().await.map_err(io)?;
    read_preamble(r).await.map_err(io)?;
    let f = read_frame(r).await.map_err(io)?;
    if f.frame_type != FrameType::AuthChallenge {
        return Err(format!("expected AuthChallenge, got {:?}", f.frame_type));
    }
    let server: AuthChallenge = serde_json::from_slice(&f.payload).map_err(|e| e.to_string())?;
    let nonce = auth::new_nonce().map_err(io)?;
    hello.auth = Some(ClientAuth { nonce: nonce.clone(), mac: auth::MAC_PLACEHOLDER.into(), point: None });
    let raw = serde_json::to_string(&hello).map_err(|e| e.to_string())?;
    let digest = auth::hello_digest(raw.as_bytes());
    let mac = auth::client_mac(token, &server.nonce, &nonce, "video", &digest);
    let sent = raw.replacen(auth::MAC_PLACEHOLDER, &mac, 1);
    write_frame(w, FrameType::ClientHello, 0, sent.as_bytes()).await.map_err(io)?;
    w.flush().await.map_err(io)?;
    let f = read_frame(r).await.map_err(io)?;
    match f.frame_type {
        FrameType::AuthProof => {
            let proof: AuthProof = serde_json::from_slice(&f.payload).map_err(|e| e.to_string())?;
            if proof.mac != auth::server_mac(token, &server.nonce, &nonce, "video", &digest) {
                return Err("the desktop does not know the token".into());
            }
            Ok(lume_sidecar::crypt::derive(token, &server.nonce, &nonce, "video", sent.as_bytes()))
        }
        FrameType::ServerHello => {
            let no: ServerHello = serde_json::from_slice(&f.payload).map_err(|e| e.to_string())?;
            Err(no.error.unwrap_or_else(|| "refused".into()))
        }
        other => Err(format!("expected AuthProof, got {other:?}")),
    }
}

enum Do {
    Wait(Duration),
    Send(Vec<(FrameType, Vec<u8>)>),
    Say,
    Close,
}

fn read(line: &str) -> Option<Do> {
    let words: Vec<&str> = line.split_whitespace().collect();
    let n = |i: usize| words.get(i).and_then(|w| w.parse::<f64>().ok()).filter(|v| v.is_finite() && *v >= 0.0);
    Some(match (*words.first()?, words.len()) {
        ("wait", 2) => Do::Wait(Duration::try_from_secs_f64(n(1)?).ok()?),
        ("touch", 3) => {
            let at = |v: f64| (v.min(1.0) * 65535.0) as u16;
            let point = |action, pressure| {
                let p = TouchPoint { slot: 0, action, x: 0, y: 0, pressure, major: 20, tracking_id: 1 };
                Some(encode_touch_frame(&[TouchPoint { x: at(n(1)?), y: at(n(2)?), ..p }]))
            };
            Do::Send(vec![
                (FrameType::TouchFrame, point(TouchAction::Down, 2048)?),
                (FrameType::TouchFrame, point(TouchAction::Up, 0)?),
            ])
        }
        ("key", 2) => {
            let keycode = words[1].parse().ok()?;
            let key = |pressed| encode_key_packet(&KeyPacket { keycode, pressed, modifiers: 0 }).to_vec();
            Do::Send(vec![(FrameType::KeyEvent, key(true)), (FrameType::KeyEvent, key(false))])
        }
        ("resize", 4) => {
            let to = ResizeRequest { width: n(1)? as u32, height: n(2)? as u32, fps: None, scale: Some(n(3)? as f32) };
            Do::Send(vec![(FrameType::ResizeRequest, serde_json::to_vec(&to).ok()?)])
        }
        ("keyframe", 1) => Do::Send(vec![(FrameType::RequestKeyframe, Vec::new())]),
        ("say", _) => Do::Say,
        ("close", 1) => Do::Close,
        _ => return None,
    })
}

async fn run(args: Args, input: impl AsyncRead + Unpin) -> Result<i32, String> {
    let io = |e: std::io::Error| e.to_string();
    let mut video = match &args.video {
        Some(p) => Some(std::fs::File::create(p).map_err(io)?),
        None => None,
    };
    let hello = ClientHello {
        auth: None,
        device_id: args.device.clone(),
        device_name: args.device.clone(),
        channel: None,
        session_id: None,
        width: args.width,
        height: args.height,
        fps: args.fps,
        dpi: 240,
        scale: Some(args.scale),
        bitrate_kbps: 12_000,
        mode: if args.mirror { SidecarMode::Mirror } else { SidecarMode::Extend },
        placement: SidecarPlacement::default(),
        mirror_output: None,
        preferred_codecs: vec![SidecarCodec::H264],
        transport: None,
    };
    let stream = TcpStream::connect(&args.host).await.map_err(io)?;
    let _ = stream.set_nodelay(true);
    let (mut r, mut w) = stream.into_split();
    let keys = match shake(&mut r, &mut w, &args.token, hello).await {
        Ok(keys) => keys,
        Err(why) => {
            say(format_args!("refused {why}"));
            return Ok(1);
        }
    };
    let (mut r, mut w) = (SealedReader::new(r, &keys.server), SealedWriter::new(w, &keys.client));
    let first = r.read_frame().await.map_err(io)?;
    if first.frame_type != FrameType::ServerHello {
        return Err(format!("expected ServerHello, got {:?}", first.frame_type));
    }
    let is: ServerHello = serde_json::from_slice(&first.payload).map_err(|e| e.to_string())?;
    if !is.ok {
        say(format_args!("refused {}", is.error.unwrap_or_default()));
        return Ok(1);
    }
    say(format_args!(
        "session output={} {}x{} scale={} fps={} codec={:?}",
        is.output_name, is.width, is.height, is.scale, is.fps, is.codec
    ));

    let mut lines = BufReader::new(input).lines();
    let mut more = true;
    let ends = Instant::now() + Duration::try_from_secs_f32(args.seconds).map_err(|e| e.to_string())?;
    let mut next = Instant::now();
    let mut ping = tokio::time::interval(Duration::from_secs(1));
    let mut pictures = 0u32;
    loop {
        tokio::select! {
            f = r.read_frame() => {
                let f = match f {
                    Ok(f) => f,
                    Err(e) => {
                        say(format_args!("ended by the desktop after {pictures} pictures: {e}"));
                        return Ok(3);
                    }
                };
                if f.frame_type != FrameType::VideoAu || f.payload.len() <= 12 {
                    continue;
                }
                let au = &f.payload[12..];
                pictures += 1;
                if pictures == 1 && let Some(p) = &args.first {
                    std::fs::write(p, au).map_err(io)?;
                }
                if let Some(v) = &mut video {
                    v.write_all(au).map_err(io)?;
                }
                let key = if f.flags & FLAG_VIDEO_KEYFRAME != 0 { " key" } else { "" };
                say(format_args!("picture {pictures} {} bytes{key}", au.len()));
            }
            _ = ping.tick() => {
                // What it says is only sent back.
                w.write_frame(FrameType::Ping, 0, &0u64.to_be_bytes()).await.map_err(io)?;
                w.flush().await.map_err(io)?;
            }
            line = async { sleep_until(next).await; lines.next_line().await }, if more => {
                let Some(line) = line.map_err(io)? else {
                    more = false;
                    continue;
                };
                if line.trim().is_empty() {
                    continue;
                }
                match read(&line) {
                    Some(Do::Wait(d)) => next = Instant::now() + d,
                    Some(Do::Send(all)) => {
                        for (kind, payload) in all {
                            w.write_frame(kind, 0, &payload).await.map_err(io)?;
                            w.flush().await.map_err(io)?;
                            // A finger and a key are down for a moment.
                            sleep(Duration::from_millis(60)).await;
                        }
                        say(format_args!("sent {line}"));
                    }
                    Some(Do::Say) => say(&line),
                    Some(Do::Close) => break,
                    None => return Err(format!("not understood: {line}")),
                }
            }
            _ = sleep_until(ends) => break,
        }
    }
    say(format_args!("closed here after {pictures} pictures"));
    Ok(if pictures == 0 { 2 } else { 0 })
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let code = run(Args::parse(), tokio::io::stdin()).await.unwrap_or_else(|e| {
        say(format_args!("failed {e}"));
        4
    });
    std::process::exit(code);
}

#[cfg(all(test, feature = "replay"))]
mod tests {
    use std::io::{BufRead, Write};
    use std::os::unix::net::UnixListener;
    use std::sync::{Arc, Mutex};

    use super::*;
    use lume_sidecar::server::{ServerAuth, run_server};

    type Heard = Arc<Mutex<Vec<serde_json::Value>>>;

    /// The compositor's side of `sidecar.sock`: gives an output as asked, and keeps every line.
    fn compositor(at: &std::path::Path, heard: Heard) {
        let socket = UnixListener::bind(at).unwrap();
        std::thread::spawn(move || {
            for c in socket.incoming().map_while(Result::ok) {
                let heard = heard.clone();
                std::thread::spawn(move || {
                    let mut answers = c.try_clone().unwrap();
                    for line in std::io::BufReader::new(c).lines().map_while(Result::ok) {
                        let m: serde_json::Value = serde_json::from_str(&line).unwrap();
                        let op = m["op"].as_str().unwrap_or_default().to_string();
                        if op == "start" || op == "mode" {
                            let (w, h) = (&m["width"], &m["height"]);
                            let session = serde_json::json!({
                                "id": 3, "token": "t", "mode": "extend", "output": "LUME-SIDECAR-1",
                                "virtual_output": true, "width": w, "height": h,
                                "fit": {"x": 0, "y": 0, "w": w, "h": h}, "output_width": w, "output_height": h,
                                "input": ["touch", "pen", "key", "pointer", "text"],
                            });
                            let _ = writeln!(answers, "{}", serde_json::json!({"ok": true, "session": session}));
                        } else if op == "stop" {
                            let _ = writeln!(answers, r#"{{"ok":true}}"#);
                        }
                        heard.lock().unwrap().push(m);
                    }
                });
            }
        });
    }

    fn args(host: &str, more: &[&str]) -> Args {
        let all = ["like_a_device", "--host", host, "--width", "1920", "--height", "1200", "--scale", "1.5"];
        Args::parse_from(all.iter().chain(more))
    }

    /// Against the real server: what is asked reaches the compositor as asked, and each way of
    /// ending is told from the others.
    #[test]
    fn it_opens_sends_saves_and_closes() {
        let dir = std::env::temp_dir().join(format!("like-a-device-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("lume-sidecar")).unwrap();
        std::fs::create_dir_all(dir.join("cfg/lume-connect")).unwrap();
        std::fs::write(dir.join("cfg/lume-connect/sidecar.json"), "{}").unwrap();
        // One keyframe with what it needs before it, and one that is not.
        let key = [0, 0, 0, 1, 0x67, 9, 0, 0, 0, 1, 0x68, 9, 0, 0, 0, 1, 0x65, 1, 2];
        let file = dir.join("pictures.h264");
        std::fs::write(&file, [&key[..], &[0, 0, 0, 1, 0x41, 3]].concat()).unwrap();
        let heard = Heard::default();
        compositor(&dir.join("lume-sidecar/sidecar.sock"), heard.clone());
        let _comp = UnixListener::bind(dir.join("lume-comp.sock")).unwrap();
        // SAFETY: the only test of this program, before any thread that reads the environment.
        unsafe {
            for (k, v) in [
                ("XDG_RUNTIME_DIR", dir.clone()),
                ("XDG_CONFIG_HOME", dir.join("cfg")),
                ("XDG_STATE_HOME", dir.join("state")),
                ("HOME", dir.clone()),
                ("LUME_COMP_SOCK", dir.join("lume-comp.sock")),
                ("LUME_SIDECAR_REPLAY", file),
                ("LUME_SIDECAR_REPLAY_SIZE", "64".into()),
                ("LUME_SIDECAR_VIDEO", "off".into()),
            ] {
                std::env::set_var(k, v);
            }
        }
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let host = listener.local_addr().unwrap().to_string();
            let (_none, relayed) = tokio::sync::mpsc::channel(1);
            tokio::spawn(run_server(listener, ServerAuth::new(Some("a token".into())), relayed));

            let (first, video) = (dir.join("first.h264"), dir.join("video.h264"));
            let saved = ["--token", "a token", "--first", first.to_str().unwrap(), "--video", video.to_str().unwrap()];
            let done = "wait 0.5\ntouch 0.5 0.25\nkey 30\nwait 0.3\nsay so far\nclose\n";
            assert_eq!(run(args(&host, &saved), done.as_bytes()).await, Ok(0));
            let all = std::mem::take(&mut *heard.lock().unwrap());
            let of = |op: &str| all.iter().filter(|m| m["op"] == op).collect::<Vec<_>>();
            let start = of("start")[0];
            assert_eq!((start["width"].as_u64(), start["height"].as_u64()), (Some(1920), Some(1200)), "{start}");
            assert_eq!(start["scale"].as_f64(), Some(1.5), "{start}");
            let at = |op: &str| all.iter().position(|m| m["op"] == op);
            assert!(at("touch").is_some() && at("touch") < at("key"), "{all:?}");
            let keys = of("key");
            assert!(keys.len() == 2 && keys.iter().all(|k| k["key"] == 30), "{keys:?}");
            assert!(std::fs::read(&first).unwrap().starts_with(&key), "the first picture is a whole one");
            assert!(std::fs::metadata(&video).unwrap().len() > std::fs::metadata(&first).unwrap().len());

            assert_eq!(run(args(&host, &["--token", "another"]), &b""[..]).await, Ok(1), "not let in");
            assert!(run(args(&host, &["--token", "a token"]), &b"jump 3\n"[..]).await.is_err());

            // Another device takes the place: ended by the desktop.
            let one = run(args(&host, &["--token", "a token", "--device", "one"]), &b""[..]);
            let two = async {
                sleep(Duration::from_secs(1)).await;
                run(args(&host, &["--token", "a token", "--device", "two"]), &b"wait 1\nclose\n"[..]).await
            };
            assert_eq!(tokio::join!(one, two), (Ok(3), Ok(0)));
        });
        rt.shutdown_background();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
