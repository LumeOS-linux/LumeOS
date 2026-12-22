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
const LONGEST_ERROR: usize = 64 << 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effort {
    Minimal,
    Low,
    Medium,
}

impl Effort {
    const fn name(self) -> &'static str {
        match self {
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
        }
    }
}

pub struct Picture<'a> {
    pub mime: &'a str,
    pub base64: &'a str,
}

pub struct Question<'a> {
    pub model: &'a str,
    pub effort: Effort,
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
    fn body(&self) -> Value {
        let mut input = Vec::new();
        if let Some(picture) = &self.picture {
            input.push(json!({ "type": "image", "mime_type": picture.mime, "data": picture.base64 }));
        }
        input.push(json!({ "type": "text", "text": self.text }));
        json!({
            "model": self.model,
            "store": false,
            "stream": true,
            "system_instruction": self.rules,
            "input": input,
            "generation_config": {
                "thinking_level": self.effort.name(),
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

#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    pub text: String,
    pub tokens: Tokens,
    /// From the first send to the first words, another try included.
    pub first_piece: Duration,
    pub tries: u32,
}

/// Why there is no answer. It carries nothing of what the service said, which may repeat what it was
/// sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    Key(NoKey),
    KeyRefused,
    NoCredit,
    Limit,
    NoNetwork,
    /// The service failed or hung up.
    Down,
    TooSlow,
    /// It thought or wrote past `most_tokens`.
    TooLong,
    /// Google would not answer this.
    Withheld,
    UnknownModel,
    /// It did not take the question, or answered in a way this does not know.
    Misfit,
}

impl Fault {
    /// For the user, in the HUD.
    pub const fn say(self) -> &'static str {
        match self {
            Self::Key(NoKey::Missing) => "Falta a chave do Gemini. Cole nos ajustes do Dive.",
            Self::Key(NoKey::Unsafe) => "A chave do Gemini está num arquivo aberto a outros. Cole de novo nos ajustes.",
            Self::Key(NoKey::Unreadable) => "Não consegui ler a chave do Gemini. Cole de novo nos ajustes.",
            Self::KeyRefused => "O Google recusou a chave do Gemini.",
            Self::NoCredit => "O Gemini está sem saldo ou sem cobrança ativa.",
            Self::Limit => "O Gemini chegou ao limite de uso.",
            Self::NoNetwork => "Não consegui falar com o Gemini. Veja a internet.",
            Self::Down => "O Gemini está fora do ar.",
            Self::TooSlow => "O Gemini demorou demais para responder.",
            Self::TooLong => "A resposta do Gemini ficou longa demais.",
            Self::Withheld => "O Gemini não quis responder a isso.",
            Self::UnknownModel => "O Google não tem esse modelo do Gemini.",
            Self::Misfit => "O Gemini respondeu de um jeito que não entendi.",
        }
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
    /// `limit`, both tries together.
    pub async fn ask(&self, key: &Secret, question: &Question<'_>, limit: Duration) -> Result<Answer, Fault> {
        let body = question.body();
        let started = Instant::now();
        let asking = async {
            let mut tries = 1;
            loop {
                let mut spoke = None;
                match self.once(key, &body, started, &mut spoke).await {
                    Ok((text, tokens)) => {
                        let first_piece = spoke.unwrap_or_else(|| started.elapsed());
                        return Ok(Answer { text, tokens, first_piece, tries });
                    }
                    Err(fault) if tries == 1 && spoke.is_none() && fault.may_pass() => {
                        tries += 1;
                        tokio::time::sleep(PAUSE).await;
                    }
                    Err(fault) => return Err(fault),
                }
            }
        };
        tokio::time::timeout(limit, asking).await.unwrap_or(Err(Fault::TooSlow))
    }

    async fn once(
        &self,
        key: &Secret,
        body: &Value,
        started: Instant,
        spoke: &mut Option<Duration>,
    ) -> Result<(String, Tokens), Fault> {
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
        let reply = self.go(post.headers(headers).json(body)).await?;
        let status = reply.status();
        if status != StatusCode::OK {
            let said: Value = serde_json::from_slice(&start_of(reply).await).unwrap_or_default();
            return Err(Fault::of(Some(status), &said["error"]));
        }
        let mut read = Reading::default();
        let mut pieces = reply.bytes_stream();
        while let Some(piece) = pieces.next().await {
            read.take(&piece.map_err(|e| Fault::of_transport(&e))?)?;
            if !read.text.is_empty() {
                spoke.get_or_insert_with(|| started.elapsed());
            }
            if let Some(tokens) = read.done {
                let _ = tokio::time::timeout(TAIL_LIMIT, async { while let Some(Ok(_)) = pieces.next().await {} }).await;
                return Ok((read.text, tokens));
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

/// An answer as it comes in, in server-sent events.
#[derive(Default)]
struct Reading {
    line: Vec<u8>,
    size: usize,
    text: String,
    done: Option<Tokens>,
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
                match whole["status"].as_str() {
                    Some("completed") => {}
                    Some("incomplete") => return Err(Fault::TooLong),
                    _ => return Err(Fault::Misfit),
                }
                let count = |name: &str| whole["usage"][name].as_u64().unwrap_or_default();
                self.done = Some(Tokens {
                    sent: count("total_input_tokens"),
                    cached: count("total_cached_tokens"),
                    answer: count("total_output_tokens"),
                    thought: count("total_thought_tokens"),
                });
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

    fn refusal(status: u16, code: &str) -> Does {
        // a service that repeats the key it was sent
        Does::Refuse(status, json!({ "error": { "code": code, "message": format!("no: {KEY}") } }).to_string())
    }

    async fn ask(client: &Gemini) -> Result<Answer, Fault> {
        ask_within(client, LIMIT).await
    }

    async fn ask_within(client: &Gemini, limit: Duration) -> Result<Answer, Fault> {
        let shape = json!({ "type": "object", "properties": { "say": { "type": "string" } }, "required": ["say"] });
        let question = Question {
            model: "gemini-helium",
            effort: Effort::Minimal,
            rules: "the rules",
            text: "abre o site",
            picture: Some(Picture { mime: "image/jpeg", base64: "AAAA" }),
            shape: &shape,
            most_tokens: 4096,
        };
        client.ask(&Secret::new(KEY), &question, limit).await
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
            let sent = fake.client().once(&Secret::new(KEY), &body, Instant::now(), &mut None).await;
            assert_eq!(sent, Err(Fault::Misfit));
        }
        assert_eq!(fake.seen.lock().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn an_answer_in_pieces_comes_whole_with_its_tokens() {
        let whole = words("{\"say\":\"Pronto, já ") + &words("está aí\"}") + &end("completed");
        // cut anywhere, also inside a letter
        let fake = FakeGemini::that(vec![Does::Say(whole.as_bytes().chunks(7).map(<[u8]>::to_vec).collect())]).await;
        let got = ask(&fake.client()).await.unwrap();
        assert_eq!(got.text, "{\"say\":\"Pronto, já está aí\"}");
        assert_eq!(got.tokens, Tokens { sent: 3000, cached: 1000, answer: 90, thought: 245 });
        assert_eq!(got.tries, 1);
        assert!(got.first_piece > Duration::ZERO && got.first_piece < LIMIT);
    }

    #[tokio::test]
    async fn the_connection_is_opened_ahead_and_used_again() {
        let fake = FakeGemini::that(vec![answer("a"), answer("b")]).await;
        let client = fake.client();
        client.warm().await;
        assert_eq!((ask(&client).await.unwrap().text, ask(&client).await.unwrap().text), ("a".into(), "b".into()));
        let seen = fake.seen.lock().unwrap();
        assert_eq!(seen.iter().map(|s| s.connection).collect::<Vec<_>>(), [1, 1, 1]);
        assert!(!seen[0].head.contains(KEY) && seen[0].body.is_empty(), "opening it says nothing");
    }

    #[tokio::test]
    async fn a_passing_failure_gets_one_more_try_and_no_other_does() {
        for bad in [refusal(503, "service_unavailable"), refusal(500, "api_error"), Does::HangUp] {
            let fake = FakeGemini::that(vec![bad.clone(), answer("ok")]).await;
            let got = ask(&fake.client()).await.unwrap();
            assert_eq!((got.text.as_str(), got.tries), ("ok", 2));
            assert!(got.first_piece >= PAUSE, "counted from the first send");
            let fake = FakeGemini::that(vec![bad.clone(), bad]).await;
            assert_eq!(ask(&fake.client()).await, Err(Fault::Down));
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
            let fake = FakeGemini::that(vec![does]).await;
            let got = ask(&fake.client()).await.unwrap_err();
            assert_eq!(got, fault);
            assert_eq!(fake.questions(), 1, "{fault:?} is not asked again");
            assert!(!format!("{got:?} {}", got.say()).contains(KEY));
        }
    }

    #[tokio::test]
    async fn without_a_network_it_says_so() {
        let taken = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", taken.local_addr().unwrap());
        drop(taken);
        let client = Gemini::to(&address, Client::builder().no_proxy()).unwrap();
        assert_eq!(ask(&client).await, Err(Fault::NoNetwork));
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
        assert_eq!(ask_within(&fake.client(), Duration::from_millis(200)).await, Err(Fault::TooSlow));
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

    #[tokio::test]
    async fn questions_go_to_google_and_never_from_a_test() {
        let real = Gemini::new().unwrap();
        assert_eq!(real.service, "https://generativelanguage.googleapis.com");
        assert_eq!(ask(&real).await, Err(Fault::NoNetwork));
    }
}
