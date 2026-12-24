//! Requests to a device that nobody on the way reads or makes up (`LMEX1`; `SealedRequests` in
//! the app).
//!
//! One handshake for each: `open` and `ready`, where the two sides prove the pair's key to each
//! other, then one `request` and one `response`, sealed. They travel as `bus` on a topic of
//! their own, which a relay of any age passes on. What does not prove itself is ignored rather
//! than answered or believed: only the clock ends a wait.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use lume_secure::pair::{Ends, Handshake, SealBox, Shown};
use lume_secure::{Ephemeral, random32};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::time::{Instant, timeout_at};

/// Of a command, and of what it says.
pub const MAX_TEXT: usize = 256 * 1024;
/// Of a sealed message: the text above with every byte of it escaped, and room to spare.
const MAX_BOX: usize = 6 * MAX_TEXT + 16 * 1024;
/// Without a `ready` nothing ran.
const READY: Duration = Duration::from_secs(10);
/// For the request to get there, for Shizuku to wake, and to spare. After these and its own
/// time a command can no longer begin.
const AROUND: Duration = Duration::from_secs(5 + 8 + 3);

type Id = [u8; 16];

/// Why there is no answer.
#[derive(Debug, PartialEq, Eq)]
pub struct Failed {
    /// The request went out: it may have run, and is not to be sent again.
    pub sent: bool,
    pub why: String,
}

/// The ones that wait, by their id.
#[derive(Clone, Default)]
pub struct Sealed {
    waiting: Arc<Mutex<HashMap<Id, mpsc::Sender<Value>>>>,
}

/// Its place among those that wait, for as long as it does.
struct Wait<'a> {
    of: &'a Sealed,
    id: Id,
    heard: mpsc::Receiver<Value>,
}

impl Drop for Wait<'_> {
    fn drop(&mut self) {
        self.of.lock().remove(&self.id);
    }
}

fn bytes<const N: usize>(v: &Value, name: &str) -> Option<[u8; N]> {
    let mut out = [0; N];
    hex::decode_to_slice(v[name].as_str()?, &mut out).ok()?;
    Some(out)
}

impl Sealed {
    fn lock(&self) -> MutexGuard<'_, HashMap<Id, mpsc::Sender<Value>>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What came on the topic. It is looked at by whoever waits for that id, if anyone does.
    pub fn heard(&self, payload: Value) {
        let Some(id) = bytes(&payload, "id") else {
            return;
        };
        if let Some(to) = self.lock().get(&id) {
            // Full of rubbish, it loses: whoever is on the way can lose them all anyway.
            let _ = to.try_send(payload);
        }
    }

