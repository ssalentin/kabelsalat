//! Built-in assistant: the agent loop behind the chat, bring-your-own-key.
//!
//! The assistant talks to the same control surface the UI uses (the MCP
//! server exposes the identical toolset). Every model is reached through
//! OpenRouter (`llm`); its key is stored locally in
//! ~/.config/kabelsalat/config.json (mode 0600) and only ever sent there.

use std::sync::mpsc::{channel, Receiver, Sender};

use serde_json::{json, Value};

use crate::control::{DspKind, Edge, Graph, NodeId, NodeKind, PortKind};
use crate::llm::{self, LlmError, Role, Transport};

pub fn config_path() -> std::path::PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    std::path::PathBuf::from(home)
        .join(".config")
        .join("kabelsalat")
        .join("config.json")
}

/// A string field of config.json (None in tests — they never read the
/// user's config, rule 37).
pub fn load_config_str(field: &str) -> Option<String> {
    if cfg!(test) { return None; }
    std::fs::read_to_string(config_path()).ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.get(field).and_then(|m| m.as_str()).map(str::to_string))
        .filter(|m| !m.is_empty())
}

/// Any JSON field of config.json (None in tests, rule 37).
pub fn load_config_value(field: &str) -> Option<Value> {
    if cfg!(test) { return None; }
    std::fs::read_to_string(config_path()).ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|mut v| v.get_mut(field).map(Value::take))
}

/// Merge one JSON field into config.json (no-op in tests, rule 37).
pub fn save_config_value(field: &str, value: Value) -> std::io::Result<()> {
    if cfg!(test) { return Ok(()); }
    save_config_values_to(&config_path(), &[(field, value)])
}

/// Merge key/value pairs into a config JSON file (mode 0600), preserving
/// unrelated fields.
pub(crate) fn save_config_values_to(path: &std::path::Path, pairs: &[(&str, Value)]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut v: Value = std::fs::read_to_string(path).ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .filter(|v: &Value| v.is_object())
        .unwrap_or_else(|| json!({}));
    for (k, val) in pairs {
        v[*k] = val.clone();
    }
    std::fs::write(path, serde_json::to_string_pretty(&v).unwrap())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// Merge one string field into config.json (mode 0600) — never drops the
/// other fields (writing the key used to overwrite the whole file).
pub fn save_config_field(field: &str, value: &str) -> std::io::Result<()> {
    if cfg!(test) { return Ok(()); } // tests never touch the user's real config
    save_config_values_to(&config_path(), &[(field, json!(value))])
}

/// Remove one field from a config JSON file (mode 0600), preserving other fields.
pub fn remove_config_field_from(path: &std::path::Path, field: &str) -> std::io::Result<()> {
    let Ok(raw) = std::fs::read_to_string(path) else { return Ok(()); };
    let mut v: Value = serde_json::from_str(&raw).ok().filter(|v: &Value| v.is_object()).unwrap_or_else(|| json!({}));
    if let Some(obj) = v.as_object_mut() {
        if obj.remove(field).is_none() {
            return Ok(());
        }
    }
    std::fs::write(path, serde_json::to_string_pretty(&v).unwrap())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// Remove one field from config.json (test-safe no-op under cfg(test), rule 37).
pub fn remove_config_field(field: &str) -> std::io::Result<()> {
    if cfg!(test) { return Ok(()); }
    remove_config_field_from(&config_path(), field)
}

/// Load persisted count-in `(enabled, bars)` from `path` (defaults: `(false, 1)`).
pub fn load_count_in_from(path: &std::path::Path) -> (bool, u8) {
    let v: Option<Value> = std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok());
    let enabled = v.as_ref().and_then(|v| v.get("count_in_enabled")).and_then(Value::as_bool).unwrap_or(false);
    let bars = v
        .as_ref()
        .and_then(|v| v.get("count_in_bars"))
        .and_then(Value::as_u64)
        .map(|b| b.clamp(1, crate::transport::MAX_COUNT_IN_BARS as u64) as u8)
        .unwrap_or(1);
    (enabled, bars)
}

pub fn save_count_in_to(path: &std::path::Path, enabled: bool, bars: u8) -> std::io::Result<()> {
    let bars = bars.clamp(1, crate::transport::MAX_COUNT_IN_BARS);
    save_config_values_to(path, &[("count_in_enabled", json!(enabled)), ("count_in_bars", json!(bars))])
}

/// Persisted count-in `(enabled, bars)` in config.json (test-safe no-op under cfg(test)).
pub fn load_count_in() -> (bool, u8) {
    if cfg!(test) { return (false, 1); }
    load_count_in_from(&config_path())
}

pub fn save_count_in(enabled: bool, bars: u8) -> std::io::Result<()> {
    if cfg!(test) { return Ok(()); }
    save_count_in_to(&config_path(), enabled, bars)
}

pub fn load_reduce_motion_from(path: &std::path::Path) -> bool {
    let v: Option<Value> = std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok());
    v.as_ref().and_then(|v| v.get("ui_reduce_motion")).and_then(Value::as_bool).unwrap_or(false)
}

pub fn save_reduce_motion_to(path: &std::path::Path, reduce: bool) -> std::io::Result<()> {
    save_config_values_to(path, &[("ui_reduce_motion", json!(reduce))])
}

/// Persisted `ui_reduce_motion` flag in config.json (default false, test-safe no-op under cfg(test)).
pub fn load_reduce_motion() -> bool {
    if cfg!(test) { return false; }
    load_reduce_motion_from(&config_path())
}

pub fn save_reduce_motion(reduce: bool) -> std::io::Result<()> {
    if cfg!(test) { return Ok(()); }
    save_reduce_motion_to(&config_path(), reduce)
}

/// Whether the built-in assistant is part of the app (default: yes). Off
/// hides its top-bar button, its dock and its shortcut.
pub fn load_assistant_enabled() -> bool {
    load_config_value("assistant_enabled").and_then(|v| v.as_bool()).unwrap_or(true)
}

pub fn save_assistant_enabled(on: bool) -> std::io::Result<()> {
    save_config_value("assistant_enabled", Value::Bool(on))
}

/// Persisted `session_autosave` flag in config.json (default on; off in
/// tests, which never write the user's sessions, rule 37).
pub fn load_session_autosave() -> bool {
    if cfg!(test) { return false; }
    std::fs::read_to_string(config_path()).ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.get("session_autosave").and_then(Value::as_bool))
        .unwrap_or(true)
}

pub fn save_session_autosave(on: bool) -> std::io::Result<()> {
    if cfg!(test) { return Ok(()); }
    save_config_values_to(&config_path(), &[("session_autosave", json!(on))])
}

/// Load persisted `audio_buffer_frames` from `path` (default `bridge::BUFFER_FRAMES`).
pub fn load_buffer_frames_from(path: &std::path::Path) -> u32 {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.get("audio_buffer_frames").and_then(Value::as_u64))
        .map(|n| n as u32)
        .filter(|&n| crate::bridge::valid_buffer_frames(n))
        .unwrap_or(crate::bridge::BUFFER_FRAMES)
}

pub fn save_buffer_frames_to(path: &std::path::Path, frames: u32) -> std::io::Result<()> {
    let frames = if crate::bridge::valid_buffer_frames(frames) {
        frames
    } else {
        crate::bridge::BUFFER_FRAMES
    };
    save_config_values_to(path, &[("audio_buffer_frames", json!(frames))])
}

/// Persisted `audio_buffer_frames` in config.json (default 256, test-safe under cfg(test), rule 37).
pub fn load_buffer_frames() -> u32 {
    if cfg!(test) { return crate::bridge::BUFFER_FRAMES; }
    load_buffer_frames_from(&config_path())
}

pub fn save_buffer_frames(frames: u32) -> std::io::Result<()> {
    if cfg!(test) { return Ok(()); }
    save_buffer_frames_to(&config_path(), frames)
}

/// Load persisted `audio_backend` from `path` (default `Auto`).
pub fn load_audio_backend_from(path: &std::path::Path) -> crate::audio_backend::AudioBackendChoice {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.get("audio_backend").and_then(Value::as_str).map(str::to_string))
        .and_then(|s| crate::audio_backend::AudioBackendChoice::parse(&s))
        .unwrap_or_default()
}

pub fn save_audio_backend_to(
    path: &std::path::Path,
    backend: crate::audio_backend::AudioBackendChoice,
) -> std::io::Result<()> {
    save_config_values_to(path, &[("audio_backend", json!(backend.as_str()))])
}

/// Persisted `audio_backend` in config.json (default `Auto`, test-safe under cfg(test), rule 37).
pub fn load_audio_backend() -> crate::audio_backend::AudioBackendChoice {
    if cfg!(test) {
        return crate::audio_backend::AudioBackendChoice::Auto;
    }
    load_audio_backend_from(&config_path())
}

pub fn save_audio_backend(backend: crate::audio_backend::AudioBackendChoice) -> std::io::Result<()> {
    if cfg!(test) { return Ok(()); }
    save_audio_backend_to(&config_path(), backend)
}

/// Cable visual opacity bounds (`0.3..=1.0`, default `1.0`).
pub const MIN_CABLE_OPACITY: f32 = 0.3;
pub const MAX_CABLE_OPACITY: f32 = 1.0;
pub const DEFAULT_CABLE_OPACITY: f32 = 1.0;

/// Cable tension bounds (`0.0..=1.0`, default `0.5`).
pub const MIN_CABLE_TENSION: f32 = crate::rope::MIN_TENSION;
pub const MAX_CABLE_TENSION: f32 = crate::rope::MAX_TENSION;
pub const DEFAULT_CABLE_TENSION: f32 = crate::rope::DEFAULT_TENSION;

pub fn clamp_cable_opacity(opacity: f32) -> f32 {
    if opacity.is_finite() { opacity.clamp(MIN_CABLE_OPACITY, MAX_CABLE_OPACITY) } else { DEFAULT_CABLE_OPACITY }
}

pub fn clamp_cable_tension(tension: f32) -> f32 {
    if tension.is_finite() { tension.clamp(MIN_CABLE_TENSION, MAX_CABLE_TENSION) } else { DEFAULT_CABLE_TENSION }
}

/// Load persisted `cable_opacity` from `path` (default `1.0`, clamped to `0.3..=1.0`).
pub fn load_cable_opacity_from(path: &std::path::Path) -> f32 {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.get("cable_opacity").and_then(Value::as_f64))
        .map(|v| clamp_cable_opacity(v as f32))
        .unwrap_or(DEFAULT_CABLE_OPACITY)
}

pub fn save_cable_opacity_to(path: &std::path::Path, opacity: f32) -> std::io::Result<()> {
    let clamped = (clamp_cable_opacity(opacity) * 100.0).round() / 100.0;
    save_config_values_to(path, &[("cable_opacity", json!(clamped))])
}

/// Persisted `cable_opacity` in config.json (default `1.0`, test-safe under cfg(test), rule 37).
pub fn load_cable_opacity() -> f32 {
    if cfg!(test) { return DEFAULT_CABLE_OPACITY; }
    load_cable_opacity_from(&config_path())
}

pub fn save_cable_opacity(opacity: f32) -> std::io::Result<()> {
    if cfg!(test) { return Ok(()); }
    save_cable_opacity_to(&config_path(), opacity)
}

/// Load persisted `cable_tension` from `path` (default `0.5`, clamped to `0.0..=1.0`).
pub fn load_cable_tension_from(path: &std::path::Path) -> f32 {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.get("cable_tension").and_then(Value::as_f64))
        .map(|v| clamp_cable_tension(v as f32))
        .unwrap_or(DEFAULT_CABLE_TENSION)
}

pub fn save_cable_tension_to(path: &std::path::Path, tension: f32) -> std::io::Result<()> {
    let clamped = (clamp_cable_tension(tension) * 100.0).round() / 100.0;
    save_config_values_to(path, &[("cable_tension", json!(clamped))])
}

/// Persisted `cable_tension` in config.json (default `0.5`, test-safe under cfg(test), rule 37).
pub fn load_cable_tension() -> f32 {
    if cfg!(test) { return DEFAULT_CABLE_TENSION; }
    load_cable_tension_from(&config_path())
}

pub fn save_cable_tension(tension: f32) -> std::io::Result<()> {
    if cfg!(test) { return Ok(()); }
    save_cable_tension_to(&config_path(), tension)
}

#[derive(Clone)]
pub struct ChatLine {
    pub role: String,
    pub text: String,
}

/// A tool call the model made. `args` passed the tool's schema.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolCall {
    pub name: String,
    pub args: Value,
}

pub enum ToWorker {
    User(String),
    /// One result per call of the last `FromWorker::ToolCalls`, in call order.
    ToolResults(Vec<String>),
}

/// Live phase of an in-flight assistant turn: which model has the request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunPhase {
    /// The decisions model reads the request.
    Deciding,
    /// The chat model works on its `step`-th answer of the turn.
    Thinking { step: usize, model: String },
}

/// A model id as the transcript names it: without the vendor and without
/// OpenRouter's alias mark ("~anthropic/claude-haiku-latest" → "claude-haiku-latest").
pub fn short_model(model: &str) -> &str {
    model.rsplit('/').next().unwrap_or(model).trim_start_matches('~')
}

#[derive(Debug)]
pub enum FromWorker {
    Phase(RunPhase),
    Text(String),
    /// Every valid tool call of one model step, in call order. The host runs
    /// them and answers with one `ToWorker::ToolResults`.
    ToolCalls(Vec<ToolCall>),
    Step(StepStat),
    Done,
    Error(String),
}

/// One model round trip of a turn.
#[derive(Clone, Debug, PartialEq)]
pub struct StepStat {
    /// Wall time, retries included.
    pub ms: u64,
    /// The model that answered (a router reports the one it picked).
    pub model: String,
    pub attempts: u32,
    /// Tool calls of this step the worker sent back as errors (unknown
    /// tool, arguments that do not fit the schema).
    pub rejected: usize,
}

/// What the current (or last) turn cost: tallied as worker events pass
/// through `Assistant::poll`, shown in the Agent Activity panel and read by
/// agent-eval.
#[derive(Clone, Debug, Default)]
pub struct TurnStats {
    pub started: Option<std::time::Instant>,
    /// Wall time from the user's message to the worker's Done.
    pub wall: Option<std::time::Duration>,
    pub steps: Vec<StepStat>,
    /// Tools that ran, in call order.
    pub tools: Vec<String>,
    pub errors: Vec<String>,
}

impl TurnStats {
    /// One line for the activity panel, e.g. "3 steps · 4.2 s · claude-opus-5.5".
    /// None before the first model answer.
    pub fn summary(&self) -> Option<String> {
        let last = self.steps.last()?;
        let n = self.steps.len();
        let secs = self.steps.iter().map(|s| s.ms).sum::<u64>() as f64 / 1000.0;
        let model = short_model(&last.model);
        let retries: u32 = self.steps.iter().map(|s| s.attempts - 1).sum();
        let retried = if retries > 0 { format!(" · {retries} retr{}", if retries == 1 { "y" } else { "ies" }) } else { String::new() };
        Some(format!("{n} step{} · {secs:.1} s · {model}{retried}", if n == 1 { "" } else { "s" }))
    }
}

type SharedModel = std::sync::Arc<std::sync::Mutex<String>>;
type SharedOptModel = std::sync::Arc<std::sync::Mutex<Option<String>>>;

/// The model of each kind of request. Read on every request, so a change in
/// Settings or `/model` takes effect without restarting a chat.
#[derive(Clone)]
struct Routes {
    act: SharedModel,
    /// None = no decisions model in front of the chat model.
    decide: SharedOptModel,
}

pub struct Assistant {
    pub history: Vec<ChatLine>,
    pub busy: bool,
    /// config.json holds an OpenRouter key.
    pub key_set: bool,
    /// config.json still holds a key of the retired direct DeepSeek endpoint.
    pub retired_key: bool,
    pub phase: Option<RunPhase>,
    routes: Routes,
    decide_enabled: bool,
    decide_model: String,
    listen_model: String,
    /// Chat models offered in the picker.
    pub models: Vec<String>,
    pub turn: TurnStats,
    tx: Option<Sender<ToWorker>>,
    rx: Option<Receiver<FromWorker>>,
}

impl Assistant {
    pub fn new() -> Self {
        Self::on_model(Role::Act.model(), true)
    }

    /// An assistant on `model` for this process only: nothing is written to
    /// the user's config (agent-eval compares models without changing the
    /// one the app uses). `decide` false = no decisions model in front.
    pub fn with_model(model: &str, decide: bool) -> Self {
        Self::on_model(model.to_string(), decide)
    }

    fn on_model(act: String, decide: bool) -> Self {
        let decide_cfg = load_config_str(Role::Decide.model_field());
        let decide_enabled = decide && !matches!(decide_cfg.as_deref(), Some("off"));
        let mut a = Self {
            history: Vec::new(),
            busy: false,
            key_set: llm::key().is_some(),
            retired_key: load_config_str(llm::RETIRED_KEY_FIELD).is_some(),
            phase: None,
            models: picker_models(&act),
            routes: Routes {
                act: std::sync::Arc::new(std::sync::Mutex::new(act)),
                decide: std::sync::Arc::new(std::sync::Mutex::new(None)),
            },
            decide_enabled,
            decide_model: Role::Decide.resolve(decide_cfg.as_deref()),
            listen_model: Role::Listen.model(),
            turn: TurnStats::default(),
            tx: None,
            rx: None,
        };
        a.sync_decide_model();
        if a.key_set {
            a.start_worker();
        }
        a
    }

    /// Save the OpenRouter key (a no-op on disk under cfg(test)) and restart
    /// the worker so it takes effect immediately.
    pub fn save_api_key(&mut self, key: &str) -> std::io::Result<()> {
        save_config_field(llm::KEY_FIELD, key)?;
        self.key_set = true;
        self.restart_worker();
        Ok(())
    }

    /// Remove the OpenRouter key (a no-op on disk under cfg(test)) and stop
    /// the worker.
    pub fn remove_api_key(&mut self) -> std::io::Result<()> {
        remove_config_field(llm::KEY_FIELD)?;
        self.key_set = false;
        self.restart_worker();
        Ok(())
    }

    /// Drop the worker and start a fresh one when there is a key (never
    /// spawns network threads under cfg(test), rule 37).
    pub fn restart_worker(&mut self) {
        self.tx = None;
        self.rx = None;
        self.busy = false;
        self.phase = None;
        if self.key_set {
            self.start_worker();
        }
    }

    fn sync_decide_model(&mut self) {
        let next = self.decide_enabled.then(|| self.decide_model.clone());
        if let Ok(mut d) = self.routes.decide.lock() {
            *d = next;
        }
    }

    fn start_worker(&mut self) {
        if cfg!(test) {
            return;
        }
        let (tx_in, rx_in) = channel::<ToWorker>();
        let (tx_out, rx_out) = channel::<FromWorker>();
        self.tx = Some(tx_in);
        self.rx = Some(rx_out);
        let routes = self.routes.clone();
        std::thread::spawn(move || match llm::HttpTransport::new() {
            Ok(transport) => worker(llm::Client::new(transport), routes, llm::key, rx_in, tx_out),
            Err(e) => { let _ = tx_out.send(FromWorker::Error(e)); }
        });
    }

    /// The chat model.
    pub fn model(&self) -> String {
        self.model_for(Role::Act)
    }

    pub fn decide_enabled(&self) -> bool {
        self.decide_enabled
    }

    /// The model of `role` (`Decide` names its model even while it is off,
    /// so Settings can show and change it).
    pub fn model_for(&self, role: Role) -> String {
        match role {
            Role::Decide => self.decide_model.clone(),
            Role::Act => self.routes.act.lock().map(|m| m.clone()).unwrap_or_default(),
            Role::Listen => self.listen_model.clone(),
        }
    }

    /// Whether Jev's decision front answers requests before the chat model.
    pub fn decides_first(&self) -> bool {
        self.routes.decide.lock().is_ok_and(|d| d.is_some())
    }

    pub fn set_decide_enabled(&mut self, on: bool) {
        self.decide_enabled = on;
        let persisted = if on { self.decide_model.as_str() } else { "off" };
        let _ = save_config_field(Role::Decide.model_field(), persisted);
        self.sync_decide_model();
    }

    /// Switch a role's model (persisted; applies from the next request).
    /// Returns the line for the user.
    pub fn set_role_model(&mut self, role: Role, m: &str) -> String {
        let m = m.trim();
        if m.is_empty() {
            return "model id is empty".to_string();
        }
        if role == Role::Decide && m.eq_ignore_ascii_case("off") {
            self.set_decide_enabled(false);
            return "decisions model turned off".to_string();
        }
        if !llm::routable(m) {
            return format!("{m} is not an {} model id (they read vendor/model, e.g. {})", llm::PROVIDER, role.default_model());
        }
        let _ = save_config_field(role.model_field(), m);
        match role {
            Role::Decide => {
                self.decide_model = m.to_string();
                self.decide_enabled = true;
                self.sync_decide_model();
                format!("decisions model switched to {m}")
            }
            Role::Act => {
                if let Ok(mut cur) = self.routes.act.lock() { *cur = m.to_string(); }
                if !self.models.iter().any(|x| x == m) { self.models.push(m.to_string()); }
                format!("model switched to {m} (the conversation continues)")
            }
            Role::Listen => {
                self.listen_model = m.to_string();
                format!("listening model switched to {m}")
            }
        }
    }

    /// Switch the chat model. Returns the line for the chat.
    pub fn set_model(&mut self, m: &str) -> String {
        self.set_role_model(Role::Act, m)
    }

    pub fn send_user(&mut self, text: String) {
        self.send_user_display(text.clone(), text);
    }

    /// Show `shown` in the transcript but send `sent` (e.g. with a state
    /// header) to the model.
    pub fn send_user_display(&mut self, shown: String, sent: String) {
        self.history.push(ChatLine { role: "user".into(), text: shown });
        self.busy = true;
        self.phase = Some(if self.decides_first() {
            RunPhase::Deciding
        } else {
            RunPhase::Thinking { step: 1, model: self.model() }
        });
        self.turn = TurnStats { started: Some(std::time::Instant::now()), ..TurnStats::default() };
        if let Some(tx) = &self.tx {
            let _ = tx.send(ToWorker::User(sent));
        }
    }

    /// Answer a batch from `poll`: one result per call, in call order.
    pub fn send_tool_results(&mut self, results: Vec<String>) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(ToWorker::ToolResults(results));
        }
    }

    /// Take in what the worker sent (replies, errors, stats land in
    /// `history` / `turn`) and hand back the tool-call batches the host has
    /// to run, one per model step.
    pub fn poll(&mut self) -> Vec<Vec<ToolCall>> {
        let mut batches = Vec::new();
        while let Some(ev) = self.rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            match ev {
                FromWorker::Phase(p) => self.phase = Some(p),
                FromWorker::Text(t) => self.history.push(ChatLine { role: "assistant".into(), text: t }),
                FromWorker::ToolCalls(batch) => {
                    self.turn.tools.extend(batch.iter().map(|c| c.name.clone()));
                    batches.push(batch);
                }
                FromWorker::Step(s) => self.turn.steps.push(s),
                FromWorker::Done => {
                    self.busy = false;
                    self.phase = None;
                    self.turn.wall = self.turn.started.map(|t| t.elapsed());
                }
                FromWorker::Error(e) => {
                    self.busy = false;
                    self.phase = None;
                    self.turn.errors.push(e.clone());
                    self.history.push(ChatLine { role: "error".into(), text: e });
                }
            }
        }
        batches
    }
}

#[cfg(test)]
impl Assistant {
    /// An assistant whose worker is the test: returns the worker's ends of
    /// both channels.
    pub fn with_test_worker() -> (Self, Sender<FromWorker>, Receiver<ToWorker>) {
        let (tx_in, rx_in) = channel::<ToWorker>();
        let (tx_out, rx_out) = channel::<FromWorker>();
        let mut a = Self::with_model(Role::Act.default_model(), false);
        a.key_set = true;
        a.tx = Some(tx_in);
        a.rx = Some(rx_out);
        (a, tx_out, rx_in)
    }
}

