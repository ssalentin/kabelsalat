//! Unix-socket control bridge (task-16): let the MCP server and a CLI drive
//! the RUNNING GUI app through the one typed control plane (`control.rs`).
//!
//! The app spawns a listener thread ([`spawn`]) that owns clones of the same
//! `Arc<Mutex<CommandBus>>` the UI publishes through and an `Arc<Mutex<Graph>>`
//! the UI mirrors from its live cables each frame. Commands received here go
//! onto the very bus the engine drains at block boundaries — agents control
//! exactly what the user sees, not a parallel headless engine.
//!
//! Protocol: newline-delimited JSON, one request per line, one reply per line.
//! - `{"op":"cmd","cmd":<Command JSON>}` → `{"ok":true}` (Command is serde,
//!   externally tagged, e.g. `{"SetSystemAudio":{"gain":0.5}}`).
//! - `{"op":"query","name":"get_graph"}` → `{"ok":true,"data":<Graph JSON>}`.
//! - `{"op":"query","name":"get_status"}` → `{"ok":true,"data":{nodes, edges,
//!   sample_rate, output_level, audio_live, rigs, active_rig, ...}}`.
//! - `{"op":"query","name":"get_rigs"}` → `{"ok":true,"data":{rigs:[{name,
//!   midi_device}], active}}` — the engine's shared rig snapshot (empty in
//!   single-graph mode).
//! - Anything else → `{"ok":false,"error":"..."}`. Bad input never panics.
//!
//! Socket: `$XDG_RUNTIME_DIR/kabelsalat.sock`, fallback `~/.cache/kabelsalat.sock`.
//! A stale socket file is removed on start; a LIVE one is never stolen.
//!
//! RT discipline: this thread is a plain frontend. It locks the bus only to
//! push (non-blocking rtrb send) and the graph only to snapshot; the audio
//! thread never touches either lock.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};

use crate::control::{Command, CommandBus, Graph, RigSnapshot};
use crate::engine::GraphPub;

/// One UI-owned tool call queued for the app frame: (tool, args, reply).
pub type UiRequest = (String, Value, std::sync::mpsc::Sender<String>);

/// Reading a compressed recording and staging a package can take several seconds.
pub const SONG_BUILD_WAIT: Duration = Duration::from_secs(120);

/// Requests the running app executes on its UI thread (`DemoApp::exec_tool`)
/// — e.g. load_sound, whose synth state only the app's main thread owns.
pub static UI_INBOX: Mutex<Vec<UiRequest>> = Mutex::new(Vec::new());
/// Set once a UI frame loop drains `UI_INBOX` (headless MCP has none).
pub static UI_ATTACHED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Remote `Command`s received on the bridge socket (`op == "cmd"`), drained by
/// the UI frame loop to adopt non-GraphPub updates (SetParam, SetRigSource/Device)
/// and surface live agent activity in the rack.
pub static REMOTE_CMDS: Mutex<Vec<Command>> = Mutex::new(Vec::new());
/// Optional UI event-loop waker (`egui::Context::request_repaint`), registered
/// once by the GUI app so incoming bridge requests wake an idle or occluded
/// Wayland event loop immediately.
static UI_WAKER: Mutex<Option<Arc<dyn Fn() + Send + Sync>>> = Mutex::new(None);

/// Register a callback that wakes the UI event loop when a bridge request
/// arrives. Cloned out of the mutex before invoking so it can never deadlock
/// against bridge locks.
pub fn set_ui_waker(waker: impl Fn() + Send + Sync + 'static) {
    if let Ok(mut slot) = UI_WAKER.lock() {
        *slot = Some(Arc::new(waker));
    }
}

/// Remove the registered UI event-loop waker (called on app exit).
pub fn clear_ui_waker() {
    if let Ok(mut slot) = UI_WAKER.lock() {
        *slot = None;
    }
}

/// Wake the UI event loop if a waker is registered.
pub fn wake_ui() {
    let waker = UI_WAKER.lock().ok().and_then(|slot| slot.clone());
    if let Some(w) = waker {
        w();
    }
}

fn ui_call_within(tool: String, args: Value, wait: Duration) -> Result<String, String> {
    if !UI_ATTACHED.load(Ordering::Relaxed) { return Err("no app UI attached".into()); }
    let (tx, rx) = std::sync::mpsc::channel();
    {
        UI_INBOX.lock().map_err(|_| "ui inbox poisoned".to_string())?.push((tool, args, tx));
    }
    wake_ui();
    rx.recv_timeout(wait).map_err(|_| format!("the app did not answer in {} ms", wait.as_millis()))
}

/// What the bridge and the app share about external agents.
#[derive(Default)]
pub struct Remote {
    /// Wall-clock ms of the last bridge request (an external agent is active).
    pub last_ms: std::sync::atomic::AtomicU64,
    /// The user paused external agents in the app: commands and UI tools that
    /// change anything are refused; queries still answer.
    pub paused: std::sync::atomic::AtomicBool,
}