    fn wait(&self, id: Id) -> Wait<'_> {
        let (tx, heard) = mpsc::channel(16);
        self.lock().insert(id, tx);
        Wait {
            of: self,
            id,
            heard,
        }
    }

    /// Asks the device for `request`, which it has `lasts` to do. `exec`: [`Use::Exec`]; `still`:
    /// that it is still the key, asked right before the request goes.
    ///
    /// The request goes once at most, whatever happens.
    ///
    /// [`Use::Exec`]: lume_secure::pair::Use::Exec
    pub async fn ask<S, F>(
        &self,
        ends: Ends<'_>,
        exec: [u8; 32],
        still: impl Fn() -> bool,
        send: S,
        request: &Value,
        lasts: Duration,
    ) -> Result<Value, Failed>
    where
        S: Fn(Value) -> F,
        F: Future<Output = Result<(), String>>,
    {
        let not_sent = |why: &str| Failed {
            sent: false,
            why: why.into(),
        };
        let random = |_| not_sent("no random numbers");
        let id: Id = random32().map_err(random)?[..16]
            .try_into()
            .expect("16 bytes");
        let ours = Ephemeral::new().map_err(random)?;
        let shown = Shown {
            point: ours.public,
            nonce: random32().map_err(random)?,
        };
        let shake = Handshake::new(exec, ends, id, &shown);
        let mut wait = self.wait(id);

        let open = json!({
            "k": "open", "id": hex::encode(id), "nonce": hex::encode(shown.nonce),
            "point": hex::encode(shown.point), "proof": hex::encode(shake.open_proof()),
        });
        send(open).await.map_err(|e| not_sent(&e))?;
        let until = Instant::now() + READY;
        let theirs = loop {
            let Ok(Some(m)) = timeout_at(until, wait.heard.recv()).await else {
                return Err(not_sent("the device did not prove the key"));
            };
            if let Some(theirs) = ready(&shake, &m) {
                break theirs;
            }
        };
        let boxes = ours
            .agree(&theirs.point)
            .map(|z| shake.boxes(&theirs, &z))
            .ok_or_else(|| not_sent("the device did not prove the key"))?;
        let (req, res) = boxes;
        let sealed = req
            .seal(request.to_string().as_bytes())
            .map_err(|_| not_sent("it could not be sealed"))?;
        if !still() {
            return Err(not_sent("the key changed meanwhile"));
        }
        let body = json!({ "k": "request", "id": hex::encode(id), "box": B64.encode(sealed) });
        // Not queued: nothing went. Queued, it is out of our hands.
        send(body).await.map_err(|e| not_sent(&e))?;

        let until = Instant::now() + AROUND + lasts;
        loop {
            let Ok(Some(m)) = timeout_at(until, wait.heard.recv()).await else {
                return Err(Failed {
                    sent: true,
                    why: "no answer from the device: it may have run".into(),
                });
            };
            if let Some(said) = answer(&res, &m) {
                return Ok(said);
            }
        }
    }
}

fn ready(shake: &Handshake, m: &Value) -> Option<Shown> {
    if m["k"] != "ready" {
        return None;
    }
    let theirs = Shown {
        point: bytes(m, "point")?,
        nonce: bytes(m, "nonce")?,
    };
    let proof: [u8; 32] = bytes(m, "proof")?;
    shake.verify_ready_proof(&theirs, &proof).then_some(theirs)
}

fn answer(res: &SealBox, m: &Value) -> Option<Value> {
    if m["k"] != "response" {
        return None;
    }
    let sealed = m["box"].as_str().filter(|b| b.len() <= MAX_BOX / 3 * 4)?;
    serde_json::from_slice(&res.open(B64.decode(sealed).ok()?)?).ok()
}

#[cfg(test)]
mod tests {
    use lume_secure::pair::{PairKey, Use};

    use super::*;

    const ENDS: Ends = Ends {
        pc: "gr08",
        device: "s22",
    };

    fn key(n: u8) -> [u8; 32] {
        PairKey::from_bytes([n; 32]).for_use(Use::Exec)
    }

    /// The device, and whoever is on the way.
    #[derive(Clone)]
    struct Way {
        pc: Sealed,
        state: Arc<Mutex<State>>,
        exec: [u8; 32],
        before: fn(&Value) -> Vec<Value>,
        silent_at: &'static str,
    }

    #[derive(Default)]
    struct State {
        open: HashMap<String, (SealBox, Option<SealBox>)>,
        asked: Vec<Value>,
        seen: Vec<Value>,
    }

    fn way(exec: [u8; 32]) -> Way {
        Way {
            pc: Sealed::default(),
            state: Arc::default(),
            exec,
            before: |_| Vec::new(),
            silent_at: "",
        }
    }