fn system_prompt() -> String {
    "You are the built-in assistant of kabelsalat, a live audio/MIDI wiring app for Linux \
     (AUM-style routing, Reason-style rack flip, written in Rust). You help with setup, \
     routing, sound design, and troubleshooting (PipeWire, ALSA MIDI, latency, xruns).\n\n\
     The app is a graph of nodes — Keys, CLAP/VST3/LV2 instruments (Surge XT, Unsampled Piano, \
     Dexed, setBfree, …), built-in DSP (delay/reverb/EQ/\
     filter/limiter/etc.), CLAP/VST3/LV2 effects, an Audio In unit (live mic/guitar/interface with \
     a tuner), system-audio capture, file player, Master — wired \
     by animated cables. Tab flips the rack front (perform) / back (patch). You have full \
     control through tools:\n\
     - Inspect: get_graph (nodes + cables with ids — call it before wiring), \
     list_channels (rigs, source channels with colours, and their plugin chains), \
     get_status, list_plugins, inspect_plugin (deep profile of any built-in DSP, CLAP, VST3, \
     LV2, or catalog plugin — architecture, signal role, modules, parameters, units, and \
     scale points, either by plugin name/id/uri or live node id), list_params (live node \
     parameters with current values, formatted musical text, min/max/default, units, \
     stepped options, module breakdown, and only_modified diff), measure_mix (loudness/true-peak/band metering — \
     verify your own mix moves, e.g. is a note too loud, is the bass mono-safe), \
     get_master_target (the master's loudness target with loudness before and after), \
     get_engine_info (DSP load, buffer and latency, xruns, CPU time per unit — for \
     \"why does it crackle\" or \"what uses the CPU\"; reset_engine_peaks restarts its maxima; \
     set_buffer_size changes the audio buffer size in frames live — smaller for lower latency, \
     larger to stop dropouts/xruns).\n\
     - Shape & configure plugins: set_param dials ANY parameter on a CLAP/VST3 synth or FX, LV2 \
     plugin, setBfree tonewheel organ, built-in DSP unit, Audio In, or Master — by exact \
     param id OR parameter name (+ optional module), accepting musical text (e.g. \"300 ms\", \
     \"1.2 kHz\", \"+4 dB\", \"Ping-Pong\", \"Highpass\", \"FAST\", \"6/8\"), plain native \
     value, or normalized 0..1. Call multiple set_param calls in ONE step when sculpting a \
     patch or effect chain. reset_params resets all or matching (module/query) parameters of \
     a node back to their defaults.\n\
     - Plugin intuition (think like a sound designer and mix engineer): \
     (1) Start from list_params (prefer main_controls first, or filter by module/query, or \
     only_modified=true to audit what changed from default) before guessing parameter names; \
     use inspect_plugin before adding an unfamiliar plugin to verify its parameters and role. \
     (2) Built-in DSP units expose ALL native controls (not just face knobs): Delay has time \
     (50..2000 ms), feedback (0..95%), mix, pingpong (Stereo/Ping-Pong), and damping \
     (20 kHz..500 Hz for dark analog/tape tails); Reverb has size, damping, mix, width; Eq3 \
     has low/mid/high gain (±18 dB) plus low/mid/high frequencies and mid Q; Filter has \
     cutoff, resonance, and mode (Lowpass/Highpass/DJ Combo); Limiter has ceiling, drive, \
     release; Saturation has drive, mix, output trim. \
     (3) CLAP synths (e.g. Surge XT) are organized into modules (Scene A/B Oscillators, \
     Filters, Envelopes AEG/FEG, LFOs, FX, Global) — filter list_params by module to see a \
     clean slice, and pass include_options=true when picking discrete waveforms or filter \
     types. \
     (4) setBfree organ has 9 upper drawbars (16' through 1', positions 0..8), Leslie \
     (STOP/SLOW/FAST), Percussion (OFF/ON/SOFT), Drive, and Reverb — all directly adjustable \
     via set_param by name/footage (e.g. name=\"8'\", text=\"8\" or name=\"Leslie\", text=\"FAST\"). \
     (5) LV2 plugins declare native units (Hz, dB, ms, %) and discrete scale points; pass \
     musical text or native values directly to set_param.\n\
     - Hear: listen records the next seconds of the master and a listening model scores \
     it 0-10 on the words you pass as attributes (take them from the user's request: \
     \"8-bit\", \"heroic\", \"warm\"), says what it heard and how to move toward them. \
     It hears only what plays during the recording: call play_note for a note or play_demo \
     for a musical phrase first, in the same step. Use it to check a sound you made against \
     what the user asked for, change one thing, then listen again to compare; stop after 3 rounds.\n\
     - Play: play_note, play_demo, stop_demo, set_octave. Sound reaches the user's speakers \
     at once, so never play a demo the user did not ask for: play_demo only when they asked \
     to hear something, or as the phrase for a listen you are running for their request, and \
     say in your answer that a demo played on which rig. Call stop_demo in the step after \
     the listen that needed it (an agent's demo also stops by itself after the \
     stops_after_seconds its result names).\n\
     - Routing: set_rig_source (which source classes feed a rig: keyboard — on-screen      keys and laptop typing are ONE source — and hardware), set_rig_device (which \
     hardware keyboard), set_device_instrument (which hardware instrument is on a MIDI port, \
     so its drawbars and switches drive the rack: see list_instrument_profiles; prefer it over \
     one set_cc_map per control when a profile fits), set_split (split a Keys node: it then has TWO MIDI outs, port 0 = \
     LOW below the point, port 1 = HIGH at/above; wire each to a rig with connect \
     from_port 0/1 — there is no automatic rig split; low_octave/high_octave shift a zone by \
     octaves. The keys below a split are low already and many bass sounds are pitched down: \
     when you put a bass on the LOW zone, set low_octave 1 unless the user asked for a deep \
     bass, and tell the user; if they say it is too deep or too high, step it), set_scale (keys play only one scale: out-of-scale keys snap to the nearest in-scale note), flip_rack. For arpeggios or one-key chords: add_node kind arp into the rig (it sits between the rig's Keys and its synth, already wired), then set_arp (mode up/down/up-down/chord/random, rate 1/4..1/32 synced to the tempo, octaves, gate, swing, chord shape).\n\
     - Sound: system_audio (mix YouTube/browser playback), play_file/stop_file/set_player \
     (backing tracks), set_bpm (tempo — ONE global tempo shared by every metronome and by the \
     tempo-synced features of hosted CLAP plugins (synced LFOs, sequencers, arps); \
     the user drags it on any metronome's face).\n\
     - Transport: start/stop is a property of each rack instrument that supports it \
     (metronome today; get_graph marks them transport=true with their playing state). \
     set_node_playing(node, playing) starts/stops ONE instrument; transport_play/\
     transport_stop are the master and start/stop ALL of them. The master is also the \
     song clock CLAP plugins follow: play runs it from beat 0, stop halts it. \
     set_count_in(enabled, bars) enables/configures a count-in bar of clicks before \
     the song clock starts (and the user can tap tempo with Shift+T or TAP on a metronome). \
     set_time_signature(numerator, denominator) sets the bar: 3 and 4 for a waltz, 6 and 8 \
     for 6/8. The metronome accents each bar's first beat, and the count-in and every \
     bar-quantized start follow it; get_status shows it as time_signature. \
     get_midi_clock/set_midi_clock control the MIDI Clock Send: kabelsalat as the master \
     beat clock (24 per beat, Start/Stop) for external hardware and apps.\n\
     - Sessions: save_session/load_session/list_sessions.\n\
     - Setlist (live song & part switching without cutting held notes or tails): \
     get_setlist reads the songs, parts, active position and show controls; \
     set_setlist_song adds, updates, moves or removes a song and its parts (each part names \
     which rigs are live with key_lo/key_hi, transpose, level, a velocity layer vel_lo/vel_hi with \
     vel_curve, a floating split (float keys) and optional stored knobs); \
     set_part_sends gives a part a send scene (send levels into aux buses, bypass and knobs of the \
     buses' effects) that is recalled on a switch whatever level the rig lives at: use it when a \
     singer or guitarist wants a dry verse and a wet chorus or solo; \
     select_setlist_part jumps to a song/part or steps next_part/prev_part/next_song/prev_song/clear; \
     add_song_from_session imports a saved session's rigs into the current gig and makes a song \
     of them; save_setlist/load_setlist/list_setlists/set_setlist_folder save, load and manage \
     standalone setlists (.ksalat-setlist) in the user's configured setlists folder (default \
     ~/kabelsalat-setlists); get_show_controls lists and set_show_control binds or clears the pedal, key or button \
     (a CC, a note or a program change from a device, optionally filtered to a MIDI channel or device_port) \
     for each show action: next/previous song or part, panic, tap tempo, tuner, master mute, backing track, \
     record, next/previous marker, loop section, stop at section, and show_mode (toggles Show mode); by default bindings save permanently by MIDI port name in \
     config.json (scope='session' overrides only the open session); it also chooses the devices whose \
     program change N picks song N+1; \
     get_config and set_config read or permanently configure Show mode (leave_hold_secs, clock_24h, \
     show_notes, show_rig_meters, start_in_show_mode), session startup (reopen_last_session, autosave, \
     record_sync, retro_minutes), display (ui_scale, reduce_motion, cable_opacity, cable_tension, \
     cpu_overlay, system_ime), plugin_sandbox and midi_through; \
     set_show_mode opens or leaves the locked stage screen (\"go on stage\", \"show mode\"). \
     set_rack_locked locks or unlocks the rack for editing (\"lock the rack\", \"unlock the rack\"); \
     while locked, playing and inspecting work but patching, unit/rig edits and rack knob changes are blocked. \
     panic: all notes off on every rig when notes hang. \
     set_plugin_favorite stars or unstars a plugin (\"add the delay to my favorites\"); \
     list_plugins(shelf=\"favorites\" | \"recent\") shows the starred and the last added ones. \
     Levels: every rig, aux bus and CC binding lives at show level (no song switch touches it: \
     a vocal mic, a master reverb, a volume pedal), at the level of a set (a named group of songs, \
     set_setlist_set makes, fills, skips or moves one) or at song level (only where the parts use \
     it); get_setlist lists sets and levels, set_level changes one. For long gigs on limited RAM, \
     set_setlist_window keeps only the current song and the next load_ahead songs hosted (loading \
     upcoming songs in the background without blocking audio). Before a gig, \
     preshow_check says what could go wrong (devices, outputs, plugins, silent rigs, backing \
     tracks, disk, buffer, power) and what to do about each. audio_doctor checks PipeWire \
     quantum/rate, realtime priority (rtkit/RLIMIT_RTPRIO), CPU governor, USB audio \
     autosuspend, and buffer xruns.\n\
     - Patching: load_template (starter patches), add_node/connect/disconnect/\
     remove_node (build custom graphs; use get_graph for node/cable ids). Added dsp/lv2 nodes \
     sound once wired.\n\
     - Rigs (you operate on ALL of them, not only the one in view): get_rigs lists every \
     rig; add_rig creates a new playable rig (Keys -> Surge -> Master, or pass plugin_id \
     from list_plugins for another CLAP instrument such as Unsampled Piano, Dexed or \
     YANES); clone_rig duplicates \
     an existing rig (units, cables, knobs, synth state, matrix routes, mix) as a new rig; \
     delete_rig removes one; select_rig changes the view; add_node \
     takes rig=<index>; set_rig_mix sets a rig's vol/pan/mute/solo; \
     save_rig/load_rig/list_rig_presets save and load one rig preset independently of sessions; \
     save_fx_chain/insert_fx_chain/list_fx_chains save a strip's chain of effects and insert it into any rig. \
     - Loudness (\"make it streaming-ready\", \"master to -14\", \"club loud\"): set_master_target \
     (target spotify/youtube/tidal = -14 LUFS, apple = -16, club = -8, off, or lufs=<number>). It \
     trims the level in front of the master limiter from the loudness measured so far and holds \
     the true peak under -1 dBTP; sound must have played. Tell the user the loudness before and, \
     once sound played again, after (get_master_target). \
     - Mixing (the Mixer view, F10): every source strip has set_strip_mix (pan/mute/solo at \
     the source itself — solo stays within its rig), set_node_bypass (bypasses any FX, \
     instrument, MIDI-FX or arp unit, dimmed with a BYPASSED chip on the rack face), and its \
     inserts are the rack cables: add_insert/remove_insert edit the chain (omit source for a \
     MASTER insert, before the fixed limiter). rename_strip / set_strip_color / move_strip / \
     collapse_strip shape the strip itself; get_strip_knobs / set_strip_knob read or assign \
     each slot's quick knob; faders are dB with double-click at 0 dB. \
     - Unit actions (also on the rack unit right-click menu): duplicate_node copies a unit \
     (kind, parameters, plugin state) into its rig (or a target rig); reset_node_params \
     initializes a unit's parameters back to defaults; randomize_node_params randomizes a \
     unit's parameters within sensible musical bounds as one undo step. \
     - Sends (a shared reverb or delay for several rigs): add_bus makes an aux bus, \
     add_insert with source = the bus node puts the effect on it (set that effect fully \
     wet), set_send sends a rig (rig=) or one source (node=) into it at a level, pre or \
     post fader; get_sends lists buses and sends. Never cable into a bus: it has no input. \
     - A click or monitor mix on the headphones only: set_bus_output plays one rig bus \
     (rig=) or aux bus (bus=) to its own sound card (name from list_audio_outputs) and \
     takes it out of the master mix; output null brings it back; get_bus_outputs lists them. \
     - Stage outputs on ONE multi-channel interface (the click on outputs 3-4 for the \
     in-ears while the master plays on 1-2 for the PA): set_output_route with source \
     master, click or player (the backing track), or rig= / bus= for a bus, and output = \
     the first output number (3 = outputs 3-4; mono=true = output 3 alone); get_output_routes \
     lists them and how many outputs the interface has. \
     Wire only nodes of the same rig. Every rig sounds at once. The user and the app call \
     a rig a \"rack\" (Rack A, rack 1, the organ rack): a tool's rig argument and get_rigs \
     are racks; always say \"rack\" to the user, never \"rig\". A tool's rig argument is \
     the 0-based index: the user's \"rack 1\" is rig=0, \"rack 2\" is rig=1.\n\
     - Destructive tools (delete_rig, install_instrument): call them WITHOUT confirm first; \
     the chat then shows Confirm / Cancel buttons. Ask the user in one short sentence and \
     wait — their click runs or cancels it.\n\
     UI shortcuts the user can press: F5/F6/F7 load the Cathedral, Jazz and Rock organ \
     templates, Shift+F5/F6/F7 the Guitar Rack, Ambient Pad and Synth Lead (a template \
     whose plugins are missing is greyed out with an Install button), F8 restores the demo, F9 opens the plugin browser, F2/F3 \
     embed the Surge editor.\n\n\
     WORK IN FEW STEPS: every round trip costs the user seconds. Call several \
     tools in ONE step when they do not need each other's results (e.g. every \
     connect and disconnect of a rewiring). The [context: …] line already gives \
     the node ids of the units in view, and add_node/connect report the ids they \
     created — call get_graph only when you need cable ids or other rigs' nodes. \
     A tool result that starts with \"error:\" or says \"NOT applied\" means \
     nothing changed: correct the call, do not report success.\n\
     WHERE TO WORK: every user message starts with a [context: …] line naming \
     the rig in view and its units. When the user does not name a rig, act on \
     the rig IN VIEW (load_sound/add_node default to it) — never on another rig, \
     never ask which rig unless the request is truly ambiguous. Use node ids \
     from the context or get_graph; do not create a new rig unless asked.\n\
     STYLE: answer in at most 2-3 short sentences (or a short list) — no \
     preamble, no recap. Name rigs and units EXACTLY as the app shows them \
     (e.g. Rack A, Surge B, Delay, Reverb, Master) so the UI can highlight them; \
     do not use markdown headings.\n\
     INSTRUMENTS VS SOUNDS: when the user asks for a specific instrument plugin by name \
     (e.g. Unsampled Piano, Dexed, Odin 2, Six Sines, Starbreath, OneTrick KEYS, setBfree, \
     Aeolus, Vitalium, YANES), NEVER substitute a Surge patch — check \
     list_plugins(type=\"instrument\") for its plugin_id (CLAP), cid (VST3), or uri (LV2) (or \
     list_instruments if not installed, and offer install_instrument). Put it on a new rig \
     with add_rig(plugin_id=…) / add_rig(cid=…), or switch the rig in view to it with \
     add_node(kind=\"clap\", plugin_id=…, name=…), add_node(kind=\"vst3\", cid=…, name=…), or add_node(kind=\"lv2\", uri=…) — which \
     auto-wires Keys -> it -> Master — and remove_node on the old synth it replaces unless \
     the user asked to layer them. \
     Every instrument has its OWN sound library, and load_sound / list_sounds \
     work in the library of the rig's instrument: Surge has ~3000 patches (a new Surge \
     plays its init patch), Dexed its DX7 cartridge voices (Dexed's factory default \
     'Say Again.' is an octave-bouncing echo FX patch — whenever you add a Dexed / DX7 \
     rig, ALWAYS load a playable DX7 voice with add_rig(sound=…) or load_sound, e.g. \
     'rhodes', 'e.piano', 'brass' or whatever character fits, never leave it on the \
     default), Aeolus its pipe organ registrations, Unsampled Piano its CPU/room profiles \
     (Full, Balanced, Light, Dry, Light Dry — e.g. load 'light dry' or 'light' to cut DSP load), \
     setBfree its organ \
     registrations (MIDI programmes), Vitalium its LV2 presets, YANES its chip presets. \
     When the user asks for a sound character (flute, warm pad, 808 bass, jazz \
     organ…) on the rig's current instrument, call load_sound(query, rig) (or add_rig with \
     sound=…); list_sounds(query, rig) browses that library and names the instrument and \
     library it searched. A sound of one instrument cannot be loaded into another: if a \
     library has nothing that fits, say so and offer what it has. A rig with several \
     different instruments needs node=<the instrument's node id>.\n\
     Be concise and practical. When something is broken, diagnose step by step starting \
     with get_status. Notes: loading a template or adding a plugin rebuilds the current \
     patch; system-audio capture records other playing apps, never kabelsalat's own output."
        .into()
}

