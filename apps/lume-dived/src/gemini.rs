// SPDX-License-Identifier: GPL-3.0-or-later
//! Gemini over its API, with the key of the user: one question, one answer.
//!
//! The model gets no tool. It answers in a fixed JSON shape, and what is done with the answer is up
//! to the caller, who gets it whole or not at all. Google is told not to keep the question
//! (`store: false`; it would for 55 days), and a question that does not say so is not sent.
//!
//! Dropping the future of `ask` closes the connection, so a stop reaches the service at once.

use std::time::{Duration, Instant};

use futures_util::StreamExt;
use lume_dive_core::Secret;
use lume_dive_core::gemini::GeminiModel;
use reqwest::header::{HeaderMap, HeaderValue};
use reqwest::{Client, RequestBuilder, Response, StatusCode, redirect};
use serde_json::{Value, json};

use crate::gemini_key::NoKey;

/// The one address questions go to. No setting and no variable changes it.
const SERVICE: &str = "https://generativelanguage.googleapis.com";
const QUESTION: &str = "/v1beta/interactions";
/// The version of the API this was written for.
const REVISION: (&str, &str) = ("api-revision", "2026-05-20");
const KEY_HEADER: &str = "x-goog-api-key";

const CONNECT_LIMIT: Duration = Duration::from_secs(5);
/// Before the one other try of a question that never got an answer.
const PAUSE: Duration = Duration::from_millis(300);
/// How long the end of a finished answer may take; read to the end, the connection stays open.
const TAIL_LIMIT: Duration = Duration::from_millis(200);
/// No plan is this long: what is, is not a plan.
const LONGEST_ANSWER: usize = 1 << 20;
/// At the finest resolution there is; Dive asks for the usual one, 1,120.
const MOST_FOR_A_PICTURE: u64 = 2_240;
const LONGEST_ERROR: usize = 64 << 10;

impl Took {
    /// Tokens it can have taken: what Google told, and the most of what it never did.
    pub fn most(&self) -> u64 {
        [self.tokens, self.untold_most].iter().map(|t| t.sent + t.answer + t.thought).sum()
    }

    fn sent(&mut self, most: Tokens) {
        self.sends += 1;
        self.untold += 1;
        self.untold_most.add(most);
    }

    fn told(&mut self, most: Tokens, tokens: Tokens) {
        self.untold -= 1;
        self.untold_most.sent -= most.sent;
        self.untold_most.answer -= most.answer;
        self.tokens.add(tokens);
    }
}

pub struct Picture<'a> {
    pub mime: &'a str,
    pub base64: &'a str,
}

pub struct Question<'a> {
    pub model: GeminiModel,
    /// Rules that stay the same from one question to the next.
    pub rules: &'a str,
    pub text: &'a str,
    pub picture: Option<Picture<'a>>,
    /// JSON Schema of the answer.
    pub shape: &'a Value,
    /// Most tokens of thought and answer together: this is what bounds the cost.
    pub most_tokens: u32,
}

impl Question<'_> {
    /// No answer to this can cost more: a token is at least one byte of text, and the thought is
    /// inside `most_tokens`.
    pub fn most(&self) -> Tokens {
        let text = self.rules.len() + self.text.len() + self.shape.to_string().len();
        let picture = if self.picture.is_some() { MOST_FOR_A_PICTURE } else { 0 };
        Tokens { sent: text as u64 + picture, answer: u64::from(self.most_tokens), ..Tokens::default() }
    }

    fn body(&self) -> Value {
        let mut input = Vec::new();
        if let Some(picture) = &self.picture {
            input.push(json!({ "type": "image", "mime_type": picture.mime, "data": picture.base64 }));
        }
        input.push(json!({ "type": "text", "text": self.text }));
        json!({
            "model": self.model.id,
            "store": false,
            "stream": true,
            // Each question has a new picture, so next to nothing would be read back, and from
            // 2027-01-12 on a write costs a quarter more than the tokens themselves.
            "cache_control": "off",
            "system_instruction": self.rules,
            "input": input,
            "generation_config": {
                "thinking_level": self.model.effort.name(),
                "thinking_summaries": "none",
                "max_output_tokens": self.most_tokens,
            },
            "response_format": { "type": "text", "mime_type": "application/json", "schema": self.shape },
        })
    }
}

/// What Google counted, and charges for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tokens {
    /// All that was sent, with what came from its cache.
    pub sent: u64,
    pub cached: u64,
    pub answer: u64,
    pub thought: u64,
}

impl Tokens {
    pub fn twice(self) -> Self {
        let mut all = self;
        all.add(self);
        all
    }

