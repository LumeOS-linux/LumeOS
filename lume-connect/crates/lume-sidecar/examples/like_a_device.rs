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

async fn run(args: Args) -> Result<i32, String> {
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

    let mut lines = BufReader::new(tokio::io::stdin()).lines();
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
    let code = run(Args::parse()).await.unwrap_or_else(|e| {
        say(format_args!("failed {e}"));
        4
    });
    std::process::exit(code);
}