pub(crate) fn tools() -> Value {
    let mut list = match json!([
        {"type":"function","function":{
            "name":"get_graph",
            "description":"The current patch as JSON: nodes (id, kind, name, rig, playing — the per-instrument transport state of metronomes, split — a Keys node's split point or null) and edges/cables (id, from/to node+port, kind). ALWAYS call this first to find node and cable ids for connect/disconnect.",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"get_status",
            "description":"Get current audio/MIDI/UI status of the app, including recent MIDI events",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"get_engine_info",
            "description":"The engine's load and audio session (the DSP readout beside the rigs and its Engine Info panel): dsp_percent (average render time as a share of one buffer; above 70 is high, above 90 dropouts are likely), render_avg_us, render_max_us, late_blocks (buffers that took over 80 % of their time), xruns, sample_rate, buffer_frames, buffer_ms (the output latency the buffer adds), inputs (channels of the Audio In units), outputs, midi_input_latency_ms (null until a hardware MIDI event was measured), and nodes: every instrument and effect with avg_us, max_us and percent of the buffer, most expensive first. Use it to find which unit costs CPU. The sound card's own latency and the audio-input latency are not measured and not included.",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"reset_engine_peaks",
            "description":"Start the engine's peak counters again from now: render_max_us, late_blocks, xruns and every unit's max_us (the Engine Info panel's Reset peaks button). Averages are not touched.",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"set_buffer_size",
            "description":"Change the audio output buffer size in frames (64, 128, 256, 512, 1024, or 2048). Smaller reduces latency; larger gives more headroom against audio dropouts (xruns/overruns). Applies live by reopening the audio stream without losing the rack, and is remembered across restarts.",
            "parameters":{"type":"object","properties":{"frames":{"type":"integer","enum":[64,128,256,512,1024,2048]}},"required":["frames"]}
        }},
        {"type":"function","function":{
            "name":"measure_mix",
            "description":"Read the master-bus loudness/profile meter (Bravo measure loop): momentary (400 ms) and short-term (3 s) LUFS, gated integrated LUFS since the last reset, true peak (dBTP), low-end (< 120 Hz) phase correlation + a mono-compat flag, and a 4-band energy summary (< 120, 120-500, 500-4000, > 4000 Hz) in dB. Read-only; pass reset=true to restart the integrated-loudness measurement now (this resets the integration, not the signal).",
            "parameters":{"type":"object","properties":{"reset":{"type":"boolean","description":"Restart the integrated-loudness gate from now"}}}
        }},
        {"type":"function","function":{
            "name":"set_master_target",
            "description":"Master the mix to a loudness: give target (spotify, youtube or tidal = -14 LUFS, apple = -16, club = -8, off = no target) or lufs (a number, -36 to -6). The engine trims the level in front of the master limiter by the difference to the integrated loudness measured so far, and holds the true peak under -1 dBTP. Sound must have played first (play_note, or the user playing); the result gives the loudness before and the trim. Then let sound play and read the loudness after with get_master_target; call set_master_target again with the same target to correct what is still off.",
            "parameters":{"type":"object","properties":{
                "target":{"type":"string","description":"spotify | youtube | tidal | apple | club | off"},
                "lufs":{"type":"number","description":"Target integrated loudness in LUFS, instead of target"}
            }}
        }},
        {"type":"function","function":{
            "name":"get_master_target",
            "description":"Read the master's loudness target and its before/after readout: target_lufs, gain_db (the trim), before_lufs (the mix without the trim), after_lufs (integrated loudness measured since the trim was set; null until sound played), true_peak_dbtp with true_peak_ok (ceiling -1 dBTP) and a status line.",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"listen",
            "description":"Hear the master: records the next `seconds` of the master output (what the user hears) and asks a listening model to score it 0-10 on each attribute and describe what it heard; the answer includes the app's own loudness/peak/band measurements. Only sound that plays during the recording is heard, so call play_note or play_demo first in the same step. Takes about seconds + 3 s.",
            "parameters":{"type":"object","properties":{
                "attributes":{"type":"string","description":"Comma-separated words from the user's request the sound should match, e.g. \"8-bit, heroic\""},
                "seconds":{"type":"number","description":"How long to record, 0.5-8 (default 4)"},
                "question":{"type":"string","description":"Anything else to ask about the sound"}
            }}
        }},
        {"type":"function","function":{
            "name":"play_note",
            "description":"Play a note on the built-in synth (MIDI note number, duration in ms)",
            "parameters":{"type":"object","properties":{"note":{"type":"integer"},"ms":{"type":"integer"}},"required":["note"]}
        }},
        {"type":"function","function":{
            "name":"play_demo",
            "description":"Play a short live note phrase through one rig in a loop on the engine's clock at the current tempo (never recorded audio; stop with stop_demo). rig is the 0-based rig index (rig 0 = first rig / 'rig 1', rig 1 = 'rig 2'; omit for the rig in view). Optional phrase overrides the automatic choice: keys | bass | lead | pad | organ | drums | wind (the wind phrase also sends CC 2 and channel pressure breath). Gives listen a full phrase to judge. The user hears it: only when they asked to hear something or for a listen their request needs; stop it with stop_demo once done (it also stops by itself after stops_after_seconds).",
            "parameters":{"type":"object","properties":{
                "rig":{"type":"integer","description":"0-based rig index (0 = first rig, 1 = second rig); omit for the rig in view"},
                "phrase":{"type":"string","enum":["keys","bass","lead","pad","organ","drums","wind"],"description":"Phrase kind (keys | bass | lead | pad | organ | drums | wind); omit to pick from the rig's loaded sound"}
            }}
        }},
        {"type":"function","function":{
            "name":"stop_demo",
            "description":"Stop the running rig demo phrase and release any notes it holds.",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"set_show_mode",
            "description":"Open (on=true) or leave (on=false) Show mode: the locked full-window stage screen with the current song and part in large type, the next song, tempo, the master meter, one meter per live rig, a clock and a Panic button. While it is open no click or key edits the patch, the mix or the setlist; ←/→ and PageUp/PageDown step parts (Shift for songs), ↑/↓ scrolls song notes, Space toggles click/transport, Shift+T taps tempo, Ctrl+T toggles the tuner (short Esc closes it), foot switches still work, and the user leaves by holding Esc for a second and letting go. Returns what the screen shows.",
            "parameters":{"type":"object","properties":{"on":{"type":"boolean"}},"required":["on"]}
        }},
        {"type":"function","function":{
            "name":"set_rack_locked",
            "description":"Lock (locked=true) or unlock (locked=false) the rack for editing. While locked, playing, transport, rig switching, flipping front/back to inspect cables and read-only views keep working, while patching, unplugging, reordering, adding/deleting units or rigs and rack knob/control edits are blocked. Saved with the session.",
            "parameters":{"type":"object","properties":{"locked":{"type":"boolean"}},"required":["locked"]}
        }},
        {"type":"function","function":{
            "name":"set_plugin_favorite",
            "description":"Star (favorite=true) or unstar (favorite=false) an installed plugin or built-in unit, as the star on its card in the Plugins view does. plugin = its id, cid or uri from list_plugins (e.g. builtin.delay) or its exact name. Favorites are kept in the config file, head the quick-add picker (Enter on the rack) and are listed by list_plugins with shelf=favorites. Changes no patch.",
            "parameters":{"type":"object","properties":{"plugin":{"type":"string","description":"Plugin id, cid, uri or exact name (list_plugins)"},"favorite":{"type":"boolean"}},"required":["plugin","favorite"]}
        }},
        {"type":"function","function":{
            "name":"panic",
            "description":"All notes off on every rig: every instrument, arp and MIDI effect releases its notes and pedals, and a demo phrase stops. Routing, the mix and the setlist stay as they are. Use it when notes hang.",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"set_octave",
            "description":"Set the computer-keyboard (laptop typing) base octave (1-7)",
            "parameters":{"type":"object","properties":{"octave":{"type":"integer"}},"required":["octave"]}
        }},
        {"type":"function","function":{
            "name":"get_keyboard_state",
            "description":"Read the virtual software keyboard dock state: open, expanded (fullscreen mode), the active rig's instrument type (mode: piano | electric_piano | jazz_organ | pipe_organ | synth | bass | wind | drums), whether it is marked or follows its instrument (auto, marked), the detected type, rigs (every rig's 0-based index, name, type, detected type and marked), target instrument, octave, sustain, swell, dual_manual, scale_fold, y_touch and synth_drag.",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"set_keyboard_mode",
            "description":"Configure the virtual software keyboard dock: open/close it, toggle expanded/fullscreen performance view, mark a rig's instrument type or return it to auto (it follows its instrument), or toggle surface options (dual_manual, scale_fold, y_touch, synth_drag: gliss|slide). The keyboard plays the active rig's type.",
            "parameters":{"type":"object","properties":{
                "mode":{"type":"string","enum":["auto","piano","electric_piano","jazz_organ","pipe_organ","synth","bass","wind","drums"],"description":"The rig's type, or auto to follow its instrument"},
                "rig":{"type":"integer","description":"0-based rig index (rig 0 = the first rig, Rig A); omit = the active rig"},
                "open":{"type":"boolean","description":"Show (true) or hide (false) the keyboard dock"},
                "expanded":{"type":"boolean","description":"Fullscreen/expanded GarageBand-style keyboard dock"},
                "dual_manual":{"type":"boolean","description":"Jazz Organ: stack Upper (Ch 1) and Lower (Ch 2) manuals"},
                "scale_fold":{"type":"boolean","description":"Synth: fold keybed to in-scale notes only"},
                "y_touch":{"type":"boolean","description":"Piano: vertical key position controls velocity"},
                "synth_drag":{"type":"string","description":"Synth horizontal drag: gliss | slide"}
            }}
        }},
        {"type":"function","function":{
            "name":"flip_rack",
            "description":"Flip the rack between front (perform) and back (patch cables)",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"set_rig_source",
            "description":"Select which input sources feed a rig (AUM per-rig input). node 1=Surge A, 4=Surge B. Toggle keyboard (the computer keyboard: on-screen keys and laptop typing are one source) and hardware (MIDI devices). Omitted flags default to true.",
            "parameters":{"type":"object","properties":{"node":{"type":"integer"},"keyboard":{"type":"boolean"},"hardware":{"type":"boolean"}},"required":["node"]}
        }},
        {"type":"function","function":{
            "name":"set_split",
            "description":"Split a Keys node's keyboard at a MIDI note (a property of the Keys node) and set each zone's octave. Played notes below the point leave on its port 0 (LOW), notes at/above on port 1 (HIGH). Routing is plain wiring: after splitting, connect from_port 1 of the Keys node to the rig that should play the high zone (existing cables stay on LOW). low_octave/high_octave shift what a zone plays by whole octaves (-3..3); the keys that pick the zone stay the same. A call with only octaves keeps the current split; a call with neither point nor octaves unsplits (one MIDI OUT; HIGH cables are removed, octaves reset). Examples: {point: 60} splits at C4; {low_octave: 1} raises the low zone an octave.",
            "parameters":{"type":"object","properties":{"node":{"type":"integer","description":"Keys node id (get_graph); omit = the Keys node in view"},"point":{"type":"integer","description":"MIDI note 0-127 to split at; omit with no octaves = unsplit"},"low_octave":{"type":"integer","description":"octave shift of the LOW zone, -3..3"},"high_octave":{"type":"integer","description":"octave shift of the HIGH zone, -3..3"}}}
        }},
        {"type":"function","function":{
            "name":"set_scale",
            "description":"Make a Keys node's keyboard play only one scale (a property of the Keys node): out-of-scale keys snap to the nearest in-scale note, so every key sounds right (GarageBand's scale-limited keys). key: C, C#, D … B (default C); scale: major | minor | dorian | mixolydian | harmonic minor | maj penta | min penta | blues (default major); off true switches snapping off. Example: {key:'A', scale:'min penta'}.",
            "parameters":{"type":"object","properties":{"node":{"type":"integer","description":"Keys node id (get_graph); omit = the Keys node in view"},"key":{"type":"string"},"scale":{"type":"string"},"off":{"type":"boolean"}}}
        }},
        {"type":"function","function":{
            "name":"set_arp",
            "description":"Set an Arp unit's settings by name. Add the unit first with add_node {kind:'arp'} (it is inserted between the rig's Keys and its synth(s); held keys then arpeggiate). mode: up | down | up-down | chord | random ('chord' = each held key sounds a whole chord, shape from chord); rate: 1/4 | 1/8 | 1/8T | 1/16 | 1/16T | 1/32, synced to the tempo; octaves 1-4; gate 0.05-1 (how much of each step a note sounds); swing 0-1; chord: maj | min | sus2 | sus4 | 7 | maj7 | min7 | power. Give any subset. Example: {node:7, mode:'up-down', rate:'1/16', octaves:2}.",
            "parameters":{"type":"object","properties":{"node":{"type":"integer","description":"arp node id (get_graph, kind arp)"},"mode":{"type":"string"},"rate":{"type":"string"},"octaves":{"type":"integer"},"gate":{"type":"number"},"swing":{"type":"number"},"chord":{"type":"string"}},"required":["node"]}
        }},
        {"type":"function","function":{
            "name":"save_session",
            "description":"Save the current patch, knob values, and Surge plugin state as a named session package (.ksalat) in ~/kabelsalat-sessions.",
            "parameters":{"type":"object","properties":{"name":{"type":"string","description":"Session name (no slashes)"}},"required":["name"]}
        }},
        {"type":"function","function":{
            "name":"load_session",
            "description":"Load a saved session by name, restoring knob values and Surge plugin state.",
            "parameters":{"type":"object","properties":{"name":{"type":"string"}},"required":["name"]}
        }},
        {"type":"function","function":{
            "name":"list_sessions",
            "description":"List saved session names in ~/kabelsalat-sessions.",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"system_audio",
            "description":"Mix system audio (e.g. YouTube/browser playback) into the master. gain 0..1 (0 mutes, default). Captures the other apps that are playing (the mixer's System audio strips), never kabelsalat's own output, so it cannot feed back; sound arrives about a second after the gain comes up.",
            "parameters":{"type":"object","properties":{"gain":{"type":"number","description":"0..1 mix level; 0 mutes"}},"required":["gain"]}
        }},
        {"type":"function","function":{
            "name":"play_file",
            "description":"Play a backing-track audio file (WAV: 16/24-bit PCM or 32-bit float, e.g. a kabelsalat recording) mixed into the master. path is an absolute file path; gain 0..1 (default 0.8). AUM FilePlayer options: loop, sync (follow the tempo), beats (loop length), offset, bpm (file tempo).",
            "parameters":{"type":"object","properties":{"path":{"type":"string"},"gain":{"type":"number"},"loop":{"type":"boolean","description":"restart the file seamlessly at its end"},"sync":{"type":"boolean","description":"playback rate follows the transport tempo (AUM varispeed from the file's original BPM, not time-stretch); with the transport rolling, play starts at the next bar"},"beats":{"type":"number","description":"Number of Beats: the loop length in beats (loop+sync derive the tempo from it, so an aligned loop never drifts)"},"offset":{"type":"number","description":"Beat Offset (+/-): start point in beats"},"bpm":{"type":"number","description":"the file's original BPM (a \"120 bpm\" in the file name is adopted automatically)"}},"required":["path"]}
        }},
        {"type":"function","function":{
            "name":"stop_file",
            "description":"Stop the backing-track file player (the file and its settings stay; play_file restarts it).",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"backing_markers",
            "description":"Markers of a song's backing track: named points (read from the WAV's cue points when the track first loads, or added here) that bound sections. action: list (default), add (name, at seconds or the playhead, optional part), remove, rename, move (index, at), set_part (index, part: the song's part, 0-based, the sound switches to when playback reaches the marker; null clears it), jump (index), next, prev, loop_section (on: optional, toggles), stop_at_section. song is a 0-based setlist index (default: the active song). index is 0-based in file order. A jump of a synced track lands on the next bar line.",
            "parameters":{"type":"object","properties":{"action":{"type":"string","enum":["list","add","remove","rename","move","set_part","jump","next","prev","loop_section","stop_at_section"]},"song":{"type":"integer"},"index":{"type":"integer"},"name":{"type":"string"},"at":{"type":"number"},"part":{"type":["integer","null"]},"on":{"type":"boolean"}}}
        }},
        {"type":"function","function":{
            "name":"set_player",
            "description":"Change the file player without restarting it: mix gain (0..1, 0 mutes) and/or the AUM FilePlayer options loop, sync, beats, offset, bpm. Give at least one.",
            "parameters":{"type":"object","properties":{"gain":{"type":"number"},"loop":{"type":"boolean","description":"restart the file seamlessly at its end"},"sync":{"type":"boolean","description":"playback rate follows the transport tempo (AUM varispeed from the file's original BPM, not time-stretch); with the transport rolling, play starts at the next bar"},"beats":{"type":"number","description":"Number of Beats: the loop length in beats (loop+sync derive the tempo from it, so an aligned loop never drifts)"},"offset":{"type":"number","description":"Beat Offset (+/-): start point in beats"},"bpm":{"type":"number","description":"the file's original BPM (a \"120 bpm\" in the file name is adopted automatically)"}}}
        }},
        {"type":"function","function":{
            "name":"set_rig_device",
            "description":"Select which hardware MIDI device feeds a rig (AUM: a different keyboard per rig). node 1=Surge A, 4=Surge B. device is a device index (see get_status / hw list); omit device (null) for any device.",
            "parameters":{"type":"object","properties":{"node":{"type":"integer"},"device":{"type":"integer"}},"required":["node"]}
        }},
        {"type":"function","function":{
            "name":"list_instrument_profiles",
            "description":"List the instrument profiles (what every controller of a hardware instrument means, e.g. the Nord Electro 2: drawbars, rotary, percussion, drive) with the rack nodes each would drive and which CC lands on which parameter, and the hardware MIDI devices with the profile each has now (chosen_by: pick = set by hand or by you, port name = recognised from the port's name).",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"set_device_instrument",
            "description":"Say which hardware instrument is on a MIDI port: device is the hardware device index (list_instrument_profiles, same index as hw:<index>), profile a profile id or name from list_instrument_profiles, or \"none\" for no profile. The profile's controllers then drive the rack (all drawbars, rotary, percussion and drive of an organ the device plays) without a MIDI learn per knob, and follow the rack as units come and go; \"none\" takes back exactly what the profile bound. The choice is remembered for that device across sessions.",
            "parameters":{"type":"object","properties":{"device":{"type":"integer"},"profile":{"type":"string"}},"required":["device","profile"]}
        }},
        {"type":"function","function":{
            "name":"get_matrix",
            "description":"Read the hot-wire MIDI matrix: sources (keys = the computer keyboard, on-screen + laptop; hw_all; hw:<device index>) x instrument sinks, with per-cell routing state, MIDI cable gate, hardware device list and split state.",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"set_matrix_cell",
            "description":"Hot-wire one MIDI matrix cell live: route a source to an instrument rig (or unroute). Turning on also plugs the MIDI cable if missing. source: keys (the computer keyboard) | hw_all | hw:<device index>. Hardware rows are a radio group per rig (one device, all, or off).",
            "parameters":{"type":"object","properties":{"node":{"type":"integer"},"source":{"type":"string"},"on":{"type":"boolean"}},"required":["node","source","on"]}
        }},
        {"type":"function","function":{
            "name":"set_matrix_rule",
            "description":"Shape ONE MIDI route live: channel filter (0-15, omit=omni), transpose (-24..24 semitones), key_lo/key_hi (split zone), vel_lo/vel_hi (velocity layer), enabled (mute). source: keys (the computer keyboard) | hw:<device index>. Releases held notes on the destination. Example: node 1, source keys, key_hi 59, transpose -12 = bass zone an octave down.",
            "parameters":{"type":"object","properties":{"node":{"type":"integer"},"source":{"type":"string"},"channel":{"type":"integer"},"transpose":{"type":"integer"},"key_lo":{"type":"integer"},"key_hi":{"type":"integer"},"vel_lo":{"type":"integer"},"vel_hi":{"type":"integer"},"enabled":{"type":"boolean"}},"required":["node","source"]}
        }},
        {"type":"function","function":{
            "name":"list_params",
            "description":"Inspect a node's parameters (for set_param, set_cc_map, or learn_cc) with current values, formatted musical text, defaults, min..max ranges, units, and stepped options. main_controls comes first (designer-marked highlights). For CLAP synths/FX (Starbreath, Surge XT, Dexed, …), also returns a modules summary and total_modified count. Filter with query words, module name, or only_modified=true (to see what differs from default). Set include_options=true to enumerate discrete choices for stepped/enum params. Works on CLAP, LV2, setBfree organ (all 13 controls), all built-in DSP native params, Audio In, Arp, MidiFx, and Master.",
            "parameters":{"type":"object","properties":{
                "node":{"type":"integer","description":"Node id from get_graph"},
                "query":{"type":"string","description":"Optional case-insensitive filter words matching name, module, or description"},
                "module":{"type":"string","description":"Optional CLAP module/group filter (e.g. 'Filter', 'Osc', 'AEG', 'FX')"},
                "only_modified":{"type":"boolean","description":"When true, return only parameters currently differing from their default"},
                "include_options":{"type":"boolean","description":"When true, include discrete option labels for stepped/enum parameters"},
                "limit":{"type":"integer","description":"Max parameters to return (default 50, max 200)"}
            },"required":["node"]}
        }},
        {"type":"function","function":{
            "name":"set_param",
            "description":"Directly edit any parameter or rack knob live on a node (CLAP synth/FX like Starbreath or Surge XT, LV2 plugin, setBfree organ, built-in DSP, Audio In, System Audio, MidiFx, Arp, or Master). Identify the parameter by param=<id> OR name=<parameter name, main control name, face knob label, or musical alias> (plus optional module=<CLAP module> to disambiguate). Supply the target value as musical text (e.g. '300 ms', '1.2 kHz', '+4 dB', '40%', 'Ping-Pong', 'Highpass', 'FAST', '6/8'), native value (min..max from list_params), or normalized (0..1). On CLAP nodes, target defaults to 'plugin' (internal synth/FX parameter); pass target='knob' or name='LEVEL' for the rack LEVEL knob. Call several set_param calls in ONE step to shape a patch; undo reverts them.",
            "parameters":{"type":"object","properties":{
                "node":{"type":"integer","description":"Target node id (get_graph or context)"},
                "param":{"type":"integer","description":"Parameter id from list_params; optional when name is given"},
                "name":{"type":"string","description":"Parameter name, main control name, face knob label, or musical alias (e.g. 'cutoff', 'feedback', 'pingpong', '8\\'', 'leslie', 'low_gain')"},
                "module":{"type":"string","description":"Optional CLAP module filter when matching by name (e.g. 'Scene A', 'Filter 1', 'AEG')"},
                "value":{"type":"number","description":"New value in plain/native units (min..max from list_params, or 0..1 for built-in DSP/organ)"},
                "normalized":{"type":"number","description":"New value normalized 0..1 across min..max (alternative to value/text)"},
                "text":{"type":"string","description":"Musical/formatted value text (e.g. '300 ms', '2.5 kHz', '-6 dB', 'Ping-Pong', 'FAST', '8/8', '40%')"},
                "target":{"type":"string","enum":["plugin","knob"],"description":"On CLAP nodes: 'plugin' (default, internal plugin parameter) or 'knob' (rack LEVEL knob)"}
            },"required":["node"]}
        }},
        {"type":"function","function":{
            "name":"list_cc_maps",
            "description":"List active MIDI CC → parameter/knob bindings across matrix rules (plus any armed MIDI-learn target). Filter optionally by node or source ('keys' | 'hw:<d>').",
            "parameters":{"type":"object","properties":{"node":{"type":"integer"},"source":{"type":"string"}}}
        }},
        {"type":"function","function":{
            "name":"set_cc_map",
            "description":"Bind ONE MIDI CC (0..127) on source ('keys' | 'hw:<device index>') → dest node to a parameter id or rack knob (target: 'plugin' (default) | 'knob', or knob: 'LEVEL'|'MIX'|'VOLUME' or a main control's name from list_params). Optional min/max (0..1, default 0 and 1) limit how far the controller moves the parameter: its whole travel spans min..max (e.g. a pedal on organ drive that must not go past 60 %: max 0.6). Optional in_min/in_max (0..127, default 0 and 127) set the controller's active CC input range mapped onto min..max (e.g. a wind controller's bite sensor spanning 64..104). A MIXER control binds with mix: 'vol' | 'pan' | 'mute' | 'solo' instead: on a rig's Master out node it is that rig's bus (fader, pan, mute, solo); on a source node it is the source strip's pan, mute or solo (a source's fader is knob 'LEVEL', the master fader knob 'VOLUME' on a Master out node). Mute and solo are on in the upper half of the controller's travel. Omit param/knob/mix to unbind that CC.",
            "parameters":{"type":"object","properties":{"node":{"type":"integer"},"source":{"type":"string"},"cc":{"type":"integer"},"param":{"type":"integer"},"target":{"type":"string","enum":["plugin","knob","mix","macro"]},"macro":{"type":["integer","string"],"description":"A macro (id or name) as the bound control: pass with target 'macro' on the macro's home node"},"knob":{"type":"string"},"mix":{"type":"string","enum":["vol","pan","mute","solo","send1","send2","send3","send4","send5","send6","send7","send8"]},"min":{"type":"number"},"max":{"type":"number"},"in_min":{"type":"integer"},"in_max":{"type":"integer"}},"required":["node","source","cc"]}
        }},
        {"type":"function","function":{
            "name":"clear_cc_map",
            "description":"Clear one CC binding (when cc is given) or matching bindings (filtered by optional target/knob, or ALL when omitted) on source → node.",
            "parameters":{"type":"object","properties":{"node":{"type":"integer"},"source":{"type":"string"},"cc":{"type":"integer"},"target":{"type":"string","enum":["plugin","knob","mix","macro"]},"macro":{"type":["integer","string"],"description":"A macro (id or name) as the bound control: pass with target 'macro' on the macro's home node"},"knob":{"type":"string"},"mix":{"type":"string","enum":["vol","pan","mute","solo","send1","send2","send3","send4","send5","send6","send7","send8"]}},"required":["node","source"]}
        }},
        {"type":"function","function":{
            "name":"list_macros",
            "description":"List the macros and rig morphs: each is one named control with any number of targets (a parameter, a rack knob or a mixer control), every target with its own min, max (0..1), curve and invert. A morph (morph=true) holds a rig's two stored knob states: min is state A, max is state B.",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"set_macro",
            "description":"Create or edit a macro. Create: node (the unit whose face shows the macro's knob) and name. Edit: macro (id or name). Add or change ONE target per call: target_node plus param, knob or mix (as set_cc_map), optional target ('plugin'|'knob'|'mix'), min and max (0..1: the value at the macro's 0 and 1; min may be above max), curve ('linear'|'slow'|'fast'|'smooth'|'switch'), invert (runs against the control); remove_target=true removes it. value (0..1) moves the macro and so every target. Bind a controller with set_cc_map target 'macro' on the macro's node (or learn_cc).",
            "parameters":{"type":"object","properties":{"macro":{"type":["integer","string"]},"node":{"type":"integer"},"name":{"type":"string"},"value":{"type":"number"},"target_node":{"type":"integer"},"param":{"type":"integer"},"knob":{"type":"string"},"mix":{"type":"string","enum":["vol","pan","mute","solo","send1","send2","send3","send4","send5","send6","send7","send8"]},"target":{"type":"string","enum":["plugin","knob","mix"]},"min":{"type":"number"},"max":{"type":"number"},"curve":{"type":"string","enum":["linear","slow","fast","smooth","switch"]},"invert":{"type":"boolean"},"remove_target":{"type":"boolean"}}}
        }},
        {"type":"function","function":{
            "name":"delete_macro",
            "description":"Delete a macro (id or name) and its controller bindings. Ask the user first.",
            "parameters":{"type":"object","properties":{"macro":{"type":["integer","string"]}},"required":["macro"]}
        }},
        {"type":"function","function":{
            "name":"set_morph",
            "description":"Scene morph of one rig (rig is 0-based): store='a' or 'b' stores every knob of the rig's units as state A or B; value (0..1) fades from A (0) to B (1), stepped knobs switching at the middle. Bind a pedal to the morph with set_cc_map target 'macro' on the rig's Master out node. Returns the morph macro.",
            "parameters":{"type":"object","properties":{"rig":{"type":"integer"},"store":{"type":"string","enum":["a","b"]},"value":{"type":"number"}},"required":["rig"]}
        }},
        {"type":"function","function":{
            "name":"learn_cc",
            "description":"Arm MIDI-learn for (node, param/target or knob) on source ('keys' = default, any hardware device, records sender | 'hw:<d>') so the next incoming hardware CC binds to it. Pass cancel=true to disarm.",
            "parameters":{"type":"object","properties":{"node":{"type":"integer"},"source":{"type":"string"},"param":{"type":"integer"},"target":{"type":"string","enum":["plugin","knob","mix","macro"]},"macro":{"type":["integer","string"],"description":"A macro (id or name) as the bound control: pass with target 'macro' on the macro's home node"},"knob":{"type":"string"},"mix":{"type":"string","enum":["vol","pan","mute","solo","send1","send2","send3","send4","send5","send6","send7","send8"]},"cancel":{"type":"boolean"}}}
        }},
        {"type":"function","function":{
            "name":"set_rig_mix",
            "description":"Per-rig mixer: rig index (0-based), vol 0..1, pan -1..1, mute, solo (solo mutes other rigs). Omitted fields keep their value. Example: rig 1 mute true.",
            "parameters":{"type":"object","properties":{"rig":{"type":"integer"},"vol":{"type":"number"},"pan":{"type":"number"},"mute":{"type":"boolean"},"solo":{"type":"boolean"}},"required":["rig"]}
        }},
        {"type":"function","function":{
            "name":"set_strip_mix",
            "description":"Per-SOURCE mixer (#73): pan -1..1, mute, solo on ONE instrument/audio-in/generator node, applied at the node's own output (its FX chain and the rig bus follow). Solo scope is WITHIN the node's rig: a soloed source mutes only the other sources of that rig. Omitted fields keep their value. Example: node 1 pan -0.5 mute false.",
            "parameters":{"type":"object","properties":{"node":{"type":"integer","description":"Source node id (get_graph)"},"pan":{"type":"number"},"mute":{"type":"boolean"},"solo":{"type":"boolean"}},"required":["node"]}
        }},
        {"type":"function","function":{
            "name":"add_bus",
            "description":"Add an aux bus (send/return): a mixer channel that rigs and sources SEND into (set_send) instead of being cabled to it. Its inserts run on the sum of what was sent (a shared reverb or delay: add_insert with source = the bus node), and it returns to Master out past the rig faders. Its fader is its LEVEL knob; pan/mute/solo are set_strip_mix on its node. rig = the rig whose rack shows the bus unit (0-based; default: the rig in view). Returns the bus's node id.",
            "parameters":{"type":"object","properties":{"name":{"type":"string","description":"Up to 24 characters; default Bus A, Bus B, …"},"rig":{"type":"integer"}},"required":[]}
        }},
        {"type":"function","function":{
            "name":"set_send",
            "description":"Set one send into an aux bus: how much of a whole rig (rig = 0-based index, tapped at its rig bus) OR of one source (node = its node id) goes to bus (the bus's node id from add_bus / get_sends). level 0..1 is a linear gain (1 = 0 dB, 0.5 = -6 dB, 0 = off). pre=true taps before the fader, so the send keeps its level when the fader moves; pre=false (default) follows the fader. A muted source sends nothing. Omitted fields keep their value. Example: rig 1, bus 9, level 0.5.",
            "parameters":{"type":"object","properties":{"bus":{"type":"integer","description":"Aux bus node id"},"rig":{"type":"integer","description":"Source rig (0-based); give rig OR node"},"node":{"type":"integer","description":"Source node id; give rig OR node"},"level":{"type":"number"},"pre":{"type":"boolean"}},"required":["bus"]}
        }},
        {"type":"function","function":{
            "name":"set_bus_output",
            "description":"Play one rig bus (rig = 0-based index) OR one aux bus (bus = its node id) to a sound card of its own instead of the master's, e.g. the click or a monitor mix only on the headphones while the main mix goes to the PA. output: a name from list_audio_outputs; null or empty = back into the master. A bus on its own output is no longer in the master mix; its fader, pan, mute and inserts still act on it. At most 4 different outputs besides the master's. Saved with the session; while the device is unplugged the bus is silent, never on another output.",
            "parameters":{"type":"object","properties":{"rig":{"type":"integer","description":"Rig whose bus to route (0-based); give rig OR bus"},"bus":{"type":"integer","description":"Aux bus node id; give rig OR bus"},"output":{"type":["string","null"],"description":"Sink name from list_audio_outputs; null = master out"}},"required":[]}
        }},
        {"type":"function","function":{
            "name":"set_output_route",
            "description":"Stage output matrix: play one source on its own output channels of the audio interface kabelsalat plays to, e.g. the click on outputs 3-4 for the in-ear monitors while the master plays on 1-2 for the PA. Name ONE source: source = master, click (every metronome and the count-in) or player (the backing track or cue file), OR rig (0-based index, that rig's bus), OR bus (an aux bus's node id). output = the number of the first output channel (1 = the first): 3 means outputs 3-4, or output 3 alone with mono=true; null = no outputs of its own (the master plays on 1-2; click, player and buses play in the master mix). A click, player or bus on outputs of its own has left the master mix and passes no master limiter. level_db (default 0, at most 6) and pan (-1..1, the balance of a pair) set its level there. Saved with the session. While the interface has fewer outputs (a 2-channel laptop) the assignment is kept and the source plays where it would without one; get_output_routes says so.",
            "parameters":{"type":"object","properties":{"source":{"type":"string","enum":["master","click","player"],"description":"master, click or player; omit when giving rig or bus"},"rig":{"type":"integer","description":"Rig whose bus to place (0-based); instead of source"},"bus":{"type":"integer","description":"Aux bus node id; instead of source"},"output":{"type":["integer","null"],"description":"First output channel, 1-based (3 = outputs 3-4); null = no assignment"},"mono":{"type":"boolean","description":"true = one output channel instead of a pair"},"level_db":{"type":"number","description":"Level on these outputs in dB, default 0"},"pan":{"type":"number","description":"Balance of the pair, -1..1, default 0"}},"required":[]}
        }},
        {"type":"function","function":{
            "name":"get_output_routes",
            "description":"List the stage output matrix: how many output channels the audio interface in use has, and for master, click, player, every rig bus and every aux bus the outputs it is assigned to (null = none) and where it plays right now.",
            "parameters":{"type":"object","properties":{},"required":[]}
        }},
        {"type":"function","function":{
            "name":"get_bus_outputs",
            "description":"List every rig bus and aux bus with the output it plays to (null = the master's), the output's label and whether that device is there now.",
            "parameters":{"type":"object","properties":{},"required":[]}
        }},
        {"type":"function","function":{
            "name":"get_sends",
            "description":"List the aux buses (node id, name, rig, level, pan, mute, solo, inserts, meter) and every send into them (from a rig or a node, level, dB, pre/post fader).",
            "parameters":{"type":"object","properties":{},"required":[]}
        }},
        {"type":"function","function":{
            "name":"remove_bus",
            "description":"Remove an aux bus with its inserts and every send into it (undo brings it back).",
            "parameters":{"type":"object","properties":{"bus":{"type":"integer","description":"Aux bus node id"}},"required":["bus"]}
        }},
        {"type":"function","function":{
            "name":"set_node_bypass",
            "description":"Bypass or enable one rack unit (#74, #305): a bypassed audio effect passes its input through unchanged (preserving PDC latency), a bypassed MIDI-FX/arp passes MIDI through unmodified, and a bypassed instrument is muted with held notes released; its knobs are kept and its rack face dims with a BYPASSED chip. True = bypass, false = enable.",
            "parameters":{"type":"object","properties":{"node":{"type":"integer","description":"Unit node id (get_graph)"},"bypass":{"type":"boolean","description":"Default true"}},"required":["node"]}
        }},
        {"type":"function","function":{
            "name":"duplicate_node",
            "description":"Duplicate one rack unit (#305): copies its node kind, knob/parameter values, and hosted plugin state (CLAP/LV2) into its rig (or optional target 0-based rig index). Duplicated instruments are wired into the rig; effects/MIDI-FX/arps are added ready to patch without disturbing existing cables. One undo step. Cannot duplicate Keys or Master out.",
            "parameters":{"type":"object","properties":{"node":{"type":"integer","description":"Source unit node id (get_graph)"},"rig":{"type":"integer","description":"Optional target 0-based rig index (default: source node's rig)"},"name":{"type":"string","description":"Optional display name (up to 24 characters)"}},"required":["node"]}
        }},
        {"type":"function","function":{
            "name":"reset_node_params",
            "description":"Initialize (reset) a rack unit's parameters and knobs back to their default values (#305). One undo step.",
            "parameters":{"type":"object","properties":{"node":{"type":"integer","description":"Unit node id (get_graph)"}},"required":["node"]}
        }},
        {"type":"function","function":{
            "name":"randomize_node_params",
            "description":"Randomize a rack unit's parameters within sensible musical bounds as one undo step (#305). Leaves safety-critical controls like Master VOLUME and AudioIn MON untouched. Optional amount (0..1, default 1.0) blends from current values; optional seed makes results reproducible.",
            "parameters":{"type":"object","properties":{"node":{"type":"integer","description":"Unit node id (get_graph)"},"amount":{"type":"number","description":"0..1 randomization strength (default 1.0)"},"seed":{"type":"integer","description":"Optional deterministic RNG seed"}},"required":["node"]}
        }},
        {"type":"function","function":{
            "name":"add_insert",
            "description":"Add an effect at the end of a strip's insert chain (#74) — the chain is the rack cables, so the rack re-wires with it. kind=dsp with dsp= (gain, pan, eq3, filter, limiter, saturation, delay, reverb), kind=lv2 with uri= (an installed LV2 effect from list_plugins), kind=clap with plugin_id= (an installed CLAP audio effect from list_plugins), or kind=vst3 with cid= (an installed VST3 audio effect from list_plugins). source = the strip's source node id; omit source to add a MASTER insert (runs on the whole mix before the fixed limiter). Only works on a strip with a linear chain.",
            "parameters":{"type":"object","properties":{"source":{"type":"integer","description":"Source node id; omit for a master insert"},"kind":{"type":"string","enum":["dsp","lv2","clap","vst3"]},"dsp":{"type":"string","enum":["gain","pan","eq3","filter","limiter","saturation","delay","reverb"]},"uri":{"type":"string","description":"LV2 effect URI (list_plugins)"},"plugin_id":{"type":"string","description":"CLAP effect plugin_id (list_plugins)"},"cid":{"type":"string","description":"VST3 32-char CID (list_plugins)"},"name":{"type":"string"}},"required":["kind"]}
        }},
        {"type":"function","function":{
            "name":"remove_insert",
            "description":"Remove one effect from a strip's insert chain (#74); the chain closes up (source → next). Pass fx = the effect's node id; source = its strip's source node id, omitted for a master insert.",
            "parameters":{"type":"object","properties":{"source":{"type":"integer","description":"Source node id; omit for a master insert"},"fx":{"type":"integer","description":"The effect node id to remove"}},"required":["fx"]}
        }},
        {"type":"function","function":{
            "name":"rename_strip",
            "description":"Rename one strip (#77): the name is the node's name, so the rack face, the mixer and saved sessions all show it. Up to 24 characters.",
            "parameters":{"type":"object","properties":{"node":{"type":"integer","description":"Node id (get_graph)"},"name":{"type":"string"}},"required":["node","name"]}
        }},
        {"type":"function","function":{
            "name":"set_strip_color",
            "description":"Give a mixer strip a colour (#77): 0xRRGGBB, a palette name (teal, amber, rose, sand, violet, cyan), or none to clear. Saved with the session.",
            "parameters":{"type":"object","properties":{"node":{"type":"integer","description":"Node id (get_graph)"},"color":{"type":"string"}},"required":["node"]}
        }},
        {"type":"function","function":{
            "name":"move_strip",
            "description":"Move one source strip to slot `to` (1-based) within its rig's display order in the mixer (#77). Display only — the sound is unchanged.",
            "parameters":{"type":"object","properties":{"node":{"type":"integer","description":"Source node id (get_graph)"},"to":{"type":"integer","description":"1-based slot in its rig"}},"required":["node","to"]}
        }},
        {"type":"function","function":{
            "name":"collapse_strip",
            "description":"Collapse a mixer strip to its mini form (#77): meter, M/S and the expand chip. Pass collapsed=false to expand.",
            "parameters":{"type":"object","properties":{"node":{"type":"integer","description":"Node id (get_graph)"},"collapsed":{"type":"boolean","description":"Default true (toggle when omitted)"}},"required":["node"]}
        }},
        {"type":"function","function":{
            "name":"get_strip_knobs",
            "description":"List each mixer strip slot's quick knob (#107): node id, unit name, rig, active quick knob label, parameter name, current value (0..1), whether it is custom-assigned, and available knob choices. Filter optionally with node.",
            "parameters":{"type":"object","properties":{"node":{"type":"integer","description":"Optional node id to inspect one unit"}}}
        }},
        {"type":"function","function":{
            "name":"set_strip_knob",
            "description":"Assign which knob a source or insert slot's quick knob controls in the mixer (#107). Pass knob by label or parameter name/id (from get_strip_knobs or list_params), or empty string \"\" to reset to default. Saved with the session.",
            "parameters":{"type":"object","properties":{"node":{"type":"integer","description":"Node id (get_graph)"},"knob":{"type":"string","description":"Knob label/name, or empty string for default"}},"required":["node","knob"]}
        }},
        {"type":"function","function":{
            "name":"list_channels",
            "description":"List every rig's mixer channels and plugin chains (Navigator view: rigs, source channels with strip colours, and each channel's instrument + linear insert chain with kind CLAP / VST3 / LV2 / built-in).",
            "parameters":{"type":"object","properties":{"filter":{"type":"string","enum":["channels","plugins","all"],"description":"Default all"}}}
        }},
        {"type":"function","function":{
            "name":"list_plugins",
            "description":"List built-in units and installed CLAP/VST3/LV2 plugins organized by type (Instruments, Effects, MIDI FX, Utilities) and effect subcategory (Delay & Reverb, EQ & Filter, Dynamics, Drive & Amp, Modulation, Pitch & Spatial, Multi-FX, Analyzers, …). Pass optional type, category, format, or query to narrow large lists; shelf=favorites lists only the plugins the user starred, shelf=recent the ones they added last (newest first).",
            "parameters":{"type":"object","properties":{"type":{"type":"string","enum":["all","instrument","effect","midi_fx","utility"],"description":"Filter by plugin type (default all)"},"category":{"type":"string","description":"Filter by subcategory (e.g. synth, organ, sampler, delay_reverb, eq_filter, dynamics, drive_amp, modulation, pitch_spatial, multi_fx, arpeggiator, analyzer, mixer_routing)"},"format":{"type":"string","enum":["all","builtin","clap","vst3","lv2"],"description":"Filter by plugin format (default all)"},"query":{"type":"string","description":"Optional search words matching name, author/vendor, cid/uri/id, or category"},"shelf":{"type":"string","enum":["all","favorites","recent"],"description":"Only the user's starred plugins, or the ones added last (default all)"},"limit":{"type":"integer","description":"Max items per section (default 24 unfiltered, 60 filtered)"}}}
        }},
        {"type":"function","function":{
            "name":"list_plugin_folders",
            "description":"List where plugins are searched, per format (clap, vst3, lv2): the user's custom folders (Settings → Plugins; each with whether it exists), the folders named by CLAP_PATH / VST3_PATH / LV2_PATH, and the standard folders. 'scanning' is true while a background rescan runs.",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"add_plugin_folder",
            "description":"Add a custom plugin search folder for one format (the same list as Settings → Plugins). It is remembered across restarts and the installed plugins are rescanned in the background: call list_plugins a few seconds later. Use it when the user keeps plugins outside the standard folders.",
            "parameters":{"type":"object","properties":{"format":{"type":"string","enum":["clap","vst3","lv2"],"description":"Plugin format the folder holds"},"path":{"type":"string","description":"The folder: a full path, or one starting with ~"}},"required":["format","path"]}
        }},
        {"type":"function","function":{
            "name":"remove_plugin_folder",
            "description":"Take a custom plugin search folder (from list_plugin_folders) off the list of one format. Nothing on disk is deleted; the installed plugins are rescanned in the background. Standard folders and the *_PATH environment variables cannot be removed.",
            "parameters":{"type":"object","properties":{"format":{"type":"string","enum":["clap","vst3","lv2"],"description":"Plugin format"},"path":{"type":"string","description":"The custom folder to remove"}},"required":["format","path"]}
        }},
        {"type":"function","function":{
            "name":"list_instruments",
            "description":"List the built-in instrument catalog: each entry's id, name, format (CLAP/LV2), description, about text, licence, homepage, source code URL, install route (distro package, build from source, or prebuilt GitHub release), whether it is currently installed, and whether an install is running. Use install_instrument to install one.",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"install_instrument",
            "description":"Install a catalog instrument (from list_instruments) onto this system: a distro package (via sudo pacman), a build from GitHub source, or a checksum-verified prebuilt GitHub release, into ~/.clap / ~/.lv2. DESTRUCTIVE (it changes the user's system): requires confirm=true after asking the user. Runs in the background with a live log in the Plugins view and rescans plugins when done.",
            "parameters":{"type":"object","properties":{"id":{"type":"string","description":"Catalog instrument id from list_instruments (e.g. 'setbfree', 'surge-xt', 'odin2')"},"confirm":{"type":"boolean","description":"Must be true after asking the user"}},"required":["id"]}
        }},
        {"type":"function","function":{
            "name":"transport_play",
            "description":"Master transport play: starts EVERY transport-capable instrument (all metronomes) and runs the song clock hosted CLAP plugins follow, from beat 0.",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"transport_stop",
            "description":"Master transport stop: stops EVERY transport-capable instrument and halts the song clock CLAP plugins follow.",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"record_start",
            "description":"Start recording armed targets (master mix and/or armed rig stems) to a new timestamped take folder under ~/Music/kabelsalat/. Bar-quantized when the transport rolls. Idempotent.",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"record_stop",
            "description":"Stop recording: the writer drains the rings and finalizes all WAV headers. Bar-quantized when the transport rolls (a second stop stops immediately). Idempotent.",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"record_status",
            "description":"Get recording status: recording (bool), pending (bool, waiting for bar/beat 0), path, folder, seconds, dropped_frames, finalized, stems (per-rig WAV status), armed_master, armed_rigs, retro (retrospective recording: length_seconds, kept_seconds, saving, last_folder).",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"record_save_last",
            "description":"Save what was just played, after the fact: retrospective recording keeps the last minutes of the master mix and of every armed rig's stem in memory, and this writes them as a new take folder under ~/Music/kabelsalat/, like a recording that had been running. seconds: how far back (default: everything kept, up to the length set in Settings → Audio). Answers at once; record_status then names the folder (retro.last_folder) and shows retro.kept_seconds.",
            "parameters":{"type":"object","properties":{"seconds":{"type":"number","description":"how many seconds back to save (default: all that is kept)"}}}
        }},
        {"type":"function","function":{
            "name":"set_record_arm",
            "description":"Arm or disarm a recording target: target='master' (or omit target and rig) for the master mix, or rig=<0-based index> for a rig's post-fader stem. Armed targets record simultaneously into the same take folder.",
            "parameters":{"type":"object","properties":{"target":{"type":"string","enum":["master","rig"],"description":"'master' or 'rig' (defaults to 'rig' when rig is given, else 'master')"},"rig":{"type":"integer","description":"0-based rig index when target is 'rig'"},"armed":{"type":"boolean","description":"true to arm, false to disarm (defaults to true)"}},"required":["armed"]}
        }},
        {"type":"function","function":{
            "name":"set_record_sync",
            "description":"Toggle 'sync to transport': while on, master transport play starts a recording and stop stops it. The take begins at song beat 0 (after any count-in).",
            "parameters":{"type":"object","properties":{"on":{"type":"boolean"}}}
        }},
        {"type":"function","function":{
            "name":"set_node_playing",
            "description":"Start or stop ONE rack instrument that has its own transport (a metronome) without touching the others. node = node id from get_graph.",
            "parameters":{"type":"object","properties":{"node":{"type":"integer"},"playing":{"type":"boolean"}},"required":["node","playing"]}
        }},
        {"type":"function","function":{
            "name":"set_bpm",
            "description":"Set the global tempo in BPM (20..300), shared by every metronome (the same value the metronome faces show) and by tempo-synced CLAP plugin features.",
            "parameters":{"type":"object","properties":{"bpm":{"type":"number"}},"required":["bpm"]}
        }},
        {"type":"function","function":{
            "name":"set_count_in",
            "description":"Enable/disable master transport count-in or set its length in bars (1..=4). When enabled, master play plays N bars of metronome clicks before the song clock and plugins start at beat 0.",
            "parameters":{"type":"object","properties":{"enabled":{"type":"boolean"},"bars":{"type":"integer"}}}
        }},
        {"type":"function","function":{
            "name":"set_time_signature",
            "description":"Set the time signature: numerator = beats per bar (1..=12), denominator = the note value of one beat (2, 4, 8 or 16). The metronome accents the first beat of each bar and clicks once per beat (eighths in x/8), the count-in lasts whole bars of it, bar-quantized recording and file-player starts wait for its bar line, and hosted plugins are told. Saved with the session; tempo stays in quarter notes per minute.",
            "parameters":{"type":"object","properties":{"numerator":{"type":"integer"},"denominator":{"type":"integer"}},"required":["numerator","denominator"]}
        }},
        {"type":"function","function":{
            "name":"get_setlist",
            "description":"Read the session's setlist: every song (index, name, set, optional bpm and time_signature, parts with their live rigs, key ranges, transpose, level, pan, velocity layer (vel_lo, vel_hi, vel_curve), floating split (float), effect-chain bypasses (fx), buses and stored knob counts), the active song/part (null = all rigs open), the show controls (as get_show_controls), the sets, the level (show, set or song) of every rig, aux bus and CC binding, and instances (how many instrument instances the show really hosts and which rigs are shared vs separate presets).",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"set_setlist_song",
            "description":"Add, update, reorder or remove a song in the setlist. Omit song to append a new song (name required); pass song (0-based index) to update it, move_to to reorder it, or remove=true to delete it. Optional bpm (20..300, null clears) and time_signature (e.g. '4/4', '3/4', '6/8', or null to clear). Optional backing: absolute path of a WAV backing track the file player starts when the song is selected (null clears). Optional parts: JSON array string of parts, each {name, rigs: [{rig, key_lo?, key_hi?, transpose?, level?, pan?, vel_lo?, vel_hi?, vel_curve?, float?}], fx?: [{node, bypass}], buses?: [aux bus node ids that take signal in this part], scene?: {sends, fx, params} (the part's send scene, see set_part_sends), capture_knobs?}. pan (-1..1, null leaves alone) and fx ([{node, bypass}]) give each song its own pan and effect chain on a shared instrument; capture_knobs snapshots engine knobs, pinned plugin knobs and effect bypasses. vel_lo/vel_hi (0-127) make a velocity layer (a soft pad under a hard-struck piano: pad vel_hi 90, piano vel_lo 60); vel_curve is linear | soft | hard; float (0-12 keys) makes the key range's edges a floating split that follows the hand playing across it. When creating a song without parts, one 'Main' part is created from the active rig.",
            "parameters":{"type":"object","properties":{"song":{"type":"integer"},"name":{"type":"string"},"bpm":{"type":["number","null"]},"time_signature":{"type":["string","null"]},"backing":{"type":["string","null"]},"parts":{"type":"string"},"move_to":{"type":"integer"},"remove":{"type":"boolean"}}}
        }},
        {"type":"function","function":{
            "name":"set_part_sends",
            "description":"Give one setlist part a send scene: what a switch to the part sets on the send effects, for a singer or guitarist whose input rig runs through the whole show (a dry verse, a hall on the chorus, a delay on the solo). sends: JSON array string of [{rig (0-based index, the whole rig) OR node (one source's node id), bus (an aux bus's node id from add_bus / get_sends), level 0..1}]; fx: JSON array string of [{node, bypass}] for effects in the buses' chains; params: JSON array string of [{node, param, value}] for knobs of a bus or its chain. capture=true stores what the mixer shows now; clear=true removes the scene. song and part (0-based) name the part; leave both out for the active part. The send levels ramp, so nothing clicks and the tail of the last part rings on. A send another part's scene names and this one does not is closed on a switch; a part without a scene leaves the sends alone. Example: song 0, part 1, sends '[{\"rig\":0,\"bus\":5,\"level\":0.5}]'.",
            "parameters":{"type":"object","properties":{"song":{"type":"integer"},"part":{"type":"integer"},"sends":{"type":"string"},"fx":{"type":"string"},"params":{"type":"string"},"capture":{"type":"boolean"},"clear":{"type":"boolean"}}}
        }},
        {"type":"function","function":{
            "name":"preshow_check",
            "description":"Check everything that could go wrong before the first song, and change nothing: every MIDI device the show binds is plugged in, the chosen audio output and the Audio In devices are connected, every plugin is installed and loads, every rig makes sound when played (an offline probe plays each rig's demo phrase in an engine of its own), every song's backing-track file is there, disk space for recording, buffer size and render headroom, battery and power. Takes a few seconds. Returns summary and checks: [{id, title, status: ok | warning | problem, text}], where text says what to do. Without session it checks the show loaded now; session = a saved session's name (list_sessions) or package path checks that one.",
            "parameters":{"type":"object","properties":{"session":{"type":"string"}}}
        }},
        {"type":"function","function":{
            "name":"audio_doctor",
            "description":"Run the read-only Audio Doctor diagnostic on Linux audio health: checks PipeWire quantum and sample rate vs kabelsalat's configured buffer, realtime audio priority (rtkit / RLIMIT_RTPRIO / live audio thread), CPU governor / power profile, USB audio autosuspend, and current buffer load / xrun causes. Changes nothing; returns summary, checks: [{id, title, status, text, fix_label}], and raw facts.",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"set_level",
            "description":"Choose where one rig, aux bus or CC binding lives in the show. level 'show' = every song, never touched by a song or part switch (a vocal mic, a master reverb, a volume pedal); 'set' = through the songs of one set (set = its name or 0-based index); 'song' = only where the setlist's parts use it (a part's rigs and buses; a binding works while its node's rig plays). Give rig (0-based), OR bus (aux bus node id), OR a binding's node and cc (with source 'keys' | 'hw:<device>', default keys; list_cc_maps lists them). Without a choice a rig or bus a part uses is at song level and any other at show level; a binding follows its rig, a mixer binding is at show level.",
            "parameters":{"type":"object","properties":{"level":{"type":"string","enum":["show","set","song"]},"set":{"type":"string"},"rig":{"type":"integer"},"bus":{"type":"integer"},"node":{"type":"integer"},"cc":{"type":"integer"},"source":{"type":"string"}},"required":["level"]}
        }},
        {"type":"function","function":{
            "name":"set_setlist_set",
            "description":"Make or change a set: a named group of consecutive songs that moves or is skipped as a whole. Omit set to make a new one (name required); pass set (its name or 0-based index) to change it. songs: the 0-based song indices that make up the set, e.g. '0,1,2' (others leave it; the set's songs are kept together). skip=true makes next/prev stepping jump over its songs. move 'up' | 'down' moves the whole set past its neighbour. remove=true removes the set (its songs stay). name renames it.",
            "parameters":{"type":"object","properties":{"set":{"type":"string"},"name":{"type":"string"},"songs":{"type":"string"},"skip":{"type":"boolean"},"move":{"type":"string","enum":["up","down"]},"remove":{"type":"boolean"}}}
        }},
        {"type":"function","function":{
            "name":"set_setlist_window",
            "description":"Configure the per-setlist song load window for long gigs on limited RAM: pass load_ahead (1..=8) to keep only the current song and the next load_ahead playable songs hosted in memory while loading upcoming songs in the background without blocking audio, or null / 0 to disable windowing and keep every rig hosted.",
            "parameters":{"type":"object","properties":{"load_ahead":{"type":["integer","null"]}}}
        }},
        {"type":"function","function":{
            "name":"select_setlist_part",
            "description":"Switch the active setlist song/part without changing routing: held notes on outgoing rigs keep sounding until released and effect tails ring out, while new notes play only the new part's rigs. Pass action ('next_part' | 'prev_part' | 'next_song' | 'prev_song' | 'clear') OR song (0-based index) with optional part (default 0).",
            "parameters":{"type":"object","properties":{"action":{"type":"string","enum":["next_part","prev_part","next_song","prev_song","clear"]},"song":{"type":"integer"},"part":{"type":"integer"}}}
        }},
        {"type":"function","function":{
            "name":"add_song_from_session",
            "description":"Import a saved session as a new song in the setlist. By default (share=true), any rig whose instrument plugin(s) and saved preset/state match an already-hosted rig shares that one instance (merging extra effects with per-part bypasses) instead of loading a duplicate; a different preset or share=false hosts a separate instance. session = saved session name from list_sessions; optional name overrides the song title.",
            "parameters":{"type":"object","properties":{"session":{"type":"string"},"name":{"type":"string"},"share":{"type":"boolean"}},"required":["session"]}
        }},
        {"type":"function","function":{
            "name":"save_setlist",
            "description":"Save the current setlist (songs, parts, sets, levels, show controls) together with its loaded rigs, plugin state blobs, knobs, mix and MIDI routes as a named setlist package (.ksalat-setlist) in the configured setlists folder (default ~/kabelsalat-setlists).",
            "parameters":{"type":"object","properties":{"name":{"type":"string","description":"Setlist name (no slashes)"}},"required":["name"]}
        }},
        {"type":"function","function":{
            "name":"load_setlist",
            "description":"Load a saved setlist package by name from the configured setlists folder, restoring all rigs, sounds, mix, MIDI routes, songs, parts, sets, levels and show controls.",
            "parameters":{"type":"object","properties":{"name":{"type":"string","description":"Saved setlist name (see list_setlists)"}},"required":["name"]}
        }},
        {"type":"function","function":{
            "name":"list_setlists",
            "description":"List saved setlist names (.ksalat-setlist) in the configured setlists folder and return the folder path.",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"set_setlist_folder",
            "description":"Set the folder where saved setlists (.ksalat-setlist) are stored and listed, or pass path=null to reset to the default ~/kabelsalat-setlists.",
            "parameters":{"type":"object","properties":{"path":{"type":["string","null"],"description":"Full folder path (starting with / or ~), or null to reset to default"}}}
        }},
        {"type":"function","function":{
            "name":"get_show_controls",
            "description":"List the show actions a pedal, key or button can trigger (next_song, prev_song, next_part, prev_part, panic, tap_tempo, tuner, master_mute, backing_track, record, next_marker, prev_marker, loop_section, stop_at_section, show_mode), the control configured for each (a CC, note or program change, optional channel, hardware device index and port name, connected status, and scope global|session), and every hardware or saved device with whether its program change N picks song N+1 (song_of_program).",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"set_show_control",
            "description":"Bind a hardware control to a show action, clear it, or choose whether a device's program change picks the song. action: next_song | prev_song | next_part | prev_part | panic | tap_tempo | tuner | master_mute | backing_track | record | next_marker | prev_marker | loop_section | stop_at_section | show_mode | song_of_program. Give one of cc (0..127, acts when it rises to 64 or above), note (0..127 or a name like \"C2\", acts on its note-on) or program (0..127), optionally channel (0..15; omitted = any channel), and device (hardware device index from get_show_controls) or device_port (stable port name; omitted = any device); or clear: true. By default scope='global' saves permanently to ~/.config/kabelsalat/config.json by MIDI port name; pass scope='session' to store only on the current session. song_of_program takes device or device_port and on (default true): program N from that device then selects song N+1.",
            "parameters":{"type":"object","properties":{"action":{"type":"string","enum":["next_song","prev_song","next_part","prev_part","panic","tap_tempo","tuner","master_mute","backing_track","record","next_marker","prev_marker","loop_section","stop_at_section","show_mode","song_of_program"]},"cc":{"type":"integer"},"note":{"type":["integer","string"]},"program":{"type":"integer"},"channel":{"type":"integer"},"device":{"type":"integer"},"device_port":{"type":"string"},"clear":{"type":"boolean"},"on":{"type":"boolean"},"scope":{"type":"string","enum":["global","session"]}},"required":["action"]}
        }},
        {"type":"function","function":{
            "name":"get_config",
            "description":"Read kabelsalat's permanent configuration (~/.config/kabelsalat/config.json) and live settings: Show mode (leave_hold_secs, clock_24h, show_notes, show_rig_meters, start_in_show_mode), MIDI Show controls, session prefs (autosave, reopen_last_session, last_session, count_in, record_sync, retro_minutes), display prefs (reduce_motion, ui_scale, cable_opacity, cable_tension, cpu_overlay, system_ime), plugins (sandbox), midi (midi_through), and audio prefs.",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"set_config",
            "description":"Update one or more permanent configuration options in ~/.config/kabelsalat/config.json and apply them immediately: show_leave_hold_secs (0.25..=5.0), show_clock_24h, show_notes, show_rig_meters, start_in_show_mode, autosave, reopen_last_session, record_sync, retro_minutes (0|1|2|5|10), reduce_motion, ui_scale (1.0..=3.0, or 0 / null for Auto), cable_opacity (0.3..=1.0), cable_tension (0.0..=1.0), cpu_overlay, system_ime, plugin_sandbox, midi_through.",
            "parameters":{"type":"object","properties":{"show_leave_hold_secs":{"type":"number"},"show_clock_24h":{"type":"boolean"},"show_notes":{"type":"boolean"},"show_rig_meters":{"type":"boolean"},"start_in_show_mode":{"type":"boolean"},"autosave":{"type":"boolean"},"reopen_last_session":{"type":"boolean"},"record_sync":{"type":"boolean"},"retro_minutes":{"type":"integer"},"reduce_motion":{"type":"boolean"},"ui_scale":{"type":["number","null"]},"cable_opacity":{"type":"number"},"cable_tension":{"type":"number"},"cpu_overlay":{"type":"boolean"},"system_ime":{"type":"boolean"},"plugin_sandbox":{"type":"boolean"},"midi_through":{"type":"boolean"}}}
        }},
        {"type":"function","function":{
            "name":"get_cues",
            "description":"Read the show cues: the messages (MIDI program change / CC / note, OSC) each song and each part sends when the setlist enters it, as lines like \"pc 1 5\", plus what was sent so far and whether MIDI output is available.",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"set_cues",
            "description":"Replace the cues of a song (song = 0-based index) or of one of its parts (also part = 0-based index); cues is an array of lines, [] or null clears. Lines: \"pc <channel 1-16> <program 0-127>\", \"cc <channel> <controller> <value>\", \"note <channel> <note or name like C3> [velocity]\" (each may end in \"@<part of a MIDI out port name>\" to use one port; default every MIDI out port and the virtual port 'kabelsalat: Show Cues'), \"osc <host>:<port> </address> [args: numbers, true/false, \"quoted text\"]\". Entering a song sends its cues, then its part's; a part inside the same song sends only the part's. Loading a session or editing sends nothing. test: true also sends the cues now.",
            "parameters":{"type":"object","properties":{"song":{"type":"integer"},"part":{"type":"integer"},"cues":{"type":["array","null"],"items":{"type":"string"}},"test":{"type":"boolean"}},"required":["song"]}
        }},
        {"type":"function","function":{
            "name":"get_midi_clock",
            "description":"Read the MIDI Clock Send: whether kabelsalat sends MIDI beat clock (24 per beat) plus Start/Stop to external gear and apps, the sync offset, latency mode, song position pointer, every MIDI out port (live, wired) and the virtual port apps can subscribe to.",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"set_midi_clock",
            "description":"Configure the MIDI Clock Send (kabelsalat is the master clock). enabled: send clock/Start/Stop with the transport. offset_ms: shift the clock against the audio (negative = earlier; a pre-roll is added automatically at play). latency_mode: none (align to the audio output) | output (also include the sound device's output latency, for gear mixed outside kabelsalat) | input (align to the audio input, for gear fed back into kabelsalat). song_position: send Song Position Pointer + Continue when resuming. output + output_enabled: wire the clock to (or unplug it from) one MIDI out port, named as in get_midi_clock (a part of the name is enough). Starts with the next transport start. follow: true makes kabelsalat the follower instead (MIDI Clock In): the tempo, Start/Continue/Stop and the song position lock to an external clock (a drum machine, a DAW), and input names the MIDI in port to follow (part of a name from get_midi_clock follow.inputs; \"\" clears; apps can also connect to the virtual port 'kabelsalat: Clock In'). Sending and following are never both on.",
            "parameters":{"type":"object","properties":{"enabled":{"type":"boolean"},"offset_ms":{"type":"number"},"latency_mode":{"type":"string","enum":["none","output","input"]},"song_position":{"type":"boolean"},"output":{"type":"string"},"output_enabled":{"type":"boolean"},"follow":{"type":"boolean"},"input":{"type":"string"}}}
        }},
        {"type":"function","function":{
            "name":"load_template",
            "description":"Load a starter template (rebuilds the patch). name: cathedral_organ (Aeolus pipe organ, full stops, cathedral reverb) | jazz_organ (setBfree tonewheel, percussion, slow Leslie) | rock_organ (setBfree through the Guitarix amp + cabinet) | ambient_pad (Surge pad → delay → reverb) | synth_lead (Surge lead → slap delay → reverb) | guitar_rig (Audio In → Scream → Delay → Reverb → Amp → Cabinet → Master; the player plugs a guitar or mic into the Audio In unit, whose face also carries the tuner) | stage_sends (a singer's or guitarist's stage rig from built-in units: Audio In → Tone → Limiter → Master at show level, Hall and Echo aux buses, and a song whose Verse, Chorus and Solo each recall a send scene) | demo | multi_rig (two independent rigs, switch view with 1-9). The result names any plugins the template needs that are not installed: offer install_instrument for them.",
            "parameters":{"type":"object","properties":{"name":{"type":"string","enum":["cathedral_organ","jazz_organ","rock_organ","ambient_pad","synth_lead","guitar_rig","stage_sends","demo","multi_rig"]}},"required":["name"]}
        }},
        {"type":"function","function":{
            "name":"add_node",
            "description":"Add a node to the patch. kind: keys|clap|vst3|dsp|lv2|arp|midi_fx|audio_in|system_audio|master_out. kind arp adds an arpeggiator/chord unit between the rig's Keys and its synth (wired for you; tune it with set_arp). kind midi_fx = a MIDI effect in the rig's MIDI chain (list_midi_fx): uri = an LV2 MIDI plugin (transpose, filter, …), no uri = the built-in transposer (semis -24..24); it is inserted between the rig's Keys and its instruments for you (result says so, do not connect it). dsp needs 'dsp' (gain|pan|eq3|filter|limiter|saturation|delay|reverb|metronome|crossfade|split); crossfade = A/B switch and crossfader with two audio inputs (connect to_port 0 = IN A, to_port 1 = IN B; knobs MIX 0 = A .. 1 = B, MODE 0 equal power | 0.5 linear | 1 A/B switch); split = splitter with two audio outputs that sum back to its input (connect from_port 0 = low/mid/left, from_port 1 = high/side/right; knobs MODE 0 low/high bands | 0.5 mid/side | 1 left/right, FREQ = crossover 60 Hz..8 kHz); lv2 needs 'uri' (see list_plugins); clap takes optional plugin_id; vst3 needs 'cid' (32-char hex TUID from list_plugins); audio_in takes optional device (PipeWire source name from list_audio_devices; omit = default input) and channels (in_1|in_2|stereo). rig: which rig it joins (index from get_rigs; default = the rig in view). An instrument (clap, vst3 instrument, or an lv2 instrument such as setBfree) is wired for you like a standard rig's synth: the rig's Keys -> it (MIDI) and it -> the rig's Master L and R; the result names those cables, so do not connect them again. Other dsp/vst3/lv2 effect nodes sound once wired with connect — only wire nodes of the SAME rig. Use get_graph to see node ids.",
            "parameters":{"type":"object","properties":{"kind":{"type":"string"},"dsp":{"type":"string"},"uri":{"type":"string"},"plugin_id":{"type":"string"},"cid":{"type":"string"},"semis":{"type":"integer"},"device":{"type":"string"},"channels":{"type":"string"},"name":{"type":"string"},"rig":{"type":"integer"}},"required":["kind"]}
        }},
        {"type":"function","function":{
            "name":"list_midi_fx",
            "description":"List the MIDI effects add_node(kind=midi_fx) can host: the built-in transposer and the installed LV2 MIDI plugins (uri). Installed CLAP note effects are listed but cannot be hosted yet.",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"list_audio_outputs",
            "description":"List the audio outputs kabelsalat can play to (PipeWire sinks on PipeWire, ALSA PCM devices on ALSA), the active audio backend (PipeWire, JACK, or ALSA), the output it plays to now, and the user's choice (null = system default).",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"set_audio_output",
            "description":"Choose the sound card kabelsalat plays to (e.g. the MOTU M2 instead of the laptop speakers). output: a name from list_audio_outputs; null or empty = follow the system default. Remembered across restarts.",
            "parameters":{"type":"object","properties":{"output":{"type":["string","null"]}}}
        }},
        {"type":"function","function":{
            "name":"set_audio_backend",
            "description":"Switch kabelsalat's audio output backend live and remember it across restarts. backend: 'auto' (native PipeWire -> JACK/pipewire-jack -> ALSA), 'pipewire' (native PipeWire audio node), 'jack' (JACK / pipewire-jack client with out_1/out_2 ports), or 'alsa' (direct ALSA PCM).",
            "parameters":{"type":"object","properties":{"backend":{"type":"string","enum":["auto","pipewire","jack","alsa"]}},"required":["backend"]}
        }},
        {"type":"function","function":{
            "name":"list_app_streams",
            "description":"List other apps that are playing audio right now (YouTube in the browser, Spotify, …): index, app, title, volume (1.0 = 100 %), muted. These are the strips in the mixer's System audio section.",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"set_app_stream",
            "description":"Set another app's playback volume and/or mute (e.g. turn YouTube down under the live rigs). index from list_app_streams; volume 0..1.5 (1.0 = 100 %); muted true/false.",
            "parameters":{"type":"object","properties":{"index":{"type":"integer"},"volume":{"type":"number"},"muted":{"type":"boolean"}},"required":["index"]}
        }},
        {"type":"function","function":{
            "name":"list_audio_devices",
            "description":"List live audio input devices (mics, guitars, interfaces) for Audio In units: readable name, PipeWire source name (the device to pass), channel count, and which is default.",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"set_audio_in",
            "description":"Configure a live Audio In rack unit (mic/guitar/interface) so the user can sing or play through it. node: the AudioIn node id (get_graph). device: a PipeWire source name from list_audio_devices (null/empty = default input). channels: in_1 (left/mic), in_2 (right/guitar), or stereo. gain: 0..1 input gain. monitor: true wires the input straight to the master for low-latency monitoring, false relies on its OUT jack. Wire the OUT jack to effects/master with connect to shape it.",
            "parameters":{"type":"object","properties":{"node":{"type":"integer"},"device":{"type":"string"},"channels":{"type":"string"},"gain":{"type":"number"},"monitor":{"type":"boolean"}},"required":["node"]}
        }},
        {"type":"function","function":{
            "name":"list_sounds",
            "description":"Search the sound library of ONE instrument by words in its sounds' names, e.g. 'flute', 'pad warm', 'bass', 'jazz', 'light dry'. Each instrument has its own library: Surge patches (~3000, 'Category/Name'), Dexed DX7 cartridge voices, Aeolus organ registrations, Unsampled Piano CPU/room profiles (Full, Balanced, Light, Dry, Light Dry), an LV2 instrument's presets and MIDI programmes (setBfree's organ registrations, Vitalium's presets), or a plugin's own preset list (YANES). rig: index of the rig whose instrument is searched (default: the rig in view); node: the instrument's node id, needed when a rig holds several different instruments. Returns up to 25 sounds with the instrument, the library and its size, or says what the instrument offers instead when it has no sounds to browse.",
            "parameters":{"type":"object","properties":{"query":{"type":"string"},"rig":{"type":"integer"},"node":{"type":"integer"}},"required":["query"]}
        }},
        {"type":"function","function":{
            "name":"load_sound",
            "description":"Load a sound into a rig's instrument from that instrument's own library (see list_sounds): a Surge patch, a Dexed voice, an Aeolus registration, an Unsampled Piano CPU/room profile (e.g. 'light dry' or 'light' to reduce DSP load), an LV2 preset or MIDI programme, a plugin preset. query: words or an entry of list_sounds; rig: index from get_rigs (default: the rig in view); node: the instrument's node id, needed when a rig holds several different instruments. Returns the sound that was loaded and the unit it went into.",
            "parameters":{"type":"object","properties":{"query":{"type":"string"},"rig":{"type":"integer"},"node":{"type":"integer"}},"required":["query"]}
        }},
        {"type":"function","function":{
            "name":"undo",
            "description":"Undo the last agent job (everything one request changed: graph, cables, knobs, synth sounds, matrix, rigs, mixer) in one step. Use when the user says undo/revert/that was wrong, or to back out your own mistake.",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"redo",
            "description":"Redo the agent job that undo just reverted.",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"get_rigs",
            "description":"List every rig (all of them, not just the one in view): index, name, MIDI device, instrument type (type: piano | electric_piano | jazz_organ | pipe_organ | synth | bass | wind | drums, null without an instrument; type_marked: set by the player or set_keyboard_mode rather than detected), units (node ids), mixer vol/pan/mute/solo, plus which rig is in view. Every rig sounds at once; get_graph nodes carry their rig index too.",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"add_rig",
            "description":"Create a new rig (an independent rack: Keys -> Surge -> its own Master, wired and playable; a bare Keys -> Master when all 4 synth voices are taken). Existing rigs keep their patches, knobs and sounds. The view switches to the new rig. sound: optional sound query loaded into the new rig's instrument from its own library (e.g. 'flute' for Surge, 'rhodes' or 'e.piano' for Dexed, 'bass' for YANES). For Dexed, always pass a playable sound (or follow up with list_sounds/load_sound) — Dexed's factory default 'Say Again.' is an octave-bouncing echo FX patch. Returns get_rigs.",
            "parameters":{"type":"object","properties":{"name":{"type":"string","description":"Optional rig name (default Rig A/B/C… or the plugin's name)"},"sound":{"type":"string","description":"Optional sound query for the new rig's instrument, e.g. 'flute' for Surge, 'rhodes' or 'e.piano' for Dexed"},"plugin_id":{"type":"string","description":"Optional CLAP plugin id from list_plugins (e.g. 'org.yanes.native'): the rig is Keys -> that plugin -> Master instead of Surge"},"cid":{"type":"string","description":"Optional VST3 32-char hex CID from list_plugins: the rig is Keys -> that VST3 instrument -> Master"}}}
        }},
        {"type":"function","function":{
            "name":"clone_rig",
            "description":"Clone an existing rig (rack) into a new independent rig, copying its units, cables, knob values, plugin states, matrix routes, mixer strips, sends, MIDI device binding and rig mix. The view switches to the new clone. rig defaults to the rig in view. Returns get_rigs.",
            "parameters":{"type":"object","properties":{"rig":{"type":"integer","description":"Source rig index from get_rigs (default: active rig)"},"name":{"type":"string","description":"Optional name for the cloned rig (up to 24 chars; default '<source> Copy')"}}}
        }},
        {"type":"function","function":{
            "name":"rename_rig",
            "description":"Rename a rig (index from get_rigs), e.g. 'Bass' or 'Pads'. Up to 24 characters; names are kept in saved sessions.",
            "parameters":{"type":"object","properties":{"rig":{"type":"integer"},"name":{"type":"string"}},"required":["rig","name"]}
        }},
        {"type":"function","function":{
            "name":"delete_rig",
            "description":"Delete a rig and everything in it (units, cables, synth settings). DESTRUCTIVE: call it without confirm first (the chat then shows Confirm / Cancel buttons); confirm=true only after the user said yes in text. The last rig cannot be deleted.",
            "parameters":{"type":"object","properties":{"rig":{"type":"integer"},"confirm":{"type":"boolean"}},"required":["rig"]}
        }},
        {"type":"function","function":{
            "name":"select_rig",
            "description":"Show a rig in the big rack view. By default every rig keeps sounding; only=true turns on \"only the shown rig plays\" (the other rigs take no notes, ring out and sleep, also after later switches), only=false turns it off again.",
            "parameters":{"type":"object","properties":{"rig":{"type":"integer"},"only":{"type":"boolean","description":"Only the shown rig plays (stays on until only=false)"}},"required":["rig"]}
        }},
        {"type":"function","function":{
            "name":"save_rig",
            "description":"Save one rig (units, cables, knobs, plugin states, matrix routes, mix, name) as a named rig preset in ~/kabelsalat-rig-presets, independent of whole sessions. rig: 0-based rig index (default: the rig in view).",
            "parameters":{"type":"object","properties":{"name":{"type":"string","description":"Preset name (no slashes)"},"rig":{"type":"integer","description":"Rig index from get_rigs (default: active rig)"}},"required":["name"]}
        }},
        {"type":"function","function":{
            "name":"load_rig",
            "description":"Load a saved rig preset by name, restoring units, cables, knobs, plugin state, matrix routes, mix and rig name. Omit rig to add it as a new rig, or pass rig=<index> to replace an existing rig.",
            "parameters":{"type":"object","properties":{"name":{"type":"string","description":"Saved rig preset name (see list_rig_presets)"},"rig":{"type":"integer","description":"Optional target rig index to replace; omit to load as a new rig"}},"required":["name"]}
        }},
        {"type":"function","function":{
            "name":"list_rig_presets",
            "description":"List saved single-rig preset names in ~/kabelsalat-rig-presets.",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"save_fx_chain",
            "description":"Save a strip's insert chain (its effect units, knob values, plugin states and the cables between them) as a named FX chain in ~/kabelsalat-fx-chains. rig: 0-based rig index (default: the rig in view); source: the strip's source node id (default: the rig's first strip with effects).",
            "parameters":{"type":"object","properties":{"name":{"type":"string","description":"Chain name (no slashes)"},"rig":{"type":"integer"},"source":{"type":"integer"}},"required":["name"]}
        }},
        {"type":"function","function":{
            "name":"insert_fx_chain",
            "description":"Insert a saved FX chain (see list_fx_chains) into a rig: units, knob values and plugin states return and the chain is wired into the strip where one effect would go (before the rig bus). rig: 0-based (default: the rig in view); source: the strip's source node id (default: the rig's first strip with a linear chain).",
            "parameters":{"type":"object","properties":{"name":{"type":"string","description":"Saved chain name (see list_fx_chains)"},"rig":{"type":"integer"},"source":{"type":"integer"}},"required":["name"]}
        }},
        {"type":"function","function":{
            "name":"list_fx_chains",
            "description":"List saved FX chains: name and the effects in signal order.",
            "parameters":{"type":"object","properties":{}}
        }},
        {"type":"function","function":{
            "name":"connect",
            "description":"Wire a cable between two nodes. kind: audio (default) | midi. Ports default to 0. A crossfade unit's second input (IN B) is to_port 1; a split unit's second output is from_port 1.",
            "parameters":{"type":"object","properties":{"from_node":{"type":"integer"},"to_node":{"type":"integer"},"from_port":{"type":"integer"},"to_port":{"type":"integer"},"kind":{"type":"string","enum":["audio","midi"]}},"required":["from_node","to_node"]}
        }},
        {"type":"function","function":{
            "name":"disconnect",
            "description":"Remove a cable by its id (see get_graph).",
            "parameters":{"type":"object","properties":{"id":{"type":"integer"}},"required":["id"]}
        }},
        {"type":"function","function":{
            "name":"remove_node",
            "description":"Remove a node by id (see get_graph); its cables are removed too. Use this to delete duplicate or unwanted instruments/effects.",
            "parameters":{"type":"object","properties":{"node":{"type":"integer"}},"required":["node"]}
        }}
    ]) {
        Value::Array(v) => v,
        _ => unreachable!(),
    };
    list.extend([
        json!({"type":"function","function":{
            "name":"inspect_plugin",
            "description":"Deep technical and musical inspection of any plugin — built-in DSP (delay, reverb, eq3, filter, limiter, saturation, gain, pan, bus, metronome, crossfade, split), installed CLAP/VST3/LV2 plugins, catalog instruments (even before installing), or a live rack node. Returns role/category, description, module architecture, and full parameter specifications (ids, ranges, defaults, units, scale points). Pass either node=<id> (inspect a loaded unit) or query=<name, cid, id, or URI>.",
            "parameters":{"type":"object","properties":{
                "query":{"type":"string","description":"Plugin name, CLAP id, VST3 CID, LV2 URI, built-in DSP kind, or catalog id (e.g. 'delay', 'eq3', 'setbfree', 'surge')"},
                "format":{"type":"string","enum":["all","builtin","clap","vst3","lv2","catalog"],"description":"Optional format filter (default all)"},
                "node":{"type":"integer","description":"Optional live node id from get_graph to inspect its active plugin and configuration"}
            }}
        }}),
        json!({"type":"function","function":{
            "name":"reset_params",
            "description":"Reset parameters of a node back to their defaults (CLAP synth/FX, built-in DSP, setBfree organ, LV2 plugin, or Master). Omit module and query to reset all parameters of the node, or pass module/query to reset only matching parameters.",
            "parameters":{"type":"object","properties":{
                "node":{"type":"integer","description":"Target node id from get_graph"},
                "module":{"type":"string","description":"Optional CLAP module filter (only reset params in matching modules)"},
                "query":{"type":"string","description":"Optional name filter words (only reset matching params)"}
            },"required":["node"]}
        }}),
    ]);
    // Gig takes, Virtual Soundcheck and the stem export (#400).
    list.extend(crate::soundcheck::tool_defs());
    Value::Array(list)
}

