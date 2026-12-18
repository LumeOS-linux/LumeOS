//! The capture (Common.Shot, services/ColorPicker.qml and services/Cast.qml in
//! the QML shell): the lume:shot-region, shot-annotate, shot-clipboard,
//! shot-ocr, color-pick and cast-toggle shortcuts, and the same verbs on the
//! socket (`lume-bar msg shot region|annotate|clipboard|ocr|color`,
//! `lume-bar msg cast toggle`).
//!
//! Stage 1 (the QML shell is off, the shortcuts were dead): the tools that
//! already exist do the work, and the result is reported as Shot.qml's
//! `report()` does (a "Screenshot" notification with its x-lume-shot hints, so
//! the notification server's shot toast shows it):
//! - region / annotate: flashshot (`-m region`, `--edit`): freeze, select,
//!   copy and save in ~/Pictures/Screenshots;
//! - clipboard: the clipboard's image (any image type, made a PNG) in
//!   flashshot's editor;
//! - ocr: slurp, grim, then the script's `ocr` (grey, enlarged, tesseract
//!   por+eng), the text copied;
//! - color: hyprpicker, then ColorPicker.qml's copy and its x-lume-color toast.
//!
//! The shortcut again while a selector is up cancels it, as every toggle; an
//! open editor does not stand in the way of another capture. Each runs out of
//! the bar's cgroup (`detached`), so a restart of the bar ends neither the
//! editor nor the clipboard's image. The bar has no logger: what went wrong is
//! written to stderr, which is the unit's journal.
//! Nothing runs at rest: no window, no process, no timer. The card never
//! opens (stage 2 makes it the frozen selector of SelectorWindow.qml).

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::app::Task;
use cosmic::widget;
use lume_shell_core::detached::{self, Finished};
use lume_shell_core::{cast, shell};

use super::{Cx, Shared, Surface, run};

/// Where shots are saved (Config.screenshot.saveDir).
fn save_dir() -> PathBuf {
    dirs_home().join("Pictures/Screenshots")
}

fn dirs_home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

/// flashshot by its full path: the graphical session has no ~/.local/bin.
fn flashshot() -> PathBuf {
    dirs_home().join(".local/bin/flashshot")
}

/// Config.screenshot.ocrLangs.
const OCR_LANGS: &str = "por+eng";
/// Config.screenshot.previewTimeout (ms).
const PREVIEW_TIMEOUT: &str = "6000";

/// The processes that are a selector on screen: a second press ends them.
const SELECTORS: &[&str] = &["slurp", "flashshot-slurp", "hyprpicker"];
/// How long a capture may take to put its selector up (the freeze comes
/// first): a press in between is the same one twice.
const STARTING: Duration = Duration::from_millis(1500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    Region,
    Annotate,
    Clipboard,
    Ocr,
    Color,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Start(Act),
    CastToggle,
    Done(u64),
}

#[derive(Default)]
pub struct Shot {
    /// The last capture's number.
    serial: u64,
    /// The last capture, from its press to its end.
    last: Option<(u64, Instant)>,
    /// Set when the second press ended the last capture's selector: flashshot
    /// does not say why its slurp died, so the bar remembers that it did it.
    ended: Arc<AtomicBool>,
}

impl Surface for Shot {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_shot";
    const WIDTH: f32 = 1.0;
    const MAX_HEIGHT: f32 = 1.0;
    const SHORTCUTS: &'static [(&'static str, &'static str, &'static str, &'static str)] = &[
        ("shot-region", "Screenshot: drag, click a window, F = monitor; copies and saves", "shot", "region"),
        ("shot-annotate", "Annotate: the shot just taken, else select a region first", "shot", "annotate"),
        ("shot-clipboard", "Annotate the image on the clipboard", "shot", "clipboard"),
        ("shot-ocr", "Screenshot: copy the text of a region", "shot", "ocr"),
        ("color-pick", "Color picker: click a pixel, copies its hex", "shot", "color"),
        ("cast-toggle", "Screen cast: start / stop", "cast", "toggle"),
    ];

    fn update(&mut self, msg: Msg, _cx: &mut Cx<'_, '_>) -> Task<Msg> {
        match msg {
            Msg::CastToggle => run(cast::toggle()),
            Msg::Done(serial) => {
                if self.last.is_some_and(|(n, _)| n == serial) {
                    self.last = None;
                }
                Task::none()
            }
            Msg::Start(act) => {
                // The shortcut again = cancel, like every toggle (Shot.open()).
                let before = self.ended.swap(true, Ordering::SeqCst);
                if shell::terminate_by_comm(SELECTORS) {
                    eprintln!("shot: {act:?}: a selector was up, cancelled");
                    return Task::none();
                }
                self.ended.store(before, Ordering::SeqCst);
                if self.last.is_some_and(|(_, at)| at.elapsed() < STARTING) {
                    eprintln!("shot: {act:?}: ignored, the previous capture is still starting");
                    return Task::none();
                }
                self.serial += 1;
                let serial = self.serial;
                self.last = Some((serial, Instant::now()));
                self.ended = Arc::default();
                let run = Run { act, ended: self.ended.clone() };
                cosmic::task::future(async move {
                    capture(&run, serial).await;
                    Msg::Done(serial)
                })
            }
        }
    }

    fn view<'a>(&'a self, _shared: &Shared<'a>) -> Element<'a, Msg> {
        widget::Space::new().into()
    }

    fn ipc(&self, verb: &str, arg: &str) -> Option<Msg> {
        match (verb, arg) {
            ("cast", "toggle") => Some(Msg::CastToggle),
            ("shot", "" | "region" | "copy") => Some(Msg::Start(Act::Region)),
            ("shot", "annotate") => Some(Msg::Start(Act::Annotate)),
            ("shot", "clipboard") => Some(Msg::Start(Act::Clipboard)),
            ("shot", "ocr") => Some(Msg::Start(Act::Ocr)),
            ("shot", "color") | ("color", "pick") => Some(Msg::Start(Act::Color)),
            _ => None,
        }
    }
}