    fn add(&mut self, more: Self) {
        self.sent += more.sent;
        self.cached += more.cached;
        self.answer += more.answer;
        self.thought += more.thought;
    }
}

/// What one question took. It is written as it happens, so it also holds for a question that failed,
/// and for one that a stop dropped half way.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Took {
    pub sends: u32,
    /// Sends that Google began to answer.
    pub begun: u32,
    /// Sends whose tokens Google never told. It may charge them all the same.
    pub untold: u32,
    /// The most those can have taken.
    pub untold_most: Tokens,
    /// What Google told.
    pub tokens: Tokens,
    /// From the first send to the first words, another try included.
    pub first_piece: Option<Duration>,
    /// The model that answered, when it is not the one that was asked.
    pub instead: Option<&'static str>,
}

/// Why there is no answer. It carries nothing of what the service said, which may repeat what it was
/// sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    Key(NoKey),
    /// The limit the user set for the month, by Dive's own count.
    MonthSpent,
    /// Nobody knows what the month cost so far.
    CountLost,
    KeyRefused,
    NoCredit,
    Limit,
    NoNetwork,
    /// The service failed or hung up.
    Down,
    TooSlow,
    /// It thought or wrote past `most_tokens`.
    TooLong,
    /// The request took all the tokens one may (`gemini_fast.rs`).
    TooMuch,
    /// Google would not answer this.
    Withheld,
    UnknownModel,
    /// It did not take the question, or answered in a way this does not know.
    Misfit,
}

impl Fault {
    /// Every one, to find a fault again from its words.
    const ALL: [Self; 16] = [
        Self::Key(NoKey::Missing),
        Self::Key(NoKey::Unsafe),
        Self::Key(NoKey::Unreadable),
        Self::MonthSpent,
        Self::CountLost,
        Self::KeyRefused,
        Self::NoCredit,
        Self::Limit,
        Self::NoNetwork,
        Self::Down,
        Self::TooSlow,
        Self::TooLong,
        Self::TooMuch,
        Self::Withheld,
        Self::UnknownModel,
        Self::Misfit,
    ];

    /// What happened and what the user can do about it. All the words for the user are here.
    const fn words(self) -> (&'static str, &'static str) {
        match self {
            Self::Key(NoKey::Missing) => ("falta a chave do Gemini", "Cole-a nos ajustes do Dive."),
            Self::Key(NoKey::Unsafe) => ("a chave do Gemini está num arquivo aberto a outros", "Cole-a de novo nos ajustes do Dive."),
            Self::Key(NoKey::Unreadable) => ("não deu para ler a chave do Gemini", "Cole-a de novo nos ajustes do Dive."),
            Self::MonthSpent => ("o Gemini chegou ao teto de gasto do mês", "Mude o teto nos ajustes do Dive."),
            Self::CountLost => ("a conta de quanto o Gemini já gastou se perdeu", "Veja o gasto no Google AI Studio e recomece a conta nos ajustes do Dive."),
            Self::KeyRefused => ("o Google recusou a chave do Gemini", "Confira a chave nos ajustes do Dive."),
            Self::NoCredit => ("o Gemini está sem saldo ou sem cobrança ativa", "Veja a conta no Google AI Studio."),
            Self::Limit => ("o Gemini chegou ao limite de uso", "Espere um pouco e peça de novo."),
            Self::NoNetwork => ("não deu para falar com o Gemini", "Veja a internet."),
            Self::Down => ("o Gemini está fora do ar", "Peça de novo daqui a pouco."),
            Self::TooSlow => ("o Gemini demorou demais para responder", "Peça de novo."),
            Self::TooLong => ("a resposta do Gemini ficou longa demais", "Peça em partes menores."),
            Self::TooMuch => ("o pedido ficou longo demais", "Peça em partes menores."),
            Self::Withheld => ("o Gemini não quis responder a isso", "Peça de outro jeito."),
            Self::UnknownModel => ("o modelo escolhido do Gemini não existe", "Escolha outro nos ajustes do Dive."),
            Self::Misfit => ("o Gemini respondeu de um jeito que o Dive não entendeu", "Peça de novo."),
        }
    }