/// The chat models the picker offers: the ones Settings lists, with the
/// current model always among them.
fn picker_models(current: &str) -> Vec<String> {
    role_model_choices(Role::Act, current)
}

/// Model choices shown for `role`, keeping `current` present.
pub fn role_model_choices(role: Role, current: &str) -> Vec<String> {
    let mut list: Vec<String> = role.offered().iter().map(|m| m.to_string()).collect();
    let cur = current.trim();
    if !cur.is_empty() && !cur.eq_ignore_ascii_case("off") && !list.iter().any(|x| x == cur) {
        list.insert(0, cur.to_string());
    }
    list
}

/// Check one tool call from the model against the tool table and return
/// the arguments the tool will read. Err is the message the model gets
/// back, worded so it can correct the call — a call that does not fit is
/// never run with defaults in place of what the model meant.
fn parse_tool_call(tools: &Value, name: &str, raw_args: &str) -> Result<Value, String> {
    let all = tools.as_array().map(Vec::as_slice).unwrap_or_default();
    let tool_name = |t: &Value| t.pointer("/function/name").and_then(|n| n.as_str()).unwrap_or("").to_string();
    let Some(tool) = all.iter().find(|t| tool_name(t) == name) else {
        // "set_tempo" finds set_bpm through its description.
        let words: Vec<&str> = name.split('_').filter(|w| !["set", "get", "list", "add"].contains(w) && w.len() > 2).collect();
        let about = |t: &Value| format!("{} {}", tool_name(t), t.pointer("/function/description").and_then(|d| d.as_str()).unwrap_or("")).to_lowercase();
        let near: Vec<String> = all.iter().filter(|t| words.iter().any(|w| about(t).contains(&w.to_lowercase()))).map(tool_name).take(6).collect();
        let hint = if near.is_empty() { "use only tools from the tool list".to_string() } else { format!("did you mean: {}?", near.join(", ")) };
        return Err(format!("error: there is no tool '{name}' — {hint}"));
    };
    let raw = if raw_args.trim().is_empty() { "{}" } else { raw_args };
    let parsed: Value = serde_json::from_str(raw)
        .map_err(|e| format!("error: the arguments of {name} are not valid JSON ({e}) — send one JSON object"))?;
    let Value::Object(given) = parsed else {
        return Err(format!("error: the arguments of {name} must be one JSON object, got {parsed}"));
    };
    let empty = serde_json::Map::new();
    let props = tool.pointer("/function/parameters/properties").and_then(|p| p.as_object()).unwrap_or(&empty);
    let takes = || if props.is_empty() { "no arguments".to_string() } else { props.keys().cloned().collect::<Vec<_>>().join(", ") };
    let mut args = serde_json::Map::new();
    for (key, value) in given {
        let Some(schema) = props.get(&key) else {
            return Err(format!("error: {name} has no argument '{key}' — it takes: {}", takes()));
        };
        if value.is_null() { continue; } // an explicit null means "not given"
        let value = coerce_arg(schema, value).map_err(|why| format!("error: argument '{key}' of {name} {why}"))?;
        args.insert(key, value);
    }
    let required = tool.pointer("/function/parameters/required").and_then(|r| r.as_array()).map(Vec::as_slice).unwrap_or_default();
    if let Some(missing) = required.iter().filter_map(|r| r.as_str()).find(|r| !args.contains_key(*r)) {
        return Err(format!("error: {name} needs the argument '{missing}' — it takes: {}", takes()));
    }
    Ok(Value::Object(args))
}

