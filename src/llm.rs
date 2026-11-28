//! One LLM client for the agent. Requests go to one `Endpoint`: OpenRouter
//! (one key reaches every model, and each role (decide, act, listen) names
//! its own), or the user's own OpenAI-compatible server (Ollama, llama.cpp,
//! …), which needs no account and takes chat requests only: the decisions
//! and listening models exist on OpenRouter alone and are never called
//! while the user's own endpoint is in use.
//! Requests survive a flaky network (classified errors, retries).
//!
//! Keys live in ~/.config/kabelsalat/config.json. Each is only ever sent to
//! its own endpoint: `key_for` is the one place that pairs them.

use std::time::Duration;

use serde_json::Value;

/// The provider's name in messages the user reads.
pub const PROVIDER: &str = "OpenRouter";
const CHAT_URL: &str = "https://openrouter.ai/api/v1/chat/completions";
/// Where decisions models (typed questions in, probabilities out) are asked.
const DECISIONS_URL: &str = "https://openrouter.ai/api/alpha/decisions";
/// The config.json field that holds the API key.
pub const KEY_FIELD: &str = "openrouter_api_key";
/// The key field of the direct DeepSeek endpoint the assistant used before
/// it moved to OpenRouter. Never sent anywhere: it is only read to tell its
/// owner why the assistant asks for a key again.
pub const RETIRED_KEY_FIELD: &str = "deepseek_api_key";

/// The config.json field that holds the user's own endpoint (the API root,
/// e.g. `http://localhost:11434/v1`). Absent or empty = OpenRouter.
pub const ENDPOINT_FIELD: &str = "llm_endpoint";
/// The chat model's name on the user's own endpoint.
pub const ENDPOINT_MODEL_FIELD: &str = "llm_endpoint_model";
/// The key of the user's own endpoint, when it wants one.
pub const ENDPOINT_KEY_FIELD: &str = "llm_endpoint_key";

/// Where the assistant's requests go.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Endpoint {
    OpenRouter,
    /// The user's own OpenAI-compatible server. `base` is its API root
    /// without a trailing slash (`http://localhost:11434/v1`).
    Own { base: String },
}

impl Endpoint {
    /// The endpoint a user typed: a scheme is added to a bare host, `/v1`
    /// to a URL without a path, and a pasted `/chat/completions` is cut.
    pub fn parse(input: &str) -> Result<Endpoint, String> {
        let typed = input.trim();
        if typed.is_empty() {
            return Err("the endpoint URL is empty".into());
        }
        let with_scheme = if typed.contains("://") { typed.to_string() } else { format!("http://{typed}") };
        let url = reqwest::Url::parse(&with_scheme).map_err(|e| format!("{typed} is not a URL: {e}"))?;
        if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
            return Err(format!("{typed} is not an http(s) URL"));
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err("put the key into the key field, not into the URL".into());
        }
        let host = url.host_str().unwrap_or_default();
        let port = url.port().map_or(String::new(), |p| format!(":{p}"));
        let path = url.path().trim_end_matches('/');
        let path = path.strip_suffix("/chat/completions").unwrap_or(path);
        let path = if path.is_empty() { "/v1" } else { path };
        let base = format!("{}://{host}{port}{path}", url.scheme());
        if reqwest::Url::parse(&base).ok().and_then(|u| u.host_str().map(str::to_string)).as_deref() == Some("openrouter.ai") {
            return Ok(Endpoint::OpenRouter);
        }
        Ok(Endpoint::Own { base })
    }

    pub fn is_own(&self) -> bool {
        matches!(self, Endpoint::Own { .. })
    }

    fn chat_url(&self) -> String {
        match self {
            Endpoint::OpenRouter => CHAT_URL.to_string(),
            Endpoint::Own { base } => format!("{base}/chat/completions"),
        }
    }

    /// The API root, as shown to the user.
    pub fn base(&self) -> &str {
        match self {
            Endpoint::OpenRouter => "https://openrouter.ai/api/v1",
            Endpoint::Own { base } => base,
        }
    }

    /// The name in messages the user reads: "OpenRouter", or the own
    /// server's host and port.
    pub fn name(&self) -> String {
        match self {
            Endpoint::OpenRouter => PROVIDER.to_string(),
            Endpoint::Own { base } => reqwest::Url::parse(base).ok()
                .and_then(|u| u.host_str().map(|h| match u.port() { Some(p) => format!("{h}:{p}"), None => h.to_string() }))
                .unwrap_or_else(|| base.clone()),
        }
    }

    /// The server runs on this machine (loopback address or `localhost`):
    /// a request to it never reaches a network.
    pub fn on_this_machine(&self) -> bool {
        let Endpoint::Own { base } = self else { return false };
        let Some(host) = reqwest::Url::parse(base).ok().and_then(|u| u.host_str().map(str::to_string)) else { return false };
        let host = host.trim_start_matches('[').trim_end_matches(']');
        match host.parse::<std::net::IpAddr>() {
            Ok(ip) => ip.is_loopback(),
            Err(_) => host == "localhost" || host.ends_with(".localhost"),
        }
    }

    /// Where the assistant's requests go, in one sentence for the user.
    pub fn where_line(&self) -> String {
        match self {
            Endpoint::OpenRouter => "Requests go to openrouter.ai, which passes them to the model's provider.".to_string(),
            Endpoint::Own { base } if self.on_this_machine() => {
                format!("Requests go to {base} on this machine. The assistant sends nothing anywhere else.")
            }
            Endpoint::Own { base } => {
                format!("Requests go to {base}, a server that is not this machine. The assistant sends nothing anywhere else.")
            }
        }
    }

    /// How long one request may take. A model on the player's own CPU reads
    /// the tool table at a few dozen tokens a second the first time.
    fn request_timeout(&self) -> Duration {
        match self {
            Endpoint::OpenRouter => Duration::from_secs(60),
            Endpoint::Own { .. } => Duration::from_secs(600),
        }
    }
}