    impl Way {
        fn device(&self, m: &Value) -> Option<Value> {
            let id: Id = bytes(m, "id")?;
            let name = m["id"].as_str()?.to_string();
            let mut s = self.state.lock().unwrap();
            s.seen.push(m.clone());
            match m["k"].as_str()? {
                "open" => {
                    let pc = Shown {
                        point: bytes(m, "point")?,
                        nonce: bytes(m, "nonce")?,
                    };
                    let shake = Handshake::new(self.exec, ENDS, id, &pc);
                    let proof: [u8; 32] = bytes(m, "proof")?;
                    if !shake.verify_open_proof(&proof) {
                        return None;
                    }
                    let e = Ephemeral::new().unwrap();
                    let mine = Shown {
                        point: e.public,
                        nonce: [4; 32],
                    };
                    let (req, res) = shake.boxes(&mine, &e.agree(&pc.point)?);
                    s.open.insert(name, (req, Some(res)));
                    Some(json!({
                        "k": "ready", "id": m["id"], "nonce": hex::encode(mine.nonce),
                        "point": hex::encode(mine.point), "proof": hex::encode(shake.ready_proof(&mine)),
                    }))
                }
                "request" => {
                    let (req, res) = s.open.get_mut(&name)?;
                    let plain = req.open(B64.decode(m["box"].as_str()?).unwrap())?;
                    let asked: Value = serde_json::from_slice(&plain).unwrap();
                    let said = json!({ "ok": true, "stdout": asked["command"] });
                    let sealed = res.take()?.seal(said.to_string().as_bytes()).unwrap();
                    s.asked.push(asked);
                    Some(json!({ "k": "response", "id": m["id"], "box": B64.encode(sealed) }))
                }
                _ => None,
            }
        }

        async fn ask(&self, still: impl Fn() -> bool) -> Result<Value, Failed> {
            let send = |m: Value| async move {
                let said = self.device(&m);
                if m["k"] == self.silent_at {
                    return Ok(());
                }
                for lie in (self.before)(&m) {
                    self.pc.heard(lie);
                }
                if let Some(said) = said {
                    self.pc.heard(said);
                }
                Ok(())
            };
            let request = json!({ "type": "exec", "command": "id" });
            let lasts = Duration::from_secs(2);
            self.pc
                .ask(ENDS, key(7), still, send, &request, lasts)
                .await
        }

        fn asked(&self) -> usize {
            self.state.lock().unwrap().asked.len()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn it_goes_and_comes_back_and_nobody_on_the_way_reads_it() {
        let w = way(key(7));
        assert_eq!(w.ask(|| true).await.unwrap()["stdout"], "id");
        assert_eq!(w.asked(), 1);
        for m in &w.state.lock().unwrap().seen {
            assert!(!m.to_string().contains("exec") && !m.to_string().contains("command"));
        }
        assert!(w.pc.lock().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn many_at_once_get_each_their_own() {
        let w = way(key(7));
        let all = (0..16).map(|_| w.ask(|| true));
        for r in futures_util::future::join_all(all).await {
            assert_eq!(r.unwrap()["ok"], true);
        }
        assert_eq!(w.asked(), 16);
    }

    #[tokio::test(start_paused = true)]
    async fn without_the_same_key_nothing_goes_but_the_open() {
        let w = way(key(8));
        let t0 = Instant::now();
        assert!(!w.ask(|| true).await.unwrap_err().sent);
        assert_eq!(t0.elapsed(), READY);
        assert_eq!(w.state.lock().unwrap().seen.len(), 1);

        let w = way(key(7));
        assert!(!w.ask(|| false).await.unwrap_err().sent);
        assert_eq!(w.asked(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn an_answer_that_does_not_come_is_not_asked_for_again() {
        let mut w = way(key(7));
        w.silent_at = "request";
        let t0 = Instant::now();
        assert!(w.ask(|| true).await.unwrap_err().sent);
        assert_eq!(t0.elapsed(), Duration::from_secs(5 + 8 + 3 + 2));
        assert_eq!(w.asked(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn what_does_not_prove_itself_neither_answers_nor_ends_it() {
        let mut w = way(key(7));
        w.before = |m| {
            let id = &m["id"];
            let rubbish = B64.encode([9; 64]);
            vec![
                json!({ "k": "ready", "id": id, "nonce": hex::encode([1; 32]),
                    "point": m["point"], "proof": hex::encode([1; 32]) }),
                json!({ "k": "ready", "id": id }),
                json!({ "k": "response", "id": id, "ok": false, "error": "refused" }),
                json!({ "k": "response", "id": id, "box": rubbish }),
                json!({ "k": "no", "id": id }),
                json!({ "id": 3 }),
                json!("x"),
                m.clone(),
            ]
        };
        assert_eq!(w.ask(|| true).await.unwrap()["stdout"], "id");
        assert_eq!(w.asked(), 1);
    }
}