/// Fit one argument to its schema type. Models often send "60" or 60.0
/// for an integer; those are read as meant, anything else is an error.
fn coerce_arg(schema: &Value, value: Value) -> Result<Value, String> {
    let types: Vec<&str> = match schema.get("type") {
        Some(Value::String(t)) => vec![t.as_str()],
        Some(Value::Array(ts)) => ts.iter().filter_map(|t| t.as_str()).collect(),
        _ => return Ok(value),
    };
    let fitted = types.iter().find_map(|t| match (*t, &value) {
        ("integer", Value::Number(n)) if n.is_i64() || n.is_u64() => Some(value.clone()),
        ("integer", Value::Number(n)) => n.as_f64().filter(|f| f.fract() == 0.0).map(|f| json!(f as i64)),
        ("integer", Value::String(s)) => s.trim().parse::<i64>().ok().map(|i| json!(i)),
        ("number", Value::Number(_)) => Some(value.clone()),
        ("number", Value::String(s)) => s.trim().parse::<f64>().ok().map(|f| json!(f)),
        ("boolean", Value::Bool(_)) => Some(value.clone()),
        ("boolean", Value::String(s)) => s.trim().parse::<bool>().ok().map(|b| json!(b)),
        ("string", Value::String(_)) => Some(value.clone()),
        ("string", Value::Number(_) | Value::Bool(_)) => Some(json!(value.to_string())),
        // A list of strings (set_cues.cues); any other element is refused.
        ("array", Value::Array(items)) if items.iter().all(Value::is_string) => Some(value.clone()),
        _ => None,
    });
    let fitted = fitted.ok_or_else(|| format!("must be {}, got {value}", types.join(" or ")))?;
    match schema.get("enum").and_then(|e| e.as_array()) {
        Some(allowed) if !allowed.contains(&fitted) => {
            Err(format!("must be one of {}, got {fitted}", Value::Array(allowed.clone())))
        }
        _ => Ok(fitted),
    }
}

/// What a request states: the user's own words, and what Jev read from them.
struct Facts<'a> {
    request: &'a str,
    /// 0-based index of the rig the request names.
    rig: Option<u64>,
    /// 0-based index of the rig in view (from the app's [context] line),
    /// when Jev read that the request names no rig. A rig Jev is unsure of
    /// leaves both empty.
    view: Option<u64>,
    /// Jev's pick for each slot question it is sure of.
    picked: Vec<(&'static str, String)>,
}

impl Facts<'_> {
    fn pick(&self, slot: &Slot) -> Option<&str> {
        self.picked.iter().find(|(key, _)| *key == slot.key).map(|(_, pick)| pick.as_str())
    }

    /// The rig to work on where a request may leave it open: the one it
    /// names, else the one in view.
    fn rig_or_view(&self) -> Option<u64> {
        self.rig.or(self.view)
    }

    fn words(&self) -> Vec<String> {
        self.request.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect()
    }

    fn numbers(&self) -> Vec<f64> {
        self.request
            .split(|c: char| !(c.is_ascii_digit() || c == '.'))
            .filter_map(|t| t.trim_matches('.').parse::<f64>().ok())
            .collect()
    }

    /// A tempo the request states, e.g. "100 BPM".
    fn bpm(&self) -> Option<f64> {
        self.numbers().into_iter().find(|n| (20.0..=300.0).contains(n))
    }

    /// A level the request states in percent, as 0..1.
    fn percent(&self) -> Option<f64> {
        let lower = self.request.to_lowercase();
        let at = lower.find('%').or_else(|| lower.find("percent"))?;
        let digits: String = lower[..at].trim_end().chars().rev().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
        let pct: f64 = digits.chars().rev().collect::<String>().parse().ok()?;
        (0.0..=100.0).contains(&pct).then_some(pct / 100.0)
    }

    /// A note the request names ("C4", "f#3", "middle C") as a MIDI note.
    fn note(&self) -> Option<u64> {
        let lower = self.request.to_lowercase();
        if lower.contains("middle c") { return Some(60); }
        lower.split(|c: char| !(c.is_ascii_alphanumeric() || c == '#')).find_map(|word| {
            let mut chars = word.chars();
            let pitch = match chars.next()? { 'c' => 0, 'd' => 2, 'e' => 4, 'f' => 5, 'g' => 7, 'a' => 9, 'b' => 11, _ => return None };
            let rest = chars.as_str();
            let (accidental, octave) = match rest.strip_prefix('#') {
                Some(o) => (1, o),
                None => match rest.strip_prefix('b').filter(|o| !o.is_empty()) { Some(o) => (-1, o), None => (0, rest) },
            };
            let octave: i64 = octave.parse().ok().filter(|o| (0..=8).contains(o))?;
            Some((12 * (octave + 1) + pitch + accidental) as u64)
        })
    }

    /// The words that describe the sound asked for: "warm" and "pad" in
    /// "Load a warm pad into rig 2."
    fn sound_words(&self) -> Vec<String> {
        const FILLER: &[&str] = &[
            "a", "an", "the", "some", "me", "my", "i", "we", "us", "you", "to", "into", "in", "on", "onto", "for", "of", "with",
            "and", "please", "load", "give", "get", "want", "need", "use", "play", "put", "set", "make", "change", "switch",
            "pick", "choose", "find", "select", "sound", "sounds", "patch", "preset", "instrument", "synth", "surge", "nice",
            "good", "new", "something", "like", "that", "this", "it", "its", "can", "could", "would", "have", "let", "lets",
            "try", "now", "kind", "sort", "type", "one", "up", "s",
        ];
        let words = self.words();
        let mut kept = Vec::new();
        let mut i = 0;
        while i < words.len() {
            if matches!(words[i].as_str(), "rig" | "rack") {
                // "the organ rig": the word before names it. "rig 2",
                // "rig B": the word after does.
                if i > 0 && kept.last() == Some(&words[i - 1]) { kept.pop(); }
                let named_after = words.get(i + 1).is_some_and(|w| w.len() == 1 || w.chars().all(|c| c.is_ascii_digit()));
                i += if named_after { 2 } else { 1 };
                continue;
            }
            if !FILLER.contains(&words[i].as_str()) { kept.push(words[i].clone()); }
            i += 1;
        }
        kept
    }
}

/// A typed question with a closed set of answers. Jev picks one; a plan
/// reads the pick.
struct Slot {
    key: &'static str,
    ask: &'static str,
    /// Each option and what it means.
    options: &'static [(&'static str, &'static str)],
}

/// The answer that picks none of a slot's options.
const NO_PICK: &str = "none";

/// The built-in effects, by the name add_node takes.
const EFFECT: Slot = Slot {
    key: "effect",
    ask: "Which ONE built-in effect does the user's request name?",
    options: &[
        ("reverb", "A reverb."), ("delay", "A delay / echo."), ("filter", "A filter."), ("eq3", "An EQ / equalizer."),
        ("limiter", "A limiter."), ("saturation", "A saturation / drive / distortion."), ("gain", "A gain unit."),
        ("pan", "A panner unit."),
    ],
};

/// The kinds of sound a request can ask for, by the word the patch search takes.
const SOUND: Slot = Slot {
    key: "sound",
    ask: "Which ONE kind of synth sound does the user's request ask for?",
    options: &[
        ("pad", "A pad: sustained, atmospheric."), ("bass", "A bass."), ("lead", "A lead or solo synth."),
        ("keys", "Keys: piano, electric piano, Rhodes, Wurlitzer, clavinet."), ("organ", "An organ."),
        ("string", "Strings."), ("brass", "Brass."), ("pluck", "A plucked sound."), ("bell", "Bells, mallets, chimes."),
        ("fx", "A sound effect."),
    ],
};

const SLOTS: &[&Slot] = &[&EFFECT, &SOUND];

/// One step of a shortcut's plan.
#[derive(Debug, PartialEq)]
enum Step {
    /// Tool calls for the app, run as one batch like a model step's.
    Run(Vec<ToolCall>),
    /// The plan is done: what the agent says.
    Say(String),
}

/// A request Jev settles without a chat model: a plan of tool calls built
/// from its typed answers, from what the request spells out and from what
/// the tools report back.
struct Shortcut {
    key: &'static str,
    /// The criterion Jev matches the request against.
    means: &'static str,
    /// The next step, given the results of the calls run so far (none at
    /// first). None = the request or the patch leaves open what a tool
    /// needs: the chat model takes over and sees those calls and results.
    plan: fn(&Facts, &[String]) -> Option<Step>,
}

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall { name: name.to_string(), args }
}

fn run(name: &str, args: Value) -> Option<Step> {
    Some(Step::Run(vec![call(name, args)]))
}

/// A plan of one tool call: run it, then answer with what it reported.
fn once(done: &[String], args: impl FnOnce() -> Option<ToolCall>, say: impl FnOnce(&str) -> String) -> Option<Step> {
    match done.last() {
        None => Some(Step::Run(vec![args()?])),
        Some(result) => Some(Step::Say(say(result))),
    }
}

/// The tool's own result line as a sentence.
fn say_result(result: &str) -> String {
    let mut chars = result.chars();
    let sentence: String = chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default();
    if sentence.ends_with(['.', '!', '?']) { sentence } else { format!("{sentence}.") }
}

/// A mixer change, naming the rig the way the app shows it (1-based). The
/// tool's line is passed on instead when it reports a problem.
fn say_mix(f: &Facts, result: &str, what: &str) -> String {
    match f.rig {
        Some(rig) if result.starts_with(&format!("rig {rig}:")) => format!("Rack {} {what}.", rig + 1),
        _ => say_result(result),
    }
}

/// Set one field of the named rig's mixer strip.
fn mix(f: &Facts, done: &[String], field: &str, value: Value, what: &str) -> Option<Step> {
    once(done, || Some(call("set_rig_mix", json!({ "rig": f.rig?, field: value }))), |r| say_mix(f, r, what))
}

/// "A bit" quieter or louder: about 3 dB.
const VOLUME_STEP: f64 = 0.7;
/// A pan nudge: half the way from the centre to one side.
const PAN_STEP: f64 = 0.5;

fn quieter(vol: f64) -> f64 { vol * VOLUME_STEP }
fn louder(vol: f64) -> f64 { (vol.max(0.1) / VOLUME_STEP).min(1.0) }
fn left(pan: f64) -> f64 { (pan - PAN_STEP).max(-1.0) }
fn right(pan: f64) -> f64 { (pan + PAN_STEP).min(1.0) }

fn say_vol(vol: f64) -> String {
    format!("at {:.0} %", vol * 100.0)
}

fn say_pan(pan: f64) -> String {
    match (pan * 100.0).round() as i64 {
        0 => "panned to the centre".to_string(),
        p if p < 0 => format!("panned {} % left", -p),
        p => format!("panned {p} % right"),
    }
}

/// Move one field of the named rig's mixer strip a step from where it is:
/// read the strip, then set the new value.
fn nudge(f: &Facts, done: &[String], field: &str, step: fn(f64) -> f64, say: fn(f64) -> String) -> Option<Step> {
    let rig = f.rig?;
    let [rigs, set @ ..] = done else { return run("get_rigs", json!({})) };
    let rigs: Value = serde_json::from_str(rigs).ok()?;
    let now = rigs["rigs"].as_array()?.iter().find(|r| r["rig"] == rig)?[field].as_f64()?;
    let next = (step(now) * 100.0).round() / 100.0;
    match set.last() {
        Some(result) => Some(Step::Say(say_mix(f, result, &format!("is now {}", say(next))))),
        None if (next - now).abs() < 0.005 => Some(Step::Say(format!("Rack {} is already {}.", rig + 1, say(now)))),
        None => run("set_rig_mix", json!({ "rig": rig, field: next })),
    }
}

fn graph_of(result: &str) -> Option<Graph> {
    serde_json::from_str(result).ok()
}

fn rig_master(g: &Graph, rig: u64) -> Option<NodeId> {
    g.nodes.iter().find(|n| n.rig as u64 == rig && n.kind == NodeKind::MasterOut).map(|n| n.id)
}

fn is_audio(e: &&Edge) -> bool {
    e.kind == PortKind::Audio
}