/// An endpoint for this process only (agent-eval's `--endpoint`): nothing
/// is written to the user's config.
static PROCESS_ENDPOINT: std::sync::OnceLock<Endpoint> = std::sync::OnceLock::new();

/// Run this process on `endpoint`, whatever config.json says. First call wins.
pub fn use_endpoint_for_process(endpoint: Endpoint) {
    let _ = PROCESS_ENDPOINT.set(endpoint);
}

fn configured_endpoint() -> Endpoint {
    crate::assistant::load_config_str(ENDPOINT_FIELD)
        .and_then(|url| Endpoint::parse(&url).ok())
        .unwrap_or(Endpoint::OpenRouter)
}

/// The endpoint in use: OpenRouter unless config.json names the user's own
/// (always OpenRouter in tests, rule 37).
pub fn endpoint() -> Endpoint {
    if cfg!(test) { return Endpoint::OpenRouter; }
    PROCESS_ENDPOINT.get().cloned().unwrap_or_else(configured_endpoint)
}

/// The key that goes to `endpoint`, and to no other: OpenRouter's key for
/// OpenRouter (None = not set up); for the user's own endpoint its own key,
/// or an empty one (no `Authorization` header) when it needs none. A key
/// saved for one own endpoint is not sent to another one given for this
/// process only. Tests read no config (rule 37): no OpenRouter key, and an
/// own endpoint without one.
pub fn key_for(endpoint: &Endpoint) -> Option<String> {
    match endpoint {
        Endpoint::OpenRouter => crate::assistant::load_config_str(KEY_FIELD),
        Endpoint::Own { .. } if cfg!(test) => Some(String::new()),
        Endpoint::Own { .. } => Some(
            crate::assistant::load_config_str(ENDPOINT_KEY_FIELD)
                .filter(|_| *endpoint == configured_endpoint())
                .unwrap_or_default(),
        ),
    }
}

/// The chat model named for the user's own endpoint.
pub fn own_model() -> Option<String> {
    crate::assistant::load_config_str(ENDPOINT_MODEL_FIELD)
}

/// What a model is asked to do. Each role has its own model.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    /// Decide: a decisions model (Jev) answers typed questions about the
    /// request in one fast call — it writes no text and no tool calls.
    Decide,
    /// Act: a chat model reads the request and calls tools, for everything
    /// the decision alone does not settle.
    Act,
    /// Listen: an audio-capable model hears a recording of the master and
    /// writes what it heard (the `listen` tool).
    Listen,
}