    /// Why, to go inside another sentence.
    pub const fn why(self) -> &'static str {
        self.words().0
    }

    /// The whole of it, when there is nothing else to tell.
    pub fn say(self) -> String {
        let (why, then) = self.words();
        let mut letters = why.chars();
        let first = letters.next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
        format!("{first}{}. {then}", letters.as_str())
    }

    /// The fault that `say` told, where only its words came through.
    pub fn told(words: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|fault| fault.say() == words)
    }

    /// Worth one more try, when nothing of the answer came: it may have been a passing thing.
    const fn may_pass(self) -> bool {
        matches!(self, Self::Down | Self::NoNetwork)
    }

    fn of(status: Option<StatusCode>, error: &Value) -> Self {
        let code = error["code"].as_str().unwrap_or_default();
        match code {
            "authentication" | "permission_denied" => return Self::KeyRefused,
            "payment_required" | "failed_precondition" => return Self::NoCredit,
            "rate_limit_exceeded" | "quota_exceeded" | "too_many_requests" => return Self::Limit,
            "model_not_found" => return Self::UnknownModel,
            "api_error" | "service_unavailable" => return Self::Down,
            "deadline_exceeded" | "gateway_timeout" => return Self::TooSlow,
            "safety" | "recitation" | "language" | "prohibited_content" | "spii" | "blocklist" | "content_blocked" => {
                return Self::Withheld;
            }
            _ => {}
        }
        // A key that never existed may come back as a bad request.
        if error["message"].as_str().is_some_and(|m| m.to_ascii_lowercase().contains("api key")) {
            return Self::KeyRefused;
        }
        match status.map(|s| s.as_u16()) {
            Some(401 | 403) => Self::KeyRefused,
            Some(402) => Self::NoCredit,
            Some(404) => Self::UnknownModel,
            Some(429) => Self::Limit,
            Some(408 | 504) => Self::TooSlow,
            Some(500..) => Self::Down,
            _ => Self::Misfit,
        }
    }

    fn of_transport(error: &reqwest::Error) -> Self {
        if error.is_timeout() && !error.is_connect() {
            Self::TooSlow
        } else if error.is_connect() {
            Self::NoNetwork
        } else {
            Self::Down
        }
    }
}

/// The way to the service. Clones share the open connection.
#[derive(Clone)]
pub struct Gemini {
    http: Client,
    service: String,
}

impl Gemini {
    pub fn new() -> Result<Self, Fault> {
        Self::to(SERVICE, Client::builder().https_only(true))
    }

    fn to(service: &str, client: reqwest::ClientBuilder) -> Result<Self, Fault> {
        let http = client
            // Followed, a redirect would take the key to another address.
            .redirect(redirect::Policy::none())
            .connect_timeout(CONNECT_LIMIT)
            .tcp_keepalive(Duration::from_secs(30))
            .build()
            .map_err(|_| Fault::NoNetwork)?;
        Ok(Self { http, service: service.into() })
    }

    /// The one way out of here. A test reaches only the service it brought.
    async fn go(&self, request: RequestBuilder) -> Result<Response, Fault> {
        if cfg!(test) && !self.service.starts_with("http://127.0.0.1:") {
            return Err(Fault::NoNetwork);
        }
        request.send().await.map_err(|e| Fault::of_transport(&e))
    }

    /// Opens the connection ahead of a question. No key and no question go with it, so it costs
    /// nothing and tells nothing.
    pub async fn warm(&self) {
        if let Ok(reply) = self.go(self.http.head(&self.service).timeout(CONNECT_LIMIT)).await {
            let _ = reply.bytes().await;
        }
    }

    /// Asks once, and once more if the service failed before a word of the answer came. Never past
    /// `limit`, both tries together. The answer is whole.
    pub async fn ask(
        &self,
        key: &Secret,
        question: &Question<'_>,
        limit: Duration,
        took: &mut Took,
    ) -> Result<String, Fault> {
        let (body, most) = (question.body(), question.most());
        let started = Instant::now();
        let asking = async {
            match self.once(key, &body, most, started, took).await {
                Err(fault) if took.first_piece.is_none() && fault.may_pass() => {}
                done => return done,
            }
            tokio::time::sleep(PAUSE).await;
            self.once(key, &body, most, started, took).await
        };
        tokio::time::timeout(limit, asking).await.unwrap_or(Err(Fault::TooSlow))
    }