/// The one `Remote` of the process: the bridge socket writes it and the
/// real app shows it. An app that serves no bridge (every test's) keeps its
/// own, so a request handled elsewhere in the process never shows in its
/// top bar.
pub fn remote() -> std::sync::Arc<Remote> {
    static REMOTE: std::sync::OnceLock<std::sync::Arc<Remote>> = std::sync::OnceLock::new();
    REMOTE.get_or_init(Default::default).clone()
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// While paused: commands, play-and-capture, and changing UI tools are refused;
/// queries (including `capture_master`) and read-only UI tools still answer.
pub(crate) fn refused_while_paused(req: &Value) -> bool {
    let op = req.get("op").and_then(Value::as_str);
    let tool = req.get("tool").and_then(Value::as_str).unwrap_or("");
    let reads = matches!(tool, "inspect" | "audio_doctor" | "listen_master");
    op == Some("cmd") || op == Some("play_and_capture") || (op == Some("ui") && !reads)
}

const PAUSED_MSG: &str = "external agents are paused in the kabelsalat app — the user can allow them again with the 'Agent paused' chip in the top bar";

/// UI inbox tool the bridge sends before forwarding a rack edit: the app
/// snapshots the rack for agent undo while the engine has not seen the edit.
pub const BEFORE_REMOTE_EDIT: &str = "__before_remote_edit";

/// Default output buffer size in frames (shared with the audio setup in `ui`).
pub const BUFFER_FRAMES: u32 = 256;
/// Selectable output buffer sizes in frames (powers of two: 1.3 ms..42.7 ms @ 48 kHz).
pub const BUFFER_SIZE_CHOICES: &[u32] = &[64, 128, 256, 512, 1024, 2048];
/// Configured output buffer size in frames (updated when the user picks a new size).
pub static CONFIGURED_BUFFER_FRAMES: AtomicU32 = AtomicU32::new(BUFFER_FRAMES);
/// Active audio backend (0 = none, 1 = PipeWire, 2 = JACK, 3 = ALSA).
pub static ACTIVE_AUDIO_BACKEND: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
/// Live audio render thread realtime scheduling state:
/// 0 = unknown / no stream callback yet, 1 = realtime (SCHED_FIFO/SCHED_RR), 2 = normal.
pub static AUDIO_THREAD_RT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

pub fn active_audio_backend() -> Option<crate::audio_backend::ActiveBackend> {
    crate::audio_backend::ActiveBackend::from_u8(ACTIVE_AUDIO_BACKEND.load(Ordering::Relaxed))
}

pub fn set_active_audio_backend(backend: Option<crate::audio_backend::ActiveBackend>) {
    ACTIVE_AUDIO_BACKEND.store(backend.map_or(0, |b| b.to_u8()), Ordering::Relaxed);
}

pub fn audio_thread_rt() -> Option<bool> {
    match AUDIO_THREAD_RT.load(Ordering::Relaxed) {
        1 => Some(true),
        2 => Some(false),
        _ => None,
    }
}

/// Record whether the calling (audio render) thread runs under a realtime
/// scheduling policy. Call once on the first callback of a stream (one-shot,
/// lock-free, allocation-free).
pub fn record_current_thread_rt() {
    #[cfg(target_os = "linux")]
    {
        let policy = unsafe { libc::sched_getscheduler(0) };
        if policy >= 0 {
            let base = policy & !libc::SCHED_RESET_ON_FORK;
            let is_rt = base == libc::SCHED_FIFO || base == libc::SCHED_RR;
            AUDIO_THREAD_RT.store(if is_rt { 1 } else { 2 }, Ordering::Relaxed);
        }
    }
}

pub fn valid_buffer_frames(frames: u32) -> bool {
    BUFFER_SIZE_CHOICES.contains(&frames)
}

pub fn configured_buffer_frames() -> u32 {
    let f = CONFIGURED_BUFFER_FRAMES.load(Ordering::Relaxed);
    if f > 0 { f } else { BUFFER_FRAMES }
}

pub fn set_configured_buffer_frames(frames: u32) {
    CONFIGURED_BUFFER_FRAMES.store(frames, Ordering::Relaxed);
}

/// Step to the next smaller (`delta < 0`) or larger (`delta > 0`) buffer size choice.
pub fn step_buffer_frames(current: u32, delta: i32) -> Option<u32> {
    if delta < 0 {
        BUFFER_SIZE_CHOICES.iter().copied().rev().find(|&f| f < current)
    } else if delta > 0 {
        BUFFER_SIZE_CHOICES.iter().copied().find(|&f| f > current)
    } else {
        None
    }
}
/// Count of audio stream errors / xruns reported by cpal since startup.
pub static XRUNS: AtomicU32 = AtomicU32::new(0);
/// The output stream's sample rate in Hz (0 = no audio yet).
pub static SAMPLE_RATE: AtomicU32 = AtomicU32::new(0);
/// Audio callback timing (lock-free, written by the audio thread): worst
/// render time, the callback's frame count, and how many callbacks used
/// more than 80% of their buffer's real-time budget.
pub static RENDER_MAX_US: AtomicU32 = AtomicU32::new(0);
pub static RENDER_LAST_FRAMES: AtomicU32 = AtomicU32::new(0);
pub static RENDER_LATE: AtomicU32 = AtomicU32::new(0);
/// Blocks a sandboxed plugin answered too late, so its strip rendered
/// silence there (an audible dropout the DSP load does not show).
pub static PLUGIN_LATE: AtomicU32 = AtomicU32::new(0);
/// Smoothed (EMA, 1/64) render time. Nanoseconds: in whole microseconds the
/// step's division dropped up to 63 µs, and a 50 µs render read 0.
pub static RENDER_AVG_NS: AtomicU32 = AtomicU32::new(0);

/// Record one callback's render time (called from the audio thread; atomics only).
pub fn note_render(elapsed: std::time::Duration, frames: usize, sample_rate: f64) {
    let us = elapsed.as_micros().min(u32::MAX as u128) as u32;
    RENDER_MAX_US.fetch_max(us, Ordering::Relaxed);
    RENDER_LAST_FRAMES.store(frames as u32, Ordering::Relaxed);
    let ns = elapsed.as_nanos().min(u32::MAX as u128) as u32;
    RENDER_AVG_NS.store(crate::engine_info::ema_ns(RENDER_AVG_NS.load(Ordering::Relaxed), ns), Ordering::Relaxed);
    let budget_us = frames as f64 / sample_rate * 1e6;
    if us as f64 > budget_us * 0.8 {
        RENDER_LATE.fetch_add(1, Ordering::Relaxed);
    }
}
/// Rolling average of the MIDI input→processing delay in microseconds (the
/// hardware-MIDI queue wait; add the audio buffer for total input→sound latency).
pub static MIDI_LATENCY_US: AtomicU32 = AtomicU32::new(0);

/// Update the MIDI-latency rolling average (called when hardware MIDI is drained).
pub fn record_midi_latency(us: u32) {
    let prev = MIDI_LATENCY_US.load(Ordering::Relaxed);
    let next = if prev == 0 { us } else { (prev * 3 + us) / 4 };
    MIDI_LATENCY_US.store(next, Ordering::Relaxed);
}

/// Where the bridge listens (and where clients connect).
pub fn socket_path() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("kabelsalat.sock");
        }
    }
    let home = std::env::var_os("HOME").unwrap_or_else(|| ".".into());
    PathBuf::from(home).join(".cache").join("kabelsalat.sock")
}

/// Pretty-printed MCP client configuration JSON (`mcpServers` entry) for
/// Claude Desktop, Cursor, and other JSON-configured MCP clients.
pub fn mcp_client_config_json(bin: &str) -> String {
    serde_json::to_string_pretty(&json!({
        "mcpServers": {
            "kabelsalat": {
                "command": bin,
                "args": ["mcp", "--attach"],
            }
        }
    }))
    .unwrap_or_default()
}