/// OpenRouter's alias for the newest Jev, TypeSafe's decisions model.
pub const JEV: &str = "~typesafe/jev-latest";
/// A chat-model router that runs on Jev: it picks a chat model per request.
pub const JEV_ROUTER: &str = "typesafe/jev-router";
pub const CLAUDE_HAIKU: &str = "anthropic/claude-haiku-5.5";
pub const CLAUDE_SONNET: &str = "anthropic/claude-sonnet-5.5";
pub const CLAUDE_OPUS: &str = "anthropic/claude-opus-5.5";
pub const GEMINI_FLASH: &str = "google/gemini-3.8-flash";
/// OpenRouter's alias for DeepSeek's newest fast chat model.
pub const DEEPSEEK_FLASH: &str = "~deepseek/deepseek-flash-latest";
pub const GPT_LUNA: &str = "openai/gpt-5.6-luna";

impl Role {
    pub const ALL: [Role; 3] = [Role::Decide, Role::Act, Role::Listen];

    /// The config.json field that overrides this role's model.
    pub fn model_field(self) -> &'static str {
        match self {
            Role::Decide => "agent_decide_model",
            Role::Act => "agent_act_model",
            Role::Listen => "agent_listen_model",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Role::Decide => "Decisions (Jev)",
            Role::Act => "Chat model",
            Role::Listen => "Listening model",
        }
    }

    /// The model a role runs on when config.json names none.
    pub fn default_model(self) -> &'static str {
        match self {
            Role::Decide => JEV,
            Role::Act => CLAUDE_HAIKU,
            Role::Listen => GEMINI_FLASH,
        }
    }

    /// The models Settings offers for this role, the default first. Any
    /// other OpenRouter id can be typed.
    pub fn offered(self) -> &'static [&'static str] {
        match self {
            Role::Decide => &[JEV],
            Role::Act => &[CLAUDE_HAIKU, DEEPSEEK_FLASH, GEMINI_FLASH, GPT_LUNA, CLAUDE_SONNET, CLAUDE_OPUS, JEV_ROUTER],
            Role::Listen => &[GEMINI_FLASH],
        }
    }

    /// This role's model: `configured` when OpenRouter can route it, else
    /// the default.
    pub fn resolve(self, configured: Option<&str>) -> String {
        configured.filter(|id| routable(id)).unwrap_or(self.default_model()).to_string()
    }

    /// The model config.json asks for.
    pub fn model(self) -> String {
        self.resolve(crate::assistant::load_config_str(self.model_field()).as_deref())
    }
}

/// OpenRouter ids are "vendor/model". An id without a vendor ("deepseek-chat")
/// is left over from the direct DeepSeek endpoint and reaches nothing here.
pub fn routable(id: &str) -> bool {
    id.contains('/')
}

/// Why a request failed, by what the caller can do about it.
#[derive(Clone, PartialEq, Debug)]
pub enum LlmError {
    /// Timeout, connection error, 429 or 5xx: the same request may work in
    /// a moment (after `retry_after` when the server named one).
    Transient { message: String, retry_after: Option<Duration> },
    /// The key is missing or was refused.
    Auth(String),
    /// The request or the response is wrong; sending it again will not help.
    Request(String),
}

impl std::fmt::Display for LlmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LlmError::Transient { message, .. } => write!(f, "{message}"),
            LlmError::Auth(m) | LlmError::Request(m) => write!(f, "{m}"),
        }
    }
}

/// An HTTP answer as the transport saw it.
pub struct Reply {
    pub status: u16,
    /// The Retry-After header, in seconds.
    pub retry_after: Option<u64>,
    pub body: String,
}

/// The wire under the client. Tests run on a fake; nothing in a test opens
/// a socket or sleeps.
pub trait Transport {
    /// POST a JSON body; an empty `key` sends no `Authorization` header.
    /// Err = the request never got an HTTP answer (timeout, connection
    /// refused, DNS).
    fn post(&mut self, url: &str, key: &str, body: &Value) -> Result<Reply, String>;

    fn sleep(&mut self, wait: Duration) {
        std::thread::sleep(wait);
    }
}

pub struct HttpTransport {
    client: reqwest::blocking::Client,
    /// The longest one request may take.
    timeout: Duration,
}