/// The capture a command belongs to.
struct Run {
    act: Act,
    ended: Arc<AtomicBool>,
}

/// How a capture's command ended.
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Done(String),
    /// Esc, the shortcut again, or the editor closed without keeping it.
    Cancelled,
    /// For the journal: the code (or signal) and stderr.
    Failed(String),
}

fn outcome(done: std::io::Result<Finished>, ended: bool) -> Outcome {
    let done = match done {
        Ok(done) => done,
        Err(err) => return Outcome::Failed(err.to_string()),
    };
    if done.status.success() {
        return Outcome::Done(done.stdout);
    }
    // slurp says so on Esc.
    if ended || done.stderr.contains("selection cancelled") {
        return Outcome::Cancelled;
    }
    Outcome::Failed(format!("{}: {}", done.status, done.stderr.trim()))
}

/// Runs a capture's command. None when it gave nothing, and why is in the
/// journal; a failure is also on screen, since the key did nothing visible.
async fn output(run: &Run, program: &str, args: &[&str]) -> Option<String> {
    let act = run.act;
    let done = detached::run(program, args, b"").await;
    match outcome(done, run.ended.load(Ordering::SeqCst)) {
        Outcome::Done(out) => Some(out),
        Outcome::Cancelled => {
            eprintln!("shot: {act:?}: cancelled");
            None
        }
        Outcome::Failed(why) => {
            eprintln!("shot: {act:?}: {program} failed, {why}");
            let body = escape(&why.chars().take(300).collect::<String>());
            notify(&["-a", "Screenshot", "-u", "critical", "-t", PREVIEW_TIMEOUT, "--", "Capture failed", &body]).await;
            None
        }
    }
}

async fn sh(run: &Run, script: &str, args: &[&str]) -> Option<String> {
    let mut all = vec!["-c", script, "sh"];
    all.extend_from_slice(args);
    output(run, "sh", &all).await
}