    async fn once(
        &self,
        key: &Secret,
        body: &Value,
        most: Tokens,
        started: Instant,
        took: &mut Took,
    ) -> Result<String, Fault> {
        if body["store"] != json!(false) {
            return Err(Fault::Misfit);
        }
        let mut secret = HeaderValue::from_str(key.reveal()).map_err(|_| Fault::Key(NoKey::Unreadable))?;
        // Not shown when the request is printed.
        secret.set_sensitive(true);
        let mut headers = HeaderMap::new();
        headers.insert(KEY_HEADER, secret);
        headers.insert(REVISION.0, HeaderValue::from_static(REVISION.1));
        let post = self.http.post(format!("{}{QUESTION}", self.service));
        took.sent(most);
        let reply = match self.go(post.headers(headers).json(body)).await {
            Err(Fault::NoNetwork) => {
                // It never got there.
                took.told(most, Tokens::default());
                return Err(Fault::NoNetwork);
            }
            reply => reply?,
        };
        let status = reply.status();
        if status != StatusCode::OK {
            // Turned down at the door: no model saw it. A 408 may have been under way.
            if (300..500).contains(&status.as_u16()) && status != StatusCode::REQUEST_TIMEOUT {
                took.told(most, Tokens::default());
            }
            let said: Value = serde_json::from_slice(&start_of(reply).await).unwrap_or_default();
            return Err(Fault::of(Some(status), &said["error"]));
        }
        took.begun += 1;
        let mut read = Reading::default();
        let mut pieces = reply.bytes_stream();
        while let Some(piece) = pieces.next().await {
            let sound = read.take(&piece.map_err(|e| Fault::of_transport(&e))?);
            if !read.text.is_empty() {
                took.first_piece.get_or_insert_with(|| started.elapsed());
            }
            if let Some(said) = read.model.take() {
                took.instead = other_model(body["model"].as_str().unwrap_or_default(), &said);
            }
            // Also when it ended badly: an answer that was too long is the dearest of all.
            if let Some(tokens) = read.tokens.take() {
                took.told(most, tokens);
            }
            sound?;
            if read.done {
                let _ = tokio::time::timeout(TAIL_LIMIT, async { while let Some(Ok(_)) = pieces.next().await {} }).await;
                return Ok(read.text);
            }
        }
        // Cut off: half a plan is no plan.
        Err(Fault::Down)
    }
}

/// The start of a reply that is not an answer.
async fn start_of(reply: Response) -> Vec<u8> {
    let mut out = Vec::new();
    let mut pieces = reply.bytes_stream();
    while let Some(Ok(piece)) = pieces.next().await {
        out.extend_from_slice(&piece);
        if out.len() > LONGEST_ERROR {
            break;
        }
    }
    out
}

/// What Google calls a model this does not know. It has no price, so it counts as the dearest.
pub const UNKNOWN_MODEL: &str = "an unknown model";

/// The model that `said` names, when it is another one than `asked`. A date or a number after the name
/// is the same model; the name itself is never repeated, for it comes from outside.
fn other_model(asked: &str, said: &str) -> Option<&'static str> {
    let said = said.strip_prefix("models/").unwrap_or(said);
    let is = |id: &str| said.strip_prefix(id).is_some_and(|rest| rest.is_empty() || rest.starts_with('-') && rest.bytes().all(|b| b == b'-' || b.is_ascii_digit()));
    if is(asked) {
        return None;
    }
    Some(lume_dive_core::gemini::MODELS.into_iter().map(|(id, ..)| id).find(|id| is(id)).unwrap_or(UNKNOWN_MODEL))
}

/// An answer as it comes in, in server-sent events.
#[derive(Default)]
struct Reading {
    line: Vec<u8>,
    size: usize,
    text: String,
    tokens: Option<Tokens>,
    /// Who it says it is of.
    model: Option<String>,
    done: bool,
}

impl Reading {
    fn take(&mut self, piece: &[u8]) -> Result<(), Fault> {
        self.size += piece.len();
        if self.size > LONGEST_ANSWER {
            return Err(Fault::TooLong);
        }
        for byte in piece {
            if *byte != b'\n' {
                self.line.push(*byte);
                continue;
            }
            let line = std::mem::take(&mut self.line);
            if let Some(data) = line.strip_prefix(b"data:") {
                self.event(data)?;
            }
        }
        Ok(())
    }

