//! Agreeing with a device on its own key, over the cable (`LMKP1`; `PairExchange` in the app).
//!
//! This side asks everything, through the app's provider that only adb reaches. The key itself
//! is never sent: both make it, and the person compares six digits on the two screens. Nothing
//! is written before both said yes. Then the key waits in the file as pending, the device proves
//! that it kept it, and only that makes it the key. Dropped halfway, the next start goes on
//! from there.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use lume_protocol::LocalResponse;
use lume_secure::pair::{self, Ends, PairKey, Shown, Side, Use};
use lume_secure::{Ephemeral, random32};
use lume_universal::{adb, peers};
use serde_json::json;
use tokio::sync::mpsc;
use tokio::time::Instant;
use tracing::{info, warn};

use crate::pair_keys::{Keyed, PairKeys, Standing};

const APP: &str = "com.lume.connect";
/// For one question to the app.
const WAIT: Duration = Duration::from_secs(10);
/// From the first question to the last yes, as in the app.
const LASTS: Duration = Duration::from_secs(120);
const POLL: Duration = Duration::from_millis(500);

/// What the app says: "r" is "ok", or why not.
pub type Answer = BTreeMap<String, String>;

/// The app at the other end of the cable.
pub trait Phone: Send + Sync + 'static {
    /// `None`: no answer, the cable may be out.
    fn ask(
        &self,
        what: &'static str,
        with: &[(&'static str, &[u8])],
    ) -> impl Future<Output = Option<Answer>> + Send;
    /// Puts the app's question on its screen.
    fn show(&self) -> impl Future<Output = ()> + Send;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Starting,
    Compare,
    WaitingPhone,
    Finishing,
    Done,
    Cancelled,
    Expired,
    Different,
    /// The device has a key that is not from here.
    UnknownKey,
    /// Dropped after this side wrote the key down: starting again goes on from there.
    Unfinished,
    Failed,
}

impl Phase {
    fn name(self) -> &'static str {
        match self {
            Phase::Starting => "starting",
            Phase::Compare => "compare",
            Phase::WaitingPhone => "waiting_phone",
            Phase::Finishing => "finishing",
            Phase::Done => "done",
            Phase::Cancelled => "cancelled",
            Phase::Expired => "expired",
            Phase::Different => "different",
            Phase::UnknownKey => "unknown_key",
            Phase::Unfinished => "unfinished",
            Phase::Failed => "failed",
        }
    }

    fn running(self) -> bool {
        matches!(
            self,
            Phase::Starting | Phase::Compare | Phase::WaitingPhone | Phase::Finishing
        )
    }
}

/// What the person says on this side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Said {
    Same,
    Different,
    Cancel,
}

struct Run {
    phase: Phase,
    code: String,
    until: Instant,
    error: &'static str,
    /// Of [`Phase::Different`], that the device closed too; of any other end, that nothing changed.
    sure: bool,
    said: mpsc::UnboundedSender<Said>,
}

/// Whether the device has a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Proof {
    Proven,
    /// It has none.
    NoKey,
    Another,
    NotKept,
    /// Both said the same code, and the keys differ. It closed.
    Wrong,
    /// No answer, or one that proves nothing.
    Nothing,
}

/// Why nothing began, for who asked.
type Refused = (&'static str, &'static str);

#[derive(Clone)]
pub struct Pairing {
    /// This computer's id in the pairing.
    pc: Arc<str>,
    keys: Arc<PairKeys>,
    /// The last of each device, over or not.
    runs: Arc<Mutex<HashMap<String, Run>>>,
}

fn is(a: &Answer, r: &str) -> bool {
    a.get("r").is_some_and(|x| x == r)
}

fn bytes<const N: usize>(a: &Answer, name: &str) -> Option<[u8; N]> {
    hex::decode(a.get(name)?).ok()?.try_into().ok()
}