async fn capture(run: &Run, serial: u64) {
    let act = run.act;
    let dir = save_dir();
    let dir = dir.to_string_lossy();
    let fs = flashshot();
    let fs = fs.to_string_lossy();
    let is_lume_comp = lume_shell_core::hypr::is_lume_comp();
    match act {
        Act::Region => {
            let out = if is_lume_comp {
                // On lume-comp with mixed fractional scaling (e.g. 1.5x + 1.0x),
                // freeze all outputs first with `hyprpicker -r -z -q` (standard
                // ext-image-copy-capture + wlr-layer-shell), then select with
                // `slurp -d` and crop pixel-accurately via `grim -g`.
                sh(
                    run,
                    r#"mkdir -p "$1"
                       fpid=""
                       cleanup() { [ -n "$fpid" ] && kill "$fpid" 2>/dev/null || true; }
                       trap cleanup EXIT INT TERM
                       if command -v hyprpicker >/dev/null 2>&1; then
                           hyprpicker -r -z -q >/dev/null 2>&1 &
                           fpid=$!
                           sleep 0.12
                       fi
                       g=$(slurp -d) || exit $?
                       f="$1/$(date +%Y-%m-%d-%H%M%S).png"
                       grim -g "$g" "$f" || exit $?
                       cleanup
                       fpid=""
                       wl-copy --type image/png < "$f" >/dev/null 2>&1 || true
                       printf '%s\n' "$f""#,
                    &[&dir],
                )
                .await
            } else {
                output(run, &fs, &["-m", "region", "--silent", "-o", &dir]).await
            };
            report_image(act, out).await;
        }
        Act::Annotate => {
            let out = if is_lume_comp {
                let tmp = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into())
                    + &format!("/lume-shot-ann-{}-{serial}.png", std::process::id());
                let captured = sh(
                    run,
                    r#"fpid=""
                       cleanup() { [ -n "$fpid" ] && kill "$fpid" 2>/dev/null || true; }
                       trap cleanup EXIT INT TERM
                       if command -v hyprpicker >/dev/null 2>&1; then
                           hyprpicker -r -z -q >/dev/null 2>&1 &
                           fpid=$!
                           sleep 0.12
                       fi
                       g=$(slurp -d) || exit $?
                       grim -g "$g" "$1" || exit $?
                       cleanup
                       fpid=""
                       printf '%s\n' "$1""#,
                    &[&tmp],
                )
                .await;
                let res = if captured.is_some() {
                    output(run, &fs, &["-i", &tmp, "--silent", "-o", &dir]).await
                } else {
                    None
                };
                let _ = std::fs::remove_file(&tmp);
                res
            } else {
                output(run, &fs, &["-m", "region", "--edit", "--silent", "-o", &dir]).await
            };
            report_image(act, out).await;
        }
        Act::Clipboard => {
            // Shot.qml editClipboard() / screenshot.sh `paste`: the first image
            // type on the clipboard, any format made one PNG for the editor.
            let tmp = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into()) + &format!("/lume-shot-clip-{}-{serial}.png", std::process::id());
            let pasted = sh(
                run,
                r#"t=$(wl-paste --list-types 2>/dev/null | grep -m1 '^image/') || { echo none; exit 0; }
                   if [ "$t" = image/png ]; then timeout 10 wl-paste --type image/png >"$1"
                   else timeout 10 wl-paste --type "$t" | magick '-[0]' "png:$1"; fi
                   [ -s "$1" ]"#,
                &[&tmp],
            )
            .await;
            let Some(pasted) = pasted else {
                let _ = std::fs::remove_file(&tmp);
                return;
            };
            if pasted.trim() == "none" {
                eprintln!("shot: {act:?}: no image on the clipboard");
                notify(&["-a", "Screenshot", "-t", PREVIEW_TIMEOUT, "--", "No image on the clipboard"]).await;
                return;
            }
            let out = output(run, &fs, &["-i", &tmp, "--silent", "-o", &dir]).await;
            let _ = std::fs::remove_file(&tmp);
            report_image(act, out).await;
        }
        Act::Ocr => {
            // screenshot.sh `ocr`: grey, enlarged 2x, tesseract. (Shot.qml
            // enlarges 1x past scale 1.5; stage 2 knows the output's scale.)
            let text = sh(
                run,
                r#"fpid=""
                   cleanup() { [ -n "$fpid" ] && kill "$fpid" 2>/dev/null || true; }
                   trap cleanup EXIT INT TERM
                   if command -v hyprpicker >/dev/null 2>&1; then
                       hyprpicker -r -z -q >/dev/null 2>&1 &
                       fpid=$!
                       sleep 0.12
                   fi
                   g=$(slurp -d) || exit $?
                   grim -g "$g" - | magick - -colorspace Gray -resize 200% png:- | tesseract stdin stdout -l "$1""#,
                &[OCR_LANGS],
            )
            .await;
            let Some(text) = text else { return };
            let text = text.trim_end().to_string();
            if text.trim().is_empty() {
                notify(&["-a", "Screenshot", "-t", PREVIEW_TIMEOUT, "-h", "string:x-lume-shot:text", "--", "No text found"]).await;
                return;
            }
            let copied = copy_text(&text).await;
            let lines = text.lines().count();
            let summary = format!(
                "{} · {}",
                if copied { "Text copied" } else { "Text not copied" },
                if lines == 1 { "1 line".to_string() } else { format!("{lines} lines") }
            );
            let body = escape(&text.chars().take(2000).collect::<String>());
            let urgency = if copied { "normal" } else { "critical" };
            notify(&[
                "-a", "Screenshot", "-u", urgency, "-t", PREVIEW_TIMEOUT, "-h", "string:x-lume-shot:text", "--", &summary, &body,
            ])
            .await;
        }
        Act::Color => {
            // Do not pass `-q`: in hyprpicker 0.4.8, Debug::log(NONE, ...) returns
            // early when `quiet` is set, silencing the hex colour itself.
            let out = match outcome(detached::run("hyprpicker", &["-f", "hex", "-b"], b"").await, run.ended.load(Ordering::SeqCst)) {
                Outcome::Done(out) => out,
                // Its code for Esc is not a documented one: said, not shown.
                other => {
                    eprintln!("shot: {act:?}: no colour, {other:?}");
                    return;
                }
            };
            // Validated before it goes anywhere (ColorPicker.qml).
            let Some(hex) = parse_hex(&out) else {
                eprintln!("shot: {act:?}: hyprpicker gave {out:?}, not a colour");
                return;
            };
            let body = if copy_text(&hex).await { "Copied" } else { "Not copied" };
            let hint = format!("string:x-lume-color:{hex}");
            notify(&["-a", "Color Picker", "-e", "-t", "5000", "-h", &hint, "--", &hex, body]).await;
        }
    }
}