/// Ready-to-run Claude Code CLI command to register kabelsalat's attached MCP server.
pub fn mcp_claude_add_command(bin: &str) -> String {
    if bin.chars().any(char::is_whitespace) {
        let escaped = bin.replace('\'', "'\\''");
        format!("claude mcp add kabelsalat -- '{escaped}' mcp --attach")
    } else {
        format!("claude mcp add kabelsalat -- {bin} mcp --attach")
    }
}

/// Start the bridge thread for the running app. `bus` is the UI's shared
/// command bus, `graph` the UI-mirrored live patch, `level` the engine's
/// output-peak handle (f32 bits). Additive: on failure the app keeps running.
///
/// Legacy entry point: `get_rigs` reports an empty rig list. Use
/// [`spawn_with_rigs`] with the engine's shared [`RigSnapshot`] handle to
/// expose live multi-rig state.
pub fn spawn(
    bus: Arc<Mutex<CommandBus>>,
    graph: Arc<Mutex<Graph>>,
    level: Arc<AtomicU32>,
    sample_rate: f64,
) -> anyhow::Result<()> {
    spawn_with_rigs(bus, graph, level, sample_rate, Arc::new(Mutex::new(RigSnapshot::default())))
}

/// Like [`spawn`], plus the shared rig-state snapshot the engine publishes
/// on `LoadRigs`/`LoadGraph` (see `GraphEngine::set_rig_snapshot`). The same
/// `Arc<Mutex<RigSnapshot>>` must be handed to the engine and to this bridge.
pub fn spawn_with_rigs(
    bus: Arc<Mutex<CommandBus>>,
    graph: Arc<Mutex<Graph>>,
    level: Arc<AtomicU32>,
    sample_rate: f64,
    rigs: Arc<Mutex<RigSnapshot>>,
) -> anyhow::Result<()> {
    spawn_at(socket_path(), bus, graph, level, sample_rate, rigs, None, None)
}

/// Like [`spawn_with_rigs`], plus the engine's `GraphPub` so `get_status`
/// reports live transport, tempo, and count-in state.
#[allow(dead_code)]
pub fn spawn_with_state(
    bus: Arc<Mutex<CommandBus>>,
    graph: Arc<Mutex<Graph>>,
    level: Arc<AtomicU32>,
    sample_rate: f64,
    rigs: Arc<Mutex<RigSnapshot>>,
    graph_pub: Arc<Mutex<GraphPub>>,
) -> anyhow::Result<()> {
    spawn_at(socket_path(), bus, graph, level, sample_rate, rigs, Some(graph_pub), None)
}

/// Like [`spawn_with_state`], plus the engine's lock-free [`MasterCapture`] so
/// attached MCP agents can stream Master Out audio without touching the UI thread.
pub fn spawn_with_audio(
    bus: Arc<Mutex<CommandBus>>,
    graph: Arc<Mutex<Graph>>,
    level: Arc<AtomicU32>,
    sample_rate: f64,
    rigs: Arc<Mutex<RigSnapshot>>,
    graph_pub: Arc<Mutex<GraphPub>>,
    master_capture: Arc<crate::master_tap::MasterCapture>,
) -> anyhow::Result<()> {
    spawn_at(
        socket_path(),
        bus,
        graph,
        level,
        sample_rate,
        rigs,
        Some(graph_pub),
        Some(master_capture),
    )
}

const MAX_CONCURRENT_CLIENTS: usize = 16;

struct ActiveClientGuard(Arc<std::sync::atomic::AtomicUsize>);

impl Drop for ActiveClientGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_at(
    path: PathBuf,
    bus: Arc<Mutex<CommandBus>>,
    graph: Arc<Mutex<Graph>>,
    level: Arc<AtomicU32>,
    sample_rate: f64,
    rigs: Arc<Mutex<RigSnapshot>>,
    graph_pub: Option<Arc<Mutex<GraphPub>>>,
    master_capture: Option<Arc<crate::master_tap::MasterCapture>>,
) -> anyhow::Result<()> {
    if path.exists() {
        // Refuse to steal the socket from a live instance; clean up stale ones.
        if UnixStream::connect(&path).is_ok() {
            anyhow::bail!(
                "another kabelsalat instance already owns the bridge at {}",
                path.display()
            );
        }
        std::fs::remove_file(&path)
            .map_err(|e| anyhow::anyhow!("removing stale socket {}: {e}", path.display()))?;
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let listener = UnixListener::bind(&path)
        .map_err(|e| anyhow::anyhow!("binding bridge socket {}: {e}", path.display()))?;
    eprintln!("bridge: listening on {}", path.display());
    let active = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    std::thread::Builder::new()
        .name("kabelsalat-bridge".into())
        .spawn(move || {
            // Bounded concurrent connections so a multi-second master audio
            // capture never blocks concurrent commands, queries, or play_notes.
            for conn in listener.incoming() {
                match conn {
                    Ok(mut stream) => {
                        if active.fetch_add(1, Ordering::Relaxed) >= MAX_CONCURRENT_CLIENTS {
                            active.fetch_sub(1, Ordering::Relaxed);
                            let _ = writeln!(stream, "{}", err_reply("bridge busy — too many concurrent clients"));
                            let _ = stream.flush();
                            continue;
                        }
                        let guard = ActiveClientGuard(active.clone());
                        let bus = bus.clone();
                        let graph = graph.clone();
                        let level = level.clone();
                        let rigs = rigs.clone();
                        let graph_pub = graph_pub.clone();
                        let master_capture = master_capture.clone();
                        let _ = std::thread::Builder::new()
                            .name("kabelsalat-bridge-client".into())
                            .spawn(move || {
                                let _guard = guard;
                                handle_conn(
                                    stream,
                                    &bus,
                                    &graph,
                                    &level,
                                    sample_rate,
                                    &rigs,
                                    graph_pub.as_ref(),
                                    master_capture.as_ref(),
                                );
                            });
                    }
                    Err(e) => eprintln!("bridge: accept error: {e}"),
                }
            }
        })
        .map_err(|e| anyhow::anyhow!("spawning bridge thread: {e}"))?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn handle_conn(
    stream: UnixStream,
    bus: &Arc<Mutex<CommandBus>>,
    graph: &Arc<Mutex<Graph>>,
    level: &AtomicU32,
    sample_rate: f64,
    rigs: &Arc<Mutex<RigSnapshot>>,
    graph_pub: Option<&Arc<Mutex<GraphPub>>>,
    master_capture: Option<&Arc<crate::master_tap::MasterCapture>>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
    let mut writer = match stream.try_clone() {
        Ok(w) => w,
        Err(_) => return,
    };
    let reader = BufReader::new(stream);
    for line in reader.lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => return, // client gone / timeout — drop the connection
        };
        if line.trim().is_empty() {
            continue;
        }
        let reply = handle_line_full(&line, bus, graph, level, sample_rate, rigs, graph_pub, master_capture);
        if writeln!(writer, "{reply}").is_err() || writer.flush().is_err() {
            return;
        }
    }
}