impl HttpTransport {
    /// The wire to `endpoint`. A server on this machine is reached directly:
    /// a proxy from the environment (`HTTP_PROXY`) would carry the request
    /// off the machine.
    pub fn new(endpoint: &Endpoint) -> Result<Self, String> {
        let timeout = endpoint.request_timeout();
        let mut builder = reqwest::blocking::Client::builder().timeout(timeout).connect_timeout(Duration::from_secs(10));
        if endpoint.on_this_machine() {
            builder = builder.no_proxy();
        }
        builder.build().map(|client| HttpTransport { client, timeout }).map_err(|e| format!("http client: {e}"))
    }
}

impl Transport for HttpTransport {
    fn post(&mut self, url: &str, key: &str, body: &Value) -> Result<Reply, String> {
        let mut request = self.client.post(url).json(body);
        if !key.is_empty() {
            request = request.bearer_auth(key);
        }
        let resp = request.send().map_err(|e| {
            if e.is_timeout() {
                format!("no answer within {} s", self.timeout.as_secs())
            } else if e.is_connect() {
                format!("no server answers at {url}: {e}")
            } else {
                format!("request failed: {e}")
            }
        })?;
        let status = resp.status().as_u16();
        let retry_after = resp.headers().get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse().ok());
        let body = resp.text().map_err(|e| format!("reading the answer failed: {e}"))?;
        Ok(Reply { status, retry_after, body })
    }
}

/// One finished chat completion.
#[derive(Debug)]
pub struct Completion {
    /// The assistant message (content and/or tool_calls).
    pub message: Value,
    /// The model that answered; a router names the one it picked.
    pub model: String,
    /// Wall time including retries and their waits.
    pub ms: u64,
    pub attempts: u32,
}

/// One typed answer of a decisions model.
#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    /// Yes/no: the probability of yes.
    Noul(f64),
    /// The option picked among the question's criteria, with its probability.
    Choice { choice: String, p: f64 },
    /// The expected position on the question's ordered scale.
    Score(f64),
    /// The model declined the question.
    Refused,
}

/// The answers to one decisions request, by question key.
#[derive(Debug)]
pub struct Decisions {
    pub answers: std::collections::HashMap<String, Answer>,
    pub model: String,
    pub ms: u64,
    pub attempts: u32,
}

impl Decisions {
    /// The option picked for `question` and its probability.
    pub fn choice(&self, question: &str) -> Option<(&str, f64)> {
        match self.answers.get(question)? {
            Answer::Choice { choice, p } => Some((choice.as_str(), *p)),
            _ => None,
        }
    }
}

fn parse_answer(answer: &Value) -> Answer {
    let number = |key: &str| answer.get(key).and_then(|v| v.as_f64());
    match answer.get("type").and_then(|t| t.as_str()) {
        Some("noul") => number("noul").map_or(Answer::Refused, Answer::Noul),
        Some("score") => number("score").map_or(Answer::Refused, Answer::Score),
        Some("choice") => match answer.get("choice").and_then(|c| c.as_str()) {
            Some(choice) => {
                let p = answer.pointer(&format!("/probabilities/{}", choice.replace('~', "~0").replace('/', "~1")))
                    .and_then(|p| p.as_f64()).unwrap_or(0.0);
                Answer::Choice { choice: choice.to_string(), p }
            }
            None => Answer::Refused,
        },
        _ => Answer::Refused,
    }
}

pub const MAX_ATTEMPTS: u32 = 3;
/// A server may ask for a longer pause than a user will sit through.
const MAX_RETRY_WAIT: Duration = Duration::from_secs(20);

/// The wait before attempt `next` (2 or 3): the server's Retry-After when it
/// named one, else 0.5 s doubling.
fn retry_wait(next: u32, retry_after: Option<Duration>) -> Duration {
    retry_after
        .unwrap_or_else(|| Duration::from_millis(500 << (next - 2)))
        .min(MAX_RETRY_WAIT)
}

/// The JSON body of a successful answer, or why there is none.
fn classify(reply: Result<Reply, String>, provider: &str) -> Result<Value, LlmError> {
    let reply = reply.map_err(|message| LlmError::Transient { message, retry_after: None })?;
    let body: Option<Value> = serde_json::from_str(&reply.body).ok();
    let api_message = body.as_ref()
        .and_then(|b| b.pointer("/error/message").or_else(|| b.get("error")))
        .and_then(|m| m.as_str())
        .unwrap_or("no error message")
        .to_string();
    // OpenRouter reports an upstream failure as 200 with an error body.
    let code = match reply.status {
        200..=299 => body.as_ref().and_then(|b| b.pointer("/error/code")).and_then(|c| c.as_u64()).map_or(200, |c| c as u16),
        status => status,
    };
    match code {
        200..=299 => body.ok_or_else(|| LlmError::Request(format!("{provider} sent an answer that is not JSON"))),
        401 | 403 => Err(LlmError::Auth(format!("{provider} refused the API key ({code}): {api_message}"))),
        408 | 429 | 500..=599 => Err(LlmError::Transient {
            message: format!("{provider} is busy ({code}): {api_message}"),
            retry_after: reply.retry_after.map(Duration::from_secs),
        }),
        _ => Err(LlmError::Request(format!("{provider} rejected the request ({code}): {api_message}"))),
    }
}