/// Shot.qml `report()` for an image: "Copied", the size, the file.
async fn report_image(act: Act, out: Option<String>) {
    let Some(out) = out else { return };
    // flashshot prints the saved path; nothing when its editor was closed.
    let Some(path) = out.lines().map(str::trim).find(|l| l.ends_with(".png")) else {
        eprintln!("shot: {act:?}: the editor was closed, nothing kept");
        return;
    };
    let body = match png_size(path) {
        Some((w, h)) => format!("{w} × {h}"),
        None => String::new(),
    };
    let image = format!("string:image-path:{path}");
    notify(&[
        "-a",
        "Screenshot",
        "-t",
        PREVIEW_TIMEOUT,
        "-h",
        "string:x-lume-shot:image",
        "-h",
        &image,
        "-h",
        "boolean:x-lume-shot-saved:true",
        "--",
        "Copied",
        &body,
    ])
    .await;
}

/// A PNG's size from its IHDR (the first 24 bytes).
fn png_size(path: &str) -> Option<(u32, u32)> {
    use std::io::Read;
    let mut head = [0u8; 24];
    std::fs::File::open(path).ok()?.read_exact(&mut head).ok()?;
    if &head[1..4] != b"PNG" {
        return None;
    }
    let w = u32::from_be_bytes(head[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(head[20..24].try_into().ok()?);
    Some((w, h))
}

async fn copy_text(text: &str) -> bool {
    match outcome(detached::run("wl-copy", &[], text.as_bytes()).await, false) {
        Outcome::Done(_) => true,
        other => {
            eprintln!("shot: wl-copy: {other:?}");
            false
        }
    }
}

async fn notify(args: &[&str]) {
    match detached::run("notify-send", args, b"").await {
        Ok(done) if done.status.success() => {}
        other => eprintln!("shot: notify-send: {other:?}"),
    }
}

/// Extracts the `#RRGGBB` colour from `hyprpicker` stdout, ignoring any
/// `[WARN]`/`[ERR]` log lines hyprpicker also writes to stdout when not `-q`.
fn parse_hex(out: &str) -> Option<String> {
    out.lines().rev().find_map(|line| {
        let hex = line.trim().to_ascii_uppercase();
        (hex.len() == 7 && hex.starts_with('#') && hex[1..].bytes().all(|b| b.is_ascii_hexdigit())).then_some(hex)
    })
}

/// The server takes markup in the body and notify-send reads backslash
/// escapes in it (Shot.qml `report()`).
fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;

    fn after(raw: i32, stderr: &str, ended: bool) -> Outcome {
        let status = std::process::ExitStatus::from_raw(raw);
        outcome(Ok(Finished { status, stdout: "/x/a.png\n".into(), stderr: stderr.into() }), ended)
    }

    /// What the installed flashshot says whatever went wrong in its selector.
    const WRAPPED: &str = "Error: error occurred in freeze callback\n";

    #[test]
    fn a_cancel_is_not_a_failure() {
        assert_eq!(after(0, "noise", false), Outcome::Done("/x/a.png\n".into()));
        // Esc in slurp.
        assert_eq!(after(1 << 8, &format!("selection cancelled\n{WRAPPED}"), false), Outcome::Cancelled);
        // The second press ended it.
        assert_eq!(after(1 << 8, WRAPPED, true), Outcome::Cancelled);
    }

    #[test]
    fn a_failure_keeps_its_code_and_stderr() {
        let Outcome::Failed(why) = after(1 << 8, WRAPPED, false) else { panic!() };
        assert!(why.contains("exit status: 1") && why.contains("freeze callback"), "{why}");
    }

    #[test]
    fn parse_hex_extracts_colour_even_with_logs() {
        assert_eq!(parse_hex("#1a2b3c\n").as_deref(), Some("#1A2B3C"));
        assert_eq!(parse_hex("[WARN] something\n#ff00aa\n").as_deref(), Some("#FF00AA"));
        assert_eq!(parse_hex(""), None);
        assert_eq!(parse_hex("[ERR] failed\n"), None);
    }
}