impl Pairing {
    pub fn new(pc: &str, keys: Arc<PairKeys>) -> Self {
        Self {
            pc: pc.into(),
            keys,
            runs: Arc::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Run>> {
        self.runs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set(&self, device: &str, phase: Phase, error: &'static str) {
        let nothing_written = matches!(phase, Phase::Cancelled | Phase::Expired | Phase::Failed);
        self.set_sure(device, phase, error, nothing_written);
    }

    fn set_sure(&self, device: &str, phase: Phase, error: &'static str, sure: bool) {
        if let Some(r) = self.lock().get_mut(device) {
            r.phase = phase;
            r.sure = sure;
            r.error = error;
        }
        if !phase.running() {
            info!(
                device,
                phase = phase.name(),
                error,
                "pairing over the cable"
            );
        }
    }

    /// Finds `device` on the cable and begins, or goes on from where the last one dropped.
    pub async fn start(&self, device: &str) -> LocalResponse {
        match find(device).await {
            Ok(phone) => self.start_with(device, phone).await,
            Err((code, why)) => LocalResponse::refuse(code, why),
        }
    }

    async fn start_with<P: Phone>(&self, device: &str, phone: P) -> LocalResponse {
        let (tx, rx) = mpsc::unbounded_channel();
        {
            let mut runs = self.lock();
            if runs.get(device).is_some_and(|r| r.phase.running()) {
                return LocalResponse::refuse("busy", "it is being agreed already");
            }
            let run = Run {
                phase: Phase::Starting,
                code: String::new(),
                until: Instant::now() + LASTS,
                error: "",
                sure: false,
                said: tx,
            };
            runs.insert(device.to_string(), run);
        }
        match self.begin(device, &phone).await {
            Ok(Some(ours)) => {
                let (me, device) = (self.clone(), device.to_string());
                tokio::spawn(async move { me.agree(&device, &phone, ours, rx).await });
                LocalResponse::ok(json!({}))
            }
            // Over already: the status tells how.
            Ok(None) => LocalResponse::ok(json!({})),
            Err(no) => {
                self.lock().remove(device);
                no
            }
        }
    }

    /// Up to the device's part of the exchange. `None`: it ended without one.
    async fn begin<P: Phone>(
        &self,
        device: &str,
        phone: &P,
    ) -> Result<Option<Ours>, LocalResponse> {
        let no = |(code, why): Refused| LocalResponse::refuse(code, why);
        const GONE: Refused = ("no_cable", "the device stopped answering on the cable");
        let state = phone.ask("state", &[]).await.ok_or_else(|| no(GONE))?;
        let replace = state.get("replace").is_some_and(|r| r == "true");
        let unknown = async || {
            self.set(device, Phase::UnknownKey, "");
            phone.show().await;
        };

        if let Some(k) = self.keys.pending(device) {
            self.set(device, Phase::Finishing, "");
            match self.prove(device, phone, &k.key).await {
                Proof::Proven => {
                    self.promote(device, &k);
                    return Ok(None);
                }
                Proof::Another if !replace => {
                    unknown().await;
                    return Ok(None);
                }
                // It never kept it.
                Proof::NoKey | Proof::NotKept | Proof::Another => {
                    if self.keys.drop_pending(device).is_err() {
                        return Err(no(DISK));
                    }
                    self.set(device, Phase::Starting, "");
                }
                Proof::Wrong => {
                    let kept = self.close(device);
                    self.set_sure(device, Phase::Different, kept, true);
                    return Ok(None);
                }
                Proof::Nothing => return Err(no(GONE)),
            }
        }
        if state.get("standing").is_some_and(|s| s == "keyed") && !replace {
            let proven = match self.keys.current(device) {
                Some(k) => self.prove(device, phone, &k.key).await,
                None => Proof::Another,
            };
            return match proven {
                Proof::Proven => Err(no((
                    "already_has_key",
                    "this computer and the device have a key already",
                ))),
                Proof::Nothing => Err(no(GONE)),
                _ => {
                    unknown().await;
                    Ok(None)
                }
            };
        }

        let ours = Ours::new().map_err(|_| no(("failed", "no random numbers")))?;
        let ends = Ends {
            pc: &self.pc,
            device,
        };
        let committed = pair::commitment(ends, &ours.shown);
        let said = phone
            .ask(
                "begin",
                &[("pc", self.pc.as_bytes()), ("commitment", &committed)],
            )
            .await
            .ok_or_else(|| no(GONE))?;
        match said.get("r").map(String::as_str) {
            Some("ok") => {}
            Some("busy") => return Err(no(("busy", "the device is agreeing on a key already"))),
            Some("locked") => return Err(no(("locked", "unlock the device first"))),
            Some("no_cable") => return Err(no(GONE)),
            Some("wait") => {
                let seconds: u64 = said
                    .get("seconds")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(5);
                let mut r = no(("wait", "too soon after the last one"));
                r.data = Some(json!({ "seconds": seconds }));
                return Err(r);
            }
            Some("already_has_key") => {
                unknown().await;
                return Ok(None);
            }
            _ => return Err(no(("failed", "the app did not take it"))),
        }
        let (Some(point), Some(nonce)) = (bytes(&said, "point"), bytes(&said, "nonce")) else {
            return Err(no(("failed", "the app answered something else")));
        };
        Ok(Some(Ours {
            committed,
            theirs: Some(Shown { point, nonce }),
            ..ours
        }))
    }

    /// From there to both answers, and the proof.
    async fn agree<P: Phone>(
        &self,
        device: &str,
        phone: &P,
        ours: Ours,
        mut said: mpsc::UnboundedReceiver<Said>,
    ) {
        let ends = Ends {
            pc: &self.pc,
            device,
        };
        let theirs = ours.theirs.expect("begun");
        let made = ours
            .ephemeral
            .agree(&theirs.point)
            .and_then(|z| pair::agreed(ends, &ours.committed, &theirs, &ours.shown, &z));
        let Some((key, code)) = made else {
            phone.ask("cancel", &[]).await;
            return self.set(device, Phase::Failed, "the device showed no key");
        };
        phone.show().await;
        let shown = phone
            .ask(
                "reveal",
                &[("point", &ours.shown.point), ("nonce", &ours.shown.nonce)],
            )
            .await;
        if !shown.is_some_and(|a| is(&a, "ok")) {
            return self.set(device, Phase::Failed, "the device did not go on");
        }
        let until = {
            let mut runs = self.lock();
            let Some(r) = runs.get_mut(device) else {
                return;
            };
            r.code = code;
            r.phase = Phase::Compare;
            r.until
        };

        let (mut here, mut there, mut silent) = (false, false, 0);
        let (end, why) = loop {
            if here && there {
                break (Phase::Finishing, "");
            }
            tokio::select! {
                biased;
                s = said.recv() => match s {
                    Some(Said::Same) => {
                        here = true;
                        self.set(device, Phase::WaitingPhone, "");
                        continue;
                    }
                    Some(Said::Different) => return self.different(device, phone).await,
                    Some(Said::Cancel) | None => break (Phase::Cancelled, ""),
                },
                () = tokio::time::sleep_until(until) => break (Phase::Expired, ""),
                () = tokio::time::sleep(POLL) => {}
            }
            let Some(now) = phone.ask("poll", &[]).await.filter(|a| is(a, "ok")) else {
                silent += 1;
                if silent < 3 {
                    continue;
                }
                break (Phase::Failed, "the cable came out");
            };
            silent = 0;
            match now.get("phase").map(String::as_str) {
                Some("compare") => {}
                Some("confirmed") => there = true,
                Some("cancelled") => break (Phase::Cancelled, ""),
                Some("expired") => break (Phase::Expired, ""),
                Some("different") => {
                    let kept = self.close(device);
                    return self.set_sure(device, Phase::Different, kept, true);
                }
                _ => break (Phase::Failed, "the device gave up"),
            }
        };
        match self.leave(device, &mut said, end, why) {
            Some(Said::Different) => return self.different(device, phone).await,
            Some(Said::Cancel) if end == Phase::Finishing => {
                self.set(device, Phase::Cancelled, "");
                phone.ask("cancel", &[]).await;
                return;
            }
            _ if end != Phase::Finishing => {
                phone.ask("cancel", &[]).await;
                return;
            }
            _ => {}
        }

        let id = match random32() {
            Ok(r) => r[..8].try_into().expect("8 bytes"),
            Err(_) => return self.set(device, Phase::Failed, "no random numbers"),
        };
        let k = Keyed { id, key };
        if let Err(e) = self.keys.agree(device, k.clone()) {
            warn!(device, error = %e, "its key was not written");
            self.set(device, Phase::Failed, DISK.1);
            phone.ask("cancel", &[]).await;
            return;
        }
        match self.prove(device, phone, &k.key).await {
            Proof::Proven => self.promote(device, &k),
            // It may have it, or not: asked again at the next start.
            Proof::Nothing => self.set(device, Phase::Unfinished, "the cable came out"),
            // Somebody may be in the middle, whatever the two screens showed.
            Proof::Wrong => {
                let kept = self.close(device);
                self.set_sure(device, Phase::Different, kept, true);
            }
            p @ (Proof::NoKey | Proof::Another | Proof::NotKept) => {
                match self.keys.drop_pending(device) {
                    // Without one it had not begun to write; else what it had may be gone.
                    Ok(()) => self.set_sure(
                        device,
                        Phase::Failed,
                        "the device did not keep the key",
                        p == Proof::NoKey,
                    ),
                    Err(_) => self.set(device, Phase::Unfinished, DISK.1),
                }
            }
        }
    }

    fn promote(&self, device: &str, k: &Keyed) {
        match self.keys.promote(device, &k.id) {
            Ok(()) => self.set(device, Phase::Done, ""),
            Err(e) => {
                warn!(device, error = %e, "its key stays pending");
                self.set(device, Phase::Unfinished, DISK.1);
            }
        }
    }

    /// Out of the comparison. What the person said meanwhile was taken with an "ok", and counts
    /// before any `end`; from here on it is refused.
    fn leave(
        &self,
        device: &str,
        said: &mut mpsc::UnboundedReceiver<Said>,
        end: Phase,
        why: &'static str,
    ) -> Option<Said> {
        // The one that `answer` and `cancel` send under.
        let mut runs = self.lock();
        let mut last = None;
        while let Ok(s) = said.try_recv() {
            if last != Some(Said::Different) {
                last = Some(s);
            }
        }
        if let Some(r) = runs.get_mut(device) {
            let taken = last == Some(Said::Different)
                || (last == Some(Said::Cancel) && end == Phase::Finishing);
            r.phase = if taken { Phase::Finishing } else { end };
            r.error = why;
            r.sure = r.phase != Phase::Finishing;
        }
        last
    }

    /// The person said here that the codes differ. This side first: the device may be out of reach.
    async fn different<P: Phone>(&self, device: &str, phone: &P) {
        let kept = self.close(device);
        let there = phone
            .ask("different", &[])
            .await
            .is_some_and(|a| is(&a, "ok"));
        self.set_sure(device, Phase::Different, kept, there);
    }

    /// Somebody may be in the middle: nothing goes to the device any more. What to tell.
    fn close(&self, device: &str) -> &'static str {
        let (_, kept) = self.keys.close(device);
        match kept {
            Ok(()) => "",
            Err(e) => {
                warn!(device, error = %e, "closed only until lumed starts again");
                DISK.1
            }
        }
    }

    /// This side proves `key` to the device, and the device back.
    async fn prove<P: Phone>(&self, device: &str, phone: &P, key: &PairKey) -> Proof {
        let why = |a: &Answer| match a.get("r").map(String::as_str) {
            Some("no_key") => Proof::NoKey,
            Some("other_key") => Proof::Another,
            Some("not_kept") => Proof::NotKept,
            Some("bad_proof") => Proof::Wrong,
            _ => Proof::Nothing,
        };
        let mut tries = 0;
        let said = loop {
            let Some(said) = phone.ask("challenge", &[]).await else {
                return Proof::Nothing;
            };
            // Its Keystore did not answer. If it never does the key is lost with it.
            if !is(&said, "not_now") {
                break said;
            }
            tries += 1;
            if tries == 3 {
                return Proof::NoKey;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        };
        let (Some(theirs), Ok(ours)) = (
            bytes(&said, "challenge").filter(|_| is(&said, "ok")),
            random32(),
        ) else {
            return why(&said);
        };
        let ends = Ends {
            pc: &self.pc,
            device,
        };
        let prove = key.for_use(Use::Prove);
        let proof = pair::proof(&prove, Side::Pc, ends, &theirs, &ours);
        let with: &[(&'static str, &[u8])] = &[
            ("pc", self.pc.as_bytes()),
            ("challenge", &ours),
            ("proof", &proof),
        ];
        let Some(said) = phone.ask("prove", with).await else {
            return Proof::Nothing;
        };
        if !is(&said, "ok") {
            return why(&said);
        }
        let back: Option<[u8; 32]> = bytes(&said, "proof");
        match back {
            Some(b) if pair::verify_proof(&prove, Side::Device, ends, &theirs, &ours, &b) => {
                Proof::Proven
            }
            _ => Proof::Nothing,
        }
    }

    /// How the last one goes or went. It stays until the next start.
    pub fn status(&self, device: &str) -> LocalResponse {
        let runs = self.lock();
        let Some(r) = runs.get(device) else {
            // Before this lumed started, perhaps.
            let phase = if self.keys.pending(device).is_some() {
                "unfinished"
            } else {
                "idle"
            };
            return LocalResponse::ok(json!({ "phase": phase }));
        };
        let mut data = json!({ "phase": r.phase.name() });
        if matches!(r.phase, Phase::Compare | Phase::WaitingPhone) {
            data["code"] = json!(r.code);
            data["seconds_left"] =
                json!(r.until.saturating_duration_since(Instant::now()).as_secs());
        }
        match r.phase {
            Phase::Different => data["phone_closed"] = json!(r.sure),
            Phase::Cancelled | Phase::Expired | Phase::Failed | Phase::Unfinished => {
                data["unchanged"] = json!(r.sure)
            }
            _ => {}
        }
        if !r.error.is_empty() {
            data["error"] = json!(r.error);
        }
        LocalResponse::ok(data)
    }

    /// `code`: the one the person was looking at. A late click must not answer for another.
    pub fn answer(&self, device: &str, code: &str, same: bool) -> LocalResponse {
        let runs = self.lock();
        let r = runs.get(device).filter(|r| {
            let asked = r.phase == Phase::Compare || (r.phase == Phase::WaitingPhone && !same);
            asked && r.code == code
        });
        match r.map(|r| r.said.send(if same { Said::Same } else { Said::Different })) {
            Some(Ok(())) => LocalResponse::ok(json!({})),
            _ => LocalResponse::refuse("stale", "that code is not being compared any more"),
        }
    }

    pub fn cancel(&self, device: &str) -> LocalResponse {
        let runs = self.lock();
        let r = runs
            .get(device)
            .filter(|r| r.phase.running() && r.phase != Phase::Finishing);
        match r.map(|r| r.said.send(Said::Cancel)) {
            Some(Ok(())) => LocalResponse::ok(json!({})),
            _ => LocalResponse::refuse("stale", "there is nothing to cancel"),
        }
    }

    /// While the key is being agreed no command goes to `device`.
    pub fn running(&self, device: &str) -> bool {
        self.lock().get(device).is_some_and(|r| r.phase.running())
    }
}

const DISK: Refused = ("failed", "the key could not be written on this computer");

struct Ours {
    ephemeral: Ephemeral,
    shown: Shown,
    committed: [u8; 32],
    theirs: Option<Shown>,
}

impl Ours {
    fn new() -> std::io::Result<Self> {
        let ephemeral = Ephemeral::new()?;
        let shown = Shown {
            point: ephemeral.public,
            nonce: random32()?,
        };
        Ok(Self {
            ephemeral,
            shown,
            committed: [0; 32],
            theirs: None,
        })
    }
}

/// The app of one device on the cable.
struct Cable {
    serial: String,
}

impl Cable {
    async fn shell(&self, args: &[String]) -> Option<String> {
        let mut cmd = tokio::process::Command::new(adb::adb());
        cmd.args(["-s", &self.serial, "shell"]).args(args);
        cmd.stdin(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let out = tokio::time::timeout(WAIT, cmd.output()).await.ok()?.ok()?;
        Some(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

/// `Result: Bundle[{r=ok, phase=compare}]`. Nothing in it but hex, numbers and names.
fn parse_bundle(out: &str) -> Option<Answer> {
    let inside = out.split_once("Result: Bundle[{")?.1.split_once("}]")?.0;
    let all: Answer = inside
        .split(", ")
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| (k.into(), v.into()))
        .collect();
    all.contains_key("r").then_some(all)
}

impl Phone for Cable {
    async fn ask(&self, what: &'static str, with: &[(&'static str, &[u8])]) -> Option<Answer> {
        // Public values only: another app could read a command line.
        let mut args: Vec<String> = [
            "content",
            "call",
            "--uri",
            &format!("content://{APP}.pair"),
            "--method",
            what,
        ]
        .map(String::from)
        .into();
        for (name, value) in with {
            args.extend(["--extra".into(), format!("{name}:s:{}", hex::encode(value))]);
        }
        let said = parse_bundle(&self.shell(&args).await?);
        // The question and the refusal: neither says anything of the key.
        match said.as_ref().and_then(|a| a.get("r")) {
            Some(r) if r == "ok" => {}
            r => info!(
                what,
                refused = r.map_or("no answer", String::as_str),
                "pairing over the cable"
            ),
        }
        said
    }

    async fn show(&self) {
        let screen = format!("{APP}/.pair.PairActivity");
        self.shell(&["am", "start", "-n", &screen].map(String::from))
            .await;
    }
}

/// The device that says it is `device`, on USB; never one on the network.
async fn find(device: &str) -> Result<Cable, Refused> {
    let mut cmd = tokio::process::Command::new(adb::adb());
    cmd.args(["devices", "-l"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let list = match tokio::time::timeout(WAIT, cmd.output()).await {
        Ok(Ok(out)) => adb::parse_devices(&String::from_utf8_lossy(&out.stdout)),
        _ => return Err(("no_cable", "adb does not answer")),
    };
    let (mut found, mut old) = (Vec::new(), false);
    for d in list {
        let phone = Cable { serial: d.serial };
        match phone.ask("state", &[]).await {
            Some(a) => {
                if a.get("id")
                    .and_then(|i| hex::decode(i).ok())
                    .is_some_and(|i| i == device.as_bytes())
                {
                    found.push(phone);
                }
            }
            None => old |= peers::ask_app(&phone.serial).await.as_deref() == Some(device),
        }
    }
    match (found.len(), old) {
        (1, _) => Ok(found.remove(0)),
        (0, true) => Err((
            "old_app",
            "the app on the device is from before the keys: update it",
        )),
        (0, false) => Err(("no_cable", "the device is not on the USB cable")),
        _ => Err((
            "many_devices",
            "two devices on the cable say they are this one: leave one",
        )),
    }
}

impl PairKeys {
    /// The key in use with `device`.
    fn current(&self, device: &str) -> Option<Keyed> {
        (self.standing(device) == Standing::Keyed).then(|| self.key(device))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The app, as far as the computer sees it. Clones are the same device.
    #[derive(Clone, Default)]
    struct Fake(Arc<Mutex<App>>);

    #[derive(Default)]
    struct App {
        phase: &'static str,
        kept: Option<[u8; 32]>,
        replace: bool,
        locked: bool,
        /// Takes this long to say how it goes.
        slow: Duration,
        /// So many times its Keystore does not answer.
        mute: u32,
        run: Option<(Vec<u8>, [u8; 32], Shown, Option<Ephemeral>)>,
        made: Option<(PairKey, String)>,
        challenge: [u8; 32],
        /// Does this one and answers no more.
        dies_at: &'static str,
        dead: bool,
        /// What it says to the proof, instead of looking at it.
        proves: &'static str,
        shown: u32,
        asked: Vec<&'static str>,
    }

    const PC: &str = "gr08";
    const ENDS: Ends = Ends {
        pc: PC,
        device: "s22",
    };

    fn say(pairs: &[(&str, String)]) -> Option<Answer> {
        let mut a: Answer = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect();
        a.entry("r".into()).or_insert("ok".into());
        Some(a)
    }

    fn no(r: &str) -> Option<Answer> {
        say(&[("r", r.into())])
    }

    impl App {
        fn ask(&mut self, what: &str, with: &[(&str, &[u8])]) -> Option<Answer> {
            let get = |n: &str| {
                with.iter()
                    .find(|(k, _)| *k == n)
                    .map(|(_, v)| v.to_vec())
                    .unwrap()
            };
            match what {
                "state" => {
                    let standing = if self.kept.is_some() { "keyed" } else { "old" };
                    say(&[
                        ("standing", standing.into()),
                        ("replace", self.replace.to_string()),
                    ])
                }
                "begin" if self.locked => no("locked"),
                "begin" if self.kept.is_some() && !self.replace => no("already_has_key"),
                "begin" => {
                    let e = Ephemeral::new().unwrap();
                    let mine = Shown {
                        point: e.public,
                        nonce: [3; 32],
                    };
                    self.run = Some((
                        get("pc"),
                        get("commitment").try_into().unwrap(),
                        mine,
                        Some(e),
                    ));
                    self.phase = "begun";
                    say(&[
                        ("point", hex::encode(mine.point)),
                        ("nonce", hex::encode(mine.nonce)),
                    ])
                }
                "reveal" => {
                    let (_, committed, mine, e) = self.run.as_mut().unwrap();
                    let pc = Shown {
                        point: get("point").try_into().unwrap(),
                        nonce: get("nonce").try_into().unwrap(),
                    };
                    let z = e.take().unwrap().agree(&pc.point).unwrap();
                    self.made = Some(pair::agreed(ENDS, committed, mine, &pc, &z).unwrap());
                    self.phase = "compare";
                    say(&[])
                }
                "poll" => say(&[("phase", self.phase.into())]),
                "cancel" | "different" => {
                    self.phase = if what == "cancel" {
                        "cancelled"
                    } else {
                        "different"
                    };
                    say(&[])
                }
                "challenge" if self.mute > 0 => {
                    self.mute -= 1;
                    no("not_now")
                }
                "challenge" if self.phase != "confirmed" && self.kept.is_none() => no("no_key"),
                "challenge" => {
                    self.challenge = random32().unwrap();
                    say(&[("challenge", hex::encode(self.challenge))])
                }
                "prove" if !self.proves.is_empty() => no(self.proves),
                "prove" => {
                    let new = (self.phase == "confirmed")
                        .then(|| self.made.as_ref().unwrap().0.to_bytes());
                    let key = new.or(self.kept).unwrap();
                    let prove = PairKey::from_bytes(key).for_use(Use::Prove);
                    let theirs: [u8; 32] = get("challenge").try_into().unwrap();
                    if !pair::verify_proof(
                        &prove,
                        Side::Pc,
                        ENDS,
                        &self.challenge,
                        &theirs,
                        &get("proof"),
                    ) {
                        return no("other_key");
                    }
                    self.kept = Some(key);
                    self.phase = "kept";
                    let back = pair::proof(&prove, Side::Device, ENDS, &self.challenge, &theirs);
                    say(&[("proof", hex::encode(back))])
                }
                _ => no("unknown"),
            }
        }
    }

    impl Phone for Fake {
        async fn ask(&self, what: &'static str, with: &[(&'static str, &[u8])]) -> Option<Answer> {
            let slow = self.0.lock().unwrap().slow;
            if what == "poll" {
                tokio::time::sleep(slow).await;
            }
            let mut a = self.0.lock().unwrap();
            if a.dead {
                return None;
            }
            a.asked.push(what);
            let said = a.ask(what, with);
            a.dead = a.dies_at == what;
            if a.dead { None } else { said }
        }

        async fn show(&self) {
            self.0.lock().unwrap().shown += 1;
        }
    }

    struct Bench {
        dir: std::path::PathBuf,
        keys: Arc<PairKeys>,
        p: Pairing,
        phone: Fake,
    }

    impl Drop for Bench {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    impl Bench {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("lume-pairing-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("settings.json"), r#"{"phone_device_id":"s22"}"#).unwrap();
            crate::pair_keys::migrate_legacy(&dir.join("keys/k.json"), &dir.join("settings.json"))
                .unwrap();
            let keys = Arc::new(PairKeys::open(dir.join("keys/k.json")));
            let phone = Fake(Arc::new(Mutex::new(App {
                phase: "nothing",
                ..App::default()
            })));
            Self {
                p: Pairing::new(PC, keys.clone()),
                dir,
                keys,
                phone,
            }
        }

        /// `lumed` starts again; what it had in memory is gone.
        fn restart(&mut self) {
            self.keys = Arc::new(PairKeys::open(self.dir.join("keys/k.json")));
            self.p = Pairing::new(PC, self.keys.clone());
        }

        fn app(&self) -> MutexGuard<'_, App> {
            self.phone.0.lock().unwrap()
        }

        async fn start(&self) -> LocalResponse {
            self.p.start_with("s22", self.phone.clone()).await
        }

        fn status(&self) -> serde_json::Value {
            self.p.status("s22").data.unwrap()
        }

        async fn until(&self, phase: &str) {
            for _ in 0..600 {
                if self.status()["phase"] == phase {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            panic!("{phase} never came: {}", self.status());
        }

        /// Up to the code on both screens.
        async fn compare(&self) -> String {
            assert!(self.start().await.ok);
            self.until("compare").await;
            let code = self.status()["code"].as_str().unwrap().to_string();
            assert_eq!(
                code,
                self.app().made.as_ref().unwrap().1,
                "the same on both"
            );
            code
        }

        async fn pair(&self) {
            let code = self.compare().await;
            self.app().phase = "confirmed";
            assert!(self.p.answer("s22", &code, true).ok);
            self.until("done").await;
        }

        fn standing(&self) -> Standing {
            self.keys.standing("s22")
        }

        fn same_key(&self) -> bool {
            self.keys.current("s22").map(|k| k.key.to_bytes()) == self.app().kept
        }
    }

    #[tokio::test(start_paused = true)]
    async fn both_yeses_make_the_key_and_nothing_before_them() {
        for here_first in [true, false] {
            let b = Bench::new();
            assert_eq!(b.status()["phase"], "idle");
            let code = b.compare().await;
            assert!(b.p.running("s22") && b.app().shown == 1);
            assert_eq!(b.start().await.code.as_deref(), Some("busy"));
            if here_first {
                assert!(b.p.answer("s22", &code, true).ok);
                b.until("waiting_phone").await;
                assert!(b.status()["seconds_left"].as_u64().unwrap() <= 120);
            } else {
                b.app().phase = "confirmed";
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
            assert_eq!(b.standing(), Standing::Old);
            assert!(b.keys.pending("s22").is_none() && b.app().kept.is_none());
            if here_first {
                b.app().phase = "confirmed";
            } else {
                assert!(b.p.answer("s22", &code, true).ok);
            }
            b.until("done").await;
            assert_eq!(b.standing(), Standing::Keyed);
            assert!(b.same_key() && !b.p.running("s22"));
            assert!(b.status().get("code").is_none());
            assert_eq!(b.start().await.code.as_deref(), Some("already_has_key"));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_late_click_answers_for_no_other_exchange() {
        let b = Bench::new();
        let first = b.compare().await;
        assert!(b.p.cancel("s22").ok);
        b.until("cancelled").await;
        assert_eq!(b.app().phase, "cancelled");
        assert_eq!(
            b.p.answer("s22", &first, true).code.as_deref(),
            Some("stale")
        );
        let second = b.compare().await;
        if first != second {
            assert_eq!(
                b.p.answer("s22", &first, true).code.as_deref(),
                Some("stale")
            );
            assert_eq!(
                b.p.answer("s22", &first, false).code.as_deref(),
                Some("stale")
            );
        }
        assert_eq!(b.status()["phase"], "compare");
        assert_eq!(b.standing(), Standing::Old);
    }

    #[tokio::test(start_paused = true)]
    async fn a_proof_that_is_wrong_after_both_yeses_closes_and_one_not_kept_does_not() {
        for (says, phase, standing) in [
            ("bad_proof", "different", Standing::Closed),
            ("not_kept", "failed", Standing::Old),
        ] {
            // At once, and at the next start after the cable came out.
            for later in [false, true] {
                let mut b = Bench::new();
                let code = b.compare().await;
                b.app().phase = "confirmed";
                if later {
                    b.app().dies_at = "prove";
                } else {
                    b.app().proves = says;
                }
                assert!(b.p.answer("s22", &code, true).ok);
                if later {
                    b.until("unfinished").await;
                    b.restart();
                    let mut app = b.app();
                    (app.dead, app.dies_at, app.proves) = (false, "", says);
                    (app.phase, app.kept) = ("confirmed", None);
                    drop(app);
                    assert!(b.start().await.ok);
                    if says == "not_kept" {
                        // It never kept it, and another begins.
                        b.until("compare").await;
                        assert_eq!(b.standing(), standing);
                        continue;
                    }
                }
                b.until(phase).await;
                assert_eq!(b.standing(), standing, "{says}");
                assert!(b.keys.pending("s22").is_none());
                if says == "bad_proof" {
                    assert_eq!(b.status()["phone_closed"], true);
                }
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn different_codes_on_either_screen_close_both() {
        for here in [true, false] {
            let b = Bench::new();
            let code = b.compare().await;
            if here {
                assert!(b.p.answer("s22", &code, false).ok);
            } else {
                b.app().phase = "different";
            }
            b.until("different").await;
            tokio::time::sleep(Duration::from_secs(1)).await;
            assert_eq!(b.app().phase, "different");
            assert_eq!(b.standing(), Standing::Closed);
            assert_eq!(b.status()["phone_closed"], true);
        }
        // Out of reach: this side is closed, and does not say the other is.
        let b = Bench::new();
        let code = b.compare().await;
        b.app().dead = true;
        assert!(b.p.answer("s22", &code, false).ok);
        b.until("different").await;
        assert_eq!(b.status()["phone_closed"], false);
        assert_eq!(b.standing(), Standing::Closed);
    }

    /// Said while the device was being asked, and answered with an "ok".
    #[tokio::test(start_paused = true)]
    async fn what_is_said_last_is_never_lost() {
        for (then, phase) in [
            ("confirmed", "different"),
            ("cancelled", "different"),
            ("confirmed", "cancelled"),
        ] {
            let b = Bench::new();
            let code = b.compare().await;
            b.app().slow = Duration::from_secs(5);
            assert!(b.p.answer("s22", &code, true).ok);
            tokio::time::sleep(Duration::from_secs(12)).await;
            b.app().phase = then;
            // Asked now, and its answer is that one.
            let said = if phase == "different" {
                b.p.answer("s22", &code, false)
            } else {
                b.p.cancel("s22")
            };
            assert!(said.ok);
            b.until(phase).await;
            tokio::time::sleep(Duration::from_secs(20)).await;
            assert_eq!(b.status()["phase"], phase);
            assert!(b.app().kept.is_none() && b.keys.pending("s22").is_none());
            assert_eq!(
                b.standing(),
                if phase == "different" {
                    Standing::Closed
                } else {
                    Standing::Old
                }
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn without_both_yeses_it_ends_as_it_began() {
        let b = Bench::new();
        let code = b.compare().await;
        assert!(b.p.answer("s22", &code, true).ok);
        b.until("expired").await;
        assert_eq!(b.standing(), Standing::Old);
        for (phase, then) in [
            ("cancelled", "cancelled"),
            ("expired", "expired"),
            ("nothing", "failed"),
        ] {
            b.compare().await;
            b.app().phase = phase;
            b.until(then).await;
            assert_eq!(b.standing(), Standing::Old);
            assert_eq!(b.status()["unchanged"], true);
        }
        b.compare().await;
        b.app().dead = true;
        b.until("failed").await;
        assert_eq!(b.standing(), Standing::Old);
        assert!(b.keys.pending("s22").is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn dropped_halfway_it_goes_on_from_there() {
        // Before the device kept it, and after.
        for (at, kept) in [("challenge", false), ("prove", true)] {
            for restart in [true, false] {
                let mut b = Bench::new();
                let code = b.compare().await;
                {
                    let mut a = b.app();
                    a.phase = "confirmed";
                    a.dies_at = at;
                }
                assert!(b.p.answer("s22", &code, true).ok);
                b.until("unfinished").await;
                assert_eq!(b.status()["unchanged"], false);
                assert_eq!(
                    b.standing(),
                    Standing::Closed,
                    "nothing goes in the open to one that may have the key"
                );
                assert_eq!(b.app().kept.is_some(), kept);
                if restart {
                    b.restart();
                    assert_eq!(b.status()["phase"], "unfinished");
                }
                assert_eq!(
                    b.start().await.code.as_deref(),
                    Some("no_cable"),
                    "still out"
                );
                {
                    let mut a = b.app();
                    (a.dies_at, a.dead) = ("", false);
                    // The app forgot what was not kept.
                    if !kept {
                        a.phase = "expired";
                    }
                }
                if kept {
                    assert!(b.start().await.ok);
                    assert_eq!(b.status()["phase"], "done", "no other code");
                } else {
                    b.pair().await;
                }
                assert_eq!(b.standing(), Standing::Keyed);
                assert!(b.same_key());
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_key_from_elsewhere_is_never_taken_over() {
        let b = Bench::new();
        b.app().kept = Some([9; 32]);
        assert!(b.start().await.ok);
        assert_eq!(b.status()["phase"], "unknown_key");
        assert_eq!(b.app().shown, 1);
        assert!(!b.app().asked.contains(&"begin"));
        assert_eq!(b.standing(), Standing::Old);
        // Only when the person let it, on the device.
        b.app().replace = true;
        b.pair().await;
        assert!(b.same_key());
        // The same when this side has one, and the device another.
        b.app().replace = false;
        b.app().kept = Some([9; 32]);
        assert!(b.start().await.ok);
        assert_eq!(b.status()["phase"], "unknown_key");
        assert_eq!(b.standing(), Standing::Keyed);
    }

    #[tokio::test(start_paused = true)]
    async fn a_keystore_that_does_not_answer_loses_no_key() {
        let b = Bench::new();
        b.pair().await;
        let k = b.keys.current("s22").unwrap();
        b.keys.agree("s22", k).unwrap();
        b.app().mute = 2;
        assert!(b.start().await.ok);
        assert_eq!(b.status()["phase"], "done");
        assert!(b.same_key());
    }

    #[tokio::test(start_paused = true)]
    async fn a_locked_device_begins_nothing() {
        let b = Bench::new();
        b.app().locked = true;
        assert_eq!(b.start().await.code.as_deref(), Some("locked"));
        assert_eq!(b.status()["phase"], "idle");
        assert_eq!(b.p.cancel("s22").code.as_deref(), Some("stale"));
    }

    #[test]
    fn what_adb_prints_is_read() {
        let a = parse_bundle("Result: Bundle[{r=ok, phase=compare, seconds=7}]\n").unwrap();
        assert_eq!(
            (a["r"].as_str(), a["phase"].as_str(), a["seconds"].as_str()),
            ("ok", "compare", "7")
        );
        for out in [
            "",
            "Result: null\n",
            "Error while accessing provider:com.lume.connect.pair",
            "Result: Bundle[{x=1}]",
        ] {
            assert_eq!(parse_bundle(out), None, "{out}");
        }
    }
}