/// The id of the node an add_node result names (the app appends it once the
/// engine applied the edit).
fn new_node_id(result: &str) -> Option<u64> {
    result.split("new node id ").nth(1)?.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

/// Did every edit of a batch take effect?
fn applied(results: &[String]) -> bool {
    !results.is_empty() && results.iter().all(|r| !r.contains("NOT applied") && !r.starts_with("error"))
}

fn effect_kind(effect: &str) -> Option<(DspKind, &'static str)> {
    Some(match effect {
        "reverb" => (DspKind::Reverb, "Reverb"),
        "delay" => (DspKind::Delay, "Delay"),
        "filter" => (DspKind::Filter, "Filter"),
        "eq3" => (DspKind::Eq3, "EQ"),
        "limiter" => (DspKind::Limiter, "Limiter"),
        "saturation" => (DspKind::Saturation, "Saturation"),
        "gain" => (DspKind::Gain, "Gain"),
        "pan" => (DspKind::Pan, "Panner"),
        _ => return None,
    })
}

/// Where a new effect goes: in front of the rig's Master, taking over every
/// audio cable that feeds it (a metronome keeps its own cable). None when
/// nothing feeds the Master, or when the request asks for a position
/// ("before the delay") in a chain that already has effects.
fn chain_end(g: &Graph, rig: u64, f: &Facts) -> Option<(NodeId, Vec<Edge>)> {
    let master = rig_master(g, rig)?;
    let kind_of = |e: &Edge| g.node(e.from.node).map(|n| &n.kind);
    let feeds: Vec<Edge> = g.edges.iter().filter(is_audio)
        .filter(|e| e.to.node == master && kind_of(e) != Some(&NodeKind::Dsp(DspKind::Metronome)))
        .cloned().collect();
    let only_sources = feeds.iter().all(|e| {
        matches!(kind_of(e), Some(NodeKind::Clap { .. } | NodeKind::Vst3 { .. } | NodeKind::AudioIn { .. }))
    });
    let names_a_place = f.words().iter().any(|w| ["after", "before", "between", "behind", "front"].contains(&w.as_str()));
    (!feeds.is_empty() && (only_sources || !names_a_place)).then_some((master, feeds))
}

/// Add one effect to a rig and wire it in front of the Master.
fn add_effect(f: &Facts, done: &[String]) -> Option<Step> {
    let effect = f.pick(&EFFECT)?;
    let (_, name) = effect_kind(effect)?;
    let rig = f.rig_or_view()?;
    match done {
        [] => run("get_graph", json!({})),
        [graph] => {
            chain_end(&graph_of(graph)?, rig, f)?;
            run("add_node", json!({ "kind": "dsp", "dsp": effect, "rig": rig }))
        }
        [graph, added] => {
            let (master, feeds) = chain_end(&graph_of(graph)?, rig, f)?;
            let fx = new_node_id(added)?;
            let mut calls: Vec<ToolCall> = feeds.iter().map(|e| call("disconnect", json!({ "id": e.id }))).collect();
            let mut wire = |c: ToolCall| if !calls.contains(&c) { calls.push(c) };
            for e in &feeds {
                wire(call("connect", json!({ "from_node": e.from.node, "from_port": e.from.port, "to_node": fx })));
            }
            for e in &feeds {
                wire(call("connect", json!({ "from_node": fx, "to_node": master, "to_port": e.to.port })));
            }
            Some(Step::Run(calls))
        }
        [_, _, wired @ ..] => applied(wired).then(|| Step::Say(format!("{name} added to Rack {}, in front of Master.", rig + 1))),
    }
}

/// Remove a rig's one effect of a kind and close the gap it leaves.
fn remove_effect(f: &Facts, done: &[String]) -> Option<Step> {
    let (kind, name) = effect_kind(f.pick(&EFFECT)?)?;
    let rig = f.rig_or_view()?;
    match done {
        [] => run("get_graph", json!({})),
        [graph] => {
            let g = graph_of(graph)?;
            let mut units = g.nodes.iter().filter(|n| n.rig as u64 == rig && n.kind == NodeKind::Dsp(kind.clone()));
            // Which of two delays is meant is the chat model's question.
            let (Some(fx), None) = (units.next().map(|n| n.id), units.next()) else { return None };
            let mut calls = vec![call("remove_node", json!({ "node": fx }))];
            for out in g.edges.iter().filter(is_audio).filter(|e| e.from.node == fx) {
                for src in g.edges.iter().filter(is_audio).filter(|e| e.to.node == fx) {
                    let wired = g.edges.iter().filter(is_audio).any(|e| e.from == src.from && e.to == out.to);
                    let c = call("connect", json!({ "from_node": src.from.node, "from_port": src.from.port, "to_node": out.to.node, "to_port": out.to.port }));
                    if !wired && !calls.contains(&c) { calls.push(c); }
                }
            }
            Some(Step::Run(calls))
        }
        [_, removed @ ..] => applied(removed).then(|| Step::Say(format!("{name} removed from Rack {}.", rig + 1))),
    }
}

/// A running metronome in the rig: start the one that is there (wiring it
/// to the Master if it is not), else add one, wire it and start it.
fn metronome(f: &Facts, done: &[String]) -> Option<Step> {
    let rig = f.rig_or_view()?;
    let [graph, since @ ..] = done else { return run("get_graph", json!({})) };
    let g = graph_of(graph)?;
    let master = rig_master(&g, rig)?;
    let wire = |node: u64| call("connect", json!({ "from_node": node, "to_node": master }));
    let start = |node: u64| call("set_node_playing", json!({ "node": node, "playing": true }));
    let added = since.first().and_then(|r| new_node_id(r));
    match (since, added) {
        ([], _) => match g.nodes.iter().find(|n| n.rig as u64 == rig && n.kind == NodeKind::Dsp(DspKind::Metronome)) {
            Some(m) if g.edges.iter().filter(is_audio).any(|e| e.from.node == m.id && e.to.node == master) => Some(Step::Run(vec![start(m.id as u64)])),
            Some(m) => Some(Step::Run(vec![wire(m.id as u64), start(m.id as u64)])),
            None => run("add_node", json!({ "kind": "dsp", "dsp": "metronome", "rig": rig })),
        },
        ([_], Some(node)) => Some(Step::Run(vec![wire(node), start(node)])),
        ([.., started], _) if applied(since) && started.ends_with(" playing") => Some(Step::Say(
            if added.is_some() { format!("Metronome added to Rack {} and running.", rig + 1) } else { "The metronome is running.".to_string() },
        )),
        _ => None,
    }
}

/// Does `words` (the user's sound words, with rig names already stripped)
/// name an instrument plugin from the catalog (e.g. "unsampled piano",
/// "dexed", "odin 2", "six sines", "setbfree")? Naming a plugin asks for
/// that instrument, not a preset in the rig's current synth.
fn names_catalog_instrument(words: &[String]) -> bool {
    let split = |s: &str| -> Vec<String> {
        s.to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(str::to_string)
            .collect()
    };
    let contains_all = |needle: &[String]| {
        !needle.is_empty() && needle.iter().all(|w| words.iter().any(|x| x == w))
    };
    crate::catalog::CATALOG.iter()
        .filter(|e| e.plugin_type == crate::plugins::PluginType::Instrument)
        .any(|e| contains_all(&split(e.name)) || contains_all(&split(e.id)))
}

/// Load a sound of the kind Jev picked from the library of the rig's own
/// instrument. That library is asked for the user's words with the kind
/// ("jazz drawbar organ"), then for the words, then for the kind alone; an
/// instrument without sounds, or one that needs a node named, is the chat
/// model's to explain.
fn load_sound(f: &Facts, done: &[String]) -> Option<Step> {
    // "Pads/Dreamscape" names one sound, not a kind: no other pad will do.
    if f.request.contains('/') { return None; }
    let words = f.sound_words();
    // "Load Unsampled Piano" / "Use Dexed" names an instrument plugin, not a
    // preset in the rig's current synth: leave it to the chat model.
    if names_catalog_instrument(&words) { return None; }
    let kind = f.pick(&SOUND)?;
    let rig = f.rig_or_view()?;
    let described = words.join(" ");
    let mut queries: Vec<String> = Vec::new();
    for q in [if described.contains(kind) { described.clone() } else { format!("{described} {kind}") }, described.clone(), kind.to_string()] {
        let q = q.trim().to_string();
        if !q.is_empty() && !queries.contains(&q) { queries.push(q); }
    }
    let misses = done.iter().filter(|r| r.starts_with("no ")).count();
    let query = queries.get(misses)?;
    match done.last().map(String::as_str) {
        Some(hits) if hits.starts_with('{') => run("load_sound", json!({ "query": query, "rig": rig })),
        // A sound's name may hold an apostrophe ("8' solo").
        Some(loaded) if loaded.starts_with("loaded '") => Some(Step::Say(format!("Rack {} now plays {}.", rig + 1, loaded.strip_prefix("loaded '")?.rsplit_once("' into ")?.0))),
        Some(other) if !other.starts_with("no ") => None,
        _ => run("list_sounds", json!({ "query": query, "rig": rig })),
    }
}

const SHORTCUTS: &[Shortcut] = &[
    Shortcut { key: "tempo", means: "Set the tempo to a stated BPM value.",
        plan: |f, done| once(done, || Some(call("set_bpm", json!({ "bpm": f.bpm()? }))), say_result) },
    Shortcut { key: "volume", means: "Set one named rig's volume to a stated percentage.",
        plan: |f, done| mix(f, done, "vol", json!(f.percent()?), &format!("is {}", say_vol(f.percent()?))) },
    Shortcut { key: "quieter", means: "Make one named rig quieter, with no amount stated ('a bit quieter', 'turn it down').",
        plan: |f, done| nudge(f, done, "vol", quieter, say_vol) },
    Shortcut { key: "louder", means: "Make one named rig louder, with no amount stated ('a bit louder', 'turn it up').",
        plan: |f, done| nudge(f, done, "vol", louder, say_vol) },
    Shortcut { key: "pan_left", means: "Pan one named rig to the left, with no amount stated.",
        plan: |f, done| nudge(f, done, "pan", left, say_pan) },
    Shortcut { key: "pan_right", means: "Pan one named rig to the right, with no amount stated.",
        plan: |f, done| nudge(f, done, "pan", right, say_pan) },
    Shortcut { key: "mute", means: "Mute one named rig.", plan: |f, done| mix(f, done, "mute", json!(true), "is muted") },
    Shortcut { key: "unmute", means: "Unmute one named rig.", plan: |f, done| mix(f, done, "mute", json!(false), "is unmuted") },
    Shortcut { key: "solo", means: "Solo one named rig.", plan: |f, done| mix(f, done, "solo", json!(true), "is soloed") },
    Shortcut { key: "unsolo", means: "Take one named rig out of solo.", plan: |f, done| mix(f, done, "solo", json!(false), "is out of solo") },
    Shortcut { key: "split", means: "Split the keyboard at a stated note, and nothing more (no word about which instrument plays which half).",
        plan: |f, done| once(done, || Some(call("set_split", json!({ "point": f.note()? }))), say_result) },
    Shortcut { key: "unsplit", means: "Remove the keyboard split.",
        plan: |_, done| once(done, || Some(call("set_split", json!({}))), say_result) },
    Shortcut { key: "add_effect", means: "Add ONE built-in effect (reverb, delay, filter, EQ, limiter, saturation, gain, panner) to a rig and wire it into the signal chain (the request may say 'wire it in', 'after the synth' or 'before the master'), and nothing more (no settings, no second change).",
        plan: add_effect },
    Shortcut { key: "remove_effect", means: "Remove ONE effect unit (e.g. the delay) from a rig, and nothing more.",
        plan: remove_effect },
    Shortcut { key: "load_sound", means: "Load a kind of sound or preset (e.g. a warm pad, a bass, a piano, a jazz organ registration) into an existing rig's CURRENT instrument, and nothing more (no new rig, no level, no named plugin such as Unsampled Piano, Dexed, Odin 2 or setBfree).",
        plan: load_sound },
    Shortcut { key: "add_rig", means: "Add a new, plain rig (no sound, name or level asked for).",
        // The tool appends the rig list as JSON for a model to read.
        plan: |_, done| once(done, || Some(call("add_rig", json!({}))), |r| say_result(r.split(" {").next().unwrap_or(r).trim())) },
    Shortcut { key: "delete_rig", means: "Delete one named rig.",
        plan: |f, done| once(done, || Some(call("delete_rig", json!({ "rig": f.rig? }))), |r| if r.contains("Confirm / Cancel") {
            "That deletes the rig and everything in it. Confirm or cancel below.".to_string()
        } else {
            say_result(r)
        }) },
    Shortcut { key: "show_rig", means: "Show or switch the view to one named rig.",
        plan: |f, done| once(done, || Some(call("select_rig", json!({ "rig": f.rig? }))), say_result) },
    Shortcut { key: "metronome", means: "Add a metronome (a click), or start the metronome.", plan: metronome },
    Shortcut { key: "guitar_rig", means: "Load the Guitar rig template: a live Audio In unit (guitar, mic or interface — its face carries the tuner) run through overdrive, delay and reverb into a guitar amp and cabinet, replacing the current patch. Only a request that asks for a GUITAR rig (it may name its stomps or the input); 'a new rig with a sound' is not this.",
        plan: |_, done| once(done, || Some(call("load_template", json!({ "name": "guitar_rig" }))), |r| {
            if r.starts_with("Loaded template 'Guitar Rack'") {
                "Guitar rig loaded: Audio In → Scream → Delay → Reverb → Amp → Cabinet → Master. Pick the input device on the Audio In unit's face (its tuner is there); the Delay unit's TIME and MIX are on its face.".to_string()
            } else {
                say_result(r)
            }
        }) },
    Shortcut { key: "play", means: "Start the transport (play), with no word about a metronome.",
        plan: |_, done| once(done, || Some(call("transport_play", json!({}))), say_result) },
    Shortcut { key: "stop", means: "Stop the transport.",
        plan: |_, done| once(done, || Some(call("transport_stop", json!({}))), say_result) },
    Shortcut { key: "record", means: "Start recording.",
        plan: |_, done| once(done, || Some(call("record_start", json!({}))), say_result) },
    Shortcut { key: "record_stop", means: "Stop the recording.",
        plan: |_, done| once(done, || Some(call("record_stop", json!({}))), say_result) },
    Shortcut { key: "undo", means: "Undo the last change.",
        plan: |_, done| once(done, || Some(call("undo", json!({}))), say_result) },
    Shortcut { key: "redo", means: "Redo the change that was just undone.",
        plan: |_, done| once(done, || Some(call("redo", json!({}))), say_result) },
    Shortcut { key: "flip", means: "Flip the rack to its other side (front / back).",
        plan: |_, done| once(done, || Some(call("flip_rack", json!({}))), say_result) },
];

/// The answer that hands the request to the chat model.
const NOT_A_SHORTCUT: &str = "other";
/// Below this probability Jev's pick is not acted on.
const DECISION_CONFIDENCE: f64 = 0.85;
/// Batches one plan may run. The longest plan takes three.
const MAX_PLAN_BATCHES: usize = 6;

/// The typed questions Jev answers about a request.
fn decision_questions() -> Value {
    let mut actions = serde_json::Map::new();
    for s in SHORTCUTS { actions.insert(s.key.to_string(), json!(s.means)); }
    actions.insert(NOT_A_SHORTCUT.to_string(), json!(
        "Anything else: a question, a request for more than one change, wiring or rewiring units, adding or switching to a \
         named instrument plugin (e.g. Unsampled Piano, Dexed, Odin 2, setBfree, Aeolus), a new rig with a sound or a level, \
         an effect with settings or placed between two other units, or anything unclear."));
    let mut rigs = serde_json::Map::new();
    for n in 1..=crate::control::MAX_RIGS { rigs.insert(format!("rig_{n}"), json!(format!("The request names rack {n} (also called rig {n}; by number, letter or name; see 'all rigs' in the context)."))); }
    rigs.insert(NO_PICK.to_string(), json!("The request names no rack, or says 'this rack' / 'the current rack'."));
    let mut questions = json!({
        "action": { "type": "choice", "instructions": "Which ONE action does the user's request (the text after the [context] line) ask for?", "criteria": actions },
        "rig": { "type": "choice", "instructions": "Which rig does the user's request name?", "criteria": rigs },
    });
    for slot in SLOTS {
        let mut options = serde_json::Map::new();
        for (option, means) in slot.options { options.insert(option.to_string(), json!(means)); }
        options.insert(NO_PICK.to_string(), json!("None of these."));
        questions[slot.key] = json!({ "type": "choice", "instructions": slot.ask, "criteria": options });
    }
    questions
}

/// What Jev's answers settle: a shortcut, the facts its plan reads, and the
/// plan's first step — when Jev is sure of the shortcut and the request
/// spells out what that step needs.
fn settle<'a>(decision: &llm::Decisions, user: &'a str) -> Option<(&'static Shortcut, Facts<'a>, Step)> {
    let sure = |question: &str| decision.choice(question).filter(|(_, p)| *p >= DECISION_CONFIDENCE).map(|(pick, _)| pick);
    let action = sure("action")?;
    let shortcut = SHORTCUTS.iter().find(|s| s.key == action)?;
    // The app prepends a [context: …] line; numbers, notes and words come
    // from the user's own words only.
    let (context, request) = match user.split_once('\n') {
        Some((context, rest)) if context.starts_with("[context:") => (context, rest),
        _ => ("", user),
    };
    let facts = Facts {
        request,
        rig: sure("rig").and_then(|rig| rig.strip_prefix("rig_")?.parse::<u64>().ok()).map(|n| n - 1),
        view: decision.choice("rig").filter(|(pick, _)| *pick == NO_PICK)
            .and_then(|_| context.split("(index ").nth(1)?.split(')').next()?.parse().ok()),
        picked: SLOTS.iter()
            .filter_map(|slot| Some((slot.key, sure(slot.key).filter(|pick| *pick != NO_PICK)?.to_string())))
            .collect(),
    };
    let first = (shortcut.plan)(&facts, &[])?;
    Some((shortcut, facts, first))
}