fn err_reply(msg: impl Into<String>) -> Value {
    json!({"ok": false, "error": msg.into()})
}

/// Longest a structural `cmd` waits for the engine's publication (#37).
const STRUCTURAL_WAIT: Duration = Duration::from_millis(250);

/// Commands that change the graph's nodes or cables (ids agents build on).
fn is_structural(cmd: &Command) -> bool {
    matches!(cmd,
        Command::AddNode { .. } | Command::RemoveNode(..) | Command::Connect { .. }
        | Command::Disconnect(..) | Command::LoadGraph { .. } | Command::LoadRigs { .. })
}

/// One request line → one reply value. Pure enough to unit-test; never panics
/// on malformed input (every parse/lock failure becomes an error reply).
#[cfg_attr(not(test), allow(dead_code))]
fn handle_line(
    line: &str,
    bus: &Arc<Mutex<CommandBus>>,
    graph: &Arc<Mutex<Graph>>,
    level: &AtomicU32,
    sample_rate: f64,
    rigs: &Arc<Mutex<RigSnapshot>>,
) -> Value {
    handle_line_with_pub(line, bus, graph, level, sample_rate, rigs, None)
}

#[cfg_attr(not(test), allow(dead_code))]
fn handle_line_with_pub(
    line: &str,
    bus: &Arc<Mutex<CommandBus>>,
    graph: &Arc<Mutex<Graph>>,
    level: &AtomicU32,
    sample_rate: f64,
    rigs: &Arc<Mutex<RigSnapshot>>,
    graph_pub: Option<&Arc<Mutex<GraphPub>>>,
) -> Value {
    handle_line_full(line, bus, graph, level, sample_rate, rigs, graph_pub, None)
}