pub struct Client<T: Transport> {
    transport: T,
    endpoint: Endpoint,
}

impl<T: Transport> Client<T> {
    /// A client of OpenRouter.
    pub fn new(transport: T) -> Self {
        Self::on(transport, Endpoint::OpenRouter)
    }

    /// A client of `endpoint`: every request it sends goes there.
    pub fn on(transport: T, endpoint: Endpoint) -> Self {
        Self { transport, endpoint }
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// POST `body` and return the answer's JSON with the attempts it took.
    /// Transient failures are retried up to `MAX_ATTEMPTS` times; the last
    /// error is returned.
    fn post(&mut self, url: &str, key: &str, body: &Value) -> Result<(Value, u32), LlmError> {
        let mut attempts = 0;
        loop {
            attempts += 1;
            match classify(self.transport.post(url, key, body), &self.endpoint.name()) {
                Ok(answer) => return Ok((answer, attempts)),
                Err(LlmError::Transient { retry_after, .. }) if attempts < MAX_ATTEMPTS => {
                    self.transport.sleep(retry_wait(attempts + 1, retry_after));
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// One chat completion by `model`. `body` carries messages and tools.
    pub fn chat(&mut self, model: &str, key: &str, mut body: Value) -> Result<Completion, LlmError> {
        body["model"] = Value::String(model.to_string());
        let started = std::time::Instant::now();
        let (answer, attempts) = self.post(&self.endpoint.chat_url(), key, &body)?;
        let message = answer.pointer("/choices/0/message").cloned()
            .ok_or_else(|| LlmError::Request(format!("{} sent an answer without a message", self.endpoint.name())))?;
        Ok(Completion { message, model: model_of(&answer), ms: started.elapsed().as_millis() as u64, attempts })
    }

    /// Ask the decisions model `model` typed `questions` (noul, choice,
    /// score) about `request`: one request, one probability-backed answer
    /// per question. Decisions models exist on OpenRouter only: a client of
    /// the user's own endpoint refuses, and sends nothing.
    pub fn decide(&mut self, model: &str, key: &str, request: &str, questions: Value) -> Result<Decisions, LlmError> {
        if self.endpoint.is_own() {
            return Err(LlmError::Request(format!("{} has no decisions model: {model} runs on {PROVIDER} only", self.endpoint.name())));
        }
        let body = serde_json::json!({ "model": model, "state": request, "questions": questions });
        let started = std::time::Instant::now();
        let (answer, attempts) = self.post(DECISIONS_URL, key, &body)?;
        let answers = answer.get("answers").and_then(|a| a.as_object())
            .ok_or_else(|| LlmError::Request(format!("{PROVIDER} sent a decision without answers")))?
            .iter().map(|(key, a)| (key.clone(), parse_answer(a))).collect();
        Ok(Decisions { answers, model: model_of(&answer), ms: started.elapsed().as_millis() as u64, attempts })
    }
}

fn model_of(answer: &Value) -> String {
    answer.get("model").and_then(|m| m.as_str()).unwrap_or("").to_string()
}

/// A scripted transport for tests: answers in order, records what it saw.
#[cfg(test)]
pub mod fake {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// Clones share one script and one record, so a test keeps a probe
    /// while the client owns the transport.
    #[derive(Clone, Default)]
    pub struct FakeTransport {
        replies: Arc<Mutex<std::collections::VecDeque<Result<Reply, String>>>>,
        requests: Arc<Mutex<Vec<(String, String, Value)>>>,
        sleeps: Arc<Mutex<Vec<Duration>>>,
    }

    impl FakeTransport {
        pub fn new(replies: Vec<Result<Reply, String>>) -> Self {
            Self { replies: Arc::new(Mutex::new(replies.into())), ..Self::default() }
        }

        /// (url, key, body) of every request, in order.
        pub fn requests(&self) -> Vec<(String, String, Value)> {
            self.requests.lock().unwrap().clone()
        }

        pub fn sleeps(&self) -> Vec<Duration> {
            self.sleeps.lock().unwrap().clone()
        }
    }

    impl Transport for FakeTransport {
        fn post(&mut self, url: &str, key: &str, body: &Value) -> Result<Reply, String> {
            self.requests.lock().unwrap().push((url.to_string(), key.to_string(), body.clone()));
            self.replies.lock().unwrap().pop_front().expect("the test scripted too few replies")
        }

        fn sleep(&mut self, wait: Duration) {
            self.sleeps.lock().unwrap().push(wait);
        }
    }

    pub fn status(status: u16, body: &str) -> Result<Reply, String> {
        Ok(Reply { status, retry_after: None, body: body.to_string() })
    }

    /// A 200 whose assistant message is `message`, answered by `model`.
    pub fn answer(model: &str, message: Value) -> Result<Reply, String> {
        status(200, &serde_json::json!({"model": model, "choices": [{"message": message}]}).to_string())
    }

    pub fn text(model: &str, content: &str) -> Result<Reply, String> {
        answer(model, serde_json::json!({"role": "assistant", "content": content}))
    }
}

#[cfg(test)]
mod tests {
    use super::fake::*;
    use super::*;
    use serde_json::json;

    fn chat(replies: Vec<Result<Reply, String>>) -> (Result<Completion, LlmError>, FakeTransport) {
        let probe = FakeTransport::new(replies);
        let out = Client::new(probe.clone()).chat(JEV_ROUTER, "k", json!({"messages": []}));
        (out, probe)
    }

    #[test]
    fn each_role_has_its_default_model_and_all_of_them_are_on_openrouter() {
        assert_eq!(Role::Decide.resolve(None), "~typesafe/jev-latest");
        for role in Role::ALL {
            assert!(routable(role.default_model()), "{role:?}");
            assert_eq!(role.offered()[0], role.default_model(), "{role:?}: the default leads the list");
            assert!(role.offered().iter().all(|id| routable(id)), "{role:?}");
        }
    }

    #[test]
    fn jev_answers_typed_questions_on_the_decisions_endpoint() {
        // The response shape of OpenRouter's API reference (trimmed).
        let body = r#"{"answers":{
            "is_bug":{"noul":0.96,"type":"noul"},
            "team":{"choice":"payments","confidence":0.75,"probabilities":{"account":0,"frontend":0.16,"payments":0.84},"type":"choice"},
            "urgency":{"confidence":0.99,"probabilities":{"0":0,"1":0.01,"2":0.99},"score":1.99,"type":"score"}},
            "id":"gen-dec-1","model":"typesafe/jev-1.13-20260917","provider":"TypeSafe","usage":{"cost":0.00002,"input_tokens":476,"output_tokens":70}}"#;
        let probe = FakeTransport::new(vec![status(503, "{}"), status(200, body)]);
        let out = Client::new(probe.clone())
            .decide(JEV, "k", "My checkout page is blank.", json!({"is_bug": {"type": "noul", "instructions": "A defect?"}}))
            .unwrap();
        assert_eq!(out.answers["is_bug"], Answer::Noul(0.96));
        assert_eq!(out.choice("team"), Some(("payments", 0.84)));
        assert_eq!(out.answers["urgency"], Answer::Score(1.99));
        assert_eq!((out.model.as_str(), out.attempts), ("typesafe/jev-1.13-20260917", 2), "a busy server is retried");
        let (url, _, sent) = &probe.requests()[1];
        assert_eq!(url, "https://openrouter.ai/api/alpha/decisions");
        assert_eq!(sent["model"], "~typesafe/jev-latest");
        assert_eq!(sent["state"], "My checkout page is blank.");
        assert_eq!(sent["questions"]["is_bug"]["type"], "noul");
    }

    #[test]
    fn a_configured_model_overrides_the_default_unless_openrouter_cannot_route_it() {
        assert_eq!(Role::Act.resolve(Some("anthropic/claude-opus-5.5")), "anthropic/claude-opus-5.5");
        assert_eq!(Role::Act.resolve(Some("deepseek-chat")), Role::Act.default_model(), "an id of the retired DeepSeek endpoint");
        assert_eq!(Role::Listen.resolve(Some("deepseek-reasoner")), Role::Listen.default_model());
    }

    #[test]
    fn a_request_goes_to_openrouter_with_its_model_and_key() {
        let (out, t) = chat(vec![text("anthropic/claude-opus-5.5", "hi")]);
        let out = out.unwrap();
        assert_eq!(out.model, "anthropic/claude-opus-5.5", "the router's pick is reported");
        assert_eq!(out.message["content"], "hi");
        assert_eq!(out.attempts, 1);
        let (url, key, body) = &t.requests()[0];
        assert_eq!(url, "https://openrouter.ai/api/v1/chat/completions");
        assert_eq!(key, "k");
        assert_eq!(body["model"], JEV_ROUTER);
    }

    #[test]
    fn a_typed_endpoint_becomes_the_api_root_of_the_users_server() {
        let own = |base: &str| Ok(Endpoint::Own { base: base.to_string() });
        assert_eq!(Endpoint::parse("localhost:11434"), own("http://localhost:11434/v1"), "Ollama, as people type it");
        assert_eq!(Endpoint::parse(" http://127.0.0.1:8080/ "), own("http://127.0.0.1:8080/v1"), "llama.cpp server");
        assert_eq!(Endpoint::parse("http://localhost:1234/v1/chat/completions"), own("http://localhost:1234/v1"));
        assert_eq!(Endpoint::parse("https://llm.example.org/api/openai/"), own("https://llm.example.org/api/openai"));
        assert_eq!(Endpoint::parse("https://openrouter.ai/api/v1"), Ok(Endpoint::OpenRouter));
        for bad in ["", "ftp://host/v1", "http://user:secret@host/v1", "http://"] {
            assert!(Endpoint::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_app_says_where_requests_go() {
        let at = |url: &str| Endpoint::parse(url).unwrap();
        for local in ["localhost:11434", "http://127.0.0.1:8080", "http://[::1]:8080/v1", "http://ollama.localhost:11434"] {
            let e = at(local);
            assert!(e.on_this_machine(), "{local}");
            assert!(e.where_line().contains("on this machine") && e.where_line().contains(e.base()), "{}", e.where_line());
        }
        for remote in ["http://192.168.1.20:11434", "https://llm.example.org/v1", "http://localhost.example.org"] {
            let e = at(remote);
            assert!(!e.on_this_machine(), "{remote}");
            assert!(e.where_line().contains("not this machine"), "{}", e.where_line());
        }
        assert!(Endpoint::OpenRouter.where_line().contains("openrouter.ai"));
        assert_eq!(at("localhost:11434").name(), "localhost:11434");
        assert_eq!(at("https://llm.example.org/v1").name(), "llm.example.org");
    }

    #[test]
    fn a_client_of_the_users_endpoint_chats_there_and_never_asks_a_decisions_model() {
        let own = Endpoint::parse("localhost:11434").unwrap();
        let probe = FakeTransport::new(vec![text("qwen2.5:7b", "hi"), status(404, r#"{"error":"model 'x' not found"}"#)]);
        let mut client = Client::on(probe.clone(), own);
        let out = client.chat("qwen2.5:7b", "", json!({"messages": []})).unwrap();
        assert_eq!(out.message["content"], "hi");
        let refused = client.decide(JEV, "k", "louder", json!({})).unwrap_err();
        assert!(matches!(&refused, LlmError::Request(m) if m.contains("OpenRouter only")), "{refused:?}");
        // Ollama's own error shape (`error` is the text) is passed on, under the server's name.
        let missing = client.chat("x", "", json!({"messages": []})).unwrap_err();
        assert_eq!(missing, LlmError::Request("localhost:11434 rejected the request (404): model 'x' not found".into()));
        let urls: Vec<String> = probe.requests().into_iter().map(|(url, _, _)| url).collect();
        assert_eq!(urls, ["http://localhost:11434/v1/chat/completions"; 2], "the refused decision sent nothing");
    }

    /// The real wire against a server on this machine: the request reaches
    /// it at the endpoint's path, with no `Authorization` header when no key
    /// is set and with the endpoint's key when one is. (A loopback socket of
    /// the test's own; nothing outside the process is touched, rule 37.)
    #[test]
    fn the_http_transport_reaches_a_local_server_with_and_without_a_key() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = Endpoint::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let server = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                let mut buf = [0u8; 4096];
                // Headers, then the body Content-Length announces.
                let complete = |r: &[u8]| {
                    let text = String::from_utf8_lossy(r).to_lowercase();
                    text.find("\r\n\r\n").is_some_and(|end| {
                        let len: usize = text.split("content-length:").nth(1).and_then(|l| l.lines().next()).and_then(|l| l.trim().parse().ok()).unwrap_or(0);
                        r.len() >= end + 4 + len
                    })
                };
                while !complete(&request) {
                    let n = stream.read(&mut buf).unwrap();
                    if n == 0 { break; }
                    request.extend_from_slice(&buf[..n]);
                }
                let body = r#"{"model":"local-model","choices":[{"message":{"role":"assistant","content":"hello from here"}}]}"#;
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                seen.push(String::from_utf8_lossy(&request).to_string());
            }
            seen
        });
        let mut client = Client::on(HttpTransport::new(&endpoint).unwrap(), endpoint);
        let out = client.chat("local-model", "", json!({"messages": [{"role": "user", "content": "hi"}]})).unwrap();
        assert_eq!((out.message["content"].as_str(), out.model.as_str()), (Some("hello from here"), "local-model"));
        client.chat("local-model", "endpoint-key", json!({"messages": []})).unwrap();
        let seen = server.join().unwrap();
        assert!(seen[0].starts_with("POST /v1/chat/completions HTTP/1.1"), "{}", seen[0]);
        assert!(!seen[0].to_lowercase().contains("authorization"), "no key, no header: {}", seen[0]);
        assert!(seen[0].contains(r#""model":"local-model""#));
        assert!(seen[1].to_lowercase().contains("authorization: bearer endpoint-key"), "{}", seen[1]);
    }

    #[test]
    fn transient_failures_are_retried_with_backoff_until_one_works() {
        let (out, t) = chat(vec![Err("connection reset".into()), status(503, "{}"), text("m", "ok")]);
        assert_eq!(out.unwrap().attempts, 3);
        assert_eq!(t.requests().len(), 3);
        assert_eq!(t.sleeps(), vec![Duration::from_millis(500), Duration::from_millis(1000)]);
    }

    #[test]
    fn a_rate_limit_waits_as_long_as_the_server_asks() {
        let limited = Ok(Reply { status: 429, retry_after: Some(3), body: r#"{"error":{"message":"slow down"}}"#.into() });
        let (out, t) = chat(vec![limited, text("m", "ok")]);
        assert!(out.is_ok());
        assert_eq!(t.sleeps(), vec![Duration::from_secs(3)]);
    }

    #[test]
    fn three_transient_failures_give_up_with_the_last_error() {
        let (out, t) = chat(vec![status(500, "{}"), status(502, "{}"), Err("timed out".into())]);
        assert_eq!(out.unwrap_err(), LlmError::Transient { message: "timed out".into(), retry_after: None });
        assert_eq!(t.requests().len(), MAX_ATTEMPTS as usize, "no fourth attempt");
    }

    #[test]
    fn a_refused_key_and_a_bad_request_are_not_retried() {
        let (out, t) = chat(vec![status(401, r#"{"error":{"message":"No auth credentials found"}}"#)]);
        assert!(matches!(out, Err(LlmError::Auth(m)) if m.contains("No auth credentials found")));
        assert_eq!(t.requests().len(), 1);
        let (out, t) = chat(vec![status(400, r#"{"error":{"message":"tool_call_id missing"}}"#)]);
        assert!(matches!(out, Err(LlmError::Request(m)) if m.contains("tool_call_id missing")));
        assert_eq!(t.requests().len(), 1);
    }

    #[test]
    fn an_upstream_error_inside_a_200_is_retried() {
        let upstream = status(200, r#"{"error":{"code":502,"message":"provider returned error"}}"#);
        let (out, t) = chat(vec![upstream, text("m", "ok")]);
        assert_eq!(out.unwrap().attempts, 2);
        assert_eq!(t.requests().len(), 2);
    }

    #[test]
    fn an_answer_without_a_message_is_a_request_error() {
        let (out, _) = chat(vec![status(200, r#"{"choices":[]}"#)]);
        assert!(matches!(out, Err(LlmError::Request(_))));
    }
}