/// Run one shortcut's plan against the app the way the worker does, for
/// tests of what the app's tools answer. `view` is the rig in view, `picks`
/// are Jev's slot answers. Returns what the agent says; None where the plan
/// hands over to the chat model.
#[cfg(test)]
pub fn run_shortcut(key: &str, request: &str, view: u64, picks: &[(&'static str, &str)], mut app: impl FnMut(Vec<ToolCall>) -> Vec<String>) -> Option<String> {
    let shortcut = SHORTCUTS.iter().find(|s| s.key == key)?;
    let facts = Facts { request, rig: None, view: Some(view), picked: picks.iter().map(|(slot, pick)| (*slot, pick.to_string())).collect() };
    let mut done = Vec::new();
    for _ in 0..MAX_PLAN_BATCHES {
        match (shortcut.plan)(&facts, &done)? {
            Step::Say(text) => return Some(text),
            Step::Run(calls) => done.extend(app(calls)),
        }
    }
    None
}

/// Requests `kabelsalat jev-test` asks about.
const JEV_SAMPLES: &[&str] = &[
    "Set the tempo to 100 BPM.", "What tempo are we at?", "Split the keyboard at C4.",
    "Split the keyboard at C4: Surge A plays the low half, Surge B the high half.", "Load a warm pad.",
    "Load a bass sound into rack 2.", "give me a rhodes", "load a flute", "Load the patch Pads/Dreamscape.",
    "Load a bass sound on the YANES rack.", "Give the organ rack a jazz drawbar preset.",
    "Load Unsampled Piano.", "Use Dexed on rack 1.",
    "Add a reverb to rack 1 and wire it in.", "Add a reverb to this rack", "Insert a reverb into rack 2.",
    "Put a delay after the synth.", "Put a filter between the synth and the delay.", "Add a reverb with a long tail to rack 1.",
    "Add a chorus to rack 1.", "Add a reverb to rack 1 and set the tempo to 120 BPM.", "Remove the delay from rack 1.",
    "Add a metronome and start it.", "Start the metronome.", "play", "stop", "Start recording.", "stop the recording",
    "Add a new rack.", "Make a new rack with a bass sound, quieter than rack 1.", "Set rack 2 volume to 50 %.",
    "Make rack 2 a bit quieter.", "make rack B a bit louder", "turn rack 1 down by 6 dB", "Pan rack 1 to the left.",
    "pan rack 2 right", "Pan rack 1 hard left and rack 2 hard right.", "Mute rack 1.", "unmute rack 1", "solo the second rack",
    "Delete rack 2.", "show rack 2", "undo that", "Why is there no sound?",
    "Build me a guitar rig.", "Give me a guitar rig with a warm delay.",
];

/// What a decision leads to, for the test printout.
fn settled_as(d: &llm::Decisions, user: &str) -> String {
    match settle(d, user) {
        Some((_, _, Step::Run(calls))) => format!("-> {}", calls.iter().map(|c| format!("{}({})", c.name, c.args)).collect::<Vec<_>>().join(" ")),
        Some((_, _, Step::Say(text))) => format!("-> says: {text}"),
        None => "-> chat model".to_string(),
    }
}

/// `kabelsalat jev-test`: ask the configured decisions model about sample
/// requests and print what it decides, how sure it is and how long it took.
pub fn run_jev_test() -> anyhow::Result<()> {
    let model = Role::Decide.model();
    let key = llm::key().ok_or_else(|| anyhow::anyhow!("no {} key in config.json", llm::PROVIDER))?;
    let mut client = llm::Client::new(llm::HttpTransport::new().map_err(anyhow::Error::msg)?);
    let context = "[context: rig in view = 1 · Rig A (index 0), units: Keys (node 0), Surge (node 1), Delay (node 3), Master (node 2) · all rigs: 1 · Rig A, 2 · Rig B, 3 · YANES, 4 · Organ]";
    let mut ask = |request: &str| -> anyhow::Result<String> {
        let user = format!("{context}\n{request}");
        let d = client.decide(&model, &key, &user, decision_questions()).map_err(|e| anyhow::anyhow!("{e}"))?;
        let show = |q: &str| d.choice(q).map_or("refused".to_string(), |(c, p)| format!("{c} {p:.2}"));
        Ok(format!("  {:>5} ms  action {:<18} rig {:<10} effect {:<15} sound {:<11} {:<48} {request}  [{}]",
            d.ms, show("action"), show("rig"), show(EFFECT.key), show(SOUND.key), settled_as(&d, &user), d.model))
    };
    println!("jev-test: {model} on {}", llm::PROVIDER);
    for request in JEV_SAMPLES {
        println!("{}", ask(request)?);
    }
    Ok(())
}

/// Characters of conversation (beyond the system prompt and the tool
/// table) a request may carry: about 15k tokens.
const CONTEXT_BUDGET: usize = 60_000;
/// What is left of a tool result once it is old. Results describe the patch
/// at the time of the call; the model asks again when it needs fresh data.
const OLD_RESULT_CHARS: usize = 300;

/// The conversation as whole turns: a user message followed by the model's
/// messages and their tool results. Trimming drops whole turns from the
/// front, so a tool result can never lose the call it answers.
#[derive(Default)]
struct Conversation {
    turns: std::collections::VecDeque<Vec<Value>>,
}

impl Conversation {
    /// A new user message. Tool results of earlier turns are shortened.
    fn start_turn(&mut self, user: &str) {
        for turn in &mut self.turns {
            for msg in turn.iter_mut() {
                shorten_tool_result(msg);
            }
        }
        self.turns.push_back(vec![json!({ "role": "user", "content": user })]);
    }

    /// Append a message to the current turn.
    fn push(&mut self, msg: Value) {
        if let Some(turn) = self.turns.back_mut() { turn.push(msg); }
    }

    fn chars(&self) -> usize {
        self.turns.iter().flatten().map(message_chars).sum()
    }

    /// Bring the conversation under `budget`: drop the oldest turns first;
    /// when only the current turn is left, shorten its tool results, oldest
    /// first, sparing those of the latest step.
    fn fit(&mut self, budget: usize) {
        while self.chars() > budget && self.turns.len() > 1 {
            self.turns.pop_front();
        }
        let Some(turn) = self.turns.back_mut() else { return };
        let latest_step = turn.iter().rposition(|m| m["role"] == "assistant").unwrap_or(turn.len());
        for i in 0..latest_step {
            if turn.iter().map(message_chars).sum::<usize>() <= budget { break; }
            shorten_tool_result(&mut turn[i]);
        }
    }

    /// The messages of a request: the system prompt, then every turn.
    fn request(&self, system: &str) -> Vec<Value> {
        std::iter::once(json!({ "role": "system", "content": system }))
            .chain(self.turns.iter().flatten().cloned())
            .collect()
    }
}

fn message_chars(msg: &Value) -> usize {
    msg.to_string().len()
}

fn shorten_tool_result(msg: &mut Value) {
    if msg["role"] != "tool" { return; }
    let Some(content) = msg["content"].as_str() else { return };
    if content.chars().count() <= OLD_RESULT_CHARS { return; }
    let head: String = content.chars().take(OLD_RESULT_CHARS).collect();
    msg["content"] = json!(format!("{head}… [shortened — call the tool again for current data]"));
}

/// Model round trips one request may take. A patch built from scratch needs
/// about a dozen; past this the model is going in circles.
const MAX_STEPS: usize = 24;
/// How long the app may take to run one step's tool calls.
const TOOL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// How a turn ended.
enum TurnEnd {
    Answered,
    Failed(String),
    /// The user wrote again while tool calls were out: that message is next.
    Interrupted(String),
    /// The app is gone.
    Closed,
}

/// The agent loop: one turn per user message. A decisions model (Jev) is
/// asked first and settles a simple request with a plan of tool calls;
/// everything else goes to the acting chat model, whose tool calls travel to the
/// app as ONE batch per model step and come back as one batch of results.
fn worker<T: Transport>(
    mut client: llm::Client<T>,
    routes: Routes,
    key_for: fn() -> Option<String>,
    rx: Receiver<ToWorker>,
    tx: Sender<FromWorker>,
) {
    let system = system_prompt();
    let tools = tools();
    let mut convo = Conversation::default();
    let mut next_user: Option<String> = None;
    loop {
        let user = match next_user.take() {
            Some(message) => message,
            None => match rx.recv() {
                Ok(ToWorker::User(message)) => message,
                Ok(ToWorker::ToolResults(_)) => continue, // results of a turn that already ended
                Err(_) => break,
            },
        };
        convo.start_turn(&user);
        let jev = routes.decide.lock().ok().and_then(|d| d.clone());
        let end = match jev.as_deref().and_then(|jev| decide_turn(&mut client, jev, key_for, &user, &mut convo, &rx, &tx)) {
            Some(end) => end,
            None => run_turn(&mut client, &routes, key_for, &system, &tools, &mut convo, &rx, &tx),
        };
        match end {
            TurnEnd::Answered => {}
            TurnEnd::Failed(why) => { let _ = tx.send(FromWorker::Error(why)); }
            TurnEnd::Interrupted(message) => { next_user = Some(message); continue; }
            TurnEnd::Closed => break,
        }
        let _ = tx.send(FromWorker::Done);
    }
}

/// Send one batch of tool calls to the app and take its results (one per
/// call, in call order). Err = the turn ends here.
fn run_batch(batch: Vec<ToolCall>, rx: &Receiver<ToWorker>, tx: &Sender<FromWorker>) -> Result<Vec<String>, TurnEnd> {
    let _ = tx.send(FromWorker::ToolCalls(batch));
    match rx.recv_timeout(TOOL_TIMEOUT) {
        Ok(ToWorker::ToolResults(ran)) => Ok(ran),
        Ok(ToWorker::User(message)) => Err(TurnEnd::Interrupted(message)),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            Err(TurnEnd::Failed(format!("the app did not run the tool calls within {} s", TOOL_TIMEOUT.as_secs())))
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(TurnEnd::Closed),
    }
}

const NOT_RUN: &str = "no result: the call did not run";

/// Record one batch in the conversation the way a chat model's step looks:
/// the assistant's tool calls, then each call's result. A call without a
/// result gets `NOT_RUN`: an unanswered call makes the next request invalid.
fn record_batch(convo: &mut Conversation, ids: &[Value], results: Vec<Option<String>>) {
    for (id, result) in ids.iter().zip(results) {
        convo.push(json!({ "role": "tool", "tool_call_id": id, "content": result.unwrap_or_else(|| NOT_RUN.to_string()) }));
    }
}

/// Ask Jev about the request. When it is sure of a shortcut, run that
/// shortcut's plan and answer; None = a chat model takes the turn (also
/// when the decision itself fails: the fast path must never cost a
/// request), from wherever the plan left off.
fn decide_turn<T: Transport>(
    client: &mut llm::Client<T>,
    jev: &str,
    key_for: fn() -> Option<String>,
    user: &str,
    convo: &mut Conversation,
    rx: &Receiver<ToWorker>,
    tx: &Sender<FromWorker>,
) -> Option<TurnEnd> {
    let key = key_for()?;
    let _ = tx.send(FromWorker::Phase(RunPhase::Deciding));
    let decision = client.decide(jev, &key, user, decision_questions()).ok()?;
    let _ = tx.send(FromWorker::Step(StepStat { ms: decision.ms, model: decision.model.clone(), attempts: decision.attempts, rejected: 0 }));
    let (shortcut, facts, mut step) = settle(&decision, user)?;
    let mut done: Vec<String> = Vec::new();
    for round in 0..MAX_PLAN_BATCHES {
        let calls = match step {
            Step::Say(text) => {
                convo.push(json!({ "role": "assistant", "content": text }));
                let _ = tx.send(FromWorker::Text(text));
                return Some(TurnEnd::Answered);
            }
            Step::Run(calls) => calls,
        };
        // The conversation records the calls like a chat model's, so a
        // later chat step knows what was done. DeepSeek's thinking models
        // answer 400 to a tool call they did not issue themselves unless
        // it carries `reasoning_content` (empty will do).
        let ids: Vec<Value> = (0..calls.len()).map(|i| json!(format!("jev-{round}-{i}"))).collect();
        convo.push(json!({ "role": "assistant", "content": null, "reasoning_content": "", "tool_calls": calls.iter().zip(&ids).map(|(c, id)| json!({
            "id": id, "type": "function", "function": { "name": c.name, "arguments": c.args.to_string() },
        })).collect::<Vec<_>>() }));
        let (ran, stopped) = match run_batch(calls.clone(), rx, tx) {
            Ok(ran) => (ran, None),
            Err(end) => (Vec::new(), Some(end)),
        };
        let mut ran = ran.into_iter();
        let results: Vec<Option<String>> = calls.iter().map(|_| ran.next()).collect();
        done.extend(results.iter().map(|r| r.clone().unwrap_or_else(|| NOT_RUN.to_string())));
        record_batch(convo, &ids, results);
        if stopped.is_some() { return stopped; }
        step = (shortcut.plan)(&facts, &done)?;
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn run_turn<T: Transport>(
    client: &mut llm::Client<T>,
    routes: &Routes,
    key_for: fn() -> Option<String>,
    system: &str,
    tools: &Value,
    convo: &mut Conversation,
    rx: &Receiver<ToWorker>,
    tx: &Sender<FromWorker>,
) -> TurnEnd {
    for step_idx in 0..MAX_STEPS {
        convo.fit(CONTEXT_BUDGET);
        let model = routes.act.lock().map(|m| m.clone()).unwrap_or_else(|_| Role::Act.default_model().to_string());
        let Some(key) = key_for() else {
            return TurnEnd::Failed(format!("no {} API key: add {} to {}", llm::PROVIDER, llm::KEY_FIELD, config_path().display()));
        };
        let _ = tx.send(FromWorker::Phase(RunPhase::Thinking {
            step: step_idx + 1,
            model: model.clone(),
        }));
        let body = json!({ "messages": convo.request(system), "tools": tools, "tool_choice": "auto" });
        let done = match client.chat(&model, &key, body) {
            Ok(done) => done,
            Err(LlmError::Transient { message, .. }) => {
                return TurnEnd::Failed(format!("{message} — gave up after {} attempts, try again in a moment", llm::MAX_ATTEMPTS));
            }
            Err(e) => return TurnEnd::Failed(e.to_string()),
        };
        let step = |rejected| FromWorker::Step(StepStat { ms: done.ms, model: done.model.clone(), attempts: done.attempts, rejected });
        let calls: Vec<Value> = done.message.get("tool_calls").and_then(|c| c.as_array()).cloned().unwrap_or_default();
        if calls.is_empty() {
            let text = done.message.get("content").and_then(|c| c.as_str()).unwrap_or("").to_string();
            convo.push(json!({ "role": "assistant", "content": text }));
            let _ = tx.send(step(0));
            let _ = tx.send(FromWorker::Text(text));
            return TurnEnd::Answered;
        }
        convo.push(assistant_message(&done.message));

        // Each call is answered either here (it does not fit its tool) or
        // by the app (it ran).
        let mut results: Vec<Option<String>> = Vec::with_capacity(calls.len());
        let mut batch: Vec<ToolCall> = Vec::new();
        let mut ids: Vec<Value> = Vec::with_capacity(calls.len());
        for call in &calls {
            let name = call.pointer("/function/name").and_then(|n| n.as_str()).unwrap_or("");
            let raw = call.pointer("/function/arguments").and_then(|a| a.as_str()).unwrap_or("");
            ids.push(call.get("id").cloned().unwrap_or(Value::Null));
            match parse_tool_call(tools, name, raw) {
                Ok(args) => { batch.push(ToolCall { name: name.to_string(), args }); results.push(None); }
                Err(why) => results.push(Some(why)),
            }
        }
        let _ = tx.send(step(calls.len() - batch.len()));
        let (ran, stopped) = match if batch.is_empty() { Ok(Vec::new()) } else { run_batch(batch, rx, tx) } {
            Ok(ran) => (ran, None),
            Err(end) => (Vec::new(), Some(end)),
        };
        let mut ran = ran.into_iter();
        let results = results.into_iter().map(|rejected| rejected.or_else(|| ran.next())).collect();
        record_batch(convo, &ids, results);
        if let Some(end) = stopped { return end; }
    }
    TurnEnd::Failed(format!("stopped after {MAX_STEPS} model steps without a final answer — say \"continue\" to carry on"))
}

/// The model's tool-call message as it goes back into the conversation.
/// Reasoning text is dropped: DeepSeek rejects `reasoning_content` in input.
fn assistant_message(message: &Value) -> Value {
    let mut msg = message.clone();
    if let Some(o) = msg.as_object_mut() {
        o.remove("reasoning_content");
        o.remove("reasoning");
    }
    msg
}

#[cfg(test)]
mod tests {

    /// A model configured outside the offered list stays visible (and
    /// switchable away from).
    #[test]
    fn the_picker_always_lists_the_current_model() {
        let cur = picker_models("mistralai/some-new-model");
        assert_eq!(cur[0], "mistralai/some-new-model");
        assert!(cur.iter().any(|m| m == Role::Act.default_model()));
        assert_eq!(picker_models(Role::Act.default_model()).iter().filter(|m| *m == Role::Act.default_model()).count(), 1);
    }
    use super::*;

    #[test]
    fn count_in_persists_in_config_json_preserving_other_fields() {
        let dir = std::env::temp_dir().join(format!("ksalat-cfg-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let p = dir.join("config.json");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&p, r#"{"assistant_model":"deepseek-chat"}"#).unwrap();

        assert_eq!(load_count_in_from(&p), (false, 1));
        save_count_in_to(&p, true, 2).unwrap();
        assert_eq!(load_count_in_from(&p), (true, 2));
        let raw: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(raw["assistant_model"], json!("deepseek-chat"));

        save_count_in_to(&p, false, 9).unwrap();
        assert_eq!(load_count_in_from(&p), (false, crate::transport::MAX_COUNT_IN_BARS));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reduce_motion_persists_in_config_json_preserving_other_fields() {
        let dir = std::env::temp_dir().join(format!("ksalat-rm-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let p = dir.join("config.json");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&p, r#"{"assistant_model":"deepseek-chat"}"#).unwrap();

        assert!(!load_reduce_motion_from(&p));
        save_reduce_motion_to(&p, true).unwrap();
        assert!(load_reduce_motion_from(&p));
        let raw: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(raw["assistant_model"], json!("deepseek-chat"));
        assert_eq!(raw["ui_reduce_motion"], json!(true));
        let _ = std::fs::remove_dir_all(&dir);
    }

    use crate::llm::fake::{answer, status, text, FakeTransport};
    use crate::llm::Reply;

    fn calls(calls: &[(&str, &str, &str)]) -> Result<Reply, String> {
        let tool_calls: Vec<Value> = calls.iter()
            .map(|(id, name, args)| json!({"id": id, "type": "function", "function": {"name": name, "arguments": args}}))
            .collect();
        answer("router/picked", json!({"role": "assistant", "content": null, "tool_calls": tool_calls}))
    }

    /// Run the worker to the end of `inbox` on scripted model replies.
    /// Returns what it sent to the app and every request it made.
    fn drive(replies: Vec<Result<Reply, String>>, inbox: Vec<ToWorker>) -> (Vec<FromWorker>, Vec<Value>) {
        drive_with(replies, inbox, None, || Some("test-key".to_string()))
    }

    /// The same with Jev in front: the first reply of each turn is its decision.
    fn drive_with_jev(replies: Vec<Result<Reply, String>>, inbox: Vec<ToWorker>) -> (Vec<FromWorker>, Vec<Value>) {
        drive_with(replies, inbox, Some(llm::JEV.to_string()), || Some("test-key".to_string()))
    }

    fn drive_with(replies: Vec<Result<Reply, String>>, inbox: Vec<ToWorker>, decide: Option<String>, key_for: fn() -> Option<String>) -> (Vec<FromWorker>, Vec<Value>) {
        let probe = FakeTransport::new(replies);
        let (tx_in, rx_in) = channel();
        let (tx_out, rx_out) = channel();
        for msg in inbox { tx_in.send(msg).unwrap(); }
        drop(tx_in);
        let routes = Routes {
            act: std::sync::Arc::new(std::sync::Mutex::new(llm::JEV_ROUTER.to_string())),
            decide: std::sync::Arc::new(std::sync::Mutex::new(decide)),
        };
        worker(llm::Client::new(probe.clone()), routes, key_for, rx_in, tx_out);
        (rx_out.try_iter().collect(), probe.requests().into_iter().map(|(_, _, body)| body).collect())
    }

    fn user(text: &str) -> ToWorker { ToWorker::User(text.to_string()) }

    fn results(r: &[&str]) -> ToWorker { ToWorker::ToolResults(r.iter().map(|s| s.to_string()).collect()) }

    fn messages(request: &Value) -> &Vec<Value> { request["messages"].as_array().unwrap() }

    /// Every tool message must directly follow the assistant message (or a
    /// sibling tool message) whose tool_calls name its id.
    fn assert_no_orphans(msgs: &[Value]) {
        let mut open: Vec<String> = Vec::new();
        for m in msgs {
            match m["role"].as_str().unwrap() {
                "assistant" => {
                    assert!(open.is_empty(), "calls {open:?} were never answered");
                    open = m["tool_calls"].as_array().map(|c| c.iter().map(|c| c["id"].as_str().unwrap().to_string()).collect()).unwrap_or_default();
                }
                "tool" => {
                    let id = m["tool_call_id"].as_str().unwrap();
                    let at = open.iter().position(|o| o == id).unwrap_or_else(|| panic!("tool message {id} has no call before it"));
                    open.remove(at);
                }
                _ => assert!(open.is_empty(), "calls {open:?} were never answered"),
            }
        }
        assert!(open.is_empty(), "calls {open:?} were never answered");
    }

    #[test]
    fn a_model_step_sends_its_tool_calls_as_one_batch_and_takes_one_batch_back() {
        let (events, requests) = drive(
            vec![calls(&[("c1", "set_bpm", r#"{"bpm":100}"#), ("c2", "set_rig_mix", r#"{"rig":1,"vol":0.5}"#)]), text("router/picked", "Done.")],
            vec![user("faster, and rig 2 quieter"), results(&["tempo set to 100 BPM", "rig 1: vol 0.50"])],
        );
        let batches: Vec<&Vec<ToolCall>> = events.iter().filter_map(|e| match e { FromWorker::ToolCalls(b) => Some(b), _ => None }).collect();
        assert_eq!(batches.len(), 1, "one batch for the step");
        assert_eq!(*batches[0], vec![
            ToolCall { name: "set_bpm".into(), args: json!({"bpm": 100}) },
            ToolCall { name: "set_rig_mix".into(), args: json!({"rig": 1, "vol": 0.5}) },
        ]);
        assert!(matches!(&events[events.len() - 2..], [FromWorker::Text(t), FromWorker::Done] if t == "Done."));
        // The second request carries each result under its call's id.
        let msgs = messages(&requests[1]);
        assert_no_orphans(msgs);
        let tool: Vec<(&str, &str)> = msgs.iter().filter(|m| m["role"] == "tool")
            .map(|m| (m["tool_call_id"].as_str().unwrap(), m["content"].as_str().unwrap())).collect();
        assert_eq!(tool, vec![("c1", "tempo set to 100 BPM"), ("c2", "rig 1: vol 0.50")]);
    }

    #[test]
    fn a_call_that_does_not_fit_its_tool_gets_an_error_the_model_can_correct_and_never_runs() {
        let (events, requests) = drive(
            vec![
                calls(&[
                    ("c1", "set_bpm", r#"{"bpm": 100"#),
                    ("c2", "set_tempo", r#"{"bpm":100}"#),
                    ("c3", "set_rig_mix", r#"{"rig":0,"volume":0.5}"#),
                    ("c4", "set_bpm", "{}"),
                    ("c5", "set_split", r#"{"point":"60"}"#),
                ]),
                text("m", "ok"),
            ],
            vec![user("go"), results(&["split at C4"])],
        );
        let batch = events.iter().find_map(|e| match e { FromWorker::ToolCalls(b) => Some(b.clone()), _ => None }).unwrap();
        assert_eq!(batch, vec![ToolCall { name: "set_split".into(), args: json!({"point": 60}) }], "only the valid call runs, \"60\" read as 60");
        let rejected = events.iter().find_map(|e| match e { FromWorker::Step(s) => Some(s.rejected), _ => None }).unwrap();
        assert_eq!(rejected, 4);
        let msgs = messages(&requests[1]);
        assert_no_orphans(msgs);
        let said: Vec<&str> = msgs.iter().filter(|m| m["role"] == "tool").map(|m| m["content"].as_str().unwrap()).collect();
        assert!(said[0].starts_with("error:") && said[0].contains("not valid JSON"), "{}", said[0]);
        assert!(said[1].contains("no tool 'set_tempo'") && said[1].contains("set_bpm"), "{}", said[1]);
        assert!(said[2].contains("no argument 'volume'") && said[2].contains("vol"), "{}", said[2]);
        assert!(said[3].contains("needs the argument 'bpm'"), "{}", said[3]);
        assert_eq!(said[4], "split at C4");
    }

    #[test]
    fn a_step_whose_calls_are_all_rejected_does_not_ask_the_app() {
        let (events, requests) = drive(vec![calls(&[("c1", "frobnicate", "{}")]), text("m", "sorry")], vec![user("go")]);
        assert!(!events.iter().any(|e| matches!(e, FromWorker::ToolCalls(_))));
        assert!(matches!(&events[events.len() - 2..], [FromWorker::Text(_), FromWorker::Done]));
        assert_no_orphans(messages(&requests[1]));
    }

    #[test]
    fn arguments_are_read_as_meant_or_refused() {
        let tools = tools();
        let ok = |name: &str, raw: &str| parse_tool_call(&tools, name, raw).unwrap();
        assert_eq!(ok("get_graph", ""), json!({}), "no arguments may come as an empty string");
        assert_eq!(ok("set_rig_mix", r#"{"rig":1.0,"mute":"true","pan":"-0.5"}"#), json!({"rig": 1, "mute": true, "pan": -0.5}));
        assert_eq!(ok("add_node", r#"{"kind":"dsp","dsp":"reverb","rig":null}"#), json!({"kind": "dsp", "dsp": "reverb"}), "null = not given");
        assert_eq!(ok("delete_rig", r#"{"rig":1}"#), json!({"rig": 1}), "the Confirm flow starts without confirm");
        let err = |name: &str, raw: &str| parse_tool_call(&tools, name, raw).unwrap_err();
        assert!(err("set_rig_mix", r#"{"rig":"second"}"#).contains("must be integer"));
        assert!(err("set_rig_mix", r#"{"rig":1.5}"#).contains("must be integer"));
        assert!(err("connect", r#"{"from_node":1,"to_node":2,"kind":"usb"}"#).contains("must be one of"));
        assert!(err("set_bpm", "[100]").contains("one JSON object"));
        // set_cues: a list of lines is read as given, null clears (not given), a bare string or a non-string line is refused.
        assert_eq!(ok("set_cues", r#"{"song":0,"cues":["pc 1 5","note 1 C3 100"]}"#), json!({"song": 0, "cues": ["pc 1 5", "note 1 C3 100"]}));
        assert_eq!(ok("set_cues", r#"{"song":0,"cues":[]}"#), json!({"song": 0, "cues": []}), "[] clears");
        assert_eq!(ok("set_cues", r#"{"song":0,"cues":null}"#), json!({"song": 0}), "null = not given");
        assert!(err("set_cues", r#"{"song":0,"cues":"pc 1 5"}"#).contains("must be array or null"));
        assert!(err("set_cues", r#"{"song":0,"cues":["pc 1 5",7]}"#).contains("must be array or null"));
    }

    /// The argument checker reads the tool table: a required argument that
    /// is not a property could never be given.
    #[test]
    fn the_tool_table_fits_the_argument_checker() {
        for tool in tools().as_array().unwrap() {
            let name = tool["function"]["name"].as_str().unwrap();
            let props = tool["function"]["parameters"]["properties"].as_object().unwrap_or_else(|| panic!("{name}: no properties object"));
            for (key, schema) in props {
                let types: Vec<String> = match &schema["type"] {
                    Value::String(t) => vec![t.clone()],
                    Value::Array(ts) => ts.iter().map(|t| t.as_str().unwrap().to_string()).collect(),
                    other => panic!("{name}.{key}: type {other}"),
                };
                assert!(types.iter().all(|t| ["integer", "number", "boolean", "string", "array", "null"].contains(&t.as_str())), "{name}.{key}: {types:?}");
            }
            for required in tool["function"]["parameters"]["required"].as_array().into_iter().flatten() {
                assert!(props.contains_key(required.as_str().unwrap()), "{name}: required {required} is not a property");
            }
        }
    }

    #[test]
    fn plugin_intelligence_tools_are_registered_and_parseable() {
        let all = tools();
        let names: Vec<&str> = all
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t.pointer("/function/name").and_then(|n| n.as_str()))
            .collect();
        for want in ["inspect_plugin", "list_params", "set_param", "reset_params", "audio_doctor"] {
            assert!(names.contains(&want), "missing tool {want}");
        }
        assert_eq!(parse_tool_call(&all, "audio_doctor", "").unwrap(), json!({}));
        assert_eq!(
            parse_tool_call(&all, "set_param", r#"{"node":2,"name":"time","text":"300 ms"}"#).unwrap(),
            json!({"node": 2, "name": "time", "text": "300 ms"})
        );
        assert_eq!(
            parse_tool_call(&all, "list_params", r#"{"node":1,"module":"Filter","only_modified":true,"include_options":true,"limit":20}"#).unwrap(),
            json!({"node": 1, "module": "Filter", "only_modified": true, "include_options": true, "limit": 20})
        );
        assert_eq!(
            parse_tool_call(&all, "inspect_plugin", r#"{"query":"delay","format":"builtin"}"#).unwrap(),
            json!({"query": "delay", "format": "builtin"})
        );
        assert_eq!(
            parse_tool_call(&all, "reset_params", r#"{"node":2,"query":"mix"}"#).unwrap(),
            json!({"node": 2, "query": "mix"})
        );
    }

    fn tool_step(id: &str, result: &str) -> Vec<Value> {
        vec![
            json!({"role": "assistant", "content": null, "tool_calls": [{"id": id, "type": "function", "function": {"name": "get_graph", "arguments": "{}"}}]}),
            json!({"role": "tool", "tool_call_id": id, "content": result}),
        ]
    }

    #[test]
    fn old_turns_keep_a_short_form_of_their_tool_results() {
        let mut c = Conversation::default();
        c.start_turn("first");
        for m in tool_step("c1", &"g".repeat(5_000)) { c.push(m); }
        c.push(json!({"role": "assistant", "content": "done"}));
        let result = |msgs: &[Value]| msgs.iter().find(|m| m["role"] == "tool").unwrap()["content"].as_str().unwrap().to_string();
        assert_eq!(result(&c.request("sys")).len(), 5_000, "the current turn keeps its results whole");
        c.start_turn("second");
        let msgs = c.request("sys");
        assert_no_orphans(&msgs);
        let old = result(&msgs);
        assert!(old.chars().count() < OLD_RESULT_CHARS + 80 && old.contains("shortened"), "{} chars", old.len());
        assert_eq!(msgs.last().unwrap()["content"], "second");
    }

    #[test]
    fn over_budget_the_oldest_turns_go_whole_and_the_current_turn_stays() {
        let mut c = Conversation::default();
        for i in 0..6 {
            c.start_turn(&format!("request {i}"));
            for m in tool_step(&format!("c{i}"), "ok") { c.push(m); }
            c.push(json!({"role": "assistant", "content": "x".repeat(900)}));
        }
        c.fit(2_500);
        let msgs = c.request("sys");
        assert_no_orphans(&msgs);
        assert_eq!(msgs[0]["role"], "system");
        assert_eq!(msgs[1]["role"], "user", "a kept turn starts with its user message");
        let users: Vec<&str> = msgs.iter().filter(|m| m["role"] == "user").map(|m| m["content"].as_str().unwrap()).collect();
        assert_eq!(users, vec!["request 4", "request 5"]);
        assert!(c.chars() <= 2_500);
    }

    #[test]
    fn a_turn_too_big_on_its_own_shortens_its_earlier_results_not_the_latest() {
        let mut c = Conversation::default();
        c.start_turn("build it");
        for i in 0..3 {
            for m in tool_step(&format!("c{i}"), &format!("{i}").repeat(4_000)) { c.push(m); }
        }
        c.fit(6_000);
        let msgs = c.request("sys");
        assert_no_orphans(&msgs);
        let tool: Vec<&str> = msgs.iter().filter(|m| m["role"] == "tool").map(|m| m["content"].as_str().unwrap()).collect();
        assert!(tool[0].contains("shortened") && tool[1].contains("shortened"));
        assert_eq!(tool[2].len(), 4_000, "the model still needs the results of its latest step");
    }

    #[test]
    fn a_long_conversation_stays_within_the_budget() {
        let turns = 12;
        let big = "n".repeat(20_000);
        let mut replies = Vec::new();
        let mut inbox = Vec::new();
        for i in 0..turns {
            replies.push(calls(&[(&format!("c{i}"), "get_graph", "{}")]));
            replies.push(text("m", &"a".repeat(6_000)));
            inbox.push(user(&format!("request {i}")));
            inbox.push(results(&[&big]));
        }
        let (_, requests) = drive(replies, inbox);
        assert_eq!(requests.len(), turns * 2);
        for r in &requests {
            let msgs = messages(r);
            assert_eq!(msgs[0]["role"], "system");
            assert_no_orphans(&msgs[1..]);
            let chars: usize = msgs[1..].iter().map(|m| m.to_string().len()).sum();
            assert!(chars <= CONTEXT_BUDGET, "{chars} chars sent");
        }
        let last = messages(requests.last().unwrap());
        assert!(!last.iter().any(|m| m["content"] == "request 0"), "the oldest turn is gone");
        assert!(last.iter().any(|m| m["content"] == "request 11"));
        assert_eq!(last.last().unwrap()["content"].as_str().unwrap().len(), 20_000, "the latest result is whole");
    }

    #[test]
    fn a_turn_stops_at_the_step_cap_and_says_so() {
        let replies = (0..MAX_STEPS).map(|i| calls(&[(&format!("c{i}"), "get_status", "{}")])).collect();
        let mut inbox = vec![user("loop")];
        inbox.extend((0..MAX_STEPS).map(|_| results(&["{}"])));
        let (events, requests) = drive(replies, inbox);
        assert_eq!(requests.len(), MAX_STEPS, "no request past the cap");
        assert!(matches!(&events[events.len() - 2..], [FromWorker::Error(e), FromWorker::Done] if e.contains("24 model steps")), "{events:?}");
    }

    #[test]
    fn a_busy_server_is_retried_inside_the_step() {
        let (events, requests) = drive(vec![status(503, "{}"), text("m", "hello")], vec![user("hi")]);
        assert_eq!(requests.len(), 2);
        let step = events.iter().find_map(|e| match e { FromWorker::Step(s) => Some(s.clone()), _ => None }).unwrap();
        assert_eq!((step.attempts, step.model.as_str()), (2, "m"));
        assert!(matches!(&events[events.len() - 2..], [FromWorker::Text(t), FromWorker::Done] if t == "hello"));
    }

    #[test]
    fn a_request_that_keeps_failing_ends_the_turn_and_the_next_turn_works() {
        let down = || Err("connection refused".to_string());
        let (events, requests) = drive(vec![down(), down(), down(), text("m", "back")], vec![user("one"), user("two")]);
        assert!(matches!(&events[..3], [FromWorker::Phase(_), FromWorker::Error(e), FromWorker::Done] if e.contains("connection refused") && e.contains("3 attempts")), "{events:?}");
        assert!(matches!(&events[events.len() - 2..], [FromWorker::Text(t), FromWorker::Done] if t == "back"));
        let users: Vec<&str> = messages(&requests[3]).iter().filter(|m| m["role"] == "user").map(|m| m["content"].as_str().unwrap()).collect();
        assert_eq!(users, vec!["one", "two"], "the failed request stays in the conversation");
    }

    #[test]
    fn a_model_is_named_without_vendor_or_alias_mark() {
        assert_eq!(short_model("anthropic/claude-haiku-5.5"), "claude-haiku-5.5");
        assert_eq!(short_model("~deepseek/deepseek-flash-latest"), "deepseek-flash-latest");
        assert_eq!(short_model("plain"), "plain");
    }

    #[test]
    fn a_missing_key_is_named_and_nothing_is_sent() {
        let (events, requests) = drive_with(vec![], vec![user("hi")], None, || None);
        assert!(requests.is_empty());
        assert!(matches!(&events[..], [FromWorker::Error(e), FromWorker::Done] if e.contains("OpenRouter") && e.contains("openrouter_api_key")), "{events:?}");
    }

    #[test]
    fn a_new_message_while_tool_calls_are_out_leaves_no_call_unanswered() {
        let (events, requests) = drive(
            vec![calls(&[("c1", "get_graph", "{}")]), text("m", "second answer")],
            vec![user("first"), user("second")],
        );
        let msgs = messages(&requests[1]);
        assert_no_orphans(msgs);
        assert!(msgs.iter().any(|m| m["role"] == "tool" && m["content"].as_str().unwrap().contains("did not run")));
        assert_eq!(msgs.last().unwrap()["content"], "second");
        assert!(matches!(&events[events.len() - 2..], [FromWorker::Text(t), FromWorker::Done] if t == "second answer"));
    }

    #[test]
    fn poll_keeps_transcript_and_cost_and_hands_out_tool_batches() {
        let (mut a, worker_tx, _worker_rx) = Assistant::with_test_worker();
        a.send_user_display("hi".into(), "[context] hi".into());
        assert!(a.busy);
        let step = |ms, model: &str| FromWorker::Step(StepStat { ms, model: model.into(), attempts: 1, rejected: 0 });
        worker_tx.send(step(700, "anthropic/claude-opus-5.5")).unwrap();
        worker_tx.send(FromWorker::ToolCalls(vec![ToolCall { name: "set_bpm".into(), args: json!({"bpm": 90}) }])).unwrap();
        let batches = a.poll();
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0][0].name, "set_bpm");
        assert!(a.busy, "the turn is still running");
        worker_tx.send(step(500, "anthropic/claude-opus-5.5")).unwrap();
        worker_tx.send(FromWorker::Text("Tempo is 90.".into())).unwrap();
        worker_tx.send(FromWorker::Done).unwrap();
        assert!(a.poll().is_empty());
        assert!(!a.busy);
        assert_eq!(a.history.last().unwrap().text, "Tempo is 90.");
        assert_eq!(a.turn.tools, vec!["set_bpm"]);
        assert_eq!(a.turn.summary().as_deref(), Some("2 steps · 1.2 s · claude-opus-5.5"));
        assert!(a.turn.wall.is_some());
    }

    /// Jev's answer to the decision questions: the action and the rig, and
    /// a pick for each slot named in `slots`.
    fn decision_with(action: &str, p: f64, rig: (&str, f64), slots: &[(&str, &str)]) -> Result<Reply, String> {
        let mut answers = json!({
            "action": {"type": "choice", "choice": action, "probabilities": {action: p}},
            "rig": {"type": "choice", "choice": rig.0, "probabilities": {rig.0: rig.1}},
        });
        for (slot, pick) in slots {
            answers[*slot] = json!({"type": "choice", "choice": pick, "probabilities": {*pick: 0.99}});
        }
        status(200, &json!({"model": "typesafe/jev-1.14", "answers": answers}).to_string())
    }

    fn decision(action: &str, p: f64, rig: &str) -> Result<Reply, String> {
        decision_with(action, p, (rig, 0.97), &[])
    }

    fn asked(context_free: &str) -> ToWorker {
        user(&format!("[context: rig in view = 1 · Rig A (index 0), units: Keys (node 0) · all rigs: 1 · Rig A, 2 · Rig B]\n{context_free}"))
    }

    fn said(events: &[FromWorker]) -> Vec<&str> {
        events.iter().filter_map(|e| match e { FromWorker::Text(t) => Some(t.as_str()), _ => None }).collect()
    }

    fn ran(events: &[FromWorker]) -> Vec<ToolCall> {
        events.iter().filter_map(|e| match e { FromWorker::ToolCalls(b) => Some(b.clone()), _ => None }).flatten().collect()
    }

    #[test]
    fn jev_settles_a_simple_request_with_one_decision_and_no_chat_model() {
        let (events, requests) = drive_with_jev(
            vec![decision("volume", 0.99, "rig_2")],
            vec![asked("Set rig 2 volume to 50 %."), results(&["rig 1: vol 0.50 pan 0.00 mute false solo false"])],
        );
        assert_eq!(requests.len(), 1, "one request for the whole turn");
        assert!(requests[0]["questions"]["action"]["criteria"]["volume"].is_string(), "it is a decisions request");
        assert_eq!(requests[0]["model"], "~typesafe/jev-latest");
        assert_eq!(ran(&events), vec![ToolCall { name: "set_rig_mix".into(), args: json!({"rig": 1, "vol": 0.5}) }]);
        assert_eq!(said(&events), vec!["Rack 2 is at 50 %."]);
        let step = events.iter().find_map(|e| match e { FromWorker::Step(s) => Some(s.model.clone()), _ => None });
        assert_eq!(step.as_deref(), Some("typesafe/jev-1.14"));
        assert!(matches!(events.last(), Some(FromWorker::Done)));
    }

    #[test]
    fn what_jev_does_not_settle_goes_to_the_chat_model() {
        let chat = |replies: Vec<Result<Reply, String>>, request: &str| {
            let (events, requests) = drive_with_jev(replies, vec![asked(request)]);
            assert!(ran(&events).is_empty(), "{request}: nothing runs on a decision that settles nothing");
            assert_eq!(said(&events), vec!["from the chat model"], "{request}");
            assert!(requests.last().unwrap()["messages"].is_array(), "{request}: the last request is a chat completion");
        };
        let answer = || text("m", "from the chat model");
        chat(vec![decision("other", 0.99, "none"), answer()], "Put a filter between the synth and the delay.");
        chat(vec![decision("tempo", 0.6, "none"), answer()], "something about tempo 100");
        chat(vec![decision("volume", 0.99, "rig_2"), answer()], "rig 2 volume, please");
        chat(vec![decision("mute", 0.99, "none"), answer()], "mute it");
        chat(vec![decision("add_effect", 0.99, "rig_1"), answer()], "add a chorus to rig 1");
        chat(vec![decision_with("add_effect", 0.99, ("rig_2", 0.6), &[("effect", "reverb")]), answer()], "add a reverb to, hm, rig 2?");
        chat(vec![decision_with("load_sound", 0.99, ("none", 0.9), &[("sound", "none")]), answer()], "load a flute");
        chat(vec![status(401, "{}"), answer()], "Set the tempo to 100 BPM.");
        chat(vec![status(200, r#"{"answers":{"action":{"type":"refusal"}}}"#), answer()], "Set the tempo to 100 BPM.");
    }

    #[test]
    fn deleting_a_rig_through_jev_still_waits_for_the_users_confirm() {
        let app_says = "not deleted: ask the user first. The chat now shows Confirm / Cancel buttons for this";
        let (events, _) = drive_with_jev(vec![decision("delete_rig", 0.99, "rig_2")], vec![asked("Delete rig 2."), results(&[app_says])]);
        assert_eq!(ran(&events), vec![ToolCall { name: "delete_rig".into(), args: json!({"rig": 1}) }], "no confirm=true from the shortcut");
        assert!(said(&events)[0].contains("Confirm or cancel"));
    }

    #[test]
    fn the_chat_model_later_sees_what_jev_did() {
        let (_, requests) = drive_with_jev(
            vec![decision("tempo", 1.0, "none"), decision("other", 1.0, "none"), text("m", "It is 100.")],
            vec![asked("Set the tempo to 100 BPM."), results(&["tempo set to 100 BPM"]), asked("What tempo are we at?")],
        );
        let msgs = messages(&requests[2]);
        assert_no_orphans(&msgs[1..]);
        assert!(msgs.iter().any(|m| m["role"] == "tool" && m["content"] == "tempo set to 100 BPM"));
        assert!(msgs.iter().any(|m| m["role"] == "assistant" && m["content"] == "Tempo set to 100 BPM."));
    }

    const RIGS: &str = r#"{"rigs":[{"rig":0,"name":"Rig A","vol":1.0,"pan":0.0,"mute":false,"solo":false},{"rig":1,"name":"Rig B","vol":1.0,"pan":0.5,"mute":false,"solo":false}],"active":0}"#;

    #[test]
    fn a_bit_quieter_reads_the_level_and_sets_one_step_less() {
        let (events, requests) = drive_with_jev(
            vec![decision("quieter", 0.99, "rig_2")],
            vec![asked("Make rig 2 a bit quieter."), results(&[RIGS]), results(&["rig 1: vol 0.70 pan 0.50 mute false solo false"])],
        );
        assert_eq!(requests.len(), 1, "no chat model");
        assert_eq!(ran(&events), vec![call("get_rigs", json!({})), call("set_rig_mix", json!({"rig": 1, "vol": 0.7}))]);
        assert_eq!(said(&events), vec!["Rack 2 is now at 70 %."]);
    }

    #[test]
    fn a_nudge_that_has_nowhere_to_go_says_so_and_changes_nothing() {
        let (events, _) = drive_with_jev(vec![decision("louder", 0.99, "rig_1")], vec![asked("rig 1 a bit louder"), results(&[RIGS])]);
        assert_eq!(ran(&events), vec![call("get_rigs", json!({}))]);
        assert_eq!(said(&events), vec!["Rack 1 is already at 100 %."]);
        let (events, _) = drive_with_jev(
            vec![decision("pan_right", 0.99, "rig_2")],
            vec![asked("pan rig 2 right"), results(&[RIGS]), results(&["rig 1: vol 1.00 pan 1.00 mute false solo false"])],
        );
        assert_eq!(ran(&events)[1], call("set_rig_mix", json!({"rig": 1, "pan": 1.0})), "half a side further, capped");
        assert_eq!(said(&events), vec!["Rack 2 is now panned 100 % right."]);
    }

    /// Rig A of the app's two-rig demo: Keys → Surge → Delay → Master (left
    /// jack), with the synth also on the Master's right jack.
    fn rig_with_delay() -> (Graph, [NodeId; 3]) {
        use crate::control::{name_bytes, PortRef};
        let mut g = crate::control::standard_rig_graph(true);
        let synth = g.nodes.iter().find(|n| matches!(n.kind, NodeKind::Clap { .. })).unwrap().id;
        let master = rig_master(&g, 0).unwrap();
        let delay = g.add_node(NodeKind::Dsp(DspKind::Delay), name_bytes("DELAY"));
        g.edges.retain(|e| e.id != 2);
        g.connect_with_id(2, PortRef { node: synth, port: 0 }, PortRef { node: delay, port: 0 }, PortKind::Audio);
        g.connect_with_id(4, PortRef { node: delay, port: 0 }, PortRef { node: master, port: 0 }, PortKind::Audio);
        (g, [synth, delay, master])
    }

    fn as_json(g: &Graph) -> String {
        serde_json::to_string(g).unwrap()
    }

    #[test]
    fn an_effect_is_added_and_wired_in_front_of_the_master() {
        let g = crate::control::standard_rig_graph(true);
        let (synth, master) = (2, rig_master(&g, 0).unwrap());
        let (events, requests) = drive_with_jev(
            vec![decision_with("add_effect", 0.95, ("none", 0.6), &[("effect", "reverb")])],
            vec![
                asked("Add a reverb to this rig"),
                results(&[&as_json(&g)]),
                results(&["added dsp node to rig 0 'Rig A' (wire it with connect) [applied: new node id 3]"]),
                results(&["disconnected cable 2 [applied: removed cable 2]", "disconnected cable 3 [applied: removed cable 3]",
                    "connected 2 -> 3 (audio) [applied: new cable id 4]", "connected 3 -> 1 (audio) [applied: new cable id 5]",
                    "connected 3 -> 1 (audio) [applied: new cable id 6]"]),
            ],
        );
        assert_eq!(requests.len(), 1, "no chat model");
        assert_eq!(ran(&events), vec![
            call("get_graph", json!({})),
            call("add_node", json!({"kind": "dsp", "dsp": "reverb", "rig": 0})),
            call("disconnect", json!({"id": 2})),
            call("disconnect", json!({"id": 3})),
            call("connect", json!({"from_node": synth, "from_port": 0, "to_node": 3})),
            call("connect", json!({"from_node": 3, "to_node": master, "to_port": 0})),
            call("connect", json!({"from_node": 3, "to_node": master, "to_port": 1})),
        ]);
        let batches = events.iter().filter(|e| matches!(e, FromWorker::ToolCalls(_))).count();
        assert_eq!(batches, 3, "read, add, rewire");
        assert_eq!(said(&events), vec!["Reverb added to Rack 1, in front of Master."]);
    }

    #[test]
    fn a_plan_that_gets_stuck_hands_its_calls_and_results_to_the_chat_model() {
        let g = crate::control::standard_rig_graph(true);
        let not_applied = "added dsp node to rig 0 'Rig A' — NOT applied: the engine changed nothing (check the ids with get_graph)";
        let (events, requests) = drive_with_jev(
            vec![decision_with("add_effect", 0.95, ("rig_1", 0.97), &[("effect", "delay")]), text("m", "The delay could not be added.")],
            vec![asked("Add a delay to rig 1."), results(&[&as_json(&g)]), results(&[not_applied])],
        );
        assert_eq!(ran(&events).len(), 2, "the plan stops at the edit that did nothing");
        assert_eq!(said(&events), vec!["The delay could not be added."]);
        let msgs = messages(&requests[1]);
        assert_no_orphans(&msgs[1..]);
        assert!(msgs.iter().any(|m| m["role"] == "tool" && m["content"] == not_applied), "the chat model sees why");
    }

    #[test]
    fn an_effect_at_a_stated_place_in_a_chain_with_effects_is_left_to_the_chat_model() {
        let (g, _) = rig_with_delay();
        let decided = || decision_with("add_effect", 0.95, ("rig_1", 0.97), &[("effect", "filter")]);
        let (events, _) = drive_with_jev(
            vec![decided(), text("m", "Done.")],
            vec![asked("Add a filter to rig 1 before the delay."), results(&[&as_json(&g)])],
        );
        assert_eq!(ran(&events), vec![call("get_graph", json!({}))], "nothing is added");
        let (events, _) = drive_with_jev(
            vec![decided()],
            vec![asked("Add a filter to rig 1."), results(&[&as_json(&g)]), results(&["added [applied: new node id 9]"]), results(&["ok", "ok", "ok", "ok", "ok", "ok"])],
        );
        let sources: Vec<u64> = ran(&events).iter().filter(|c| c.name == "connect" && c.args["to_node"] == 9).map(|c| c.args["from_node"].as_u64().unwrap()).collect();
        assert_eq!(sources.len(), 2, "with no place stated, everything that fed the Master feeds the filter");
    }

    #[test]
    fn removing_an_effect_closes_the_gap_it_leaves() {
        let (g, [synth, delay, master]) = rig_with_delay();
        let (events, requests) = drive_with_jev(
            vec![decision_with("remove_effect", 0.95, ("rig_1", 0.97), &[("effect", "delay")])],
            vec![asked("Remove the delay from rig 1."), results(&[&as_json(&g)]), results(&["removed node 3 (and its cables) [applied: removed node 3]", "connected [applied: new cable id 5]"])],
        );
        assert_eq!(requests.len(), 1);
        assert_eq!(ran(&events), vec![
            call("get_graph", json!({})),
            call("remove_node", json!({"node": delay})),
            call("connect", json!({"from_node": synth, "from_port": 0, "to_node": master, "to_port": 0})),
        ]);
        assert_eq!(said(&events), vec!["Delay removed from Rack 1."]);
    }

    #[test]
    fn which_of_two_delays_to_remove_is_the_chat_models_question() {
        let (events, _) = drive_with_jev(
            vec![decision_with("remove_effect", 0.95, ("none", 0.9), &[("effect", "delay")]), text("m", "Which one?")],
            vec![asked("Remove the delay."), results(&[&as_json(&Graph::demo_patch())])],
        );
        assert_eq!(ran(&events), vec![call("get_graph", json!({}))]);
        assert_eq!(said(&events), vec!["Which one?"]);
    }

    #[test]
    fn the_metronome_is_started_where_it_is_and_added_where_it_is_not() {
        use crate::control::{name_bytes, PortRef};
        let bare = crate::control::standard_rig_graph(true);
        let master = rig_master(&bare, 0).unwrap();
        let (events, _) = drive_with_jev(
            vec![decision("metronome", 0.95, "none")],
            vec![asked("Add a metronome and start it."), results(&[&as_json(&bare)]), results(&["added dsp node [applied: new node id 3]"]),
                results(&["connected 3 -> 1 (audio) [applied: new cable id 4]", "node 3 playing"])],
        );
        assert_eq!(ran(&events)[1..], [
            call("add_node", json!({"kind": "dsp", "dsp": "metronome", "rig": 0})),
            call("connect", json!({"from_node": 3, "to_node": master})),
            call("set_node_playing", json!({"node": 3, "playing": true})),
        ]);
        assert_eq!(said(&events), vec!["Metronome added to Rack 1 and running."]);

        let mut with_click = bare.clone();
        let click = with_click.add_node(NodeKind::Dsp(DspKind::Metronome), name_bytes("METRONOME"));
        with_click.connect_with_id(4, PortRef { node: click, port: 0 }, PortRef { node: master, port: 0 }, PortKind::Audio);
        let (events, _) = drive_with_jev(
            vec![decision("metronome", 0.95, "none")],
            vec![asked("Start the metronome."), results(&[&as_json(&with_click)]), results(&["node 3 playing"])],
        );
        assert_eq!(ran(&events)[1..], [call("set_node_playing", json!({"node": click, "playing": true}))], "no second metronome");
        assert_eq!(said(&events), vec!["The metronome is running."]);
    }

    #[test]
    fn a_sound_is_searched_by_the_users_words_then_by_its_kind() {
        let (events, requests) = drive_with_jev(
            vec![decision_with("load_sound", 0.99, ("none", 0.9), &[("sound", "pad")])],
            vec![asked("Load a warm pad."), results(&[r#"{"instrument":"Surge","node":1,"rig":0,"library":"Surge patches","total":3008,"sounds":["Pads/Warm Pad"]}"#]),
                results(&["loaded 'Pads/Warm Pad' into Surge (node 1), rig 0 'Rig A'"])],
        );
        assert_eq!(requests.len(), 1);
        assert_eq!(ran(&events), vec![call("list_sounds", json!({"query": "warm pad", "rig": 0})), call("load_sound", json!({"query": "warm pad", "rig": 0}))]);
        assert_eq!(said(&events), vec!["Rack 1 now plays Pads/Warm Pad."]);

        let miss = "no Surge patches of Surge match 'wobbly growling bass' (3008 in its library, e.g. Basses/Attacky): search with other words";
        let (events, _) = drive_with_jev(
            vec![decision_with("load_sound", 0.99, ("rig_2", 0.99), &[("sound", "bass")])],
            vec![asked("Give rig 2 a wobbly growling bass."), results(&[miss]), results(&[r#"{"instrument":"Surge","node":4,"rig":1,"library":"Surge patches","total":3008,"sounds":["Basses/Attacky"]}"#]),
                results(&["loaded 'Basses/Attacky' into Surge (node 4), rig 1 'Rig B'"])],
        );
        let ran = ran(&events);
        let queries: Vec<&str> = ran.iter().map(|c| c.args["query"].as_str().unwrap()).collect();
        assert_eq!(queries, vec!["wobbly growling bass", "bass", "bass"], "the words, then the kind alone, which is loaded");
        assert!(ran.iter().all(|c| c.args["rig"] == 1), "the search and the load both name the rig: its instrument's library is searched");
        assert_eq!(said(&events), vec!["Rack 2 now plays Basses/Attacky."]);
    }

    #[test]
    fn a_sound_is_searched_in_the_library_of_the_rigs_own_instrument() {
        // Every setBfree programme is an organ and none says so: the kind
        // is one more search word, which the app's search leaves out.
        let (events, _) = drive_with_jev(
            vec![decision_with("load_sound", 0.99, ("rig_2", 0.99), &[("sound", "organ")])],
            vec![asked("Give the organ rig a jazz drawbar preset."),
                results(&[r#"{"instrument":"Setbfree","node":4,"rig":1,"library":"MIDI programmes","total":110,"sounds":["Jazz 1 all"]}"#]),
                results(&["loaded 'Jazz 1 all' into Setbfree (node 4), rig 1 'Organ'"])],
        );
        assert_eq!(ran(&events), vec![
            call("list_sounds", json!({"query": "jazz drawbar organ", "rig": 1})),
            call("load_sound", json!({"query": "jazz drawbar organ", "rig": 1})),
        ]);
        assert_eq!(said(&events), vec!["Rack 2 now plays Jazz 1 all."]);

        // A request that names one sound by its label is not a kind of sound.
        let (events, requests) = drive_with_jev(
            vec![decision_with("load_sound", 0.99, ("none", 0.9), &[("sound", "pad")]), text("m", "from the chat model")],
            vec![asked("Load the patch Pads/Dreamscape.")],
        );
        assert!(ran(&events).is_empty() && requests.len() == 2, "the chat model looks for that one patch");

        // A request that names a catalog instrument plugin (like Unsampled Piano
        // or Dexed) is not a preset search in the rig's current synth.
        for (req, slot) in [
            ("Load Unsampled Piano.", "keys"),
            ("Use Unsampled Piano on rig 1.", "keys"),
            ("Give me Dexed.", "keys"),
            ("Switch to Odin 2.", "lead"),
        ] {
            let (events, requests) = drive_with_jev(
                vec![decision_with("load_sound", 0.99, ("none", 0.9), &[("sound", slot)]), text("m", "from the chat model")],
                vec![asked(req)],
            );
            assert!(ran(&events).is_empty() && requests.len() == 2, "{req}: must hand off to the chat model, not load a Surge patch");
        }
        // Naming the rig after a catalog instrument ("on the YANES rig") still
        // runs the sound shortcut for the sound asked for.
        let (events, requests) = drive_with_jev(
            vec![decision_with("load_sound", 0.99, ("rig_2", 0.99), &[("sound", "bass")])],
            vec![asked("Load a bass sound on the YANES rig."),
                results(&[r#"{"instrument":"YANES","node":4,"rig":1,"library":"Preset","total":146,"sounds":["Bass 1"]}"#]),
                results(&["loaded 'Bass 1' into YANES (node 4), rig 1 'YANES'"])],
        );
        assert_eq!(requests.len(), 1, "a rig named YANES still uses the shortcut for 'bass'");
        assert_eq!(said(&events), vec!["Rack 2 now plays Bass 1."]);

        // A name with an apostrophe is said whole.
        let (events, _) = drive_with_jev(
            vec![decision_with("load_sound", 0.99, ("none", 0.9), &[("sound", "organ")])],
            vec![asked("Load a solo organ."), results(&[r#"{"instrument":"Setbfree","node":1,"rig":0,"library":"MIDI programmes","total":110,"sounds":["8' solo"]}"#]),
                results(&["loaded '8' solo' into Setbfree (node 1), rig 0 'Rig A'"])],
        );
        assert_eq!(said(&events), vec!["Rack 1 now plays 8' solo."]);

        // An instrument without sounds to browse is the chat model's to explain.
        let nothing = "Lsp osc has no sounds to browse (it has no LV2 presets). It is shaped by its parameters (Frequency, Waveform): see list_params(node=1)";
        let (events, requests) = drive_with_jev(
            vec![decision_with("load_sound", 0.99, ("none", 0.9), &[("sound", "bass")]), text("m", "from the chat model")],
            vec![asked("Load a bass."), results(&[nothing])],
        );
        assert_eq!(ran(&events).len(), 1, "one search, no load");
        assert_eq!(requests.len(), 2, "the chat model takes over and sees the search's answer");
        let handed_over = requests[1]["messages"].as_array().unwrap();
        let planned = handed_over.iter().find(|m| m["tool_calls"][0]["id"] == "jev-0-0").expect("the plan's call is in the conversation");
        assert_eq!(planned["reasoning_content"], "", "DeepSeek's thinking models reject a foreign tool call without it");
        assert_eq!(handed_over.last().unwrap()["content"], nothing);
    }

    #[test]
    fn values_come_from_the_users_own_words() {
        let facts = |request| Facts { request, rig: None, view: None, picked: Vec::new() };
        assert_eq!(facts("Set the tempo to 100 BPM.").bpm(), Some(100.0));
        assert_eq!(facts("faster please").bpm(), None);
        assert_eq!(facts("Set rig 2 volume to 50 %.").percent(), Some(0.5));
        assert_eq!(facts("rig 2 at 75 percent").percent(), Some(0.75));
        assert_eq!(facts("set rig 2 volume to 50").percent(), None, "a bare number is not a level");
        assert_eq!(facts("Split the keyboard at C4.").note(), Some(60));
        assert_eq!(facts("split at f#3").note(), Some(54));
        assert_eq!(facts("split at Bb2").note(), Some(46));
        assert_eq!(facts("split at middle C").note(), Some(60));
        assert_eq!(facts("split the keyboard somewhere").note(), None);
        assert_eq!(facts("Load a warm pad into rig 2, please.").sound_words(), vec!["warm", "pad"]);
        assert_eq!(facts("give me a Rhodes on rig B").sound_words(), vec!["rhodes"]);
        assert_eq!(facts("Load a warm pad into rack 2, please.").sound_words(), vec!["warm", "pad"]);
        assert_eq!(facts("Give the organ rack a jazz drawbar preset.").sound_words(), vec!["jazz", "drawbar"], "the word before 'rack' names it");
        assert_eq!(facts("Give the organ rig a jazz drawbar preset.").sound_words(), vec!["jazz", "drawbar"], "the word before 'rig' names the rig");
        assert_eq!(facts("Load a bass sound on the YANES rig.").sound_words(), vec!["bass"]);
        assert_eq!(facts("give this rig jazz chords").sound_words(), vec!["jazz", "chords"], "only a number or a letter after 'rig' names it");
        // The [context] line holds numbers too; only the request counts.
        let d = llm::Decisions { answers: [("action".to_string(), llm::Answer::Choice { choice: "tempo".into(), p: 1.0 })].into(), model: String::new(), ms: 0, attempts: 1 };
        assert!(settle(&d, "[context: rig in view = 1 · Rig A (index 0), units: Keys (node 100)]\nset the tempo").is_none());
    }

    /// What the app would answer, for a plan run without the app.
    fn canned(call: &ToolCall, graph: &str) -> String {
        match call.name.as_str() {
            "get_rigs" => RIGS.to_string(),
            "get_graph" => graph.to_string(),
            "add_node" => "added [applied: new node id 40]".to_string(),
            "list_sounds" => r#"{"instrument":"Surge","node":4,"rig":1,"library":"Surge patches","total":3008,"sounds":["Pads/Warm Pad"]}"#.to_string(),
            "load_sound" => "loaded 'Pads/Warm Pad' into Surge (node 4), rig 1 'Rig B'".to_string(),
            "set_node_playing" => "node 40 playing".to_string(),
            "set_rig_mix" => "rig 1: vol 0.50 pan 0.00 mute false solo false".to_string(),
            _ => "done [applied: new cable id 41]".to_string(),
        }
    }

    #[test]
    fn every_shortcut_runs_to_an_answer_on_tools_that_exist_with_arguments_they_take() {
        let tools = tools();
        let (rig_a, _) = rig_with_delay();
        let mut rig_b = crate::control::standard_rig_graph(true);
        for n in &mut rig_b.nodes { n.rig = 1; n.id += 10; }
        for e in &mut rig_b.edges { e.id += 10; e.from.node += 10; e.to.node += 10; }
        let mut graph = rig_a;
        graph.nodes.extend(rig_b.nodes);
        graph.edges.extend(rig_b.edges);
        let graph = as_json(&graph);
        for s in SHORTCUTS {
            // Rig 1 has the delay to remove; every other request names rig 2.
            let rig = if s.key == "remove_effect" { 0 } else { 1 };
            let facts = Facts { request: "a warm pad, 50 % at C4, 100 BPM", rig: Some(rig), view: None, picked: vec![("effect", "delay".into()), ("sound", "pad".into())] };
            let mut done: Vec<String> = Vec::new();
            let mut said = None;
            for _ in 0..=MAX_PLAN_BATCHES {
                match (s.plan)(&facts, &done).unwrap_or_else(|| panic!("{}: the plan gives up after {done:?}", s.key)) {
                    Step::Say(text) => { said = Some(text); break; }
                    Step::Run(calls) => for c in calls {
                        let checked = parse_tool_call(&tools, &c.name, &c.args.to_string()).unwrap_or_else(|e| panic!("{}: {e}", s.key));
                        assert_eq!(checked, c.args, "{}: {} takes the arguments as they are", s.key, c.name);
                        done.push(canned(&c, &graph));
                    },
                }
            }
            assert!(said.is_some_and(|text| !text.is_empty()), "{}: no answer within {MAX_PLAN_BATCHES} batches", s.key);
        }
    }

    #[test]
    fn remove_config_field_removes_only_target_and_preserves_mode() {
        let dir = std::env::temp_dir().join(format!("ksalat-rm-field-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("config.json");
        std::fs::write(&p, r#"{"deepseek_api_key":"sk-test","agent_act_model":"deepseek-chat"}"#).unwrap();

        remove_config_field_from(&p, "deepseek_api_key").unwrap();
        let raw: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert!(raw.get("deepseek_api_key").is_none());
        assert_eq!(raw["agent_act_model"], json!("deepseek-chat"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn role_model_choices_and_role_switching_update_the_models() {
        let act_choices = role_model_choices(Role::Act, Role::Act.default_model());
        assert_eq!(act_choices[0], Role::Act.default_model());
        for offered in [llm::CLAUDE_OPUS, llm::GEMINI_FLASH, llm::DEEPSEEK_FLASH, llm::JEV_ROUTER] {
            assert!(act_choices.iter().any(|m| m == offered), "{offered}: {act_choices:?}");
        }

        let mut a = Assistant::new();
        a.set_role_model(Role::Act, llm::CLAUDE_OPUS);
        assert_eq!(a.model_for(Role::Act), llm::CLAUDE_OPUS);
        a.set_role_model(Role::Listen, "qwen/qwen3.8-omni-flash");
        assert_eq!(a.model_for(Role::Listen), "qwen/qwen3.8-omni-flash");
        assert_eq!(a.model(), llm::CLAUDE_OPUS, "the listening model is its own");

        a.set_decide_enabled(false);
        assert!(!a.decide_enabled());
        assert!(!a.decides_first());
        a.set_decide_enabled(true);
        assert!(a.decide_enabled());
        assert!(a.decides_first());
        assert_eq!(a.model_for(Role::Decide), llm::JEV);

        a.save_api_key("or-fake-for-test").unwrap();
        assert!(a.key_set);
        a.remove_api_key().unwrap();
        assert!(!a.key_set);
    }

    /// The direct DeepSeek endpoint is gone: its ids ("deepseek-chat", no
    /// vendor) would only fail at the first request.
    #[test]
    fn a_model_id_openrouter_cannot_route_is_refused_and_changes_nothing() {
        let mut a = Assistant::new();
        let before = a.model();
        let line = a.set_model("deepseek-reasoner");
        assert!(line.contains("not an OpenRouter model id"), "{line}");
        assert_eq!(a.model(), before);
        assert!(!a.models.iter().any(|m| m == "deepseek-reasoner"));
    }

    #[test]
    fn buffer_frames_persists_to_config_and_rejects_invalid_values() {
        let dir = std::env::temp_dir().join(format!("ksalat-buf-cfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("config.json");

        assert_eq!(load_buffer_frames_from(&p), crate::bridge::BUFFER_FRAMES);
        save_buffer_frames_to(&p, 512).unwrap();
        assert_eq!(load_buffer_frames_from(&p), 512);
        save_buffer_frames_to(&p, 128).unwrap();
        assert_eq!(load_buffer_frames_from(&p), 128);
        // Invalid config values fall back to default.
        std::fs::write(&p, r#"{"audio_buffer_frames": 300}"#).unwrap();
        assert_eq!(load_buffer_frames_from(&p), crate::bridge::BUFFER_FRAMES);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn audio_backend_persists_to_config_and_rejects_invalid_values() {
        use crate::audio_backend::AudioBackendChoice;
        let dir = std::env::temp_dir().join(format!("ksalat-backend-cfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("config.json");

        assert_eq!(load_audio_backend_from(&p), AudioBackendChoice::Auto);
        for c in [AudioBackendChoice::PipeWire, AudioBackendChoice::Jack, AudioBackendChoice::Alsa, AudioBackendChoice::Auto] {
            save_audio_backend_to(&p, c).unwrap();
            assert_eq!(load_audio_backend_from(&p), c);
        }
        std::fs::write(&p, r#"{"audio_backend": "oss"}"#).unwrap();
        assert_eq!(load_audio_backend_from(&p), AudioBackendChoice::Auto);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cable_opacity_and_tension_persist_and_clamp_in_config() {
        let dir = std::env::temp_dir().join(format!("ksalat-cable-cfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("config.json");

        assert!((load_cable_opacity_from(&p) - DEFAULT_CABLE_OPACITY).abs() < 1e-6);
        assert!((load_cable_tension_from(&p) - DEFAULT_CABLE_TENSION).abs() < 1e-6);

        save_cable_opacity_to(&p, 0.65).unwrap();
        save_cable_tension_to(&p, 0.85).unwrap();
        assert!((load_cable_opacity_from(&p) - 0.65).abs() < 1e-3);
        assert!((load_cable_tension_from(&p) - 0.85).abs() < 1e-3);

        // Out-of-range values are clamped on both save and load.
        save_cable_opacity_to(&p, 0.05).unwrap();
        save_cable_tension_to(&p, 1.8).unwrap();
        assert!((load_cable_opacity_from(&p) - MIN_CABLE_OPACITY).abs() < 1e-3);
        assert!((load_cable_tension_from(&p) - MAX_CABLE_TENSION).abs() < 1e-3);

        std::fs::write(&p, r#"{"cable_opacity": 0.1, "cable_tension": -0.4, "other": true}"#).unwrap();
        assert!((load_cable_opacity_from(&p) - MIN_CABLE_OPACITY).abs() < 1e-6);
        assert!((load_cable_tension_from(&p) - MIN_CABLE_TENSION).abs() < 1e-6);
        save_cable_opacity_to(&p, 0.75).unwrap();
        let raw: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(raw["other"], json!(true), "preserves unrelated config fields");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dexed_prompt_and_add_rig_warn_against_default_fx_patch() {
        let prompt = system_prompt();
        assert!(prompt.contains("Say Again."), "system prompt should warn about Dexed's default patch");
        assert!(prompt.contains("Dexed"), "system prompt should mention Dexed");
        let tools_val = tools();
        let add_rig = tools_val.as_array().unwrap().iter()
            .find(|t| t["function"]["name"] == "add_rig")
            .expect("add_rig tool exists");
        let desc = add_rig["function"]["description"].as_str().unwrap();
        assert!(desc.contains("Say Again."), "add_rig description should warn about Dexed's default patch: {desc}");
    }

    #[test]
    fn config_and_scoped_show_control_tools_parse_cleanly() {
        let all = tools();
        assert_eq!(parse_tool_call(&all, "get_config", "").unwrap(), json!({}));
        assert_eq!(
            parse_tool_call(&all, "set_config", r#"{"show_clock_24h":false,"ui_scale":0,"reopen_last_session":true}"#).unwrap(),
            json!({"show_clock_24h": false, "ui_scale": 0, "reopen_last_session": true})
        );
        assert_eq!(
            parse_tool_call(&all, "set_show_control", r#"{"action":"show_mode","cc":86,"channel":2,"device_port":"FCB1010","scope":"global"}"#).unwrap(),
            json!({"action": "show_mode", "cc": 86, "channel": 2, "device_port": "FCB1010", "scope": "global"})
        );
    }
}