#[allow(clippy::too_many_arguments)]
fn handle_line_full(
    line: &str,
    bus: &Arc<Mutex<CommandBus>>,
    graph: &Arc<Mutex<Graph>>,
    level: &AtomicU32,
    sample_rate: f64,
    rigs: &Arc<Mutex<RigSnapshot>>,
    graph_pub: Option<&Arc<Mutex<GraphPub>>>,
    master_capture: Option<&Arc<crate::master_tap::MasterCapture>>,
) -> Value {
    let req: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => return err_reply(format!("invalid JSON: {e}")),
    };
    let remote = remote();
    remote.last_ms.store(now_ms(), Ordering::Relaxed);
    if remote.paused.load(Ordering::Relaxed) && refused_while_paused(&req) {
        return err_reply(PAUSED_MSG);
    }
    match req.get("op").and_then(Value::as_str) {
        Some("cmd") => {
            let Some(cmd_val) = req.get("cmd") else {
                return err_reply("missing 'cmd' field");
            };
            let cmd: Command = match serde_json::from_value(cmd_val.clone()) {
                Ok(c) => c,
                Err(e) => return err_reply(format!("invalid Command: {e}")),
            };
            // Agent undo: let the app snapshot BEFORE the engine applies the
            // edit (best effort — an idle/absent UI must not block the bus).
            // Never while holding the bus lock: the UI frame may need it.
            if cmd.is_rack_edit() && UI_ATTACHED.load(Ordering::Relaxed) {
                let _ = ui_call_within(BEFORE_REMOTE_EDIT.into(), json!({}), Duration::from_millis(1000));
            }
            // Structural edits answer only once the engine has published the
            // result (#37): the agent's next call must see the new node/cable
            // ids, or add_node → connect fails and auto ids collide.
            let pub_rev = |p: &Arc<Mutex<GraphPub>>| p.lock().ok().map(|g| g.rev);
            let wait_from = graph_pub.filter(|_| is_structural(&cmd)).and_then(|p| pub_rev(p).map(|r| (p, r)));
            let sent = {
                let mut b = match bus.lock() {
                    Ok(b) => b,
                    Err(_) => return err_reply("command bus lock poisoned"),
                };
                b.send(cmd.clone())
            };
            if !sent {
                return err_reply("command bus full — try again");
            }
            if UI_ATTACHED.load(Ordering::Relaxed) {
                {
                    if let Ok(mut q) = REMOTE_CMDS.lock() {
                        if q.len() < 128 {
                            q.push(cmd);
                        }
                    }
                }
                wake_ui();
            }
            if let Some((p, rev0)) = wait_from {
                // A rejected edit (duplicate cable, unknown id) never bumps
                // the rev: cap the wait so it costs at most this long.
                let deadline = std::time::Instant::now() + STRUCTURAL_WAIT;
                while pub_rev(p) == Some(rev0) && std::time::Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            json!({"ok": true})
        }
        // UI-owned tools (synth patches live on the app's main thread):
        // queued for the app frame, answered within 5 s (pre-show: 60 s, audio doctor: 15 s).
        Some("ui") => {
            let tool = req.get("tool").and_then(Value::as_str).unwrap_or("").to_string();
            let args = req.get("args").cloned().unwrap_or(json!({}));
            let building = tool == "manage_setlist" && args["action"] == "build_song";
            let song_library = building
                || (tool == "manage_setlist" && args["action"] == "edit_song_group")
                || (tool == "inspect" && args["what"] == "songs");
            let wait = if building {
                SONG_BUILD_WAIT
            } else if tool == "audio_doctor" {
                Duration::from_secs(15)
            } else {
                Duration::from_secs(5)
            };
            match ui_call_within(tool, args, wait) {
                Ok(text) if song_library && text.starts_with("error:") => err_reply(text),
                Ok(text) => json!({"ok": true, "data": text}),
                Err(e) => err_reply(e),
            }
        }
        Some("play_and_capture") => {
            let play_args = req.get("play").cloned().unwrap_or_else(|| json!({}));
            let cap_req: crate::master_tap::CaptureRequest = match req.get("capture") {
                Some(v) => match serde_json::from_value(v.clone()) {
                    Ok(r) => r,
                    Err(e) => return err_reply(format!("invalid capture args: {e}")),
                },
                None => crate::master_tap::CaptureRequest::default(),
            };
            let opts = match cap_req.validate() {
                Ok(o) => o,
                Err(e) => return err_reply(e),
            };
            let Some(cap) = master_capture else {
                return err_reply("master audio capture is not attached");
            };
            let armed = match cap.arm() {
                Ok(a) => a,
                Err(e) => return err_reply(e),
            };
            let play_reply = match ui_call_within("play_notes".into(), play_args, Duration::from_secs(5)) {
                Ok(text) => text,
                Err(e) => {
                    drop(armed);
                    return err_reply(e);
                }
            };
            if play_reply.starts_with("error:") {
                drop(armed);
                return err_reply(play_reply);
            }
            let captured = match armed.record(&opts) {
                Ok(c) => c,
                Err(e) => return err_reply(e),
            };
            remote.last_ms.store(now_ms(), Ordering::Relaxed);
            let master_mute = graph_pub
                .and_then(|p| p.lock().ok())
                .map(|g| g.master_mute)
                .unwrap_or(false);
            let enc = crate::master_tap::encode_capture_for_wire(&captured, &opts, master_mute);
            json!({
                "ok": true,
                "data": {
                    "play": play_reply,
                    "meta": enc.meta,
                    "audio_base64": enc.audio_base64,
                }
            })
        }
        Some("query") => match req.get("name").and_then(Value::as_str) {
            Some("capture_master") => {
                let cap_req: crate::master_tap::CaptureRequest = match req.get("args") {
                    Some(v) => match serde_json::from_value(v.clone()) {
                        Ok(r) => r,
                        Err(e) => return err_reply(format!("invalid capture_master args: {e}")),
                    },
                    None => crate::master_tap::CaptureRequest::default(),
                };
                let opts = match cap_req.validate() {
                    Ok(o) => o,
                    Err(e) => return err_reply(e),
                };
                let captured = if opts.source == crate::master_tap::CaptureSource::System {
                    match crate::master_tap::capture_system_monitor(&opts) {
                        Ok(c) => c,
                        Err(e) => return err_reply(e),
                    }
                } else {
                    let Some(cap) = master_capture else {
                        return err_reply("master audio capture is not attached");
                    };
                    let armed = match cap.arm() {
                        Ok(a) => a,
                        Err(e) => return err_reply(e),
                    };
                    match armed.record(&opts) {
                        Ok(c) => c,
                        Err(e) => return err_reply(e),
                    }
                };
                remote.last_ms.store(now_ms(), Ordering::Relaxed);
                let master_mute = graph_pub
                    .and_then(|p| p.lock().ok())
                    .map(|g| g.master_mute)
                    .unwrap_or(false);
                let enc = crate::master_tap::encode_capture_for_wire(&captured, &opts, master_mute);
                json!({
                    "ok": true,
                    "data": {
                        "meta": enc.meta,
                        "audio_base64": enc.audio_base64,
                    }
                })
            }
            Some("get_graph") => {
                // The engine's publication is authoritative; the UI's copy
                // only catches up when a frame adopts it (#37). Before the
                // engine's first publication, the UI copy is all there is.
                let published = graph_pub
                    .and_then(|p| p.lock().ok())
                    .filter(|g| g.rev > 0)
                    .map(|g| serde_json::to_value(&g.graph));
                if let Some(v) = published {
                    return match v {
                        Ok(data) => json!({"ok": true, "data": data}),
                        Err(e) => err_reply(format!("serializing graph: {e}")),
                    };
                }
                let g = match graph.lock() {
                    Ok(g) => g,
                    Err(_) => return err_reply("graph lock poisoned"),
                };
                match serde_json::to_value(&*g) {
                    Ok(data) => json!({"ok": true, "data": data}),
                    Err(e) => err_reply(format!("serializing graph: {e}")),
                }
            }
            Some("get_rigs") => {
                let s = match rigs.lock() {
                    Ok(s) => s,
                    Err(_) => return err_reply("rig snapshot lock poisoned"),
                };
                match serde_json::to_value(&*s) {
                    Ok(data) => json!({"ok": true, "data": data}),
                    Err(e) => err_reply(format!("serializing rig snapshot: {e}")),
                }
            }
            Some("get_status") => {
                let g = match graph.lock() {
                    Ok(g) => g,
                    Err(_) => return err_reply("graph lock poisoned"),
                };
                // Advisory rig state: a poisoned snapshot lock degrades to
                // zero counts, never to a failed status query.
                let (rig_count, active_rig) = match rigs.lock() {
                    Ok(s) => (s.rigs.len(), s.active),
                    Err(_) => (0, 0),
                };
                let (tp, player) = graph_pub
                    .and_then(|p| p.lock().ok())
                    .map(|g| (g.transport, g.player))
                    .unwrap_or_default();
                let c = crate::engine_info::EngineCounters::load();
                json!({"ok": true, "data": {
                    "nodes": g.nodes.len(),
                    "edges": g.edges.len(),
                    "sample_rate": sample_rate,
                    "output_level": f32::from_bits(level.load(Ordering::Relaxed)),
                    "audio_live": true,
                    "transport_playing": tp.playing,
                    "player": player,
                    "counting_in": tp.counting_in,
                    "count_in_beat": tp.count_in_beat,
                    "count_in_enabled": tp.count_in_enabled,
                    "count_in_bars": tp.count_in_bars,
                    "time_signature": tp.time_sig.to_json(),
                    "bpm": tp.bpm,
                    "buffer_frames": c.buffer_frames(),
                    "buffer_latency_ms": c.buffer_frames() as f64 / sample_rate * 1000.0,
                    "xruns": c.xruns,
                    "render_max_us": c.render_max_us,
                    "render_frames": c.callback_frames,
                    "render_late": c.render_late,
                    "plugin_late_blocks": PLUGIN_LATE.load(Ordering::Relaxed),
                    "render_avg_us": c.render_avg_ns / 1000,
                    "midi_latency_ms": c.midi_latency_us as f64 / 1000.0,
                    "rigs": rig_count,
                    "active_rig": active_rig,
                }})
            }
            other => err_reply(format!(
                "unknown query '{}' (use get_graph|get_status|get_rigs|capture_master)",
                other.unwrap_or("<missing>")
            )),
        },
        other => err_reply(format!(
            "unknown op '{}' (use cmd|query|ui|play_and_capture)",
            other.unwrap_or("<missing>")
        )),
    }
}

// ---------------------------------------------------------------------------
// Client side (CLI `send`, MCP attach)
// ---------------------------------------------------------------------------