    fn event(&mut self, data: &[u8]) -> Result<(), Fault> {
        if data.trim_ascii() == b"[DONE]" {
            return Ok(());
        }
        let event: Value = serde_json::from_slice(data).map_err(|_| Fault::Misfit)?;
        match event["event_type"].as_str().unwrap_or_default() {
            "step.delta" if event["delta"]["type"] == "text" => {
                self.text.push_str(event["delta"]["text"].as_str().unwrap_or_default());
            }
            "interaction.completed" => {
                let whole = &event["interaction"];
                self.model = whole["model"].as_str().map(str::to_string);
                let count = |name: &str| whole["usage"][name].as_u64();
                // Without the two that cost, nothing was told.
                if let (Some(sent), Some(answer)) = (count("total_input_tokens"), count("total_output_tokens")) {
                    let or_none = |name: &str| count(name).unwrap_or_default();
                    let (cached, thought) = (or_none("total_cached_tokens"), or_none("total_thought_tokens"));
                    self.tokens = Some(Tokens { sent, cached, answer, thought });
                }
                match whole["status"].as_str() {
                    Some("completed") => self.done = true,
                    Some("incomplete") => return Err(Fault::TooLong),
                    _ => return Err(Fault::Misfit),
                }
            }
            "error" => return Err(Fault::of(None, &event["error"])),
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    pub(crate) const KEY: &str = "canary-Zx81-not-a-real-key-55aa";
    const LIMIT: Duration = Duration::from_secs(5);

    /// What the service does with one question.
    #[derive(Clone)]
    pub(crate) enum Does {
        /// These bytes, each in a packet of its own, and the connection stays.
        Say(Vec<Vec<u8>>),
        Refuse(u16, String),
        /// Sends the start of an answer and hangs up.
        Cut(String),
        HangUp,
        Redirect(String),
        Nothing,
    }

    #[derive(Clone, Debug, Default)]
    pub(crate) struct Seen {
        pub(crate) head: String,
        pub(crate) body: String,
        connection: usize,
    }

    /// A service of lies on the loopback.
    pub(crate) struct FakeGemini {
        pub(crate) address: String,
        pub(crate) seen: Arc<Mutex<Vec<Seen>>>,
        closed: Arc<Mutex<usize>>,
    }

    async fn request(stream: &mut TcpStream) -> Option<(String, String)> {
        let mut bytes = Vec::new();
        let head_end = loop {
            if let Some(at) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                break at + 4;
            }
            if stream.read_buf(&mut bytes).await.ok()? == 0 {
                return None;
            }
        };
        let head = String::from_utf8(bytes[..head_end].to_vec()).unwrap();
        let length: usize = head
            .lines()
            .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|n| n.trim().parse().unwrap()))
            .unwrap_or(0);
        while bytes.len() < head_end + length {
            if stream.read_buf(&mut bytes).await.ok()? == 0 {
                return None;
            }
        }
        Some((head, String::from_utf8(bytes[head_end..].to_vec()).unwrap()))
    }

    const STREAM: &str = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n";

    fn chunk(data: &[u8]) -> Vec<u8> {
        [format!("{:x}\r\n", data.len()).as_bytes(), data, b"\r\n"].concat()
    }

    impl FakeGemini {
        pub(crate) async fn that(does: Vec<Does>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = format!("http://{}", listener.local_addr().unwrap());
            let (seen, closed) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(0)));
            let script = Arc::new(Mutex::new(VecDeque::from(does)));
            let (log, ends) = (Arc::clone(&seen), Arc::clone(&closed));
            tokio::spawn(async move {
                let mut connection = 0;
                while let Ok((mut stream, _)) = listener.accept().await {
                    connection += 1;
                    let (script, log, ends) = (Arc::clone(&script), Arc::clone(&log), Arc::clone(&ends));
                    tokio::spawn(async move {
                        while let Some((head, body)) = request(&mut stream).await {
                            let warming = head.starts_with("HEAD ");
                            log.lock().unwrap().push(Seen { head, body, connection });
                            if warming {
                                stream.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\n\r\n").await.unwrap();
                                continue;
                            }
                            let next = script.lock().unwrap().pop_front().expect("a question more than expected");
                            match next {
                                Does::Say(pieces) => {
                                    stream.write_all(STREAM.as_bytes()).await.unwrap();
                                    for piece in pieces {
                                        stream.write_all(&chunk(&piece)).await.unwrap();
                                        stream.flush().await.unwrap();
                                        tokio::time::sleep(Duration::from_millis(5)).await;
                                    }
                                    stream.write_all(b"0\r\n\r\n").await.unwrap();
                                }
                                Does::Refuse(status, body) => {
                                    let head = format!("HTTP/1.1 {status} No\r\ncontent-length: {}\r\n\r\n", body.len());
                                    stream.write_all(format!("{head}{body}").as_bytes()).await.unwrap();
                                }
                                Does::Cut(start) => {
                                    stream.write_all(STREAM.as_bytes()).await.unwrap();
                                    stream.write_all(&chunk(start.as_bytes())).await.unwrap();
                                    tokio::time::sleep(Duration::from_millis(50)).await;
                                    return;
                                }
                                Does::HangUp => return,
                                Does::Redirect(to) => {
                                    let head = format!("HTTP/1.1 307 Away\r\nlocation: {to}\r\ncontent-length: 0\r\n\r\n");
                                    stream.write_all(head.as_bytes()).await.unwrap();
                                }
                                Does::Nothing => {}
                            }
                        }
                        *ends.lock().unwrap() += 1;
                    });
                }
            });
            Self { address, seen, closed }
        }

        pub(crate) fn client(&self) -> Gemini {
            Gemini::to(&self.address, Client::builder().no_proxy()).unwrap()
        }

        /// Connections the other side closed.
        pub(crate) fn hung_up(&self) -> usize {
            *self.closed.lock().unwrap()
        }

        pub(crate) fn questions(&self) -> usize {
            self.seen.lock().unwrap().iter().filter(|s| s.head.starts_with("POST ")).count()
        }
    }

    fn data(event: &Value) -> String {
        format!("event: {}\ndata: {event}\n\n", event["event_type"].as_str().unwrap())
    }

    fn words(text: &str) -> String {
        data(&json!({ "index": 1, "delta": { "text": text, "type": "text" }, "event_type": "step.delta" }))
    }

    fn end(status: &str) -> String {
        let usage = json!({ "total_input_tokens": 3000, "total_cached_tokens": 1000, "total_output_tokens": 90, "total_thought_tokens": 245 });
        data(&json!({ "interaction": { "status": status, "usage": usage }, "event_type": "interaction.completed" })) + "event: done\ndata: [DONE]\n\n"
    }

    /// A whole answer that says `text`, as the documentation shows one.
    pub(crate) fn answer(text: &str) -> Does {
        let thought = json!({ "index": 0, "delta": { "signature": "c2ln", "type": "thought_signature" }, "event_type": "step.delta" });
        let start = json!({ "interaction": { "status": "in_progress" }, "event_type": "interaction.created" });
        Does::Say(vec![data(&start).into(), data(&thought).into(), words(text).into(), end("completed").into()])
    }

    /// An answer of `model` that took `sent` tokens to read.
    pub(crate) fn answer_of(text: &str, sent: u64, model: &str) -> Does {
        let whole = json!({ "interaction": { "status": "completed", "model": model, "usage": { "total_input_tokens": sent, "total_output_tokens": 0 } }, "event_type": "interaction.completed" });
        Does::Say(vec![words(text).into(), data(&whole).into()])
    }

    fn refusal(status: u16, code: &str) -> Does {
        // a service that repeats the key it was sent
        Does::Refuse(status, json!({ "error": { "code": code, "message": format!("no: {KEY}") } }).to_string())
    }

    const COUNTED: Tokens = Tokens { sent: 3000, cached: 1000, answer: 90, thought: 245 };

    async fn ask(client: &Gemini) -> Result<String, Fault> {
        ask_within(client, LIMIT, &mut Took::default()).await
    }

    async fn ask_and_tell(client: &Gemini) -> (Result<String, Fault>, Took) {
        let mut took = Took::default();
        (ask_within(client, LIMIT, &mut took).await, took)
    }

    async fn ask_within(client: &Gemini, limit: Duration, took: &mut Took) -> Result<String, Fault> {
        let shape = json!({ "type": "object", "properties": { "say": { "type": "string" } }, "required": ["say"] });
        let question = Question {
            model: lume_dive_core::gemini::FAST,
            rules: "the rules",
            text: "abre o site",
            picture: Some(Picture { mime: "image/jpeg", base64: "AAAA" }),
            shape: &shape,
            most_tokens: 4096,
        };
        client.ask(&Secret::new(KEY), &question, limit, took).await
    }

    #[tokio::test]
    async fn a_question_is_not_kept_and_the_key_is_only_in_its_header() {
        let fake = FakeGemini::that(vec![answer("{}")]).await;
        ask(&fake.client()).await.unwrap();
        let seen = fake.seen.lock().unwrap()[0].clone();
        assert!(seen.head.starts_with("POST /v1beta/interactions HTTP/1.1\r\n"), "{}", seen.head);
        assert_eq!(seen.head.matches(KEY).count(), 1);
        assert!(seen.head.contains(&format!("{KEY_HEADER}: {KEY}\r\n")) && !seen.body.contains(KEY));
        let body: Value = serde_json::from_str(&seen.body).unwrap();
        assert_eq!(body["store"], json!(false));
        assert_eq!(body["cache_control"], "off");
        assert_eq!(body["model"], "gemini-helium");
        assert_eq!(body["system_instruction"], "the rules");
        assert_eq!(body["input"][0], json!({ "type": "image", "mime_type": "image/jpeg", "data": "AAAA" }));
        assert_eq!(body["input"][1], json!({ "type": "text", "text": "abre o site" }));
        assert_eq!(body["generation_config"]["thinking_level"], "minimal");
        assert_eq!(body["generation_config"]["max_output_tokens"], 4096);
        assert_eq!(body["response_format"]["schema"]["required"], json!(["say"]));
        assert_eq!(body.get("tools"), None);
    }

    #[tokio::test]
    async fn a_question_google_could_keep_never_leaves() {
        let fake = FakeGemini::that(vec![]).await;
        for body in [json!({}), json!({ "store": true }), json!({ "store": null })] {
            let mut took = Took::default();
            let sent = fake.client().once(&Secret::new(KEY), &body, Tokens::default(), Instant::now(), &mut took).await;
            assert_eq!((sent, took), (Err(Fault::Misfit), Took::default()));
        }
        assert_eq!(fake.seen.lock().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn an_answer_in_pieces_comes_whole_with_its_tokens() {
        let whole = words("{\"say\":\"Pronto, já ") + &words("está aí\"}") + &end("completed");
        // cut anywhere, also inside a letter
        let fake = FakeGemini::that(vec![Does::Say(whole.as_bytes().chunks(7).map(<[u8]>::to_vec).collect())]).await;
        let (got, took) = ask_and_tell(&fake.client()).await;
        assert_eq!(got.unwrap(), "{\"say\":\"Pronto, já está aí\"}");
        assert_eq!((took.sends, took.begun, took.untold, took.tokens), (1, 1, 0, COUNTED));
        assert!(took.first_piece.unwrap() < LIMIT);
    }

    #[tokio::test]
    async fn the_connection_is_opened_ahead_and_used_again() {
        let fake = FakeGemini::that(vec![answer("a"), answer("b")]).await;
        let client = fake.client();
        client.warm().await;
        assert_eq!((ask(&client).await.unwrap(), ask(&client).await.unwrap()), ("a".into(), "b".into()));
        let seen = fake.seen.lock().unwrap();
        assert_eq!(seen.iter().map(|s| s.connection).collect::<Vec<_>>(), [1, 1, 1]);
        assert!(!seen[0].head.contains(KEY) && seen[0].body.is_empty(), "opening it says nothing");
    }

    #[tokio::test]
    async fn a_passing_failure_gets_one_more_try_and_no_other_does() {
        for bad in [refusal(503, "service_unavailable"), refusal(500, "api_error"), Does::HangUp] {
            let fake = FakeGemini::that(vec![bad.clone(), answer("ok")]).await;
            let (got, took) = ask_and_tell(&fake.client()).await;
            assert_eq!((got.as_deref(), took.sends, took.begun), (Ok("ok"), 2, 1));
            assert_eq!((took.untold, took.tokens), (1, COUNTED), "what the first one cost is not known");
            assert!(took.first_piece.unwrap() >= PAUSE, "counted from the first send");
            let fake = FakeGemini::that(vec![bad.clone(), bad]).await;
            let (got, took) = ask_and_tell(&fake.client()).await;
            assert_eq!((got, took.untold), (Err(Fault::Down), 2), "it may have worked on both");
            assert_eq!(fake.questions(), 2);
        }
        // Once there are words, asking again could give another plan.
        let fake = FakeGemini::that(vec![Does::Cut(words("{\"say"))]).await;
        assert_eq!(ask(&fake.client()).await, Err(Fault::Down));
        assert_eq!(fake.questions(), 1);
    }

    #[tokio::test]
    async fn every_refusal_has_its_words_and_none_repeats_the_key() {
        for (does, fault) in [
            (refusal(401, "authentication"), Fault::KeyRefused),
            (refusal(403, "permission_denied"), Fault::KeyRefused),
            (Does::Refuse(400, json!({ "error": { "code": "invalid_request", "message": "API key not valid." } }).to_string()), Fault::KeyRefused),
            (refusal(402, "payment_required"), Fault::NoCredit),
            (refusal(429, "quota_exceeded"), Fault::Limit),
            (refusal(429, "rate_limit_exceeded"), Fault::Limit),
            (refusal(404, "model_not_found"), Fault::UnknownModel),
            (refusal(400, "invalid_request"), Fault::Misfit),
            (Does::Refuse(429, "<html>".into()), Fault::Limit),
            (Does::Say(vec![data(&json!({ "error": { "code": "safety", "message": KEY }, "event_type": "error" })).into()]), Fault::Withheld),
            (Does::Say(vec![words("{").into(), end("incomplete").into()]), Fault::TooLong),
            (Does::Say(vec![b"data: no json\n".to_vec()]), Fault::Misfit),
        ] {
            let refused = matches!(does, Does::Refuse(..));
            let fake = FakeGemini::that(vec![does]).await;
            let (got, took) = ask_and_tell(&fake.client()).await;
            let got = got.unwrap_err();
            assert_eq!(got, fault);
            if refused {
                assert_eq!((took.sends, took.untold, took.most()), (1, 0, 0), "{fault:?} at the door costs nothing");
            }
            assert_eq!(fake.questions(), 1, "{fault:?} is not asked again");
            assert!(!format!("{got:?} {}", got.say()).contains(KEY));
            assert_eq!(Fault::told(&got.say()), Some(got));
        }
    }

    #[tokio::test]
    async fn what_a_bad_ending_cost_is_counted() {
        let fake = FakeGemini::that(vec![Does::Say(vec![words("{").into(), end("incomplete").into()])]).await;
        let (got, took) = ask_and_tell(&fake.client()).await;
        assert_eq!((got, took.untold, took.tokens), (Err(Fault::TooLong), 0, COUNTED));
        assert_eq!(took.untold_most, Tokens::default());
        let silent = data(&json!({ "interaction": { "status": "completed" }, "event_type": "interaction.completed" }));
        let fake = FakeGemini::that(vec![Does::Say(vec![words("{}").into(), silent.into()])]).await;
        let (got, took) = ask_and_tell(&fake.client()).await;
        assert_eq!((got.as_deref(), took.untold, took.tokens), (Ok("{}"), 1, Tokens::default()), "not told is not zero");
        let fake = FakeGemini::that(vec![Does::Nothing]).await;
        let mut took = Took::default();
        let _ = ask_within(&fake.client(), Duration::from_millis(200), &mut took).await;
        assert_eq!((took.sends, took.begun, took.untold), (1, 0, 1), "nor is one that was dropped");
        assert_eq!(took.untold_most.answer, 4096);
        assert!(took.untold_most.sent > MOST_FOR_A_PICTURE, "{took:?}");
    }

    #[tokio::test]
    async fn without_a_network_it_says_so() {
        let taken = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", taken.local_addr().unwrap());
        drop(taken);
        let client = Gemini::to(&address, Client::builder().no_proxy()).unwrap();
        let (got, took) = ask_and_tell(&client).await;
        assert_eq!((got, took.sends, took.untold), (Err(Fault::NoNetwork), 2, 0), "it cost nothing");
    }

    #[tokio::test]
    async fn a_redirect_does_not_take_the_key_elsewhere() {
        let other = FakeGemini::that(vec![]).await;
        let fake = FakeGemini::that(vec![Does::Redirect(format!("{}/x", other.address))]).await;
        assert_eq!(ask(&fake.client()).await, Err(Fault::Misfit));
        assert_eq!(other.seen.lock().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn a_service_that_says_nothing_is_left_in_time() {
        let fake = FakeGemini::that(vec![Does::Nothing]).await;
        let started = Instant::now();
        let limit = Duration::from_millis(200);
        assert_eq!(ask_within(&fake.client(), limit, &mut Took::default()).await, Err(Fault::TooSlow));
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[tokio::test]
    async fn letting_go_of_a_question_closes_the_connection() {
        let fake = FakeGemini::that(vec![Does::Nothing]).await;
        let client = fake.client();
        let asking = tokio::spawn(async move { ask(&client).await });
        for _ in 0..200 {
            if fake.questions() == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!((fake.questions(), *fake.closed.lock().unwrap()), (1, 0));
        asking.abort();
        for _ in 0..200 {
            if *fake.closed.lock().unwrap() == 1 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("the service still has the question");
    }

    #[test]
    fn another_model_is_noticed_and_a_version_of_the_same_is_not() {
        for same in ["gemini-helium", "gemini-helium-001", "gemini-helium-12-2026", "models/gemini-helium", "models/gemini-helium-001"] {
            assert_eq!(other_model("gemini-helium", same), None, "{same}");
        }
        assert_eq!(other_model("gemini-helium", "gemini-3.5-flash-lite"), Some("gemini-3.5-flash-lite"));
        for carbon in ["gemini-4-carbon-002", "models/gemini-4-carbon"] {
            assert_eq!(other_model("gemini-4-neon", carbon), Some("gemini-4-carbon"));
        }
        for strange in ["models/", "models/models/gemini-helium", "gemini-helium-lite", "gemini-9", "", KEY] {
            assert_eq!(other_model("gemini-helium", strange), Some(UNKNOWN_MODEL), "{strange}");
        }
    }

    #[test]
    fn the_user_reads_what_is_missing_and_what_to_do() {
        assert_eq!(Fault::Key(NoKey::Missing).say(), "Falta a chave do Gemini. Cole-a nos ajustes do Dive.");
        assert_eq!(Fault::KeyRefused.say(), "O Google recusou a chave do Gemini. Confira a chave nos ajustes do Dive.");
        let all: std::collections::HashSet<String> = Fault::ALL.into_iter().map(Fault::say).collect();
        assert_eq!(all.len(), Fault::ALL.len(), "each has its own words");
    }

    #[tokio::test]
    async fn questions_go_to_google_and_never_from_a_test() {
        let real = Gemini::new().unwrap();
        assert_eq!(real.service, "https://generativelanguage.googleapis.com");
        assert_eq!(ask(&real).await, Err(Fault::NoNetwork));
    }
}