/// Connect to the running app's bridge, with an actionable error when the
/// app isn't up.
pub fn connect() -> anyhow::Result<UnixStream> {
    let path = socket_path();
    UnixStream::connect(&path).map_err(|e| {
        anyhow::anyhow!(
            "cannot reach the kabelsalat bridge at {} ({e}). \
             Is the GUI app running? Start it with `kabelsalat app`.",
            path.display()
        )
    })
}

/// One-shot request: connect, write one JSON line, read one reply line.
/// Tool calls are sequential, so a fresh connection per request is simple
/// and robust (the server handles connections sequentially).
pub fn request(req: &Value) -> anyhow::Result<Value> {
    let wait = if req["op"] == "ui" && req["tool"] == "manage_setlist" && req["args"]["action"] == "build_song" {
        SONG_BUILD_WAIT
    } else {
        Duration::from_secs(5)
    };
    request_within(req, wait)
}

/// `request` for a call that takes longer than a tool call usually does.
pub fn request_within(req: &Value, wait: Duration) -> anyhow::Result<Value> {
    let stream = connect()?;
    stream.set_read_timeout(Some(wait))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let mut writer = stream.try_clone()?;
    writeln!(writer, "{}", serde_json::to_string(req)?)?;
    writer.flush()?;
    let mut line = String::new();
    let n = BufReader::new(stream).read_line(&mut line)?;
    if n == 0 {
        anyhow::bail!("bridge closed the connection without a reply");
    }
    Ok(serde_json::from_str(&line)?)
}

/// `kabelsalat send '<json>'`: forward one request, print the reply, exit.
pub fn cli_send(payload: &str) -> anyhow::Result<()> {
    let req: Value = serde_json::from_str(payload)
        .map_err(|e| anyhow::anyhow!("argument is not valid JSON: {e}"))?;
    let reply = request(&req)?;
    println!("{}", serde_json::to_string(&reply)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::{command_bus, CommandDrain};

    fn fixtures() -> (
        Arc<Mutex<CommandBus>>,
        CommandDrain,
        Arc<Mutex<Graph>>,
        Arc<AtomicU32>,
        Arc<Mutex<RigSnapshot>>,
    ) {
        let (bus, drain) = command_bus();
        (
            Arc::new(Mutex::new(bus)),
            drain,
            Arc::new(Mutex::new(Graph::demo_patch())),
            Arc::new(AtomicU32::new(0.25f32.to_bits())),
            Arc::new(Mutex::new(RigSnapshot::default())),
        )
    }

    /// #37: an agent's add_node → connect → connect burst over the bridge.
    /// The UI's graph copy (`graph`) never catches up here — the worst case
    /// of the lag — so every id must come from the engine's publication.
    #[test]
    fn structural_burst_sees_its_own_nodes_and_cables() {
        use crate::control::{name_bytes, DspKind, NodeKind, PortKind, PortRef};
        use std::sync::atomic::AtomicBool;
        let (bus, drain, graph, level, rigs) = fixtures();
        let pub_ = Arc::new(Mutex::new(GraphPub::default()));
        let mut engine = crate::engine::GraphEngine::new(Graph::demo_patch(), drain, 48000.0, vec![]);
        engine.set_graph_pub(pub_.clone());
        let stop = Arc::new(AtomicBool::new(false));
        let audio = {
            let stop = stop.clone();
            std::thread::spawn(move || {
                let mut buf = vec![0.0f32; 64 * 2];
                while !stop.load(Ordering::Relaxed) {
                    engine.render(&mut buf, 2);
                    std::thread::sleep(Duration::from_millis(2)); // ~ an audio block
                }
            })
        };
        let call = |req: Value| handle_line_with_pub(&req.to_string(), &bus, &graph, &level, 48000.0, &rigs, Some(&pub_));
        let get_graph = || -> Graph { serde_json::from_value(call(json!({"op": "query", "name": "get_graph"}))["data"].clone()).unwrap() };
        // The engine's first publication (the UI's startup load does this).
        assert_eq!(call(json!({"op": "cmd", "cmd": Command::LoadGraph { graph: Graph::demo_patch() }})), json!({"ok": true}));

        // add_node, as MCP does it: ids from a fresh get_graph.
        let mut g = get_graph();
        let gain = g.add_node(NodeKind::Dsp(DspKind::Gain), name_bytes("GAIN"));
        assert_eq!(call(json!({"op": "cmd", "cmd": Command::AddNode { kind: NodeKind::Dsp(DspKind::Gain), name: name_bytes("GAIN"), rig: 0, wire: false }})), json!({"ok": true}));
        assert!(get_graph().node(gain).is_some(), "the next call sees node {gain}");

        // Three auto-id connects in a row get three distinct ids.
        let ends = [(2, gain), (gain, 3), (5, gain)];
        let mut ids = Vec::new();
        for (from, to) in ends {
            let g = get_graph();
            let id = g.edges.iter().map(|e| e.id).max().unwrap_or(0) + 1;
            let cmd = Command::Connect { id, from: PortRef { node: from, port: 0 }, to: PortRef { node: to, port: 0 }, kind: PortKind::Audio };
            assert_eq!(call(json!({"op": "cmd", "cmd": cmd})), json!({"ok": true}));
            ids.push(id);
        }
        let g = get_graph();
        let mut uniq = ids.clone();
        uniq.dedup();
        assert_eq!(uniq.len(), 3, "distinct cable ids: {ids:?}");
        for id in &ids {
            assert!(g.edges.iter().any(|e| e.id == *id), "cable {id} exists: {:?}", g.edges);
        }
        // remove_node is visible on the very next call.
        assert_eq!(call(json!({"op": "cmd", "cmd": Command::RemoveNode(gain)})), json!({"ok": true}));
        assert!(get_graph().node(gain).is_none(), "removed node is gone at once");
        stop.store(true, Ordering::Relaxed);
        audio.join().unwrap();
    }

    #[test]
    fn cmd_forwarded_to_bus() {
        let (bus, mut drain, graph, level, rigs) = fixtures();
        let reply = handle_line(
            r#"{"op":"cmd","cmd":{"SetSystemAudio":{"gain":0.5}}}"#,
            &bus, &graph, &level, 48000.0, &rigs,
        );
        assert_eq!(reply, json!({"ok": true}));
        let cmd = drain.pop().expect("command on the bus");
        assert!(matches!(cmd, Command::SetSystemAudio { gain } if (gain - 0.5).abs() < 1e-6));
    }

    #[test]
    fn queries_return_live_snapshot() {
        let (bus, _drain, graph, level, rigs) = fixtures();
        let reply = handle_line(r#"{"op":"query","name":"get_graph"}"#, &bus, &graph, &level, 48000.0, &rigs);
        assert_eq!(reply["ok"], json!(true));
        assert_eq!(reply["data"]["nodes"].as_array().unwrap().len(), 6);
        assert_eq!(reply["data"]["edges"].as_array().unwrap().len(), 8);

        let reply = handle_line(r#"{"op":"query","name":"get_status"}"#, &bus, &graph, &level, 48000.0, &rigs);
        assert_eq!(reply["data"]["nodes"], json!(6));
        assert_eq!(reply["data"]["edges"], json!(8));
        assert_eq!(reply["data"]["sample_rate"], json!(48000.0));
        assert_eq!(reply["data"]["audio_live"], json!(true));
        assert_eq!(reply["data"]["output_level"], json!(0.25));
        // Single-graph mode: no rigs, active 0.
        assert_eq!(reply["data"]["rigs"], json!(0));
        assert_eq!(reply["data"]["active_rig"], json!(0));
    }

    #[test]
    fn get_rigs_returns_snapshot_and_status_counts() {
        let (bus, _drain, graph, level, rigs) = fixtures();
        {
            let mut s = rigs.lock().unwrap();
            s.rigs = vec![
                crate::control::RigMeta { name: "A".into(), midi_device: Some(2) },
                crate::control::RigMeta { name: "B".into(), midi_device: None },
            ];
            s.active = 1;
        }
        let reply = handle_line(r#"{"op":"query","name":"get_rigs"}"#, &bus, &graph, &level, 48000.0, &rigs);
        assert_eq!(reply["ok"], json!(true));
        assert_eq!(reply["data"]["active"], json!(1));
        let list = reply["data"]["rigs"].as_array().unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0]["name"], json!("A"));
        assert_eq!(list[0]["midi_device"], json!(2));
        assert_eq!(list[1]["name"], json!("B"));
        assert_eq!(list[1]["midi_device"], json!(Value::Null));

        let reply = handle_line(r#"{"op":"query","name":"get_status"}"#, &bus, &graph, &level, 48000.0, &rigs);
        assert_eq!(reply["data"]["rigs"], json!(2));
        assert_eq!(reply["data"]["active_rig"], json!(1));
    }

    #[test]
    fn mcp_config_helpers_format_valid_snippets() {
        let json_str = mcp_client_config_json("kabelsalat");
        let parsed: Value = serde_json::from_str(&json_str).expect("valid JSON");
        assert_eq!(parsed["mcpServers"]["kabelsalat"]["command"], json!("kabelsalat"));
        assert_eq!(parsed["mcpServers"]["kabelsalat"]["args"], json!(["mcp", "--attach"]));

        assert_eq!(
            mcp_claude_add_command("kabelsalat"),
            "claude mcp add kabelsalat -- kabelsalat mcp --attach"
        );
        assert_eq!(
            mcp_claude_add_command("/opt/my apps/kabelsalat"),
            "claude mcp add kabelsalat -- '/opt/my apps/kabelsalat' mcp --attach"
        );
    }

    #[test]
    fn bad_input_is_an_error_not_a_panic() {
        let (bus, _drain, graph, level, rigs) = fixtures();
        for bad in [
            "not json at all",
            "{}",
            r#"{"op":"frobnicate"}"#,
            r#"{"op":"listen","args":{"attributes":"warm"}}"#,
            r#"{"op":"cmd"}"#,
            r#"{"op":"cmd","cmd":{"NoSuchVariant":{}}}"#,
            r#"{"op":"query","name":"nope"}"#,
            r#"{"op":"query"}"#,
        ] {
            let reply = handle_line(bad, &bus, &graph, &level, 48000.0, &rigs);
            assert_eq!(reply["ok"], json!(false), "input: {bad}");
            assert!(reply["error"].is_string());
        }
    }

    #[test]
    fn socket_roundtrip_and_stale_cleanup() {
        let (bus, mut drain, graph, level, rigs) = fixtures();
        let path = std::env::temp_dir().join(format!("ksalat-bridge-test-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        // A stale (unbound) socket file must be replaced, not fatal.
        std::fs::write(&path, b"").unwrap();
        spawn_at(path.clone(), bus.clone(), graph.clone(), level.clone(), 44100.0, rigs.clone(), None, None).unwrap();

        let mut stream = UnixStream::connect(&path).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        writeln!(stream, r#"{{"op":"cmd","cmd":"TransportPlay"}}"#).unwrap();
        writeln!(stream, r#"{{"op":"query","name":"get_status"}}"#).unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut l1 = String::new();
        reader.read_line(&mut l1).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&l1).unwrap(), json!({"ok": true}));
        assert!(matches!(drain.pop(), Some(Command::TransportPlay)));
        let mut l2 = String::new();
        reader.read_line(&mut l2).unwrap();
        let v: Value = serde_json::from_str(&l2).unwrap();
        assert_eq!(v["data"]["sample_rate"], json!(44100.0));

        // A second spawn while the first is live must fail, not steal.
        let (bus2, _d2, g2, lv2, rigs2) = fixtures();
        assert!(spawn_at(path.clone(), bus2, g2, lv2, 48000.0, rigs2, None, None).is_err());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn get_status_includes_transport_pub_state() {
        let (bus, _drain, graph, level, rigs) = fixtures();
        let pub_ = Arc::new(Mutex::new(GraphPub {
            player: crate::engine::PlayerPub {
                file: 7, loaded: true, playing: true, pos: 13.125, duration: 96.0,
                ..Default::default()
            },
            transport: crate::engine::TransportPub {
                playing: false,
                counting_in: true,
                count_in_beat: 3,
                count_in_enabled: true,
                count_in_bars: 2,
                bpm: 124.0,
                time_sig: crate::transport::TimeSig { num: 6, den: 8 },
            },
            ..Default::default()
        }));
        let reply = handle_line_with_pub(
            r#"{"op":"query","name":"get_status"}"#,
            &bus,
            &graph,
            &level,
            48000.0,
            &rigs,
            Some(&pub_),
        );
        assert_eq!(reply["data"]["counting_in"], json!(true));
        assert_eq!(reply["data"]["count_in_beat"], json!(3));
        assert_eq!(reply["data"]["count_in_enabled"], json!(true));
        assert_eq!(reply["data"]["count_in_bars"], json!(2));
        assert_eq!(reply["data"]["bpm"], json!(124.0));
        assert_eq!(reply["data"]["time_signature"], json!({"numerator": 6, "denominator": 8}));
        assert_eq!(reply["data"]["transport_playing"], json!(false));
        assert_eq!(reply["data"]["player"]["file_id"], 7);
        assert_eq!(reply["data"]["player"]["position_seconds"], 13.125);
        assert_eq!(reply["data"]["player"]["playing"], true);
    }

    #[test]
    fn pausing_external_agents_blocks_changes_not_reads() {
        assert!(refused_while_paused(&json!({"op": "cmd", "cmd": {"SetBpm": {"bpm": 90.0}}})));
        assert!(refused_while_paused(&json!({"op": "ui", "tool": "manage_racks", "args": {"action": "add"}})));
        assert!(refused_while_paused(&json!({"op": "ui", "tool": "patch", "args": {"action": "add_node"}})));
        assert!(refused_while_paused(&json!({"op": "ui", "tool": "get_graph", "args": {}})));
        assert!(refused_while_paused(&json!({"op": "play_and_capture", "play": {"action": "play_note", "note": 60}})));
        assert!(!refused_while_paused(&json!({"op": "ui", "tool": "inspect", "args": {"what": "graph"}})));
        assert!(!refused_while_paused(&json!({"op": "ui", "tool": "audio_doctor", "args": {}})));
        assert!(!refused_while_paused(&json!({"op": "ui", "tool": "listen_master", "args": {}})));
        assert!(!refused_while_paused(&json!({"op": "query", "name": "get_graph"})));
        assert!(!refused_while_paused(&json!({"op": "query", "name": "capture_master", "args": {"seconds": 1.0}})));
    }

    #[test]
    fn capture_master_query_streams_audio_and_does_not_block_concurrent_requests() {
        let (bus, _drain, graph, level, rigs) = fixtures();
        let (mut tap, capture) = crate::master_tap::tap(48_000);
        let path = std::env::temp_dir().join(format!("ksalat-bridge-cap-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        spawn_at(path.clone(), bus, graph, level, 48_000.0, rigs, None, Some(capture)).unwrap();

        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_prod = stop.clone();
        let producer = std::thread::spawn(move || {
            let mut phase = 0.0f64;
            let mut block = [0.0f32; 256 * 2];
            while !stop_prod.load(Ordering::Relaxed) {
                for f in block.chunks_exact_mut(2) {
                    let s = (2.0 * std::f64::consts::PI * phase).sin() as f32 * 0.4;
                    phase = (phase + 440.0 / 48_000.0).fract();
                    f[0] = s;
                    f[1] = s;
                }
                tap.push_stereo(&block, 2);
                std::thread::sleep(Duration::from_millis(5));
            }
        });

        let p1 = path.clone();
        let cap_thread = std::thread::spawn(move || -> Value {
            let mut s = UnixStream::connect(&p1).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            writeln!(s, r#"{{"op":"query","name":"capture_master","args":{{"seconds":0.35,"sample_rate":24000}}}}"#).unwrap();
            s.flush().unwrap();
            let mut line = String::new();
            BufReader::new(s).read_line(&mut line).unwrap();
            serde_json::from_str(&line).unwrap()
        });

        // Wait briefly so connection 1 is mid-capture, then send a concurrent get_status.
        std::thread::sleep(Duration::from_millis(50));
        let t0 = std::time::Instant::now();
        let mut s2 = UnixStream::connect(&path).unwrap();
        s2.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        writeln!(s2, r#"{{"op":"query","name":"get_status"}}"#).unwrap();
        s2.flush().unwrap();
        let mut l2 = String::new();
        BufReader::new(s2).read_line(&mut l2).unwrap();
        let elapsed = t0.elapsed();
        let v2: Value = serde_json::from_str(&l2).unwrap();
        assert_eq!(v2["ok"], json!(true));
        assert!(elapsed < Duration::from_millis(200), "concurrent get_status must not wait for capture: {elapsed:?}");

        let v1 = cap_thread.join().unwrap();
        stop.store(true, Ordering::Relaxed);
        producer.join().unwrap();
        let _ = std::fs::remove_file(&path);

        assert_eq!(v1["ok"], json!(true), "{v1}");
        assert_eq!(v1["data"]["meta"]["sample_rate"], json!(24_000));
        assert_eq!(v1["data"]["meta"]["channels"], json!(2));
        assert_eq!(v1["data"]["meta"]["silent"], json!(false));
        let b64 = v1["data"]["audio_base64"].as_str().expect("base64 wav");
        let wav = crate::master_tap::base64_decode(b64).expect("valid base64");
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
    }

    #[test]
    fn buffer_size_choices_step_and_validate() {
        assert!(valid_buffer_frames(64));
        assert!(valid_buffer_frames(256));
        assert!(valid_buffer_frames(2048));
        assert!(!valid_buffer_frames(0));
        assert!(!valid_buffer_frames(100));
        assert_eq!(step_buffer_frames(64, -1), None);
        assert_eq!(step_buffer_frames(64, 1), Some(128));
        assert_eq!(step_buffer_frames(256, -1), Some(128));
        assert_eq!(step_buffer_frames(256, 1), Some(512));
        assert_eq!(step_buffer_frames(2048, 1), None);
        assert_eq!(step_buffer_frames(2048, -1), Some(1024));
        // Non-standard value snaps to nearest strictly smaller/larger choice.
        assert_eq!(step_buffer_frames(300, -1), Some(256));
        assert_eq!(step_buffer_frames(300, 1), Some(512));
    }

    #[test]
    fn ui_waker_fires_when_ui_request_is_queued() {
        let prev_attached = UI_ATTACHED.swap(true, Ordering::SeqCst);
        let woke = Arc::new(AtomicU32::new(0));
        let woke_cb = woke.clone();
        // The global waker can also be called by a command from a parallel
        // test. ui_call_within invokes it synchronously on the issuing thread.
        let caller = std::thread::current().id();
        set_ui_waker(move || {
            if std::thread::current().id() != caller { return; }
            woke_cb.fetch_add(1, Ordering::SeqCst);
            if let Ok(mut inbox) = UI_INBOX.lock() {
                for (tool, _args, reply) in inbox.drain(..) {
                    let _ = reply.send(format!("served:{tool}"));
                }
            }
        });
        let res = ui_call_within("select_rig".into(), json!({"rig": 0}), Duration::from_millis(500));
        clear_ui_waker();
        UI_ATTACHED.store(prev_attached, Ordering::SeqCst);
        assert_eq!(woke.load(Ordering::SeqCst), 1);
        assert_eq!(res.as_deref(), Ok("served:select_rig"));
    }
}
