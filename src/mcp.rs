//! MCP server — `kabelsalat mcp` (docs/ARCHITECTURE.md §2c, task-14) and `kabelsalat mcp
//! --attach` (task-16).
//!
//! A sibling frontend to the one typed control plane (`control.rs`), giving
//! agents 1:1 access to the graph engine. One set of workflow tools
//! serves two backends ([`Backend`]):
//!
//! - **Local (headless):** this process owns a local [`Graph`] model (started
//!   from `demo_patch`) AND a running [`GraphEngine`] fed by the same
//!   lock-free command bus the UI uses. Mutating tools validate + update the
//!   local model and send the matching [`Command`] to the engine; query tools
//!   read the local model plus engine status (output peak via `level_handle`).
//!   No shared state ever touches the audio thread.
//! - **Remote (attach):** no engine here — every command/query is proxied to
//!   the RUNNING GUI app over the unix-socket bridge (`bridge.rs`), so agents
//!   control exactly what the user sees. The local graph is kept as a mirror
//!   (refreshed from the app before queries/validation) so tool semantics,
//!   ids and schemas stay identical to headless mode.
//! - Audio: a cpal output stream renders `GraphEngine::render` in its
//!   callback (same pattern as the app, minus egui). Two Surge XT voices
//!   serve nodes 1 and 4; their `ClapVoiceMain` halves stay on the main
//!   thread. Headless mode hosts no further voices (the app hosts one per
//!   CLAP unit): tools name Clap nodes without one (`note_silent_claps`). If audio init fails, a dummy render loop keeps draining the
//!   bus so every tool still works headless.
//! - Transport: MCP over stdio via rmcp. stdout is reserved for JSON-RPC:
//!   fd 1 is rerouted to stderr for the whole process (the CLAP host logs
//!   to stdout while loading plugins) and the server writes to a private
//!   duplicate of the original stdout.

mod reference;

use std::os::fd::FromRawFd;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use rmcp::handler::server::{router::tool::ToolRouter, wrapper::Parameters};
use rmcp::model::{
    CallToolResult, ContentBlock, GetPromptRequestParams, GetPromptResponse, GetPromptResult,
    JsonObject, ListPromptsResult, ListResourcesResult, PaginatedRequestParams, Prompt,
    PromptArgument, PromptMessage, ReadResourceRequestParams, ReadResourceResponse,
    ReadResourceResult, Resource, ResourceContents, Role, ServerCapabilities, ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::{
    tool, tool_handler, tool_router, ErrorData as McpError, RoleServer, ServerHandler, ServiceExt,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::bridge;
use crate::control::{
    self, merge_rigs, name_bytes, name_str, Command, CommandBus, DspKind, EdgeId, Graph, NodeId,
    NodeKind, OutSource, PortKind, PortRef, Rig, RigSnapshot, SendSource,
};
use crate::engine::{GraphEngine, GraphPub};
use crate::host::{ClapVoice, ClapVoiceMain};
use crate::matrix::SourceId;

const SURGE_ID: &str = "org.surge-synth-team.surge-xt";

// ---------------------------------------------------------------------------
// Shared state: model mirror + backend + engine status (never the engine itself)
// ---------------------------------------------------------------------------

/// Where commands go and queries come from. The tool definitions below are
/// backend-agnostic: they build the same typed [`Command`]s either way.
enum Backend {
    /// Headless: our own engine, fed through the local lock-free bus.
    Local(CommandBus),
    /// Attach: the running GUI app, via the unix-socket control bridge.
    Remote,
}

struct State {
    graph: Graph,
    backend: Backend,
    level: Arc<AtomicU32>,
    sample_rate: f64,
    audio_live: bool,
    playing: bool,
    /// Multi-rig state. Local: the engine's shared snapshot (it publishes on
    /// LoadRigs/LoadGraph at block boundaries). Remote: unused — get_rigs
    /// forwards to the app's bridge instead.
    rigs: Arc<Mutex<RigSnapshot>>,
    /// Engine publication handle (Local: live transport/count-in/BPM status).
    graph_pub: Option<Arc<Mutex<GraphPub>>>,
    /// Render time per node (Local: the headless engine's own table).
    node_times: Option<Arc<crate::engine_info::NodeTimes>>,
    /// Lock-free Master Out tap reader (Local mode; Remote streams over bridge).
    master_capture: Option<Arc<crate::master_tap::MasterCapture>>,
    count_in_enabled: bool,
    count_in_bars: u8,
    /// Headless CC binding mirror keyed by (source, dest).
    cc_maps: std::collections::HashMap<(SourceId, NodeId), Vec<crate::matrix::CcMapping>>,
    /// Headless: the instrument profile picked per hardware device index
    /// (the app keeps its own, per port name, in config.json).
    device_instruments: std::collections::BTreeMap<u32, String>,
    /// Headless: the CC bindings those profiles hold in `cc_maps`.
    instrument_bound: Vec<crate::instruments::Bound>,
    /// Persistent per-port custom names for hardware MIDI inputs (`midi_input_names`).
    midi_input_names: std::collections::BTreeMap<String, String>,
    /// Preserve the session's port keys when switching a sound and saving
    /// headlessly. Numeric device ids alone would lose the keyboard on replug.
    hw_ports: std::collections::BTreeMap<u32, String>,
    /// Single-rig preset directory (isolated in unit tests).
    rig_presets_dir: std::path::PathBuf,
    /// Saved sessions directory (`~/kabelsalat-sessions`, isolated in unit tests).
    sessions_dir: std::path::PathBuf,
    songs_dir: std::path::PathBuf,
    /// Reconfiguring the browser must not redirect a same-name save.
    open_session: Option<(String, std::path::PathBuf)>,
    fx_chains_dir: std::path::PathBuf,
    /// Each rig's instrument-type mark by rig index (#198, headless
    /// mirror of the app's); `None` = the rig follows its instrument.
    rig_types: Vec<Option<crate::keyboard::KeyboardType>>,
    /// Headless setlist mirror (#204); in Remote mode the GUI app owns it.
    setlist: crate::setlist::Setlist,
    /// Permanent Show mode preferences (#437).
    show_mode_cfg: crate::config::ShowModeConfig,
    /// Permanent MIDI show controls (#437).
    show_controls_cfg: crate::config::ShowControlsConfig,
    reopen_last_session: bool,
    reopen_last_rig: bool,
    ui_scale: Option<f32>,
    system_ime: bool,
    reduce_motion: bool,
    autosave: bool,
    cable_opacity: f32,
    cable_tension: f32,
    cpu_overlay: bool,
}

#[derive(Clone)]
struct McpServer {
    state: Arc<Mutex<State>>,
    tool_router: ToolRouter<Self>,
}

// ---------------------------------------------------------------------------
// Tool argument types (JSON Schema via schemars, parsed by rmcp)
// ---------------------------------------------------------------------------

/// Default folder for saved session packages (`~/kabelsalat-sessions`).
fn default_sessions_dir() -> std::path::PathBuf {
    crate::config::libraries::Library::Sessions.load()
}

/// List saved `.ksalat` session names inside `dir` (sorted alphabetically).
fn list_saved_sessions_in(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter_map(|e| {
                    let p = e.path();
                    if p.extension().is_some_and(|x| x == "ksalat") {
                        p.file_stem().map(|s| s.to_string_lossy().into_owned())
                    } else {
                        None
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

fn de_present_value<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(d).map(Some)
}

fn de_present_nullable<'de, T: serde::Deserialize<'de>, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}

/// One rig for `manage_racks(action="load_rigs")`: a full rack graph bound to a MIDI device.
#[derive(Debug, Deserialize, JsonSchema)]
struct RigArg {
    /// Rig display name.
    name: String,
    /// The rig's patch: {"nodes":[{"id","kind","name"?}],"edges":[{"id",
    /// "from":{"node","port"},"to":{"node","port"},"kind":"midi"|"audio"}]}.
    /// Kinds: "Keys", "MasterOut", "SystemAudio", {"Clap":{"plugin_id"}},
    /// {"Dsp":"delay"|...}, {"Lv2":{"uri"}}. Names/plugin ids accept plain
    /// strings; id counters are filled in automatically. Each rig needs its
    /// own MasterOut.
    graph: Value,
    /// Hardware MIDI device id feeding this rig; null/omitted = any source
    /// (the computer keyboard, every hardware device).
    midi_device: Option<u32>,
}

/// One rig entry inside a `manage_setlist(action="set_song")` part.
#[derive(Debug, Deserialize, serde::Serialize, JsonSchema)]
struct SetlistPartRigArg {
    /// 0-based rig index.
    rig: u8,
    /// Lowest played MIDI note (0..=127, default 0).
    key_lo: Option<u8>,
    /// Highest played MIDI note (0..=127, default 127).
    key_hi: Option<u8>,
    /// Semitone transpose (-48..=48, default 0).
    transpose: Option<i8>,
    /// Rig mixer level (0.0..=1.0, default 1.0).
    level: Option<f32>,
    /// Optional rig mixer pan (-1.0 L ..= 1.0 R) recalled on switch.
    pan: Option<f32>,
}

/// One part inside `manage_setlist(action="set_song")`.
#[derive(Debug, Deserialize, serde::Serialize, JsonSchema)]
struct SetlistPartArg {
    /// Part name (e.g. "Verse", "Chorus", "Solo").
    name: String,
    /// Start in the backing file in seconds for follow_parts. Omit for a manual part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    at_seconds: Option<f64>,
    /// Live rigs in this part.
    rigs: Option<Vec<SetlistPartRigArg>>,
    /// Snapshot the current knob values of those rigs into this part.
    capture_knobs: Option<bool>,
}

/// Arguments for `inspect`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
struct InspectArgs {
    /// Target state/catalog to inspect:
    /// `graph` | `status` | `engine_info` | `rigs` | `channels` | `plugins` | `midi_fx` |
    /// `plugin_details` | `params` | `songs` | `song_checks` | `instruments` | `sessions` | `rig_presets` | `fx_chains` | `sends` |
    /// `output_routes` | `strip_knobs` | `matrix` | `cc_maps` | `instrument_profiles` |
    /// `setlist` | `show_controls` | `keyboard` | `macros` | `audio_outputs` |
    /// `audio_devices` | `midi_clock` | `plugin_folders` | `config`.
    #[schemars(extend("enum" = reference::names("inspect")))]
    what: String,
    /// Target node id (for `params`, `plugin_details`, `strip_knobs`, `cc_maps`).
    #[serde(default)]
    node: Option<NodeId>,
    /// Optional source filter (`"keys"`, `"hw:<device index>"`, or a renamed MIDI input port name) for `cc_maps`.
    #[serde(default)]
    source: Option<String>,
    /// Search/filter query for plugins and params. For `songs`, supply an exact library name to read one file.
    #[serde(default)]
    query: Option<String>,
    /// Optional CLAP module filter for `params` (e.g. `"Filter"`, `"Osc"`, `"AEG"`, `"FX"`).
    #[serde(default)]
    module: Option<String>,
    /// `params`: return only parameters differing from their default.
    #[serde(default)]
    only_modified: Option<bool>,
    /// `params`: include discrete option labels for stepped/enum parameters.
    #[serde(default)]
    include_options: Option<bool>,
    /// Max results (`plugins`: default 60, max 300; `params`: default 50, max 200).
    #[serde(default)]
    limit: Option<usize>,
    /// `plugins`: filter by type (`"all"`, `"instrument"`, `"effect"`, `"midi_fx"`, `"utility"`).
    #[serde(default, rename = "type")]
    plugin_type: Option<String>,
    /// `plugins`: subcategory filter (e.g. `"synth"`, `"organ"`, `"delay_reverb"`, `"eq_filter"`).
    #[serde(default)]
    category: Option<String>,
    /// `plugins` / `plugin_details`: `"all"` | `"builtin"` | `"clap"` | `"vst3"` | `"lv2"`.
    #[serde(default)]
    format: Option<String>,
    /// `plugins`: `"all"` | `"favorites"` | `"recent"`.
    #[serde(default)]
    shelf: Option<String>,
    /// `songs`: exact song library group name. Omit for all songs.
    #[serde(default)]
    group: Option<String>,
    /// `songs`: case-insensitive title substring. `channels`: `"channels"` | `"plugins"` | `"all"`.
    #[serde(default)]
    filter: Option<String>,
}

impl InspectArgs {
    fn what(w: &str) -> Self {
        Self {
            what: w.into(),
            ..Default::default()
        }
    }
}

/// Arguments for `patch`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
struct PatchArgs {
    /// Edit action:
    /// `add_node` | `remove_node` | `duplicate_node` | `rename_node` | `set_bypass` |
    /// `connect` | `disconnect` | `add_insert` | `remove_insert` | `save_fx_chain` |
    /// `insert_fx_chain` | `set_param` | `reset_params` | `randomize_params` |
    /// `set_audio_in` | `set_plugin_favorite` | `flip_rack`.
    #[schemars(extend("enum" = reference::names("patch")))]
    action: String,
    /// Target node id (`remove_node`, `duplicate_node`, `rename_node`, `set_bypass`,
    /// `set_param`, `reset_params`, `randomize_params`, `set_audio_in`).
    #[serde(default)]
    node: Option<NodeId>,
    /// Kind (`add_node`: keys|clap|vst3|dsp|lv2|arp|midi_fx|audio_in|system_audio|master_out;
    /// `add_insert`: dsp|lv2|clap|vst3; `connect`: midi|audio).
    #[serde(default)]
    kind: Option<String>,
    /// Built-in DSP kind (`gain`, `pan`, `eq3`, `filter`, `limiter`, `saturation`, `delay`, `reverb`, `metronome`, `crossfade`, `split`).
    #[serde(default)]
    dsp: Option<String>,
    /// CLAP plugin id (`add_node`, `add_insert`). For `kind="midi_fx"`, use a note effect from
    /// `inspect(what="midi_fx")`, an LV2 `uri`, or omit both for the built-in transposer.
    #[serde(default)]
    plugin_id: Option<String>,
    /// 32-char VST3 TUID CID (`add_node`, `add_insert`).
    #[serde(default)]
    cid: Option<String>,
    /// LV2 plugin URI (`add_node`, `add_insert`).
    #[serde(default)]
    uri: Option<String>,
    /// AudioIn PipeWire source name (`add_node`, `set_audio_in`; null/empty = default input).
    #[serde(default)]
    device: Option<String>,
    /// AudioIn channel selection (`"in_1"` | `"in_2"` | `"stereo"`).
    #[serde(default)]
    channels: Option<String>,
    /// 0-based rig index (`add_node`, `duplicate_node`, `save_fx_chain`, `insert_fx_chain`).
    #[serde(default)]
    rig: Option<usize>,
    /// Built-in transposer semitones (-24..=24) for `add_node(kind="midi_fx")`.
    #[serde(default)]
    semis: Option<i8>,
    /// Unit/chain display name, or parameter/knob name for `set_param`.
    #[serde(default, alias = "knob")]
    name: Option<String>,
    /// `set_bypass`: true bypasses (default), false enables.
    #[serde(default)]
    bypass: Option<bool>,
    /// `connect`: source node id.
    #[serde(default)]
    from_node: Option<NodeId>,
    /// `connect`: destination node id.
    #[serde(default)]
    to_node: Option<NodeId>,
    /// `connect`: source port (default 0).
    #[serde(default)]
    from_port: Option<u8>,
    /// `connect`: destination port (default 0).
    #[serde(default)]
    to_port: Option<u8>,
    /// `disconnect`: cable edge id.
    #[serde(default)]
    edge: Option<EdgeId>,
    /// Strip source node id (`add_insert`/`remove_insert`: omit for Master; `save_fx_chain`/`insert_fx_chain`).
    #[serde(default)]
    source: Option<NodeId>,
    /// `remove_insert`: effect node id to remove.
    #[serde(default)]
    fx: Option<NodeId>,
    /// `set_param`: parameter id.
    #[serde(default)]
    param: Option<u32>,
    /// Optional CLAP module filter (`set_param`, `reset_params`).
    #[serde(default)]
    module: Option<String>,
    /// `set_param`: native value.
    #[serde(default)]
    value: Option<f64>,
    /// `set_param`: normalized 0..1 value.
    #[serde(default)]
    normalized: Option<f64>,
    /// `set_param`: musical text value (e.g. `"300 ms"`, `"1.2 kHz"`, `"+4 dB"`, `"Ping-Pong"`).
    #[serde(default)]
    text: Option<String>,
    /// `"plugin"` (default) or `"knob"` (`set_param`; `reset_params` `"knob"` resets rack face knobs).
    #[serde(default)]
    target: Option<String>,
    /// `reset_params`: optional parameter name filter words.
    #[serde(default)]
    query: Option<String>,
    /// `randomize_params`: strength in 0..=1 (default 1.0).
    #[serde(default)]
    amount: Option<f64>,
    /// `randomize_params`: optional deterministic RNG seed.
    #[serde(default)]
    seed: Option<u64>,
    /// `set_audio_in`: input gain 0..1 (engine maps x4 -> 0..=4 linear).
    #[serde(default)]
    gain: Option<f64>,
    /// `set_audio_in`: low-latency input monitoring on/off.
    #[serde(default)]
    monitor: Option<bool>,
    /// `set_plugin_favorite`: plugin id, cid, uri, or exact name.
    #[serde(default)]
    plugin: Option<String>,
    /// `set_plugin_favorite`: true stars, false unstars.
    #[serde(default)]
    favorite: Option<bool>,
}

/// Arguments for `manage_racks`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
struct ManageRacksArgs {
    /// Rack action, including attached instrument groups (see inspect(what="instruments")).
    #[schemars(extend("enum" = reference::names("manage_racks")))]
    action: String,
    /// One source node of the instrument being edited, from inspect(what="instruments").
    #[serde(default)]
    source: Option<u32>,
    /// set_groups: ordered subgroups and their member node ids. Omit to keep them.
    #[serde(default)]
    groups: Option<Vec<crate::setlist::Subgroup>>,
    /// set_groups: fold the instrument header while keeping the sound visible.
    #[serde(default)]
    folded: Option<bool>,
    /// set_variants: exclusive choices on this input (0-based rigs), [] for layers.
    #[serde(default)]
    alternatives: Option<Vec<u8>>,
    /// save_group: 0-based subgroup, or omit to save the complete instrument.
    #[serde(default)]
    subgroup: Option<usize>,
    /// 0-based rig index (`clone`, `rename`, `delete`, `select`, `save_preset`, `load_preset`).
    #[serde(default)]
    rig: Option<usize>,
    /// Rack display name (`add`, `clone`, `rename`) or preset name (`save_preset`, `load_preset`).
    #[serde(default)]
    name: Option<String>,
    /// `add`: optional CLAP plugin id.
    #[serde(default)]
    plugin_id: Option<String>,
    /// `add`: optional 32-char VST3 CID.
    #[serde(default)]
    cid: Option<String>,
    /// `delete`: must be true to delete a rack and its state.
    #[serde(default)]
    confirm: Option<bool>,
    /// `select`: true = focus mode (only shown rig plays), false = all rigs play.
    #[serde(default)]
    only: Option<bool>,
    /// `load_rigs`: array of rigs (each a full rack graph with MasterOut).
    #[serde(default)]
    rigs: Option<Vec<RigArg>>,
    /// `load_rigs`: active rig index (default 0).
    #[serde(default)]
    active: Option<usize>,
}

/// Arguments for `manage_session`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
struct ManageSessionArgs {
    /// Save a portable session by copying the original backing audio into its package.
    #[serde(default)]
    collect_backings: bool,
    /// Session action: `save` | `load` | `load_template` | `undo` | `redo` | `set_rack_locked`.
    #[schemars(extend("enum" = reference::names("manage_session")))]
    action: String,
    /// Session package name (`save`/`load`) or template name (`load_template`: `factory_piano` | `factory_epiano` | `ambient_pad` | `synth_lead` | `audio_input` | `demo` | `multi_rig`).
    #[serde(default)]
    name: Option<String>,
    /// `set_rack_locked`: true locks editing, false unlocks.
    #[serde(default)]
    locked: Option<bool>,
}

/// Arguments for `mix`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
struct MixArgs {
    /// Mixer action: `set_rig_mix` | `set_strip_mix` | `add_bus` | `remove_bus` | `set_send` |
    /// `set_output_route` | `set_system_audio` | `set_master_mute` | `set_strip_color` |
    /// `move_strip` | `collapse_strip` | `set_strip_knob`.
    #[schemars(extend("enum" = reference::names("mix")))]
    action: String,
    /// 0-based rig index (`set_rig_mix`, `add_bus`, `set_send`, `set_output_route`).
    #[serde(default)]
    rig: Option<u8>,
    /// Source/unit node id (`set_strip_mix`, `set_send`, `set_strip_color`, `move_strip`, `collapse_strip`, `set_strip_knob`).
    #[serde(default)]
    node: Option<NodeId>,
    /// Aux bus node id (`remove_bus`, `set_send`, `set_output_route`).
    #[serde(default)]
    bus: Option<NodeId>,
    /// `add_bus`: optional bus name (up to 24 chars).
    #[serde(default)]
    name: Option<String>,
    /// `set_rig_mix`: volume 0..1.
    #[serde(default)]
    vol: Option<f32>,
    /// Pan -1 (L) .. 1 (R) (`set_rig_mix`, `set_strip_mix`, `set_output_route`).
    #[serde(default)]
    pan: Option<f32>,
    /// Mute (`set_rig_mix`, `set_strip_mix`).
    #[serde(default)]
    mute: Option<bool>,
    /// Solo (`set_rig_mix`, `set_strip_mix`).
    #[serde(default)]
    solo: Option<bool>,
    /// `set_send`: linear gain 0..1.
    #[serde(default)]
    level: Option<f32>,
    /// `set_send`: true = pre-fader, false = post-fader.
    #[serde(default)]
    pre: Option<bool>,
    /// `set_output_route`: `"master"`, `"click"`, or `"player"` (omit when giving `rig` or `bus`).
    #[serde(default)]
    source: Option<String>,
    /// `set_output_route`: 1-based first output channel (e.g. 3 for 3-4), or null to clear.
    #[serde(default)]
    output: Option<u32>,
    /// `set_output_route`: single mono channel instead of stereo pair.
    #[serde(default)]
    mono: Option<bool>,
    /// `set_output_route`: level in dB (<= 6).
    #[serde(default)]
    level_db: Option<f32>,
    /// `set_system_audio`: capture gain 0..1 (0 mutes).
    #[serde(default)]
    gain: Option<f32>,
    /// `set_master_mute`: mute (true) or unmute (false) master output.
    #[serde(default)]
    muted: Option<bool>,
    /// `set_strip_color`: `0xRRGGBB`, palette name (`teal`, `amber`, `rose`, `sand`, `violet`, `cyan`), or `"none"`.
    #[serde(default)]
    color: Option<String>,
    /// `move_strip`: 1-based target slot within its rig.
    #[serde(default)]
    to: Option<u64>,
    /// `collapse_strip`: true = collapse (default), false = expand.
    #[serde(default)]
    collapsed: Option<bool>,
    /// `set_strip_knob`: knob label or parameter name/id (empty resets to default).
    #[serde(default)]
    knob: Option<String>,
}

/// Arguments for `route_midi`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
struct RouteMidiArgs {
    /// MIDI routing action: `set_cell` | `set_rule` | `set_rig_source` | `set_rack_input` | `set_rig_device` |
    /// `set_cc_map` | `clear_cc_map` | `learn_cc` | `set_device_instrument` | `set_input_name`.
    #[schemars(extend("enum" = reference::names("route_midi")))]
    action: String,
    /// Zero-based rack for set_rack_input (attached app, requires device).
    #[serde(default)]
    rig: Option<usize>,
    /// Target node id. set_rig_device changes only this voice's filter.
    #[serde(default)]
    node: Option<NodeId>,
    /// Source row (`"keys"`, `"hw_all"`, `"hw:<device index>"`, or a renamed MIDI input port name like `"Nordklavier"`).
    #[serde(default)]
    source: Option<String>,
    /// `set_cell`: route (true) or unroute (false).
    #[serde(default)]
    on: Option<bool>,
    /// `set_rule`: MIDI channel filter 0..=15 (omit for omni).
    #[serde(default)]
    channel: Option<u8>,
    /// `set_rule`: semitone transpose (-24..=24).
    #[serde(default)]
    transpose: Option<i8>,
    /// `set_rule`: inclusive low note 0..=127.
    #[serde(default)]
    key_lo: Option<u8>,
    /// `set_rule`: inclusive high note 0..=127.
    #[serde(default)]
    key_hi: Option<u8>,
    /// `set_rule`: inclusive low velocity 0..=127.
    #[serde(default)]
    vel_lo: Option<u8>,
    /// `set_rule`: inclusive high velocity 0..=127.
    #[serde(default)]
    vel_hi: Option<u8>,
    /// `set_rule`: enable/mute this route.
    #[serde(default)]
    enabled: Option<bool>,
    /// `set_rig_source`: accept computer keyboard notes (default true).
    #[serde(default, alias = "keys")]
    keyboard: Option<bool>,
    /// `set_rig_source`: accept hardware MIDI notes (default true).
    #[serde(default)]
    hardware: Option<bool>,
    /// Pre-unification laptop flag folded into `keyboard`.
    #[schemars(skip)]
    #[serde(default)]
    laptop: Option<bool>,
    /// Hardware device index or renamed MIDI input port name (`set_rig_device`: null = any; `set_device_instrument` / `set_input_name`).
    #[serde(default)]
    device: Option<Value>,
    /// Stable MIDI port key (`set_input_name`; works even when the port is currently offline).
    #[serde(default)]
    port: Option<String>,
    /// Persistent custom name for an individual MIDI input port (`set_input_name`; empty/null resets to hardware name).
    #[serde(default)]
    name: Option<String>,
    /// MIDI CC number 0..=127 (`set_cc_map`, `clear_cc_map`).
    #[serde(default)]
    cc: Option<u8>,
    /// Parameter id (`set_cc_map`, `learn_cc`).
    #[serde(default)]
    param: Option<u32>,
    /// Target space (`"plugin"` | `"knob"` | `"mix"` | `"macro"`).
    #[serde(default)]
    target: Option<String>,
    /// Rack knob label (`set_cc_map`, `clear_cc_map`, `learn_cc`).
    #[serde(default)]
    knob: Option<String>,
    /// Mixer control (`"vol"` | `"pan"` | `"mute"` | `"solo"` | `"send1"`..`"send8"`).
    #[serde(default)]
    mix: Option<String>,
    /// `set_cc_map`: parameter range low (0..1, default 0).
    #[serde(default)]
    min: Option<f32>,
    /// `set_cc_map`: parameter range high (0..1, default 1).
    #[serde(default)]
    max: Option<f32>,
    /// `set_cc_map`: input CC range low (0..=127, default 0).
    #[serde(default)]
    in_min: Option<u8>,
    /// `set_cc_map`: input CC range high (0..=127, default 127).
    #[serde(default)]
    in_max: Option<u8>,
    /// `set_cc_map`: a momentary button flips a binary rack switch on each press.
    #[serde(default)]
    toggle: Option<bool>,
    /// `learn_cc`: true cancels armed MIDI-learn.
    #[serde(default)]
    cancel: Option<bool>,
    /// `set_device_instrument`: profile id/name or `"none"`.
    #[serde(default)]
    profile: Option<String>,
}

impl RouteMidiArgs {
    /// The (keyboard, hardware) pair; a legacy `laptop` flag ORs into keyboard.
    fn rig_source_pair(&self) -> (bool, bool) {
        let keyboard = match (self.keyboard, self.laptop) {
            (None, None) => true,
            (k, l) => k.unwrap_or(false) || l.unwrap_or(false),
        };
        (keyboard, self.hardware.unwrap_or(true))
    }
}

/// Arguments for `manage_setlist`.
#[derive(Debug, Default, Deserialize, serde::Serialize, JsonSchema)]
struct ManageSetlistArgs {
    /// Setlist action: `edit_song_group` | `build_song` | `save_song` | `open_song` | `add_song` | `assign_rig` | `prepare_song` | `set_song` | `select_part` | `select_sound` | `seek_chord` | `set_jumps` | `add_song_from_session` | `set_show_mode` | `set_show_control`.
    #[schemars(extend("enum" = reference::names("manage_setlist")))]
    action: String,
    /// `edit_song_group`: create (name, songs), update (name, optional rename_to, add/remove song names),
    /// or remove (name). Library metadata only. Use exact package names without extensions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    group: Option<crate::song_file::groups::Edit>,
    /// `build_song`: assemble a finished song from named saved presets and audio without changing the live set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    spec: Option<crate::song_file::SongSpec>,
    /// `build_song`: validate and report the resolved song without writing a package.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    check_only: Option<bool>,
    /// 0-based song index (`set_song`, `save_song`, `assign_rig`, `prepare_song`, `select_part`, `select_sound`, `seek_chord`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    song: Option<usize>,
    /// 0-based part index (`select_part`, `assign_rig`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    part: Option<usize>,
    /// `select_part` step navigation: `"next_part"` | `"prev_part"` | `"next_song"` | `"prev_song"` | `"clear"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    step: Option<String>,
    /// Song title, library song name (save_song, open_song, add_song), or preset name (assign_rig).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    /// `set_song`: true removes `song`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    remove: Option<bool>,
    /// `set_song`: target 0-based index for moving `song`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    move_to: Option<usize>,
    /// `set_song`: optional song tempo (20..=300; null clears).
    #[serde(default, deserialize_with = "de_present_nullable", skip_serializing_if = "Option::is_none")]
    bpm: Option<Option<f32>>,
    /// `set_song`: optional `{numerator, denominator}` (null clears).
    #[serde(default, deserialize_with = "de_present_nullable", skip_serializing_if = "Option::is_none")]
    time_signature: Option<Option<Value>>,
    /// `set_song`: Backing track path (null clears).
    #[serde(default, deserialize_with = "de_present_nullable", skip_serializing_if = "Option::is_none")]
    backing: Option<Option<String>>,
    /// `set_song`: wait for Play when switching to this song (default true for new songs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    manual_start: Option<bool>,
    /// `set_song`: playback gain in 0..=1. Null removes this override.
    #[serde(default, deserialize_with = "de_present_nullable", skip_serializing_if = "Option::is_none")]
    backing_gain: Option<Option<f32>>,
    /// `set_song`: switch racks at part at_seconds markers using the file position.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    follow_parts: Option<bool>,
    /// `save_song`, `build_song`: explicitly replace an existing library song of the same name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    replace: Option<bool>,
    /// `set_song`: song notes / ChordPro chart (null clears).
    #[serde(default, deserialize_with = "de_present_nullable", skip_serializing_if = "Option::is_none")]
    notes: Option<Option<String>>,
    /// `set_song`: one {seconds, chord, bar?, beat?, section?} per ChordPro tag
    /// in order, TSV text, or {version:1, events:[{ms, chord?, rest?, bar?, beat?, section?}]}.
    /// JSON chord numbers start at 1. Null or [] clears.
    #[serde(default, deserialize_with = "de_present_nullable", skip_serializing_if = "Option::is_none")]
    chart_timing: Option<Option<crate::setlist::ChartTimingInput>>,
    /// `set_song`: mutually exclusive preloaded sounds per hardware input. [] clears.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sound_variants: Option<Vec<crate::setlist::SoundGroup>>,
    /// `select_sound`: instrument name from this song's sound_variants.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    instrument: Option<String>,
    /// `select_sound`: absolute 0-based rack index in that instrument's group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rig: Option<u8>,
    /// `seek_chord`: 0-based index into the active song's chart_timing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    chord_index: Option<usize>,
    /// `seek_chord` / `set_jumps`: player.file_id from inspect(what="status").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    file_id: Option<u64>,
    /// Initial Show mode layout for this song (split, rack, musician or controls).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stage_layout: Option<crate::setlist::StageLayout>,
    /// `set_song`: ordered list of song parts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parts: Option<Vec<SetlistPartArg>>,
    /// `add_song_from_session`: saved session name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session: Option<String>,
    /// `add_song`, `add_song_from_session`: share matching instrument instances (default true).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    share: Option<bool>,
    /// `set_show_mode` opens Show. `set_jumps` arms chart jumps for this song and file. `set_show_control(show_action="song_of_program")`: enable/disable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    on: Option<bool>,
    /// `set_show_control`: `next_song` | `prev_song` | `next_part` | `prev_part` | `panic` |
    /// `tap_tempo` | `tuner` | `master_mute` | `backing_track` | `show_mode` | `auto_balance` | `song_of_program`,
    /// `sound_1` through `sound_4`, or `group_1_a` through `group_2_b` (absolute CC).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    show_action: Option<String>,
    /// `set_show_control`: CC 0..=127 (triggers >= 64).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cc: Option<u8>,
    /// `set_show_control`: MIDI note (0..=127 or `"C2"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    note: Option<Value>,
    /// `set_show_control`: Program Change 0..=127.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    program: Option<u8>,
    /// `set_show_control`: optional MIDI channel 0..=15.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    channel: Option<u8>,
    /// `set_show_control`: hardware device index.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    device: Option<u32>,
    /// `set_show_control`: stable hardware MIDI port name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    device_port: Option<String>,
    /// `set_show_control`: `"global"` (default) or `"session"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scope: Option<String>,
    /// `set_show_control`: true removes binding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    clear: Option<bool>,
}

/// Arguments for `transport`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
struct TransportArgs {
    /// Transport action: `play` | `stop` | `set_node_playing` | `set_bpm` |
    /// `set_time_signature` | `set_count_in` | `play_file` | `pause_file` | `resume_file` | `stop_file` | `restart_file` | `set_ab_loop` | `clear_ab_loop` | `set_practice` | `set_player`.
    #[schemars(extend("enum" = reference::names("transport")))]
    action: String,
    /// Current player.file_id from inspect status. Required for pause_file,
    /// resume_file, restart_file, set_ab_loop, clear_ab_loop and set_practice.
    #[serde(default)]
    file_id: Option<u64>,
    /// set_practice: backing tempo as a whole percentage (50..150, original 100).
    #[serde(default)]
    speed_percent: Option<u16>,
    /// set_practice: pitch change in semitones (-12..12, original 0).
    #[serde(default)]
    semitones: Option<i8>,
    /// set_ab_loop: first included position in the original file.
    #[serde(default)]
    start_seconds: Option<f64>,
    /// set_ab_loop: first excluded position in the original file.
    #[serde(default)]
    end_seconds: Option<f64>,
    /// `set_node_playing`: metronome node id.
    #[serde(default)]
    node: Option<NodeId>,
    /// `set_node_playing`: start/stop state.
    #[serde(default)]
    playing: Option<bool>,
    /// Tempo in BPM (`set_bpm`: 20..=300; `play_file`/`set_player`: original file BPM).
    #[serde(default)]
    bpm: Option<f32>,
    /// `set_time_signature`: beats per bar (1..=12).
    #[serde(default)]
    numerator: Option<u8>,
    /// `set_time_signature`: beat unit (2, 4, 8, or 16).
    #[serde(default)]
    denominator: Option<u8>,
    /// `set_count_in`: enable/disable count-in.
    #[serde(default)]
    enabled: Option<bool>,
    /// `set_count_in`: bars (1..=4, 0 disables).
    #[serde(default)]
    bars: Option<u8>,
    /// `play_file`: absolute path to a WAV, MP3, FLAC, Ogg Vorbis, M4A, AAC or AIFF file.
    #[serde(default)]
    path: Option<String>,
    /// `play_file`/`set_player`: mix level 0..1.
    #[serde(default)]
    gain: Option<f32>,
    /// `play_file`/`set_player`: loop restart cleanly.
    #[serde(default, rename = "loop")]
    loop_on: Option<bool>,
    /// `play_file`/`set_player`: varispeed tempo sync.
    #[serde(default)]
    sync: Option<bool>,
    /// `play_file`/`set_player`: loop length in beats.
    #[serde(default)]
    beats: Option<f32>,
    /// `play_file`/`set_player`: start offset in beats.
    #[serde(default)]
    offset: Option<f32>,
}

/// Arguments for `play_notes`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
struct PlayNotesArgs {
    /// Action: `play_note` | `note_on` | `note_off` | `panic` | `set_octave` |
    /// `set_keyboard_mode` | `set_split` | `set_scale` | `set_arp`.
    #[schemars(extend("enum" = reference::names("play_notes")))]
    action: String,
    /// MIDI note number 0..=127 (`play_note`, `note_on`, `note_off`).
    #[serde(default)]
    note: Option<u8>,
    /// `play_note`: MIDI note numbers for playing a chord (1..=12 notes, each 0..=127).
    #[serde(default)]
    notes: Option<Vec<u8>>,
    /// `play_note`: duration in ms (default 500, clamped 20..=8000).
    #[serde(default)]
    ms: Option<u64>,
    /// `play_note` / `note_on`: velocity 0..=1 (default 0.8).
    #[serde(default)]
    velocity: Option<f32>,
    /// `play_note`: optionally capture Master Out for this many seconds (0.25..=15.0)
    /// starting just before the note/chord fires and return audio/wav + measurements.
    #[serde(default)]
    listen_secs: Option<f32>,
    /// `play_note` with `listen_secs`: output sample rate in Hz (default 24000, min 8000).
    #[serde(default)]
    sample_rate: Option<u32>,
    /// `play_note` with `listen_secs`: `"stereo"` (default) or `"mono"`.
    #[serde(default)]
    channels: Option<String>,
    /// `play_note` with `listen_secs`: save a rolling temp WAV file and include `wav_path`.
    #[serde(default)]
    save_wav: Option<bool>,
    /// Source (`"keys"` default, `"hw:<d>"`, `"hardware:<port>"`, `"virtual:<port>"`).
    #[serde(default)]
    source: Option<String>,
    /// `set_octave`: computer-keyboard base octave (1..=7).
    #[serde(default)]
    octave: Option<u8>,
    /// `set_keyboard_mode`: show (true) or hide (false) the keyboard dock.
    #[serde(default)]
    open: Option<bool>,
    /// `set_keyboard_mode`: `"auto"` | `"keys"` | `"pads"` (or an instrument
    /// type such as `"piano"`, `"synth"`, `"drums"`).
    /// `set_arp`: `"up"` | `"down"` | `"up-down"` | `"chord"` | `"random"`.
    #[serde(default)]
    mode: Option<String>,
    /// `set_keyboard_mode`: 0-based rig index (default active).
    #[serde(default)]
    rig: Option<usize>,
    /// `set_keyboard_mode`: scale fold on the Keys surface.
    #[serde(default)]
    scale_fold: Option<bool>,
    /// `set_keyboard_mode`: `"gliss"` or `"slide"`.
    #[serde(default)]
    synth_drag: Option<String>,
    /// Keys or Arp node id (`set_split`, `set_scale`, `set_arp`).
    #[serde(default)]
    node: Option<NodeId>,
    /// `set_split`: MIDI split note 0..=127 (omit/null unsplits when no octaves given).
    #[serde(default)]
    point: Option<u8>,
    /// `set_split`: LOW zone octave shift (-3..=3).
    #[serde(default)]
    low_octave: Option<i8>,
    /// `set_split`: HIGH zone octave shift (-3..=3).
    #[serde(default)]
    high_octave: Option<i8>,
    /// `set_scale`: root note (`"C"`, `"F#"`, or 0..=11).
    #[serde(default)]
    key: Option<String>,
    /// `set_scale`: `"major"` | `"minor"` | `"dorian"` | `"mixolydian"` | `"harmonic minor"` | `"maj penta"` | `"min penta"` | `"blues"`.
    #[serde(default)]
    scale: Option<String>,
    /// `set_scale`: true turns scale snapping off.
    #[serde(default)]
    off: Option<bool>,
    /// `set_arp`: rate (`"1/4"`, `"1/8"`, `"1/8T"`, `"1/16"`, `"1/16T"`, `"1/32"`).
    #[serde(default)]
    rate: Option<String>,
    /// `set_arp`: octave span (1..=4).
    #[serde(default)]
    octaves: Option<u8>,
    /// `set_arp`: gate (0.05..=1).
    #[serde(default)]
    gate: Option<f64>,
    /// `set_arp`: swing (0..=1).
    #[serde(default)]
    swing: Option<f64>,
    /// `set_arp`: chord shape (`maj`, `min`, `sus2`, `sus4`, `7`, `maj7`, `min7`, `power`).
    #[serde(default)]
    chord: Option<String>,
}

/// Arguments for `macros`.
#[derive(Debug, Default, Deserialize, serde::Serialize, JsonSchema)]
struct MacrosArgs {
    /// Macro action: `set` | `delete` | `set_morph`.
    #[schemars(extend("enum" = reference::names("macros")))]
    action: String,
    /// Macro id or name (`set` to update, `delete` required).
    #[serde(default, rename = "macro", skip_serializing_if = "Option::is_none")]
    macro_ref: Option<Value>,
    /// Home unit node id for a new macro, or target node when `target_node` is omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    node: Option<NodeId>,
    /// Display name for the macro (`set`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    /// Macro or morph knob value 0..1 (`set`, `set_morph`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    value: Option<f64>,
    /// Target node id when different from `node` (`set`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target_node: Option<NodeId>,
    /// Target parameter id (`set`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    param: Option<u32>,
    /// Target rack knob label (`set`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    knob: Option<String>,
    /// Target mixer control (`set`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mix: Option<String>,
    /// Target space (`"plugin"` | `"knob"` | `"mix"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target: Option<String>,
    /// Target range min 0..1 (`set`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    min: Option<f32>,
    /// Target range max 0..1 (`set`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max: Option<f32>,
    /// Mapping curve (`"linear"` | `"slow"` | `"fast"` | `"smooth"` | `"switch"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    curve: Option<String>,
    /// Invert target direction (`set`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    invert: Option<bool>,
    /// Remove the specified target from this macro (`set`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    remove_target: Option<bool>,
    /// `set_morph`: 0-based rig index.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rig: Option<usize>,
    /// `set_morph`: snapshot state `"a"` or `"b"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    store: Option<String>,
}

/// Arguments for `audio_settings`.
#[derive(Debug, Default, Deserialize, serde::Serialize, JsonSchema)]
struct AudioSettingsArgs {
    /// Action: `set_output` | `set_backend` | `set_buffer_size` | `set_midi_clock` |
    /// `reset_peaks` | `add_plugin_folder` | `remove_plugin_folder` | `set_config`.
    #[schemars(extend("enum" = reference::names("audio_settings")))]
    action: String,
    /// `set_output`: audio output device name (null/empty = system default); `set_midi_clock`: MIDI out port filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    output: Option<String>,
    /// `set_backend`: `"auto"` | `"pipewire"` | `"jack"` | `"alsa"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    backend: Option<String>,
    /// `set_buffer_size`: 64 | 128 | 256 | 512 | 1024 | 2048.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    frames: Option<u32>,
    /// `set_midi_clock`: enable MIDI beat clock + Start/Stop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    enabled: Option<bool>,
    /// `set_midi_clock`: sync offset in ms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    offset_ms: Option<f64>,
    /// `set_midi_clock`: `"none"` | `"output"` | `"input"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    latency_mode: Option<String>,
    /// `set_midi_clock`: send Song Position Pointer + Continue.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    song_position: Option<bool>,
    /// `set_midi_clock`: enable or unplug `output` port.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    output_enabled: Option<bool>,
    /// `set_midi_clock`: follow external MIDI clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    follow: Option<bool>,
    /// `set_midi_clock`: MIDI in port to follow (`""` clears).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    input: Option<String>,
    /// `add_plugin_folder` / `remove_plugin_folder`: `"clap"` | `"vst3"` | `"lv2"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    format: Option<String>,
    /// `add_plugin_folder` / `remove_plugin_folder`: directory path (full or `~`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    /// `set_config`: nested show mode object (`leave_hold_secs`, `clock_24h`, `show_notes`, `show_rig_meters`, `start_in_show_mode`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    show_mode: Option<Value>,
    /// `set_config`: seconds Esc must be held to leave Show mode (0.25..=5.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    show_leave_hold_secs: Option<f32>,
    /// `set_config`: 24h stage clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    show_clock_24h: Option<bool>,
    /// `set_config`: show song notes / ChordPro in Show mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    show_notes: Option<bool>,
    /// `set_config`: show per-rig meters in Show mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    show_rig_meters: Option<bool>,
    /// `set_config`: launch straight into Show mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    start_in_show_mode: Option<bool>,
    /// `set_config`: autosave open session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    autosave: Option<bool>,
    /// Existing absolute sessions folder. Null restores the default.
    #[serde(default, deserialize_with = "de_present_nullable", skip_serializing_if = "Option::is_none")]
    sessions_dir: Option<Option<String>>,
    /// Existing absolute rack preset folder. Null restores the default.
    #[serde(default, deserialize_with = "de_present_nullable", skip_serializing_if = "Option::is_none")]
    rig_presets_dir: Option<Option<String>>,
    /// Song library. Pass null to use the default directory.
    #[serde(default, deserialize_with = "de_present_nullable", skip_serializing_if = "Option::is_none")]
    songs_dir: Option<Option<String>>,
    /// Existing absolute FX chain folder. Null restores the default.
    #[serde(default, deserialize_with = "de_present_nullable", skip_serializing_if = "Option::is_none")]
    fx_chains_dir: Option<Option<String>>,
    /// Reopen last session on startup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reopen_last_session: Option<bool>,
    /// `set_config`: reopen last rack on startup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reopen_last_rig: Option<bool>,
    /// `set_config`: reduce UI animations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reduce_motion: Option<bool>,
    /// `set_config`: UI scale (1.0..=3.0) or null for Auto.
    #[serde(default, deserialize_with = "de_present_value", skip_serializing_if = "Option::is_none")]
    ui_scale: Option<Value>,
    /// `set_config`: patch cable opacity (0.3..=1.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cable_opacity: Option<f32>,
    /// `set_config`: patch cable tension (0.0..=1.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cable_tension: Option<f32>,
    /// `set_config`: live CPU badges on rack units.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cpu_overlay: Option<bool>,
    /// `set_config`: desktop IME support.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    system_ime: Option<bool>,
    /// `set_config`: out-of-process plugin sandboxing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    plugin_sandbox: Option<bool>,
    /// `set_config`: expose ALSA Midi Through port.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    midi_through: Option<bool>,
    /// `set_config`: object mapping individual MIDI port keys to custom names (or null/empty to clear).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    midi_input_names: Option<Value>,
}

/// Arguments for `audio_doctor` (none required).
#[derive(Debug, Default, Deserialize, JsonSchema)]
struct AudioDoctorArgs {}

/// Arguments for `listen_master` (read-only live Master Out or system output capture).
#[derive(Debug, Default, Deserialize, serde::Serialize, JsonSchema)]
struct ListenMasterArgs {
    /// Capture source: `"master"` (default: kabelsalat's Master Out) or `"system"` (PipeWire/PulseAudio `<sink>.monitor`, all desktop audio).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    /// Optional PipeWire/PulseAudio sink or `.monitor` source name when `source` is `"system"` (defaults to the system default sink).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    device: Option<String>,
    /// Capture duration in seconds (default 4.0, range 0.25..=15.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    seconds: Option<f32>,
    /// Wait until Master Out exceeds `threshold_db` before recording (keeps a 150 ms pre-roll so attacks are not clipped).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    wait_for_signal: Option<bool>,
    /// Maximum seconds to wait when `wait_for_signal` is true (default 8.0, range 0.5..=15.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    wait_secs: Option<f32>,
    /// Trigger threshold in dBFS when `wait_for_signal` is true (default -55.0, range -90.0..=-6.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    threshold_db: Option<f32>,
    /// Returned WAV sample rate in Hz (default 24000, min 8000; clamped to engine rate).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sample_rate: Option<u32>,
    /// Returned WAV channel layout: `"stereo"` (default) or `"mono"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    channels: Option<String>,
    /// Include base64 `audio/wav` AudioContent block (default true; false returns measurements only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    include_audio: Option<bool>,
    /// Save the captured WAV to a rolling temp file (max 5 kept) and return `wav_path` in metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    save_wav: Option<bool>,
}

/// Every starter template id, for the "use …" hints.
fn template_ids() -> String {
    crate::session::Template::ALL.iter().map(|t| t.id()).collect::<Vec<_>>().join(", ")
}

/// Send the active part's rig zones to the engine (#204).
fn send_setlist_zones(st: &mut State) -> Result<(), String> {
    send_cmd(st, Command::SetRigZones { zones: st.setlist.active_zones() })
}

fn capture_headless_session(st: &State, name: &str) -> Result<crate::session::Session, String> {
    let mut s = crate::session::Session::new(name, st.graph.clone());
    let meta = rig_meta(st)?;
    s.rig_devices = meta.iter().map(|m| m.midi_device).collect();
    while s.rig_devices.last() == Some(&None) { s.rig_devices.pop(); }
    s.set_hw_ports(st.hw_ports.clone());
    if meta.len() > 1 || meta.first().is_some_and(|m| !m.name.is_empty()) {
        s.rig_names = meta.into_iter().map(|m| m.name).collect();
    }
    s.rig_types = st.rig_types.clone();
    s.setlist = st.setlist.clone();
    if let Some(gp) = &st.graph_pub {
        if let Ok(g) = gp.lock() {
            s.master_mute = g.master_mute;
            if g.transport.time_sig != crate::transport::TimeSig::FOUR_FOUR {
                s.time_sig = Some(g.transport.time_sig);
            }
            for sp in g.strips.iter() {
                if sp.node != u32::MAX && !sp.mix.is_default() {
                    s.set_strip(crate::session::StripSaved {
                        node: sp.node,
                        pan: sp.mix.pan,
                        mute: sp.mix.mute,
                        solo: sp.mix.solo,
                        bypass: sp.mix.bypass,
                        ..Default::default()
                    });
                }
            }
            let sends: Vec<_> = g.sends.iter().copied().filter(|x| x.bus != NodeId::MAX && !x.is_default()).collect();
            if !sends.is_empty() {
                s.set_sends(sends);
            }
            let routes: Vec<_> = g.out_routes.iter().flatten().copied().collect();
            if !routes.is_empty() {
                s.set_out_routes(routes);
            }
        }
    }
    Ok(s)
}

fn recall_song_clock(st: &mut State) {
    let Some((tempo, meter)) = st.setlist.current().map(|(song, _, _)| (song.bpm, song.time_sig)) else { return };
    if let Some(bpm) = tempo {
        let _ = send_cmd(st, Command::SetBpm { bpm: bpm.clamp(20.0, 300.0) });
    }
    if let Some(sig) = meter {
        let _ = send_cmd(st, Command::SetTimeSignature { num: sig.num, den: sig.den });
    }
}

fn apply_headless_session(st: &mut State, mut s: crate::session::Session) -> Result<usize, String> {
    let (graphs, _) = control::split_rigs(&s.graph);
    let rig_count = graphs.len().max(1);
    if (graphs.len() > 1 || !s.rig_names.is_empty() || !s.rig_devices.is_empty()) && !graphs.is_empty() {
        let rigs: Vec<Rig> = graphs.iter().enumerate().map(|(i, g)| {
            let name = s.rig_names.get(i).filter(|n| !n.trim().is_empty()).cloned()
                .unwrap_or_else(|| format!("Rig {}", control::rig_letter(i)));
            Rig::new(name, g.clone(), s.rig_devices.get(i).copied().flatten())
        }).collect();
        send_cmd(st, Command::LoadRigs { rigs: rigs.clone(), active: 0 })?;
        st.graph = merge_rigs(&rigs);
        let metas: Vec<crate::control::RigMeta> = rigs.iter()
            .map(|r| crate::control::RigMeta { name: r.name.clone(), midi_device: r.midi_device }).collect();
        if let Ok(mut snap) = st.rigs.lock() {
            snap.rigs = metas;
            snap.active = 0;
        }
    } else {
        send_cmd(st, Command::LoadGraph { graph: s.graph.clone() })?;
        st.graph = s.graph.clone();
        if let Ok(mut snap) = st.rigs.lock() {
            snap.rigs.clear();
            snap.active = 0;
        }
    }
    for p in s.params() {
        let _ = send_cmd(st, Command::SetParam { node: p.node, param: p.param, value: p.value });
    }
    let _ = send_cmd(st, Command::SetMasterMute { muted: s.master_mute });
    if let Some(sig) = s.time_sig {
        let _ = send_cmd(st, Command::SetTimeSignature { num: sig.num, den: sig.den });
    }
    for strip in s.strips() {
        let _ = send_cmd(st, Command::SetStripMix {
            node: strip.node, pan: Some(strip.pan), mute: Some(strip.mute), solo: Some(strip.solo),
        });
        let _ = send_cmd(st, Command::SetStripBypass { node: strip.node, bypass: strip.bypass });
    }
    for send in s.sends() {
        let _ = send_cmd(st, Command::SetSend {
            from: send.from, bus: send.bus, level: Some(send.level), pre: Some(send.pre),
        });
    }
    for r in s.out_routes() {
        let _ = send_cmd(st, Command::SetOutRoute { source: r.source, to: Some(r.to) });
    }
    st.hw_ports = s.hw_ports().clone();
    st.rig_types = s.rig_types;
    s.setlist.prune_to_graph(&st.graph);
    st.setlist = s.setlist;
    if st.setlist.has_gates() {
        let _ = send_setlist_zones(st);
        recall_song_clock(st);
    }
    Ok(rig_count)
}

fn setlist_json(st: &State) -> Value {
    let sl = &st.setlist;
    let songs: Vec<Value> = sl.songs.iter().enumerate().map(|(si, s)| {
        let parts: Vec<Value> = s.parts.iter().enumerate().map(|(pi, p)| {
            let rigs: Vec<Value> = p.rigs.iter().map(|r| json!({
                "rig": r.rig,
                "key_lo": r.key_lo,
                "key_hi": r.key_hi,
                "transpose": r.transpose,
                "level": r.level,
                "pan": r.pan,
            })).collect();
            json!({
                "index": pi,
                "name": p.name,
                "at_seconds": p.at_seconds,
                "rigs": rigs,
                "params_count": p.params.len(),
                "plugin_params_count": p.plugin_params.len(),
            })
        }).collect();
        json!({
            "index": si,
            "name": s.name,
            "bpm": s.bpm,
            "time_signature": s.time_sig.map(|t| t.to_json()),
            "backing": s.backing,
            "manual_start": s.manual_start,
            "backing_gain": s.backing_gain,
            "follow_parts": s.follow_parts,
            "stage_layout": s.stage_layout,
            "notes": s.notes,
            "chart_timing": s.chart_timing,
            "sound_variants": s.sound_variants,
            "parts": parts,
        })
    }).collect();
    let active = sl.current().map(|(s, p, pos)| json!({
        "song": pos.song,
        "part": pos.part,
        "song_name": s.name,
        "part_name": p.name,
    }));
    let instances = sl.show_instances(&st.graph).to_json(|r| format!("Rig {}", crate::control::rig_letter(r)));
    json!({
        "songs": songs,
        "active": active,
        "show_controls": headless_show_controls(st),
        "instances": instances,
    })
}

/// Headless MCP knows no hardware devices by live ALSA scan: it resolves
/// indexed bindings and keeps saved port-keyed config rows as offline/port-named.
fn headless_show_controls(st: &State) -> Value {
    let hw: Vec<String> = Vec::new();
    let table = st
        .show_controls_cfg
        .merge_with_session(&st.setlist.controls, &hw, crate::clocksend::midi_port_key);
    let dev_name = |d: u32| format!("hw:{d}");
    let actions: Vec<Value> = crate::show::ShowAction::LEARNED
        .iter()
        .map(|&a| {
            let session_ov = st.setlist.control_of(a);
            let eff = table.iter().flatten().find(|c| c.action == a).copied();
            let saved = st.show_controls_cfg.binding_of(a);
            let ctrl_json = if let Some(c) = eff {
                let mut v = crate::setlist::control_json(c, &dev_name);
                if let Some(m) = v.as_object_mut() {
                    m.insert("connected".into(), json!(true));
                    if session_ov.is_none() {
                        if let Some(port) = saved.and_then(|b| b.device.as_deref()) {
                            m.insert("device_port".into(), json!(port));
                        }
                    }
                }
                Some(v)
            } else if let Some(b) = saved {
                let mut v = crate::setlist::control_json(
                    crate::show::ShowControl {
                        device: b.device_index,
                        channel: b.channel,
                        msg: b.msg,
                        action: a,
                    },
                    &dev_name,
                );
                if let Some(m) = v.as_object_mut() {
                    m.insert("connected".into(), json!(false));
                    if let Some(port) = &b.device {
                        m.insert("device_name".into(), json!(port));
                        m.insert("device_port".into(), json!(port));
                    }
                }
                Some(v)
            } else {
                None
            };
            let scope = if session_ov.is_some() {
                Some("session")
            } else if saved.is_some() {
                Some("global")
            } else {
                None
            };
            json!({
                "action": a.id(),
                "label": a.label(),
                "scope": scope,
                "control": ctrl_json,
            })
        })
        .collect();
    let mut listed: Vec<u32> = st
        .show_controls_cfg
        .program_device_indices
        .iter()
        .copied()
        .chain(st.setlist.program_devices())
        .collect();
    listed.sort_unstable();
    listed.dedup();
    let mut programs: Vec<Value> = listed
        .into_iter()
        .map(|d| {
            json!({
                "device": d,
                "name": dev_name(d),
                "connected": true,
                "on": st.show_controls_cfg.program_selects_index(d) || st.setlist.program_selects_song(d),
            })
        })
        .collect();
    for port in &st.show_controls_cfg.program_devices {
        programs.push(json!({
            "device": Value::Null,
            "device_port": port,
            "name": port,
            "connected": false,
            "on": true,
        }));
    }
    json!({
        "actions": actions,
        "song_of_program": programs,
        "slots": {
            "used": table.iter().flatten().count(),
            "max": crate::show::MAX_SHOW_CONTROLS,
        },
        "session_overrides": !st.setlist.controls.is_empty(),
    })
}

fn headless_config_json(st: &State) -> Value {
    json!({
        "config_path": crate::plugin_dirs::display(&crate::config::config_path()),
        "show_mode": st.show_mode_cfg.to_json(),
        "show_controls": headless_show_controls(st),
        "session": {
            "autosave": st.autosave,
            "sessions_dir": st.sessions_dir,
            "songs_dir": st.songs_dir,
            "rig_presets_dir": st.rig_presets_dir,
            "fx_chains_dir": st.fx_chains_dir,
            "reopen_last_session": st.reopen_last_session,
            "last_session": crate::config::load_last_session(),
            "reopen_last_rig": st.reopen_last_rig,
            "last_rig": crate::config::load_last_rig(),
            "count_in_enabled": st.count_in_enabled,
            "count_in_bars": st.count_in_bars,
        },
        "display": {
            "reduce_motion": st.reduce_motion,
            "ui_scale": st.ui_scale,
            "cable_opacity": st.cable_opacity,
            "cable_tension": st.cable_tension,
            "cpu_overlay": st.cpu_overlay,
            "system_ime": st.system_ime,
        },
        "plugins": {
            "sandbox": crate::config::plugin_sandbox(),
        },
        "midi": {
            "midi_through": crate::config::midi_through(),
            "input_names": st.midi_input_names,
        },
        "audio": {
            "backend": crate::config::load_audio_backend().as_str(),
            "output": crate::config::load_config_str("audio_output"),
            "buffer_frames": crate::config::load_buffer_frames(),
        },
    })
}

fn headless_set_config(st: &mut State, args: &Value) -> Result<Value, String> {
    let obj = args.as_object().ok_or("set_config expects a JSON object")?;
    let mut leave_hold: Option<f32> = None;
    let mut clock_24h: Option<bool> = None;
    let mut show_notes: Option<bool> = None;
    let mut show_rig_meters: Option<bool> = None;
    let mut start_in_show: Option<bool> = None;

    let parse_hold = |v: &Value| -> Result<f32, String> {
        let n = v
            .as_f64()
            .filter(|n| n.is_finite())
            .ok_or("show_leave_hold_secs must be a number (0.25..=5.0)")?;
        let secs = n as f32;
        if !(crate::config::MIN_LEAVE_HOLD_SECS..=crate::config::MAX_LEAVE_HOLD_SECS).contains(&secs) {
            return Err(format!(
                "show_leave_hold_secs must be between {} and {} seconds",
                crate::config::MIN_LEAVE_HOLD_SECS,
                crate::config::MAX_LEAVE_HOLD_SECS
            ));
        }
        Ok(crate::config::clamp_leave_hold_secs(secs))
    };
    let parse_bool = |name: &str, v: &Value| -> Result<bool, String> {
        v.as_bool().ok_or_else(|| format!("{name} must be a boolean"))
    };

    if let Some(sm) = obj.get("show_mode") {
        let sm_obj = sm.as_object().ok_or("show_mode must be an object")?;
        if let Some(v) = sm_obj.get("leave_hold_secs") {
            leave_hold = Some(parse_hold(v)?);
        }
        if let Some(v) = sm_obj.get("clock_24h") {
            clock_24h = Some(parse_bool("show_mode.clock_24h", v)?);
        }
        if let Some(v) = sm_obj.get("show_notes") {
            show_notes = Some(parse_bool("show_mode.show_notes", v)?);
        }
        if let Some(v) = sm_obj.get("show_rig_meters") {
            show_rig_meters = Some(parse_bool("show_mode.show_rig_meters", v)?);
        }
        if let Some(v) = sm_obj.get("start_in_show_mode") {
            start_in_show = Some(parse_bool("show_mode.start_in_show_mode", v)?);
        }
    }
    if let Some(v) = obj.get("show_leave_hold_secs") {
        leave_hold = Some(parse_hold(v)?);
    }
    if let Some(v) = obj.get("show_clock_24h") {
        clock_24h = Some(parse_bool("show_clock_24h", v)?);
    }
    if let Some(v) = obj.get("show_notes") {
        show_notes = Some(parse_bool("show_notes", v)?);
    }
    if let Some(v) = obj.get("show_rig_meters") {
        show_rig_meters = Some(parse_bool("show_rig_meters", v)?);
    }
    if let Some(v) = obj.get("start_in_show_mode") {
        start_in_show = Some(parse_bool("start_in_show_mode", v)?);
    }

    let autosave = obj.get("autosave").map(|v| parse_bool("autosave", v)).transpose()?;
    let reopen_last = obj
        .get("reopen_last_session")
        .map(|v| parse_bool("reopen_last_session", v))
        .transpose()?;
    let reopen_last_rig = obj
        .get("reopen_last_rig")
        .map(|v| parse_bool("reopen_last_rig", v))
        .transpose()?;
    let reduce_motion = obj.get("reduce_motion").map(|v| parse_bool("reduce_motion", v)).transpose()?;
    let ui_scale: Option<Option<f32>> = match obj.get("ui_scale") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(v) => {
            let s = v
                .as_f64()
                .filter(|n| n.is_finite())
                .ok_or("ui_scale must be a number in 1.0..=3.0, 0, or null")? as f32;
            if s == 0.0 {
                Some(None)
            } else if crate::config::valid_ui_scale(s) {
                Some(crate::config::normalize_ui_scale(Some(s)))
            } else {
                return Err("ui_scale must be between 1.0 and 3.0 (or 0 / null for Auto)".into());
            }
        }
    };
    let cable_opacity = match obj.get("cable_opacity") {
        None => None,
        Some(v) => {
            let x = v
                .as_f64()
                .filter(|n| n.is_finite())
                .ok_or("cable_opacity must be between 0.3 and 1.0")? as f32;
            if !(crate::config::MIN_CABLE_OPACITY..=crate::config::MAX_CABLE_OPACITY).contains(&x) {
                return Err("cable_opacity must be between 0.3 and 1.0".into());
            }
            Some(crate::config::clamp_cable_opacity(x))
        }
    };
    let cable_tension = match obj.get("cable_tension") {
        None => None,
        Some(v) => {
            let x = v
                .as_f64()
                .filter(|n| n.is_finite())
                .ok_or("cable_tension must be between 0.0 and 1.0")? as f32;
            if !(crate::config::MIN_CABLE_TENSION..=crate::config::MAX_CABLE_TENSION).contains(&x) {
                return Err("cable_tension must be between 0.0 and 1.0".into());
            }
            Some(crate::config::clamp_cable_tension(x))
        }
    };
    let cpu_overlay = obj.get("cpu_overlay").map(|v| parse_bool("cpu_overlay", v)).transpose()?;
    let system_ime = obj.get("system_ime").map(|v| parse_bool("system_ime", v)).transpose()?;
    let plugin_sandbox = obj
        .get("plugin_sandbox")
        .map(|v| parse_bool("plugin_sandbox", v))
        .transpose()?;
    let midi_through = obj
        .get("midi_through")
        .map(|v| parse_bool("midi_through", v))
        .transpose()?;
    let midi_input_names_patch = match obj.get("midi_input_names") {
        None => None,
        Some(v) => Some(
            v.as_object()
                .ok_or("midi_input_names must be an object mapping port keys to strings or null")?
                .clone(),
        ),
    };

    let mut changed: Vec<&'static str> = Vec::new();
    for (lib, path) in crate::config::libraries::apply(obj)? {
        use crate::config::libraries::Library;
        match lib {
            Library::Sessions => st.sessions_dir = path,
            Library::Songs => st.songs_dir = path,
            Library::Racks => st.rig_presets_dir = path,
            Library::Fx => st.fx_chains_dir = path,
        }
        changed.push(lib.field());
    }
    let mut show_mode_dirty = false;
    if let Some(secs) = leave_hold {
        st.show_mode_cfg.leave_hold_secs = secs;
        show_mode_dirty = true;
        changed.push("show_leave_hold_secs");
    }
    if let Some(b) = clock_24h {
        st.show_mode_cfg.clock_24h = b;
        show_mode_dirty = true;
        changed.push("show_clock_24h");
    }
    if let Some(b) = show_notes {
        st.show_mode_cfg.show_notes = b;
        show_mode_dirty = true;
        changed.push("show_notes");
    }
    if let Some(b) = show_rig_meters {
        st.show_mode_cfg.show_rig_meters = b;
        show_mode_dirty = true;
        changed.push("show_rig_meters");
    }
    if let Some(b) = start_in_show {
        st.show_mode_cfg.start_in_show_mode = b;
        show_mode_dirty = true;
        changed.push("start_in_show_mode");
    }
    if show_mode_dirty {
        let _ = crate::config::save_show_mode(&st.show_mode_cfg);
    }
    if let Some(on) = autosave {
        st.autosave = on;
        let _ = crate::config::save_session_autosave(on);
        changed.push("autosave");
    }
    if let Some(on) = reopen_last {
        st.reopen_last_session = on;
        let _ = crate::config::save_reopen_last_session(on);
        changed.push("reopen_last_session");
    }
    if let Some(on) = reopen_last_rig {
        st.reopen_last_rig = on;
        let _ = crate::config::save_reopen_last_rig(on);
        changed.push("reopen_last_rig");
    }
    if let Some(on) = reduce_motion {
        st.reduce_motion = on;
        let _ = crate::config::save_reduce_motion(on);
        changed.push("reduce_motion");
    }
    if let Some(scale) = ui_scale {
        st.ui_scale = scale;
        let _ = crate::config::save_ui_scale(scale);
        changed.push("ui_scale");
    }
    if let Some(op) = cable_opacity {
        st.cable_opacity = op;
        let _ = crate::config::save_cable_opacity(op);
        changed.push("cable_opacity");
    }
    if let Some(ten) = cable_tension {
        st.cable_tension = ten;
        let _ = crate::config::save_cable_tension(ten);
        changed.push("cable_tension");
    }
    if let Some(on) = cpu_overlay {
        st.cpu_overlay = on;
        let _ = crate::config::save_config_value("ui_cpu_overlay", Value::Bool(on));
        changed.push("cpu_overlay");
    }
    if let Some(on) = system_ime {
        st.system_ime = on;
        let _ = crate::config::save_system_ime(on);
        changed.push("system_ime");
    }
    if let Some(on) = plugin_sandbox {
        let _ = crate::config::save_plugin_sandbox(on);
        changed.push("plugin_sandbox");
    }
    if let Some(on) = midi_through {
        let _ = crate::config::save_midi_through(on);
        changed.push("midi_through");
    }
    if let Some(patch) = midi_input_names_patch {
        let mut next = st.midi_input_names.clone();
        crate::config::apply_midi_input_names_patch(&mut next, &patch)?;
        st.midi_input_names = next;
        let _ = crate::config::save_midi_input_names(&st.midi_input_names);
        changed.push("midi_input_names");
    }

    if changed.is_empty() {
        return Err("give at least one config option to update".into());
    }
    let mut out = headless_config_json(st);
    out["changed"] = json!(changed);
    Ok(out)
}

fn check_headless_sounds(st: &State, groups: &[crate::setlist::SoundGroup], previous: &[crate::setlist::SoundGroup]) -> Result<(), String> {
    let rigs = rig_meta(st)?;
    crate::setlist::check_sound_groups(groups, previous, headless_rig_count(st), |r| {
        rigs.get(r as usize).and_then(|r| r.midi_device)
    })
}

fn apply_setlist_song_headless(st: &mut State, args: &ManageSetlistArgs) -> Result<(), String> {
    use crate::setlist::{Part, PartRig, Song};
    if args.backing_gain.flatten().is_some_and(|gain| !(0.0..=1.0).contains(&gain)) {
        return Err("backing_gain must be 0..1 or null".into());
    }
    if let Some(groups) = &args.sound_variants { check_headless_sounds(st, groups, &[])?; }
    // Validate against the proposed chart before mutating any fields.
    let timing = args.chart_timing.as_ref().map(|input| {
        let current = args.song.and_then(|i| st.setlist.songs.get(i));
        let notes = match &args.notes {
            Some(notes) => notes.as_deref().unwrap_or_default(),
            None => current.map_or("", |s| s.notes.as_str()),
        };
        input.clone().map_or_else(|| Ok(Vec::new()), |input| input.resolve(notes))
    }).transpose()?;
    let parse_sig = |v: &Value| -> Result<crate::transport::TimeSig, String> {
        let num = v.get("numerator").and_then(Value::as_u64).ok_or("time_signature.numerator required")?;
        let den = v.get("denominator").and_then(Value::as_u64).ok_or("time_signature.denominator required")?;
        crate::transport::TimeSig::checked(num, den)
    };
    let parse_parts = |ps: &[SetlistPartArg]| -> Result<Vec<Part>, String> {
        if ps.is_empty() { return Err("a song needs at least one part".into()); }
        let mut out = Vec::with_capacity(ps.len());
        for p in ps {
            let name = p.name.trim();
            if name.is_empty() { return Err("part name cannot be empty".into()); }
            let mut part = Part::new(name, Vec::new());
            part.at_seconds = p.at_seconds;
            if let Some(rigs) = &p.rigs {
                for r in rigs {
                    if (r.rig as usize) >= crate::control::MAX_RIGS {
                        return Err(format!("rig {} is out of range (0..{})", r.rig, crate::control::MAX_RIGS));
                    }
                    if let Some(pan) = r.pan {
                        if !pan.is_finite() || !(-1.0..=1.0).contains(&pan) {
                            return Err(format!("pan must be in -1..=1, got {pan}"));
                        }
                    }
                    let pr = PartRig {
                        rig: r.rig,
                        key_lo: r.key_lo.unwrap_or(0).min(127),
                        key_hi: r.key_hi.unwrap_or(127).min(127),
                        transpose: r.transpose.unwrap_or(0).clamp(-48, 48),
                        level: r.level.unwrap_or(1.0).clamp(0.0, 1.0),
                        pan: r.pan,
                    };
                    part.set_rig(pr);
                }
            }
            out.push(part);
        }
        crate::setlist::check_part_times(&out)?;
        Ok(out)
    };
    let parts = args.parts.as_deref().map(parse_parts).transpose()?;
    if let Some(idx) = args.song {
        if idx >= st.setlist.songs.len() {
            return Err(format!("no song at index {idx} (setlist has {})", st.setlist.songs.len()));
        }
        if args.remove == Some(true) {
            st.setlist.remove_song(idx);
            return Ok(());
        }
        if let Some(name) = &args.name {
            let t = name.trim();
            if t.is_empty() { return Err("song name cannot be empty".into()); }
            st.setlist.songs[idx].name = t.to_string();
        }
        if let Some(bpm_opt) = args.bpm {
            if let Some(b) = bpm_opt {
                if !b.is_finite() || !(20.0..=300.0).contains(&b) { return Err("bpm must be 20..300".into()); }
            }
            st.setlist.songs[idx].bpm = bpm_opt;
        }
        if let Some(sig_opt) = &args.time_signature {
            st.setlist.songs[idx].time_sig = match sig_opt {
                Some(v) => Some(parse_sig(v)?),
                None => None,
            };
        }
        if let Some(parts) = parts {
            st.setlist.replace_parts(idx, parts);
        }
        if let Some(b) = &args.backing {
            st.setlist.songs[idx].backing = crate::setlist::backing_path(b.as_deref())?;
            st.setlist.songs[idx].backing_package = None;
        }
        if let Some(v) = args.manual_start { st.setlist.songs[idx].manual_start = v; }
        if let Some(v) = args.backing_gain { st.setlist.songs[idx].backing_gain = v; }
        if let Some(v) = args.follow_parts { st.setlist.songs[idx].follow_parts = v; }
        if let Some(layout) = args.stage_layout { st.setlist.songs[idx].stage_layout = layout; }
        if let Some(notes) = &args.notes { st.setlist.songs[idx].notes = notes.clone().unwrap_or_default(); }
        if let Some(timing) = timing { st.setlist.songs[idx].chart_timing = timing; }
        if let Some(groups) = &args.sound_variants { st.setlist.songs[idx].sound_variants.clone_from(groups); }
        if let Some(to) = args.move_to {
            if to >= st.setlist.songs.len() {
                return Err(format!("move_to {to} is out of range"));
            }
            st.setlist.move_song(idx, to);
        }
        st.setlist.clamp_active();
        Ok(())
    } else {
        let name = args.name.as_deref().map(str::trim).filter(|s| !s.is_empty())
            .ok_or("name is required when creating a song")?;
        let parts = match parts {
            Some(parts) => parts,
            None => {
                let rigs = st.graph.nodes.iter().map(|n| n.rig as usize + 1).max().unwrap_or(1);
                vec![Part::new("Main", st.setlist.default_part_rig(0, rigs).map(PartRig::new).into_iter().collect())]
            }
        };
        let mut song = Song::new(name, parts);
        if let Some(Some(b)) = args.bpm {
            if !b.is_finite() || !(20.0..=300.0).contains(&b) { return Err("bpm must be 20..300".into()); }
            song.bpm = Some(b);
        }
        if let Some(Some(v)) = &args.time_signature {
            song.time_sig = Some(parse_sig(v)?);
        }
        if let Some(b) = &args.backing {
            song.backing = crate::setlist::backing_path(b.as_deref())?;
        }
        song.manual_start = args.manual_start.unwrap_or(true);
        song.backing_gain = args.backing_gain.flatten();
        song.follow_parts = args.follow_parts.unwrap_or(false);
        if let Some(layout) = args.stage_layout { song.stage_layout = layout; }
        if let Some(notes) = &args.notes { song.notes = notes.clone().unwrap_or_default(); }
        if let Some(timing) = timing { song.chart_timing = timing; }
        if let Some(groups) = &args.sound_variants { song.sound_variants.clone_from(groups); }
        st.setlist.songs.push(song);
        Ok(())
    }
}


// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn ok_json(v: Value) -> Result<CallToolResult, McpError> {
    Ok(CallToolResult::success(vec![ContentBlock::text(v.to_string())]))
}

/// A failure the calling agent should see (isError tool result, not a
/// JSON-RPC protocol error).
fn tool_err(msg: impl Into<String>) -> Result<CallToolResult, McpError> {
    Ok(CallToolResult::error(vec![ContentBlock::text(msg.into())]))
}

/// Current rig metadata (local snapshot, or the live app's over the bridge).
fn rig_meta(st: &State) -> Result<Vec<crate::control::RigMeta>, String> {
    if matches!(st.backend, Backend::Remote) {
        let reply = bridge::request(&json!({"op": "query", "name": "get_rigs"})).map_err(|e| format!("{e:#}"))?;
        let data = reply.get("data").cloned().unwrap_or(Value::Null);
        let snap: crate::control::RigSnapshot = serde_json::from_value(data).map_err(|e| format!("get_rigs: {e}"))?;
        return Ok(snap.rigs);
    }
    Ok(st.rigs.lock().map(|s| s.rigs.clone()).unwrap_or_default())
}

/// Rigs of the headless patch (a single-graph patch is one rig).
fn headless_rig_count(st: &State) -> usize {
    st.graph.nodes.iter().map(|n| n.rig as usize + 1).max().unwrap_or(1)
}

fn headless_active_rig(st: &State) -> usize {
    st.rigs.lock().map(|s| s.active).unwrap_or(0).min(headless_rig_count(st) - 1)
}

/// One headless rig's type (#198): its mark, else what its first
/// instrument node is, as the app classifies it.
fn headless_rig_type(st: &State, rig: usize) -> Value {
    let detected = st.graph.nodes.iter()
        .find(|n| n.rig as usize == rig && (n.kind.is_hosted_voice() || matches!(n.kind, NodeKind::Lv2 { .. })))
        .map(|n| crate::keyboard::classify_instrument(&n.kind, None, Some(crate::control::name_str(&n.name)), &[]));
    let mark = st.rig_types.get(rig).copied().flatten();
    let name = st.rigs.lock().ok().and_then(|s| s.rigs.get(rig).map(|m| m.name.clone())).filter(|n| !n.is_empty())
        .unwrap_or_else(|| format!("Rig {}", control::rig_letter(rig)));
    json!({
        "rig": rig,
        "name": name,
        "type": mark.or(detected).map(|t| t.as_str()),
        "detected": detected.map(|t| t.as_str()),
        "marked": mark.is_some(),
    })
}

/// Headless `get_keyboard_state`: no dock, the rigs' types.
fn headless_keyboard_state(st: &State) -> Value {
    let active = headless_active_rig(st);
    let rigs: Vec<Value> = (0..headless_rig_count(st)).map(|r| headless_rig_type(st, r)).collect();
    let a = &rigs[active];
    let mode = a["type"].as_str().unwrap_or(crate::keyboard::KeyboardType::Synth.as_str());
    let surface = crate::keyboard::KeyboardType::parse(mode)
        .unwrap_or(crate::keyboard::KeyboardType::Synth)
        .surface()
        .as_str();
    json!({
        "open": false,
        "rig": active,
        "auto": !a["marked"].as_bool().unwrap_or(false),
        "marked": a["marked"],
        "surface": surface,
        "mode": mode,
        "detected_mode": a["detected"].as_str().unwrap_or(crate::keyboard::KeyboardType::Synth.as_str()),
        "rigs": rigs,
    })
}

/// A rig list (`{rigs: [...]}`) with each rig's `type` and `type_marked`
/// from a `rigs` list as `get_keyboard_state` gives it.
fn with_rig_types(mut data: Value, types: &[Value]) -> Value {
    if let Some(list) = data.get_mut("rigs").and_then(Value::as_array_mut) {
        for (i, r) in list.iter_mut().enumerate() {
            if let (Some(obj), Some(t)) = (r.as_object_mut(), types.get(i)) {
                obj.insert("type".into(), t["type"].clone());
                obj.insert("type_marked".into(), t["marked"].clone());
            }
        }
    }
    data
}

/// Headless mode hosts only its startup voices (the plugins' main thread
/// serves MCP); the running app hosts one per CLAP unit. Adds the Clap nodes
/// of the current patch that no voice plays to a tool result, so a surplus
/// synth is reported, not just silent.
fn note_silent_claps(st: &State, result: &mut Value) {
    if !matches!(st.backend, Backend::Local(_)) {
        return;
    }
    let Some(hosted) = st.graph_pub.as_ref().and_then(|p| p.lock().ok().map(|g| g.voices.clone())) else { return };
    let voices: Vec<(u64, &str)> = hosted.iter().map(|(id, _)| (*id, control::SURGE_PLUGIN_ID)).collect();
    let silent: Vec<NodeId> = control::bind_voices(&st.graph, &voices)
        .into_iter()
        .filter(|(_, voice)| voice.is_none())
        .map(|(node, _)| node)
        .collect();
    if !silent.is_empty() {
        result["silent_clap_nodes"] = json!(silent);
        result["note"] = json!(format!(
            "headless mcp hosts {} Surge XT voice(s): these Clap nodes have none and stay silent. The running app (kabelsalat mcp --attach) hosts a voice for every CLAP unit.",
            hosted.len()
        ));
    }
}

/// Headless: bring the CC mirror and the engine in line with the profiles
/// picked per device (the app's `sync_instrument_maps`, run on demand here).
fn sync_instruments(st: &mut State, profiles: &[crate::instruments::Profile]) -> Result<(), String> {
    let wanted = {
        let published = st.graph_pub.as_ref().and_then(|p| p.lock().ok());
        let devices = st.device_instruments.iter().filter_map(|(&d, id)| Some((d, profiles.iter().find(|p| &p.id == id)?)));
        // Before the engine's first publication there are no rules to ask.
        crate::instruments::wanted(devices, &st.graph, |src, dest| {
            published.as_ref().filter(|g| !g.rules.is_empty()).map_or(true, |g| {
                g.rules.iter().any(|r| r.source == src && r.dest == dest && !r.cc_only)
            })
        })
    };
    let changes = crate::instruments::changes(&st.instrument_bound, &wanted, |(src, dest, b)| {
        st.cc_maps.get(&(*src, *dest)).and_then(|v| v.iter().find(|m| m.cc == b.cc)).is_some_and(|m| {
            (m.param, m.target, m.scale) == (b.param, b.target, b.scale)
        })
    });
    for ((source, dest, b), on) in changes {
        send_cmd(st, Command::MatrixCcMap { source, dest, cc: b.cc, param: on.then_some(b.param), target: b.target, scale: b.scale })?;
        let entry = st.cc_maps.entry((source, dest)).or_default();
        entry.retain(|m| m.cc != b.cc);
        if on {
            entry.push(crate::matrix::CcMapping { cc: b.cc, param: b.param, target: b.target, scale: b.scale });
        }
        if entry.is_empty() {
            st.cc_maps.remove(&(source, dest));
        }
    }
    st.instrument_bound = wanted;
    Ok(())
}

fn send_cmd(st: &mut State, cmd: Command) -> Result<(), String> {
    match &mut st.backend {
        Backend::Local(bus) => {
            if bus.send(cmd) {
                Ok(())
            } else {
                Err("command bus full — try again".into())
            }
        }
        Backend::Remote => {
            let reply = bridge::request(&json!({"op": "cmd", "cmd": cmd}))
                .map_err(|e| format!("{e:#}"))?;
            if reply.get("ok").and_then(Value::as_bool) == Some(true) {
                Ok(())
            } else {
                Err(reply
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("bridge rejected the command")
                    .to_string())
            }
        }
    }
}

/// Attach mode: pull the LIVE graph from the GUI app so queries and
/// validation see what the user sees (the user may have re-patched since our
/// last call). No-op for the headless backend, which owns its model.
fn refresh_remote(st: &mut State) -> Result<(), String> {
    if !matches!(st.backend, Backend::Remote) {
        return Ok(());
    }
    let reply = bridge::request(&json!({"op": "query", "name": "get_graph"}))
        .map_err(|e| format!("{e:#}"))?;
    if reply.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(reply
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("bridge query failed")
            .to_string());
    }
    let data = reply.get("data").cloned().unwrap_or(Value::Null);
    st.graph = serde_json::from_value(data).map_err(|e| format!("bad graph from bridge: {e}"))?;
    Ok(())
}

fn dsp_kind_str(k: &DspKind) -> &'static str {
    match k {
        DspKind::Gain => "gain",
        DspKind::Pan => "pan",
        DspKind::Eq3 => "eq3",
        DspKind::Filter => "filter",
        DspKind::Limiter => "limiter",
        DspKind::Saturation => "saturation",
        DspKind::Delay => "delay",
        DspKind::Reverb => "reverb",
        DspKind::Metronome => "metronome",
        DspKind::Bus => "bus",
        DspKind::Crossfade => "crossfade",
        DspKind::Split => "split",
    }
}

fn parse_dsp_kind(s: &str) -> Result<DspKind, String> {
    match s.to_ascii_lowercase().as_str() {
        "gain" => Ok(DspKind::Gain),
        "pan" => Ok(DspKind::Pan),
        "eq3" => Ok(DspKind::Eq3),
        "filter" => Ok(DspKind::Filter),
        "limiter" => Ok(DspKind::Limiter),
        "saturation" => Ok(DspKind::Saturation),
        "delay" => Ok(DspKind::Delay),
        "reverb" => Ok(DspKind::Reverb),
        "metronome" => Ok(DspKind::Metronome),
        "bus" => Ok(DspKind::Bus),
        "crossfade" | "crossfader" | "ab" | "switch" => Ok(DspKind::Crossfade),
        "split" | "splitter" => Ok(DspKind::Split),
        other => Err(format!("unknown dsp kind '{other}'")),
    }
}

fn parse_node_kind(args: &PatchArgs) -> Result<NodeKind, String> {
    let kind_str = args
        .kind
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "patch(action='add_node') needs 'kind'".to_string())?;
    match kind_str.to_ascii_lowercase().as_str() {
        "keys" => Ok(NodeKind::Keys),
        "clap" => Ok(NodeKind::Clap {
            plugin_id: crate::control::ClapId::new(args.plugin_id.as_deref().unwrap_or(SURGE_ID)),
        }),
        "vst3" => {
            let raw = args
                .cid
                .as_deref()
                .or(args.plugin_id.as_deref())
                .ok_or_else(|| "kind 'vst3' requires the 'cid' field".to_string())?;
            let cid = crate::vst3::strip_vst3_key(raw).unwrap_or(raw);
            Ok(NodeKind::Vst3 {
                plugin_id: crate::control::ClapId::new(&cid.to_ascii_uppercase()),
            })
        }
        "dsp" => {
            let dsp = args
                .dsp
                .as_deref()
                .ok_or_else(|| "kind 'dsp' requires the 'dsp' field".to_string())?;
            Ok(NodeKind::Dsp(parse_dsp_kind(dsp)?))
        }
        "system_audio" => Ok(NodeKind::SystemAudio),
        // The arpeggiator / chord unit (issue #90): inserted between the
        // rig's Keys and its synth(s) when wired.
        "arp" | "arpeggiator" => Ok(NodeKind::Arp),
        "audio_in" => Ok(NodeKind::AudioIn {
            device: args.device.clone().filter(|d| !d.is_empty()),
            channels: parse_audio_ch(args.channels.as_deref()),
        }),
        "master_out" => Ok(NodeKind::MasterOut),
        "midi_fx" | "midi-fx" => Ok(NodeKind::MidiFx {
            plugin: crate::control::MidiFxPlugin::from_args(
                args.uri.as_deref(), args.plugin_id.as_deref(), args.semis.unwrap_or(0) as i64,
            )?,
        }),
        "lv2" => {
            let uri = args
                .uri
                .as_deref()
                .ok_or_else(|| "kind 'lv2' requires the 'uri' field".to_string())?;
            Ok(NodeKind::Lv2 { uri: crate::control::Lv2Uri::new(uri) })
        }
        other => Err(format!("unknown node kind '{other}'")),
    }
}

/// Parse an AudioIn channel selector: "in_1"/"l"/"1" → MonoL, "in_2"/"r"/"2"
/// → MonoR, "st"/"stereo" → Stereo.
fn parse_audio_ch(s: Option<&str>) -> crate::control::AudioInChannel {
    match s.unwrap_or("in_1").to_ascii_lowercase().as_str() {
        "r" | "2" | "right" | "in_2" | "in2" | "mono_r" | "monor" => crate::control::AudioInChannel::MonoR,
        "st" | "s" | "stereo" | "12" => crate::control::AudioInChannel::Stereo,
        _ => crate::control::AudioInChannel::MonoL,
    }
}

/// Machine-readable channel tag for `get_graph` / `set_audio_in` output.
fn ch_kind_str(c: crate::control::AudioInChannel) -> &'static str {
    match c {
        crate::control::AudioInChannel::MonoL => "in_1",
        crate::control::AudioInChannel::MonoR => "in_2",
        crate::control::AudioInChannel::Stereo => "stereo",
    }
}

fn parse_port_kind(s: Option<&str>) -> Result<PortKind, String> {
    match s.unwrap_or("audio").to_ascii_lowercase().as_str() {
        "midi" => Ok(PortKind::Midi),
        "audio" => Ok(PortKind::Audio),
        other => Err(format!("unknown cable kind '{other}' (use midi|audio)")),
    }
}

fn parse_source(s: Option<&str>) -> Result<SourceId, String> {
    let s = s.unwrap_or("keys").to_ascii_lowercase();
    let (tag, arg) = match s.split_once(':') {
        Some((t, a)) => (t, Some(a)),
        None => (s.as_str(), None),
    };
    let port = || -> Result<u32, String> {
        arg.ok_or_else(|| format!("source '{tag}' needs ':<port>'"))?
            .parse()
            .map_err(|_| format!("invalid port in source '{s}'"))
    };
    match tag {
        "keys" => Ok(SourceId::Keys),
        // Legacy spelling: laptop typing IS the keyboard source now.
        "laptop" | "laptop_keys" | "keyboard" => Ok(SourceId::Keys),
        "hardware" => Ok(SourceId::Hardware(port()?)),
        "virtual" => Ok(SourceId::Virtual(port()?)),
        "file_player" => Ok(SourceId::FilePlayer(port()?)),
        other => Err(format!("unknown source '{other}'")),
    }
}

/// Only ask for catalogs allowed by this filter. Tests supply in-memory
/// catalogs so no installed plugins are scanned on the test thread.
pub(crate) fn append_headless_plugin_details(
    matches: &mut Vec<Value>,
    format: &str,
    words: &[&str],
    list_clap: impl FnOnce() -> Vec<crate::host::ClapPluginInfo>,
    list_lv2: impl FnOnce() -> Vec<crate::lv2::Lv2PluginInfo>,
) {
    if matches!(format, "all" | "clap") {
        append_clap_plugin_details(matches, &list_clap(), words, |_, _| {});
    }
    if matches!(format, "all" | "lv2") {
        append_lv2_plugin_details(matches, &list_lv2(), words, |uri| Some(crate::lv2::control_infos_blocking(uri)));
    }
}

/// Searching the scanned descriptor never opens the plugin. The UI can add
/// module counts from an existing voice.
pub(crate) fn append_clap_plugin_details(
    matches: &mut Vec<Value>,
    plugins: &[crate::host::ClapPluginInfo],
    words: &[&str],
    mut add_live_details: impl FnMut(&str, &mut Value),
) {
    for p in plugins {
        if matches.len() >= 12 { break; }
        let hay = format!("{} {} {} {}", p.id, p.name, p.vendor, p.features.join(" ")).to_lowercase();
        if !words.iter().all(|w| hay.contains(w)) { continue; }
        let mut entry = json!({
            "format": "clap", "plugin_id": p.id, "name": p.name, "vendor": p.vendor,
            "features": p.features, "is_instrument": crate::plugins::clap_is_instrument(p),
            "is_effect": crate::plugins::clap_is_audio_insert(p),
            "is_midi_fx": crate::host::is_note_effect(p),
        });
        add_live_details(&p.id, &mut entry);
        matches.push(entry);
    }
}

/// Installed LV2 matches for inspect(plugin_details). A pending UI lookup still
/// returns the catalog entry. Only the headless caller can wait for controls.
pub(crate) fn append_lv2_plugin_details(
    matches: &mut Vec<Value>,
    plugins: &[crate::lv2::Lv2PluginInfo],
    words: &[&str],
    controls: impl Fn(&str) -> Option<Vec<crate::lv2::Lv2ControlInfo>>,
) {
    for p in plugins {
        if matches.len() >= 16 { break; }
        let hay = format!("{} {} {} {}", p.uri, p.name, p.author, p.lv2_class).to_lowercase();
        if !words.iter().all(|w| hay.contains(w)) { continue; }
        let mut entry = json!({
            "format": "lv2", "uri": p.uri, "name": p.name, "author": p.author,
            "lv2_class": p.lv2_class, "is_instrument": p.is_instrument,
            "is_midi_fx": p.is_midi_fx, "num_ports": p.num_ports,
        });
        if let Some(infos) = controls(&p.uri) {
            entry["param_count"] = json!(infos.len());
            entry["params"] = Value::Array(infos.iter().take(40).map(|i| json!({
                "id": i.index as u32, "symbol": i.symbol, "name": i.name,
                "min": i.min, "max": i.max, "default": i.default,
                "unit": i.unit, "toggled": i.toggled, "integer": i.integer,
                "logarithmic": i.logarithmic,
                "options": i.scale_points.iter().map(|sp| json!({
                    "value": sp.value, "label": sp.label,
                })).collect::<Vec<_>>(),
            })).collect());
        }
        matches.push(entry);
    }
}

/// Agent-friendly view of the graph (names as strings, kinds as tags).
fn graph_json(g: &Graph) -> Value {
    let nodes: Vec<Value> = g
        .nodes
        .iter()
        .map(|n| {
            let kind = match &n.kind {
                NodeKind::Keys => json!({"type": "keys"}),
                NodeKind::Clap { plugin_id } => {
                    json!({"type": "clap", "plugin_id": plugin_id.as_str()})
                }
                NodeKind::Vst3 { plugin_id } => {
                    json!({"type": "vst3", "cid": plugin_id.as_str(), "plugin_id": plugin_id.as_str()})
                }
                NodeKind::Dsp(k) => json!({"type": "dsp", "dsp": dsp_kind_str(k)}),
                NodeKind::Lv2 { uri } => json!({"type": "lv2", "uri": uri.as_str()}),
                NodeKind::SystemAudio => json!({"type": "system_audio"}),
                NodeKind::AudioIn { device, channels } => json!({
                    "type": "audio_in",
                    "device": device,
                    "channels": ch_kind_str(*channels),
                }),
                NodeKind::Arp => json!({"type": "arp"}),
                NodeKind::MasterOut => json!({"type": "master_out"}),
                NodeKind::MidiFx { plugin } => match plugin {
                    crate::control::MidiFxPlugin::Clap { plugin_id } => {
                        json!({"type": "midi_fx", "plugin": "clap", "plugin_id": plugin_id.as_str()})
                    }
                    crate::control::MidiFxPlugin::Lv2 { uri } => {
                        json!({"type": "midi_fx", "plugin": "lv2", "uri": uri.as_str()})
                    }
                    crate::control::MidiFxPlugin::Builtin { semis } => {
                        json!({"type": "midi_fx", "plugin": "builtin", "semis": semis})
                    }
                },
            };
            // `transport`: the node has its own Play/Stop (set_node_playing);
            // `playing`: its current state (always false without transport).
            json!({
                "id": n.id,
                "name": name_str(&n.name),
                "kind": kind,
                "transport": n.kind.supports_transport(),
                "playing": n.playing,
                // Keys only: split point (null = unsplit, one MIDI OUT on
                // port 0); when set, port 0 = LOW (< point), port 1 = HIGH.
                "split": n.split,
                // Keys only: key + scale its notes snap to (null = no snap).
                "scale": n.scale.map(|c| json!({"key": c.key, "scale": c.scale})),
            })
        })
        .collect();
    let edges: Vec<Value> = g
        .edges
        .iter()
        .map(|e| {
            json!({
                "id": e.id,
                "from": {"node": e.from.node, "port": e.from.port},
                "to": {"node": e.to.node, "port": e.to.port},
                "kind": match e.kind { PortKind::Midi => "midi", PortKind::Audio => "audio" },
            })
        })
        .collect();
    json!({"nodes": nodes, "edges": edges})
}

/// Mirrors `Graph::connect_with_id` validation without mutating, so the
/// command is only sent (and the model only changed) when it will stick.
fn validate_connect(g: &Graph, id: EdgeId, from: PortRef, to: PortRef) -> Result<(), String> {
    if from.node == to.node {
        return Err("self-connections are rejected".into());
    }
    if g.node(from.node).is_none() {
        return Err(format!("node {} does not exist", from.node));
    }
    if g.node(to.node).is_none() {
        return Err(format!("node {} does not exist", to.node));
    }
    if g.edges.iter().any(|e| e.id == id) {
        return Err(format!("edge id {id} already in use"));
    }
    if g.edges.iter().any(|e| e.from == from && e.to == to) {
        return Err("these endpoints are already connected".into());
    }
    Ok(())
}

/// Accept agent-friendly rig graphs: plain-string names/plugin ids are
/// converted to the control plane's inline byte arrays, missing names
/// default to empty, and the id counters are filled in from the highest
/// ids. The raw serde shape (byte arrays + explicit counters) passes through
/// unchanged, so bridge-style graphs work too.
fn normalize_rig_graph(v: &mut Value) -> Result<(), String> {
    let obj = v.as_object_mut().ok_or("rig graph must be a JSON object")?;
    let mut max_node = 0u32;
    let mut max_edge = 0u32;
    if let Some(nodes) = obj.get_mut("nodes").and_then(Value::as_array_mut) {
        for n in nodes {
            let no = n.as_object_mut().ok_or("each node must be a JSON object")?;
            match no.get("name") {
                Some(Value::String(s)) => {
                    no.insert("name".into(), json!(name_bytes(s)));
                }
                None => {
                    no.insert("name".into(), json!(name_bytes("")));
                }
                _ => {} // already inline bytes
            }
            let pid = no.get("kind")
                .and_then(|k| k.pointer("/Clap/plugin_id"))
                .and_then(Value::as_str)
                .map(|s| s.to_string());
            if let Some(pid) = pid {
                no["kind"]["Clap"]["plugin_id"] = json!(name_bytes(&pid));
            }
            if let Some(id) = no.get("id").and_then(Value::as_u64) {
                max_node = max_node.max(id as u32 + 1);
            }
        }
    }
    if let Some(edges) = obj.get("edges").and_then(Value::as_array) {
        for e in edges {
            if let Some(id) = e.get("id").and_then(Value::as_u64) {
                max_edge = max_edge.max(id as u32 + 1);
            }
        }
    }
    let nn = obj.get("next_node").and_then(Value::as_u64).unwrap_or(0) as u32;
    obj.insert("next_node".into(), json!(nn.max(max_node)));
    let ne = obj.get("next_edge").and_then(Value::as_u64).unwrap_or(0) as u32;
    obj.insert("next_edge".into(), json!(ne.max(max_edge)));
    Ok(())
}

// ---------------------------------------------------------------------------
// Tools — 1:1 with the control plane
// ---------------------------------------------------------------------------

impl McpServer {
    /// Shared add/delete rig path: split the live patch per rig, edit the
    /// list, send ONE LoadRigs (the UI adopts it via GraphPub sync).
    fn edit_rigs(&self, delete: Option<usize>, name: Option<String>) -> Result<CallToolResult, McpError> {
        let mut st = self.state.lock().unwrap();
        if let Err(e) = refresh_remote(&mut st) {
            return tool_err(e);
        }
        let meta = match rig_meta(&st) { Ok(m) => m, Err(e) => return tool_err(e) };
        let (graphs, _) = control::split_rigs(&st.graph);
        let mut rigs: Vec<Rig> = graphs.into_iter().enumerate().map(|(i, g)| {
            let m = meta.get(i);
            let name = m.map(|m| m.name.clone()).filter(|n| !n.is_empty())
                .unwrap_or_else(|| format!("Rig {}", control::rig_letter(i)));
            Rig::new(name, g, m.and_then(|m| m.midi_device))
        }).collect();
        let active = match delete {
            Some(r) => {
                if rigs.len() <= 1 { return tool_err("the last rig cannot be deleted"); }
                if r >= rigs.len() { return tool_err(format!("no rig {r}: there are {}", rigs.len())); }
                rigs.remove(r);
                // Marks follow their rig (#198).
                if r < st.rig_types.len() { st.rig_types.remove(r); }
                0
            }
            None => {
                if rigs.len() >= control::MAX_RIGS { return tool_err(format!("at most {} rigs", control::MAX_RIGS)); }
                let used: Vec<String> = rigs.iter().map(|r| r.name.clone()).collect();
                let name = name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| {
                    (0..control::MAX_RIGS).map(|i| format!("Rig {}", control::rig_letter(i))).find(|n| !used.contains(n)).unwrap_or_else(|| "Rig".into())
                });
                rigs.push(Rig::new(name, control::standard_rig_graph(true), None));
                rigs.len() - 1
            }
        };
        if let Err(e) = send_cmd(&mut st, Command::LoadRigs { rigs: rigs.clone(), active }) {
            return tool_err(e);
        }
        st.graph = merge_rigs(&rigs);
        let metas: Vec<crate::control::RigMeta> = rigs.iter()
            .map(|r| crate::control::RigMeta { name: r.name.clone(), midi_device: r.midi_device }).collect();
        if matches!(st.backend, Backend::Local(_)) {
            if let Ok(mut s) = st.rigs.lock() { s.rigs = metas.clone(); s.active = active; }
        }
        let mut result = json!({"rigs": metas, "active": active});
        note_silent_claps(&st, &mut result);
        ok_json(result)
    }
}

impl McpServer {
    /// The current patch: all nodes and cables.
    fn get_graph(&self) -> Result<CallToolResult, McpError> {
        let mut st = self.state.lock().unwrap();
        if let Err(e) = refresh_remote(&mut st) {
            return tool_err(e);
        }
        ok_json(graph_json(&st.graph))
    }

    /// Engine status snapshot.
    fn get_status(&self) -> Result<CallToolResult, McpError> {
        let st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            // The app reports its own live status (peak, rate, counts).
            let reply = match bridge::request(&json!({"op": "query", "name": "get_status"})) {
                Ok(r) => r,
                Err(e) => return tool_err(format!("{e:#}")),
            };
            if reply.get("ok").and_then(Value::as_bool) != Some(true) {
                return tool_err(
                    reply.get("error").and_then(Value::as_str).unwrap_or("bridge query failed"),
                );
            }
            return ok_json(reply.get("data").cloned().unwrap_or(Value::Null));
        }
        let level = f32::from_bits(st.level.load(Ordering::Relaxed));
        let (rig_count, active_rig) = match st.rigs.lock() {
            Ok(s) => (s.rigs.len(), s.active),
            Err(_) => (0, 0),
        };
        let (tp, player, master_mute) = st
            .graph_pub
            .as_ref()
            .and_then(|p| p.lock().ok())
            .map(|g| (Some(g.transport), g.player, g.master_mute))
            .unwrap_or_default();
        let (playing, counting_in, count_in_beat, count_in_enabled, count_in_bars, bpm) = match tp {
            Some(t) => (t.playing, t.counting_in, t.count_in_beat, t.count_in_enabled, t.count_in_bars, t.bpm),
            None => (st.playing, false, 0, st.count_in_enabled, st.count_in_bars, 96.0),
        };
        let time_sig = tp.map_or(crate::transport::TimeSig::FOUR_FOUR, |t| t.time_sig);
        let counters = crate::engine_info::EngineCounters::load();
        ok_json(json!({
            "nodes": st.graph.nodes.len(),
            "edges": st.graph.edges.len(),
            "sample_rate": st.sample_rate,
            "audio_live": st.audio_live,
            "output_level": level,
            "transport_playing": playing,
            "player": player,
            "counting_in": counting_in,
            "count_in_beat": count_in_beat,
            "count_in_enabled": count_in_enabled,
            "count_in_bars": count_in_bars,
            "time_signature": time_sig.to_json(),
            "bpm": bpm,
            "buffer_frames": counters.buffer_frames(),
            "buffer_latency_ms": counters.buffer_frames() as f64 / st.sample_rate * 1000.0,
            "xruns": counters.xruns,
            "midi_latency_ms": counters.midi_latency_us as f64 / 1000.0,
            "rigs": rig_count,
            "active_rig": active_rig,
            "master_mute": master_mute,
        }))
    }

    /// The engine's load and audio session (the app's Engine Info panel).
    fn get_engine_info(&self) -> Result<CallToolResult, McpError> {
        let st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            return Self::ui_bridge_tool("inspect", json!({"what": "engine_info"}));
        }
        let inputs = st.graph.nodes.iter()
            .map(|n| match &n.kind { NodeKind::AudioIn { channels, .. } => channels.count(), _ => 0 })
            .sum();
        let stats = crate::engine_info::EngineStats::build(
            crate::engine_info::EngineCounters::load(),
            st.node_times.as_deref(),
            inputs,
            |node| st.graph.node(node).map(|n| crate::ui::sentence_case(name_str(&n.name))),
        );
        ok_json(serde_json::to_value(stats).unwrap_or(Value::Null))
    }

    fn reset_engine_peaks(&self) -> Result<CallToolResult, McpError> {
        let st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            return Self::ui_bridge_tool("audio_settings", json!({"action": "reset_peaks"}));
        }
        crate::engine_info::reset_counter_peaks();
        if let Some(t) = &st.node_times { t.reset_peaks(); }
        ok_json(json!("reset: worst render time, late blocks, xruns and each unit's maximum start again from now"))
    }

    fn get_keyboard_state(&self) -> Result<CallToolResult, McpError> {
        let st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            return Self::ui_bridge_tool("inspect", json!({"what": "keyboard"}));
        }
        ok_json(headless_keyboard_state(&st))
    }

    fn set_keyboard_mode(
        &self,
        mode: Option<String>,
        rig_arg: Option<usize>,
        open: Option<bool>,
        scale_fold: Option<bool>,
        synth_drag: Option<String>,
    ) -> Result<CallToolResult, McpError> {
        let parsed_mode = match mode.as_deref() {
            Some(s) => match crate::keyboard::KeyboardMode::parse(s) {
                Some(m) => Some(m),
                None => return tool_err(format!("unknown keyboard mode '{s}' (use {})", crate::keyboard::KeyboardMode::CHOICES)),
            },
            None => None,
        };
        if let Some(d) = synth_drag.as_deref() {
            if crate::keyboard::SynthDragMode::parse(d).is_none() {
                return tool_err(format!("unknown synth_drag '{d}' (use gliss or slide)"));
            }
        }
        let mut st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            return Self::ui_bridge_tool("play_notes", json!({
                "action": "set_keyboard_mode",
                "mode": mode,
                "rig": rig_arg,
                "open": open,
                "scale_fold": scale_fold,
                "synth_drag": synth_drag,
            }));
        }
        let n = headless_rig_count(&st);
        let rig = match rig_arg {
            Some(r) if r >= n => return tool_err(format!("no rig {r}: rig is 0-based and there are {n} (0..{})", n - 1)),
            Some(r) => r,
            None => headless_active_rig(&st),
        };
        if let Some(m) = parsed_mode {
            if st.rig_types.len() <= rig { st.rig_types.resize(rig + 1, None); }
            st.rig_types[rig] = m.pinned();
            while st.rig_types.last() == Some(&None) { st.rig_types.pop(); }
        }
        ok_json(headless_keyboard_state(&st))
    }

    /// Add a node to the patch.
    fn add_node(&self, args: &PatchArgs) -> Result<CallToolResult, McpError> {
        let kind = match parse_node_kind(args) {
            Ok(k) => k,
            Err(e) => return tool_err(e),
        };
        let label = args.name.clone().unwrap_or_else(|| match &kind {
            NodeKind::Keys => "KEYS".into(),
            NodeKind::Clap { .. } => "CLAP".into(),
            NodeKind::Vst3 { .. } => "VST3".into(),
            NodeKind::Dsp(k) => dsp_kind_str(k).to_ascii_uppercase(),
            NodeKind::AudioIn { .. } => "AUDIO IN".into(),
            NodeKind::Lv2 { uri } => uri
                .as_str()
                .rsplit(['/', '#'])
                .next()
                .unwrap_or("LV2")
                .to_ascii_uppercase(),
            NodeKind::SystemAudio => "SYSTEM AUDIO".into(),
            NodeKind::Arp => "ARP".into(),
            NodeKind::MasterOut => "MASTER OUT".into(),
            NodeKind::MidiFx { plugin } => match plugin {
                crate::control::MidiFxPlugin::Builtin { .. } => "TRANSPOSE".into(),
                crate::control::MidiFxPlugin::Clap { plugin_id } => plugin_id.as_str().to_ascii_uppercase(),
                crate::control::MidiFxPlugin::Lv2 { uri } => {
                    uri.as_str().rsplit(['/', '#']).next().unwrap_or("MIDI FX").to_ascii_uppercase()
                }
            },
        });
        let name = name_bytes(&label);
        let mut st = self.state.lock().unwrap();
        if let Err(e) = refresh_remote(&mut st) {
            return tool_err(e);
        }
        // Send first, then mirror into the local model: both id counters
        // advance exactly once per accepted command and stay in sync.
        let rig = match args.rig {
            Some(r) => match u8::try_from(r) {
                Ok(v) => v,
                Err(_) => return tool_err(format!("rig {r} out of range")),
            },
            None => 0,
        };
        let wire = match &kind {
            NodeKind::Clap { plugin_id } => {
                !crate::plugins::clap_id_is_effect(plugin_id.as_str(), &crate::host::list_clap_plugins())
            }
            NodeKind::Vst3 { plugin_id } => {
                !crate::plugins::vst3_id_is_effect(plugin_id.as_str(), &crate::vst3::list_vst3_plugins())
            }
            NodeKind::Lv2 { uri } => {
                let lv2 = crate::lv2::discover();
                let Some(p) = lv2.iter().find(|p| p.uri == uri.as_str()) else {
                    let installed: Vec<String> = lv2.iter().filter(|p| p.is_instrument).map(|p| format!("{} = {}", p.name, p.uri)).collect();
                    return tool_err(format!("'{}' is not an installed LV2 plugin. Installed LV2 instruments: {}", uri.as_str(), installed.join(", ")));
                };
                p.is_instrument
            }
            // An arp and a MIDI strip are inserted between the rig's Keys and
            // its synth(s) like an instrument is wired into its rig.
            NodeKind::Arp | NodeKind::MidiFx { .. } => true,
            // An aux bus comes wired to its rig's master (see add_bus).
            NodeKind::Dsp(DspKind::Bus) => true,
            _ => false,
        };
        if let Err(e) = send_cmd(&mut st, Command::AddNode { kind: kind.clone(), name, rig, wire }) {
            return tool_err(e);
        }
        let id = st.graph.add_node(kind, name);
        st.graph.set_rig(id, rig);
        let before = st.graph.edges.len();
        if wire {
            match st.graph.node(id).map(|n| n.kind.clone()) {
                Some(NodeKind::Arp) => {
                    let _ = st.graph.wire_arp(id);
                }
                Some(NodeKind::MidiFx { .. }) => {
                    st.graph.wire_midi_fx(id);
                }
                Some(NodeKind::Dsp(DspKind::Bus)) => {
                    st.graph.wire_bus(id);
                }
                _ => {
                    let _ = st.graph.wire_instrument(id);
                }
            }
        }
        let cables: Vec<u32> = st.graph.edges[before..].iter().map(|e| e.id).collect();
        let mut result = json!({"id": id, "name": name_str(&name), "cables": cables});
        note_silent_claps(&st, &mut result);
        ok_json(result)
    }

    /// Remove a node and its cables.
    fn remove_node(&self, node: NodeId) -> Result<CallToolResult, McpError> {
        let mut st = self.state.lock().unwrap();
        if let Err(e) = refresh_remote(&mut st) {
            return tool_err(e);
        }
        if st.graph.node(node).is_none() {
            return tool_err(format!("node {node} does not exist"));
        }
        if let Err(e) = send_cmd(&mut st, Command::RemoveNode(node)) {
            return tool_err(e);
        }
        st.graph.remove_node(node);
        ok_json(json!({"removed": node}))
    }

    /// Connect two ports with a cable.
    fn connect(
        &self,
        from_node: NodeId,
        to_node: NodeId,
        from_port: Option<u8>,
        to_port: Option<u8>,
        kind_arg: Option<String>,
    ) -> Result<CallToolResult, McpError> {
        let kind = match parse_port_kind(kind_arg.as_deref()) {
            Ok(k) => k,
            Err(e) => return tool_err(e),
        };
        let from = PortRef { node: from_node, port: from_port.unwrap_or(0) };
        let to = PortRef { node: to_node, port: to_port.unwrap_or(0) };
        let mut st = self.state.lock().unwrap();
        if let Err(e) = refresh_remote(&mut st) {
            return tool_err(e);
        }
        let id = st.graph.edges.iter().map(|e| e.id).max().unwrap_or(0) + 1;
        if let Err(e) = validate_connect(&st.graph, id, from, to) {
            return tool_err(e);
        }
        if let Err(e) = send_cmd(&mut st, Command::Connect { id, from, to, kind }) {
            return tool_err(e);
        }
        st.graph.connect_with_id(id, from, to, kind);
        ok_json(json!({"id": id, "from": {"node": from.node, "port": from.port}, "to": {"node": to.node, "port": to.port}}))
    }

    /// Unplug a cable.
    fn disconnect(&self, edge: EdgeId) -> Result<CallToolResult, McpError> {
        let mut st = self.state.lock().unwrap();
        if let Err(e) = send_cmd(&mut st, Command::Disconnect(edge)) {
            return tool_err(e);
        }
        st.graph.disconnect(edge);
        ok_json(json!({"disconnected": edge}))
    }

    /// Directly edit an internal synth/FX parameter or rack knob.
    fn set_param(&self, args: &PatchArgs) -> Result<CallToolResult, McpError> {
        let Some(node_id) = args.node else {
            return tool_err("patch(action='set_param') needs 'node'");
        };
        let remote = {
            let st = self.state.lock().unwrap();
            matches!(st.backend, Backend::Remote)
        };
        if remote {
            let mut payload = json!({ "action": "set_param", "node": node_id });
            if let Some(p) = args.param { payload["param"] = json!(p); }
            if let Some(n) = &args.name { payload["name"] = json!(n); }
            if let Some(m) = &args.module { payload["module"] = json!(m); }
            if let Some(v) = args.value { payload["value"] = json!(v); }
            if let Some(n) = args.normalized { payload["normalized"] = json!(n); }
            if let Some(t) = &args.text { payload["text"] = json!(t); }
            if let Some(t) = &args.target { payload["target"] = json!(t); }
            return Self::ui_bridge_tool("patch", payload);
        }
        let mut st = self.state.lock().unwrap();
        let Some(node) = st.graph.node(node_id).cloned() else {
            return tool_err(format!("node {node_id} does not exist"));
        };
        let name_q = args.name.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let text_q = args.text.as_deref().map(str::trim).filter(|s| !s.is_empty());
        if args.param.is_none() && name_q.is_none() {
            return tool_err("set_param needs 'param' (id) or 'name'");
        }
        if args.value.is_none() && args.normalized.is_none() && text_q.is_none() {
            return tool_err("set_param needs 'text', 'value', or 'normalized'");
        }
        if let Some(v) = args.value {
            if !v.is_finite() { return tool_err("'value' must be finite"); }
        }
        if let Some(n) = args.normalized {
            if !n.is_finite() { return tool_err("'normalized' must be finite"); }
        }
        if let Some(t) = args.target.as_deref() {
            match crate::matrix::CcTarget::parse(Some(t)) {
                Ok(crate::matrix::CcTarget::Mix) => return tool_err("set_param does not edit mixer strips — use mix(action='set_rig_mix'|'set_strip_mix')"),
                Ok(crate::matrix::CcTarget::MidiCc | crate::matrix::CcTarget::ChannelPressure) => {
                    return tool_err("set_param sets parameters, not MIDI messages — map a controller with route_midi(action='set_cc_map')");
                }
                Ok(_) => {}
                Err(e) => return tool_err(e),
            }
        }
        // Reject MIDI CC pedal/wheel names like "swell" as parameter ids.
        if let Some(n) = name_q {
            if let Ok((cc, crate::matrix::CcTarget::MidiCc)) = Self::resolve_headless_knob(&node.kind, n) {
                return tool_err(format!("'{n}' is MIDI CC {cc}, not a parameter — map a controller to it with route_midi(action='set_cc_map')"));
            }
        }

        let target_is_knob = args.target.as_deref().is_some_and(|t| t.eq_ignore_ascii_case("knob"));
        let (param_id, param_name, send_val, display_val, display_text) = match &node.kind {
            NodeKind::Dsp(dk) => {
                let specs = crate::dsp::dsp_param_specs(dk);
                let spec = if let Some(pid) = args.param {
                    specs.iter().find(|s| s.engine_param == pid)
                } else {
                    name_q.and_then(|n| crate::dsp::find_dsp_param(dk, n))
                };
                let Some(spec) = spec else {
                    return tool_err(format!("unknown DSP parameter on node {node_id}"));
                };
                let norm = if let Some(t) = text_q {
                    let Some(v) = crate::dsp::parse_dsp_text_value(dk, spec.native_param, t) else {
                        return tool_err(format!("could not parse '{t}' for {}", spec.label));
                    };
                    v
                } else {
                    args.normalized.or(args.value).unwrap().clamp(0.0, 1.0) as f32
                };
                let txt = crate::dsp::format_dsp_value(dk, spec.native_param, norm);
                (spec.engine_param, spec.label.to_string(), norm as f64, norm as f64, txt)
            }
            kind if let Some(ports) = kind.knob_ports() => {
                let infos = ports.infos_blocking();
                let found = if let Some(pid) = args.param {
                    infos.iter().find(|i| i.index as u32 == pid)
                } else if let Some(n) = name_q {
                    let q = n.to_lowercase();
                    infos.iter().find(|i| i.name.to_lowercase() == q || i.symbol.to_lowercase() == q)
                        .or_else(|| infos.iter().find(|i| i.name.to_lowercase().contains(&q) || i.symbol.to_lowercase().contains(&q)))
                } else {
                    None
                };
                if let Some(info) = found {
                    let native = if let Some(t) = text_q {
                        let Some(v) = crate::lv2::parse_lv2_control_text(info, t) else {
                            return tool_err(format!("could not parse '{t}' for control '{}'", info.name));
                        };
                        v
                    } else if let Some(n) = args.normalized {
                        crate::lv2::lv2_norm_to_native(info, n as f32)
                    } else {
                        let value = (args.value.unwrap() as f32).clamp(info.min, info.max);
                        if info.integer { value.round().clamp(info.min, info.max) } else { value }
                    };
                    let norm = crate::lv2::lv2_native_to_norm(info, native);
                    let txt = crate::lv2::format_lv2_control_value(info, native);
                    (info.index as u32, info.name.clone(), norm as f64, native as f64, txt)
                } else if let Some(n) = name_q {
                    match Self::resolve_headless_knob(&node.kind, n) {
                        Ok((pid, crate::matrix::CcTarget::Knob)) => {
                            let mc = ports.main_blocking().controls.into_iter().find(|c| c.id == pid);
                            let (norm, disp) = if let Some(c) = mc {
                                let span = c.max - c.min;
                                if let Some(nv) = args.normalized {
                                    let nc = nv.clamp(0.0, 1.0);
                                    (nc, c.min + nc * span)
                                } else {
                                    let p = args.value.unwrap().clamp(c.min, c.max);
                                    let nc = if span.abs() > 1e-12 { ((p - c.min) / span).clamp(0.0, 1.0) } else { 0.0 };
                                    (nc, p)
                                }
                            } else {
                                let v = args.normalized.or(args.value).unwrap_or(0.5).clamp(0.0, 1.0);
                                (v, v)
                            };
                            (pid, n.to_string(), norm, disp, format!("{disp:.3}"))
                        }
                        _ => return tool_err(format!("Parameter '{n}' not found")),
                    }
                } else if let Some(pid) = args.param {
                    if matches!(ports, crate::main_controls::KnobPorts::Notes(_)) {
                        return tool_err(format!("No parameter {pid} on this MIDI strip. Inspect params once the plugin loads."));
                    }
                    let norm = args.normalized.or(args.value).unwrap_or(0.5).clamp(0.0, 1.0);
                    (pid, format!("param {pid}"), norm, norm, format!("{norm:.3}"))
                } else {
                    return tool_err("Parameter not found");
                }
            }
            NodeKind::MasterOut => {
                let (pid, pname) = match (args.param, name_q.map(|s| s.to_lowercase())) {
                    (Some(crate::engine::P_VOL), _) => (crate::engine::P_VOL, "Volume"),
                    (None, Some(ref s)) if s.contains("vol") => (crate::engine::P_VOL, "Volume"),
                    (Some(crate::engine::P_WARM), _) => (crate::engine::P_WARM, "Warmth"),
                    (None, Some(ref s)) if s.contains("warm") => (crate::engine::P_WARM, "Warmth"),
                    _ => return tool_err("Master Out parameters are Volume (3) and Warmth (4)"),
                };
                let norm = args.normalized.or(args.value).unwrap_or(0.8).clamp(0.0, 1.0);
                (pid, pname.to_string(), norm, norm, format!("{:.0}%", norm * 100.0))
            }
            NodeKind::Clap { .. } | NodeKind::Vst3 { .. } => {
                if (args.param == Some(crate::engine::P_LEVEL) && (target_is_knob || args.target.is_none()))
                    || name_q.is_some_and(|n| n.eq_ignore_ascii_case("level"))
                {
                    let norm = args.normalized.or(args.value).unwrap_or(1.0).clamp(0.0, 1.0);
                    (crate::engine::P_LEVEL, "LEVEL".into(), norm, norm, format!("{:.0}%", norm * 100.0))
                } else {
                    return tool_err("CLAP/VST3 internal parameter editing needs the running app (kabelsalat mcp --attach)");
                }
            }
            _ => {
                let pid = if let Some(p) = args.param {
                    p
                } else if let Some(n) = name_q {
                    match Self::resolve_headless_knob(&node.kind, n) {
                        Ok((p, crate::matrix::CcTarget::Knob)) => p,
                        Ok((cc, _)) => return tool_err(format!("'{n}' is MIDI CC {cc}, not a parameter — map a controller to it with route_midi(action='set_cc_map')")),
                        Err(e) => return tool_err(e),
                    }
                } else {
                    return tool_err("set_param needs 'param' or 'name'");
                };
                let v = args.normalized.or(args.value).unwrap_or(0.5);
                (pid, format!("param {pid}"), v, v, format!("{v:.3}"))
            }
        };

        if let Err(e) = send_cmd(&mut st, Command::SetParam { node: node_id, param: param_id, value: send_val }) {
            return tool_err(e);
        }
        ok_json(json!({
            "ok": true,
            "node": node_id,
            "param": param_id,
            "name": param_name,
            "value": display_val,
            "text": display_text,
        }))
    }

    /// Per-rig input selection.
    fn set_rig_source(&self, node: NodeId, (keyboard, hardware): (bool, bool)) -> Result<CallToolResult, McpError> {
        let mut st = self.state.lock().unwrap();
        if let Err(e) = refresh_remote(&mut st) {
            return tool_err(e);
        }
        if st.graph.node(node).is_none() {
            return tool_err(format!("node {node} does not exist"));
        }
        if let Err(e) = send_cmd(&mut st, Command::SetRigSource { node, keyboard, hardware }) {
            return tool_err(e);
        }
        ok_json(json!({"node": node, "keyboard": keyboard, "hardware": hardware}))
    }

    /// Split one Keys node into LOW/HIGH outputs.
    fn set_split(
        &self,
        node_arg: Option<NodeId>,
        point_arg: Option<u8>,
        low_octave: Option<i8>,
        high_octave: Option<i8>,
    ) -> Result<CallToolResult, McpError> {
        let mut st = self.state.lock().unwrap();
        if let Some(p) = point_arg {
            if p > 127 {
                return tool_err("point must be 0..=127");
            }
        }
        if let Err(e) = refresh_remote(&mut st) {
            return tool_err(e);
        }
        let node = match node_arg {
            Some(id) => match st.graph.node(id) {
                None => return tool_err(format!("node {id} does not exist")),
                Some(n) if !matches!(n.kind, NodeKind::Keys) => {
                    return tool_err(format!("node {id} ({}) is not a Keys node — only keyboards split", name_str(&n.name)))
                }
                Some(_) => id,
            },
            None => match st.graph.nodes.iter().find(|n| matches!(n.kind, NodeKind::Keys)) {
                Some(n) => n.id,
                None => return tool_err("the patch has no Keys node"),
            },
        };
        let octaves = [low_octave, high_octave];
        let point = match point_arg {
            Some(p) => Some(p),
            None if octaves.iter().any(Option::is_some) => {
                Some(st.graph.node(node).and_then(|n| n.split).unwrap_or(crate::control::DEFAULT_SPLIT))
            }
            None => None,
        };
        if let Err(e) = send_cmd(&mut st, Command::SetNodeSplit { node, point }) {
            return tool_err(e);
        }
        st.graph.set_split(node, point);
        for (zone, o) in octaves.into_iter().enumerate() {
            let Some(o) = o else { continue };
            let o = o.clamp(-crate::control::ZONE_OCTAVE_MAX, crate::control::ZONE_OCTAVE_MAX);
            if let Err(e) = send_cmd(&mut st, Command::SetZoneOctave { node, zone: zone as u8, octave: o }) {
                return tool_err(e);
            }
            st.graph.set_zone_octave(node, zone as u8, o);
        }
        let oct = st.graph.node(node).map_or([0; 2], |n| n.zone_octave);
        ok_json(json!({"node": node, "point": point, "split": point.is_some(), "low_octave": oct[0], "high_octave": oct[1]}))
    }

    /// Scale snap on a Keys node (issue #90).
    fn set_scale(
        &self,
        node_arg: Option<NodeId>,
        key_arg: Option<String>,
        scale_arg: Option<String>,
        off_arg: Option<bool>,
    ) -> Result<CallToolResult, McpError> {
        let remote = matches!(self.state.lock().unwrap().backend, Backend::Remote);
        if remote {
            return Self::ui_bridge_tool("play_notes", json!({
                "action": "set_scale",
                "node": node_arg,
                "key": key_arg,
                "scale": scale_arg,
                "off": off_arg,
            }));
        }
        let choice = if off_arg == Some(true) {
            None
        } else {
            let key = match key_arg.as_deref() {
                Some(k) => match crate::arp::key_from_name(k) {
                    Some(k) => k,
                    None => return tool_err(format!("'{k}' is not a key (C, C#, D, … B, or 0..11)")),
                },
                None => 0,
            };
            let scale = match scale_arg.as_deref() {
                Some(s) => match crate::arp::Scale::from_name(s) {
                    Some(s) => s,
                    None => return tool_err(format!("'{s}' is not a scale (major, minor, dorian, mixolydian, harmonic minor, maj penta, min penta, blues)")),
                },
                None => crate::arp::Scale::Major,
            };
            Some(crate::arp::ScaleChoice { key, scale })
        };
        let mut st = self.state.lock().unwrap();
        if let Err(e) = refresh_remote(&mut st) {
            return tool_err(e);
        }
        let node = match node_arg {
            Some(id) => match st.graph.node(id) {
                None => return tool_err(format!("node {id} does not exist")),
                Some(n) if !matches!(n.kind, NodeKind::Keys) => {
                    return tool_err(format!("node {id} ({}) is not a Keys node — only keyboards snap to a scale", name_str(&n.name)))
                }
                Some(_) => id,
            },
            None => match st.graph.nodes.iter().find(|n| matches!(n.kind, NodeKind::Keys)) {
                Some(n) => n.id,
                None => return tool_err("the patch has no Keys node"),
            },
        };
        if let Err(e) = send_cmd(&mut st, Command::SetKeysScale { node, scale: choice }) {
            return tool_err(e);
        }
        st.graph.set_scale(node, choice);
        ok_json(json!({"node": node, "scale": choice.map(|c| c.label())}))
    }

    /// The arp unit's settings by name (issue #90).
    #[allow(clippy::too_many_arguments)]
    fn set_arp(
        &self,
        node: NodeId,
        mode: Option<String>,
        rate: Option<String>,
        octaves: Option<u8>,
        gate: Option<f64>,
        swing: Option<f64>,
        chord: Option<String>,
    ) -> Result<CallToolResult, McpError> {
        let body = json!({
            "action": "set_arp",
            "node": node, "mode": mode, "rate": rate, "octaves": octaves,
            "gate": gate, "swing": swing, "chord": chord,
        });
        // Null fields mean "not given" for the shared parser.
        let mut given = body;
        if let Some(o) = given.as_object_mut() {
            o.retain(|_, v| !v.is_null());
        }
        let remote = matches!(self.state.lock().unwrap().backend, Backend::Remote);
        if remote {
            return Self::ui_bridge_tool("play_notes", given);
        }
        let values = match crate::arp::knob_values_from_args(&given) {
            Ok(v) => v,
            Err(e) => return tool_err(e),
        };
        let mut st = self.state.lock().unwrap();
        if let Err(e) = refresh_remote(&mut st) {
            return tool_err(e);
        }
        match st.graph.node(node) {
            None => return tool_err(format!("node {node} does not exist")),
            Some(n) if !matches!(n.kind, NodeKind::Arp) => {
                return tool_err(format!("node {node} ({}) is not an arp unit", name_str(&n.name)))
            }
            Some(_) => {}
        }
        let mut set = Vec::new();
        for (label, param, v) in values {
            if let Err(e) = send_cmd(&mut st, Command::SetParam { node, param, value: v as f64 }) {
                return tool_err(e);
            }
            set.push(label.to_lowercase());
        }
        ok_json(json!({"node": node, "set": set}))
    }

    /// Mix system audio into the master.
    fn set_system_audio(&self, gain_arg: f32) -> Result<CallToolResult, McpError> {
        let mut st = self.state.lock().unwrap();
        let gain = gain_arg.clamp(0.0, 1.0);
        if let Err(e) = send_cmd(&mut st, Command::SetSystemAudio { gain }) {
            return tool_err(e);
        }
        ok_json(json!({"gain": gain}))
    }

    /// Mute or unmute master output.
    fn set_master_mute(&self, muted: bool) -> Result<CallToolResult, McpError> {
        let mut st = self.state.lock().unwrap();
        if let Err(e) = send_cmd(&mut st, Command::SetMasterMute { muted }) {
            return tool_err(e);
        }
        ok_json(json!({"master_mute": muted}))
    }

    /// Configure an Audio In node (device, channels, gain, monitor).
    fn set_audio_in(
        &self,
        node_id: NodeId,
        device_arg: Option<String>,
        channels_arg: Option<String>,
        gain_arg: Option<f64>,
        monitor_arg: Option<bool>,
    ) -> Result<CallToolResult, McpError> {
        let mut st = self.state.lock().unwrap();
        if let Err(e) = refresh_remote(&mut st) {
            return tool_err(e);
        }
        let Some(node) = st.graph.nodes.iter().find(|n| n.id == node_id) else {
            return tool_err(format!("node {node_id} does not exist"));
        };
        if !matches!(node.kind, NodeKind::AudioIn { .. }) {
            return tool_err(format!("node {node_id} is not an Audio In node (kind {:?})", node.kind));
        }
        // device/channels → the node kind (structural, published, remapped).
        if device_arg.is_some() || channels_arg.is_some() {
            let (cur_dev, cur_ch) = match &node.kind {
                NodeKind::AudioIn { device, channels } => (device.clone(), *channels),
                _ => unreachable!(),
            };
            let device = match &device_arg {
                Some(d) if !d.is_empty() => Some(d.clone()),
                Some(_) => None, // empty string → default input
                None => cur_dev,
            };
            let channels = channels_arg.as_deref().map(|s| parse_audio_ch(Some(s))).unwrap_or(cur_ch);
            if let Err(e) = send_cmd(&mut st, Command::SetAudioIn { node: node_id, device, channels: Some(channels) }) {
                return tool_err(e);
            }
            // Mirror into the local model.
            if let Some(n) = st.graph.nodes.iter_mut().find(|n| n.id == node_id) {
                if let NodeKind::AudioIn { device: d, channels: c } = &mut n.kind {
                    *d = match &device_arg { Some(s) if !s.is_empty() => Some(s.clone()), Some(_) => None, None => d.clone() };
                    *c = channels;
                }
            }
        }
        // gain / monitor → engine params (SetParam, session-persisted).
        if let Some(gain) = gain_arg {
            let g = gain.clamp(0.0, 1.0);
            if let Err(e) = send_cmd(&mut st, Command::SetParam { node: node_id, param: crate::engine::P_AUDIO_IN_GAIN, value: g }) {
                return tool_err(e);
            }
        }
        if let Some(mon) = monitor_arg {
            let v = if mon { 1.0 } else { 0.0 };
            if let Err(e) = send_cmd(&mut st, Command::SetParam { node: node_id, param: crate::engine::P_AUDIO_IN_MONITOR, value: v }) {
                return tool_err(e);
            }
        }
        let summary = st.graph.nodes.iter().find(|n| n.id == node_id).map(|n| match &n.kind {
            NodeKind::AudioIn { device, channels } => {
                serde_json::json!({"node": n.id, "device": device, "channels": ch_kind_str(*channels)})
            }
            _ => serde_json::json!({}),
        }).unwrap_or(serde_json::json!({}));
        ok_json(summary)
    }

    fn get_midi_clock(&self) -> Result<CallToolResult, McpError> {
        if !matches!(self.state.lock().unwrap().backend, Backend::Remote) {
            return tool_err("inspect(what='midi_clock') needs the running app (kabelsalat mcp --attach)");
        }
        Self::ui_bridge_tool("inspect", json!({"what": "midi_clock"}))
    }

    fn list_audio_outputs(&self) -> Result<CallToolResult, McpError> {
        if !matches!(self.state.lock().unwrap().backend, Backend::Remote) {
            return tool_err("inspect(what='audio_outputs') needs the running app (kabelsalat mcp --attach)");
        }
        Self::ui_bridge_tool("inspect", json!({"what": "audio_outputs"}))
    }

    /// List live audio input devices.
    fn list_audio_devices(&self) -> Result<CallToolResult, McpError> {
        let devs = crate::audio_in::list_input_devices();
        ok_json(json!({"devices": devs.iter().map(|d| serde_json::json!({
            "name": d.name, "raw": d.raw, "channels": d.channels, "default": d.default,
        })).collect::<Vec<_>>()}))
    }

    /// Change the file player's mix gain and/or its AUM FilePlayer options.
    fn set_player(
        &self,
        gain: Option<f32>,
        loop_on: Option<bool>,
        sync: Option<bool>,
        beats: Option<f32>,
        offset: Option<f32>,
        bpm: Option<f32>,
    ) -> Result<CallToolResult, McpError> {
        if gain.is_none() && loop_on.is_none() && sync.is_none() && beats.is_none() && offset.is_none() && bpm.is_none() {
            return tool_err("transport(action='set_player') needs gain and/or loop, sync, beats, offset, bpm");
        }
        let mut st = self.state.lock().unwrap();
        if let Some(g) = gain {
            if let Err(e) = send_cmd(&mut st, Command::SetPlayer { gain: g.clamp(0.0, 1.0) }) {
                return tool_err(e);
            }
        }
        if loop_on.is_some() || sync.is_some() || beats.is_some() || offset.is_some() || bpm.is_some() {
            let cmd = Command::SetPlayerCfg {
                loop_on,
                sync,
                beats,
                offset,
                bpm,
            };
            if let Err(e) = send_cmd(&mut st, cmd) {
                return tool_err(e);
            }
        }
        ok_json(json!({
            "gain": gain.map(|g| g.clamp(0.0, 1.0)), "loop": loop_on, "sync": sync,
            "beats": beats, "offset": offset, "bpm": bpm,
        }))
    }

    /// Start a backing track in the running app (the path crosses the UI
    /// bridge; the fixed-size command bus cannot carry it).
    fn play_file(
        &self,
        path: String,
        gain: Option<f32>,
        loop_on: Option<bool>,
        sync: Option<bool>,
        beats: Option<f32>,
        offset: Option<f32>,
        bpm: Option<f32>,
    ) -> Result<CallToolResult, McpError> {
        let remote = matches!(self.state.lock().unwrap().backend, Backend::Remote);
        if !remote {
            return tool_err("transport(action='play_file') needs the running app (kabelsalat mcp --attach) — headless mode has no file player");
        }
        let mut a = json!({"action": "play_file", "path": path, "gain": gain.unwrap_or(0.8)});
        for (k, v) in [("loop", loop_on.map(Value::from)), ("sync", sync.map(Value::from)),
            ("beats", beats.map(Value::from)), ("offset", offset.map(Value::from)), ("bpm", bpm.map(Value::from))] {
            if let Some(v) = v {
                a[k] = v;
            }
        }
        Self::ui_bridge_tool("transport", a)
    }

    /// Stop the backing track.
    fn stop_file(&self) -> Result<CallToolResult, McpError> {
        let remote = matches!(self.state.lock().unwrap().backend, Backend::Remote);
        if remote {
            return Self::ui_bridge_tool("transport", json!({"action": "stop_file"}));
        }
        let mut st = self.state.lock().unwrap();
        if let Err(e) = send_cmd(&mut st, Command::SetPlayerEnable { on: false }) {
            return tool_err(e);
        }
        ok_json(json!({"stopped": true}))
    }

    /// Select which hardware device feeds a rig.
    fn set_rig_device(&self, node: NodeId, device: Option<Value>) -> Result<CallToolResult, McpError> {
        let mut st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            drop(st);
            return Self::ui_bridge_tool(
                "route_midi",
                json!({"action": "set_rig_device", "node": node, "device": device}),
            );
        }
        if st.graph.node(node).is_none() {
            return tool_err(format!("node {node} does not exist"));
        }
        let parsed = match device {
            None | Some(Value::Null) => None,
            Some(Value::Number(n)) => match n.as_u64().and_then(|u| u32::try_from(u).ok()) {
                Some(d) => Some(d),
                None => return tool_err("device must be a non-negative integer index or MIDI input name"),
            },
            Some(Value::String(s)) => {
                let t = s.trim();
                if t.is_empty()
                    || t.eq_ignore_ascii_case("any")
                    || t.eq_ignore_ascii_case("all")
                    || t.eq_ignore_ascii_case("hw_all")
                {
                    None
                } else {
                    let stripped = if t.len() >= 3 && t[..3].eq_ignore_ascii_case("hw:") {
                        t[3..].trim()
                    } else {
                        t
                    };
                    match stripped.parse::<u32>() {
                        Ok(d) => Some(d),
                        Err(_) => return tool_err(format!("headless mode has no live hardware MIDI devices to resolve '{t}' — pass a numeric index or use --attach")),
                    }
                }
            }
            Some(_) => return tool_err("device must be an integer index, a MIDI input name string, or null"),
        };
        if let Err(e) = send_cmd(&mut st, Command::SetRigDevice { node, device: parsed }) {
            return tool_err(e);
        }
        ok_json(json!({"node": node, "device": parsed}))
    }

    /// Set or clear a persistent custom name for one individual MIDI input port.
    fn set_input_name(
        &self,
        device: Option<Value>,
        port: Option<String>,
        name: Option<String>,
    ) -> Result<CallToolResult, McpError> {
        let mut st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            drop(st);
            return Self::ui_bridge_tool(
                "route_midi",
                json!({"action": "set_input_name", "device": device, "port": port, "name": name}),
            );
        }
        let raw_key = match (port.as_deref().map(str::trim).filter(|s| !s.is_empty()), &device) {
            (Some(p), _) => p.to_string(),
            (None, Some(Value::String(s))) if !s.trim().is_empty() => {
                let t = s.trim();
                if t.bytes().all(|b| b.is_ascii_digit()) {
                    return tool_err("headless mode has no live hardware MIDI devices — pass 'port' (stable MIDI port key) or use --attach");
                }
                t.to_string()
            }
            (None, Some(Value::Number(_))) => {
                return tool_err("headless mode has no live hardware MIDI devices — pass 'port' (stable MIDI port key) or use --attach");
            }
            _ => return tool_err("route_midi(action='set_input_name') needs 'port' (or 'device' when attached)"),
        };
        let key = crate::clocksend::midi_port_key(&raw_key).trim().to_string();
        if key.is_empty() {
            return tool_err("port must be a non-empty MIDI port key");
        }
        let clean = name.as_deref().and_then(crate::config::normalize_midi_input_name);
        match &clean {
            Some(alias) => {
                st.midi_input_names.insert(key.clone(), alias.clone());
            }
            None => {
                st.midi_input_names.remove(&key);
            }
        }
        if let Err(e) = crate::config::save_midi_input_names(&st.midi_input_names) {
            return tool_err(format!("could not save midi_input_names: {e}"));
        }
        let display = clean.clone().unwrap_or_else(|| key.clone());
        ok_json(json!({
            "port_key": key,
            "custom_name": clean,
            "name": display,
            "midi_input_names": st.midi_input_names,
        }))
    }

    /// List instrument profiles and what each device has.
    fn list_instrument_profiles(&self) -> Result<CallToolResult, McpError> {
        let mut st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            return Self::ui_bridge_tool("inspect", json!({"what": "instrument_profiles"}));
        }
        let profiles = crate::instruments::load_all().0;
        if let Err(e) = sync_instruments(&mut st, &profiles) {
            return tool_err(e);
        }
        let devices: Vec<Value> = st.device_instruments.iter().map(|(&d, id)| {
            let profile = profiles.iter().find(|p| &p.id == id);
            let mut v = crate::instruments::device_report(d, &format!("hw:{d}"), profile, &st.instrument_bound, &st.graph);
            v["chosen_by"] = json!("pick");
            v
        }).collect();
        ok_json(json!({
            "profiles": crate::instruments::listing(&profiles, &st.graph),
            "devices": devices,
            "more_profiles": "MIDI Guide CSV files in ~/.config/kabelsalat/instruments/ (read at start)",
        }))
    }

    /// Pick the instrument profile of a hardware device.
    fn set_device_instrument(&self, device: Value, profile_arg: String) -> Result<CallToolResult, McpError> {
        let mut st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            return Self::ui_bridge_tool("route_midi", json!({"action": "set_device_instrument", "device": device, "profile": profile_arg}));
        }
        let Some(device) = device
            .as_u64()
            .and_then(|u| u32::try_from(u).ok())
            .or_else(|| device.as_str().and_then(|s| s.trim().strip_prefix("hw:").unwrap_or(s.trim()).parse::<u32>().ok()))
        else {
            return tool_err("device must be a non-negative integer index in headless mode (or use --attach to pass a MIDI input name)");
        };
        if device >= crate::engine::MAX_HW_DEVICES {
            return tool_err(format!("no hardware MIDI device {device}: indices are 0..{}", crate::engine::MAX_HW_DEVICES - 1));
        }
        let profiles = crate::instruments::load_all().0;
        let profile = match crate::instruments::find(&profiles, &profile_arg) {
            Ok(p) => p,
            Err(e) => return tool_err(e),
        };
        match profile {
            Some(p) => st.device_instruments.insert(device, p.id.clone()),
            None => st.device_instruments.remove(&device),
        };
        if let Err(e) = sync_instruments(&mut st, &profiles) {
            return tool_err(e);
        }
        ok_json(crate::instruments::device_report(device, &format!("hw:{device}"), profile, &st.instrument_bound, &st.graph))
    }

    fn parse_rule_source(s: &str) -> Result<SourceId, String> {
        match s {
            // "laptop" is the legacy spelling of the one keyboard source.
            "keys" | "keyboard" | "laptop" => Ok(SourceId::Keys),
            s if s.starts_with("hw:") => s[3..]
                .parse::<u32>()
                .map(SourceId::Hardware)
                .map_err(|_| format!("bad source '{s}'")),
            s => Err(format!("unknown source '{s}' (keys|hw:<d>)")),
        }
    }

    /// `add_plugin_folder` / `remove_plugin_folder`: the app's own tool when
    /// attached; headless, the same edit on this process's folders and the
    /// config file (plugin lists are scanned per call here, so the next
    /// `inspect(what="plugins")` sees it).
    fn edit_plugin_folders(&self, action: &str, format: String, path: String) -> Result<CallToolResult, McpError> {
        let args = json!({"action": action, "format": format, "path": path});
        if matches!(self.state.lock().unwrap().backend, Backend::Remote) {
            return Self::ui_bridge_tool("audio_settings", args);
        }
        let mut dirs = crate::plugin_dirs::current();
        match crate::plugin_dirs::tool_edit(&mut dirs, action, &args) {
            Ok(what) => {
                let saved = crate::plugin_dirs::save(&dirs);
                crate::plugin_dirs::set(dirs);
                match saved {
                    Ok(()) => ok_json(json!({"ok": what, "folders": crate::plugin_dirs::describe(&crate::plugin_dirs::current(), |p| Some(p.is_dir()))})),
                    Err(e) => tool_err(format!("{what} for this run, but NOT saved to the config file: {e}")),
                }
            }
            Err(e) => tool_err(e),
        }
    }

    /// An FX chain action (#429): works on the app's rack strips.
    fn fx_chain_bridge(
        &self,
        action: &str,
        name: &str,
        rig: Option<u8>,
        source: Option<NodeId>,
    ) -> Result<CallToolResult, McpError> {
        if !matches!(self.state.lock().unwrap().backend, Backend::Remote) {
            return tool_err(format!("{action} needs the running app (kabelsalat mcp --attach): it works on the rack's strips"));
        }
        let mut a = json!({"action": action, "name": name});
        if let Some(r) = rig { a["rig"] = json!(r); }
        if let Some(n) = source { a["source"] = json!(n); }
        Self::ui_bridge_tool("patch", a)
    }

    fn ui_bridge_tool(tool: &str, args: Value) -> Result<CallToolResult, McpError> {
        Self::ui_bridge_tool_within(tool, args, std::time::Duration::from_secs(5))
    }

    fn ui_bridge_tool_within(tool: &str, args: Value, wait: std::time::Duration) -> Result<CallToolResult, McpError> {
        match bridge::request_within(&json!({"op": "ui", "tool": tool, "args": args}), wait) {
            Ok(reply) if reply.get("ok").and_then(Value::as_bool) == Some(true) => {
                let data = reply.get("data").cloned().unwrap_or(Value::Null);
                if let Some(s) = data.as_str() {
                    if let Ok(parsed) = serde_json::from_str::<Value>(s) {
                        return ok_json(parsed);
                    }
                }
                ok_json(data)
            }
            Ok(reply) => tool_err(
                reply
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("ui tool failed")
                    .to_string(),
            ),
            Err(e) => tool_err(format!("{tool} needs the running app (attach): {e:#}")),
        }
    }

    /// Edit one matrix rule live (the hot-wire matrix's per-cell shaping).
    #[allow(clippy::too_many_arguments)]
    fn set_matrix_rule(
        &self,
        node: NodeId,
        source_str: String,
        channel: Option<u8>,
        transpose: Option<i8>,
        key_lo: Option<u8>,
        key_hi: Option<u8>,
        vel_lo: Option<u8>,
        vel_hi: Option<u8>,
        enabled: Option<bool>,
    ) -> Result<CallToolResult, McpError> {
        let mut st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            drop(st);
            return Self::ui_bridge_tool(
                "route_midi",
                json!({
                    "action": "set_rule",
                    "node": node,
                    "source": source_str,
                    "channel": channel,
                    "transpose": transpose,
                    "key_lo": key_lo,
                    "key_hi": key_hi,
                    "vel_lo": vel_lo,
                    "vel_hi": vel_hi,
                    "enabled": enabled,
                }),
            );
        }
        if st.graph.node(node).is_none() {
            return tool_err(format!("node {node} does not exist"));
        }
        let source = match Self::parse_rule_source(&source_str) {
            Ok(s) => s,
            Err(e) => return tool_err(e),
        };
        let cmd = Command::MatrixRule {
            source,
            dest: node,
            channel: channel.map(|c| c.min(15)),
            transpose: transpose.unwrap_or(0).clamp(-24, 24),
            key_lo: key_lo.unwrap_or(0).min(127),
            key_hi: key_hi.unwrap_or(127).min(127),
            vel_lo: vel_lo.unwrap_or(0).min(127),
            vel_hi: vel_hi.unwrap_or(127).min(127),
            enabled: enabled.unwrap_or(true),
        };
        if let Err(e) = send_cmd(&mut st, cmd) {
            return tool_err(e);
        }
        ok_json(json!({"node": node, "source": source_str}))
    }

    fn parse_cc_target(target: Option<&str>) -> Result<crate::matrix::CcTarget, String> {
        crate::matrix::CcTarget::parse(target)
    }

    /// The param of the mixer control `mix` names on a node of `kind`: a
    /// MasterOut node is its rig's bus, any other node its own source strip.
    fn resolve_headless_mix(kind: &NodeKind, mix: &str) -> Result<u32, String> {
        let ctl = crate::matrix::MixControl::parse(mix)?;
        ctl.fits(matches!(kind, NodeKind::MasterOut))?;
        Ok(ctl.param())
    }

    /// Same tables as the rack faces: `engine::knob_specs` (labels like
    /// "RESO"/"CEIL" are canonical, long names are aliases), and for an LV2
    /// plugin its main controls, by full name or knob label, plus standard
    /// instrument MIDI CCs ("swell", "sustain", "soft", "mod").
    fn resolve_headless_knob(kind: &NodeKind, knob: &str) -> Result<(u32, crate::matrix::CcTarget), String> {
        if let Some(spec) = crate::engine::find_knob_spec(kind, knob) {
            let p = spec.param.ok_or_else(|| format!("knob '{}' is local-only", spec.label))?;
            return Ok((p, crate::matrix::CcTarget::Knob));
        }
        if let Some(ports) = kind.knob_ports() {
            if let Some(c) = ports.main_blocking().find(knob) {
                return Ok((c.id, crate::matrix::CcTarget::Knob));
            }
        }
        if kind.is_hosted_voice() || matches!(kind, NodeKind::Lv2 { .. }) {
            if let Some(cc) = crate::matrix::parse_midi_cc_name(knob) {
                return Ok((cc, crate::matrix::CcTarget::MidiCc));
            }
        }
        Err(format!("no knob '{knob}' on this node"))
    }

    /// Bind or unbind one CC on a matrix rule.
    #[allow(clippy::too_many_arguments)]
    fn set_cc_map(
        &self,
        node: NodeId,
        source_str: String,
        cc: u8,
        param_arg: Option<u32>,
        target_arg: Option<String>,
        knob: Option<String>,
        mix: Option<String>,
        min: Option<f32>,
        max: Option<f32>,
        in_min: Option<u8>,
        in_max: Option<u8>,
        toggle: bool,
    ) -> Result<CallToolResult, McpError> {
        if cc > 127 {
            return tool_err("cc must be 0..=127");
        }
        let remote = {
            let st = self.state.lock().unwrap();
            matches!(st.backend, Backend::Remote)
        };
        if remote {
            return Self::ui_bridge_tool(
                "route_midi",
                json!({
                    "action": "set_cc_map",
                    "node": node,
                    "source": source_str,
                    "cc": cc,
                    "param": param_arg,
                    "target": target_arg,
                    "knob": knob,
                    "mix": mix,
                    "min": min,
                    "max": max,
                    "in_min": in_min,
                    "in_max": in_max,
                    "toggle": toggle,
                }),
            );
        }
        let (lo, hi) = (min.unwrap_or(0.0), max.unwrap_or(1.0));
        if !(0.0..=1.0).contains(&lo) || !(0.0..=1.0).contains(&hi) || lo > hi {
            return tool_err("min and max must be 0..1 with min <= max");
        }
        let (in_lo, in_hi) = (in_min.unwrap_or(0), in_max.unwrap_or(127));
        if in_lo > 127 || in_hi > 127 || in_lo > in_hi {
            return tool_err("in_min and in_max must be 0..=127 with in_min <= in_max");
        }
        let scale = crate::matrix::CcScale::range(lo, hi).with_input_range(in_lo, in_hi);
        let source = match Self::parse_rule_source(&source_str) {
            Ok(s) => s,
            Err(e) => return tool_err(e),
        };
        let mut target = match Self::parse_cc_target(target_arg.as_deref()) {
            Ok(t) => t,
            Err(e) => return tool_err(e),
        };
        if target == crate::matrix::CcTarget::Macro {
            return tool_err("macros live in the running app: use kabelsalat mcp --attach");
        }
        let mut st = self.state.lock().unwrap();
        if let Err(e) = refresh_remote(&mut st) {
            return tool_err(e);
        }
        let Some(node_kind) = st.graph.node(node).map(|n| n.kind.clone()) else {
            return tool_err(format!("node {node} does not exist"));
        };
        let param = match (mix.as_deref(), knob.as_deref()) {
            (Some(m), _) => match Self::resolve_headless_mix(&node_kind, m) {
                Ok(p) => {
                    target = crate::matrix::CcTarget::Mix;
                    Some(p)
                }
                Err(e) => return tool_err(e),
            },
            (None, Some(k)) => match Self::resolve_headless_knob(&node_kind, k) {
                Ok((p, t)) => {
                    target = t;
                    Some(p)
                }
                Err(e) => return tool_err(e),
            },
            (None, None) => param_arg,
        };
        // target='mix' with a bare param must name a control of that strip.
        if let (crate::matrix::CcTarget::Mix, Some(p)) = (target, param) {
            let fits = crate::matrix::MixControl::from_param(p)
                .ok_or_else(|| format!("no mixer control {p}: pass mix='vol'|'pan'|'mute'|'solo'|'send1'..'send8'"))
                .and_then(|c| c.fits(matches!(node_kind, NodeKind::MasterOut)).map_err(String::from));
            if let Err(e) = fits {
                return tool_err(e);
            }
        }
        if let (crate::matrix::CcTarget::MidiCc, Some(p)) = (target, param) {
            if p > 127 {
                return tool_err("target='cc' param must be 0..=127");
            }
        }
        let scale = if toggle {
            let binary = param.is_some_and(|id| match &node_kind {
                kind if let Some(ports) = kind.knob_ports() => ports.main_blocking()
                    .controls.iter().any(|c| c.id == id && c.is_switch()),
                _ => crate::engine::knob_specs(&node_kind).iter().any(|k| k.param == Some(id) && k.steps == 2),
            });
            if !binary || !matches!(target, crate::matrix::CcTarget::Knob | crate::matrix::CcTarget::PluginParam)
                || !scale.is_identity()
            {
                return tool_err("Toggle needs a binary rack switch with the full CC range. Use --attach for live plugin controls.");
            }
            crate::matrix::CcScale::switch(true)
        } else { scale };
        if let Err(e) = send_cmd(&mut st, Command::MatrixCcMap { source, dest: node, cc, param, target, scale }) {
            return tool_err(e);
        }
        let entry = st.cc_maps.entry((source, node)).or_default();
        match param {
            Some(p) => {
                if let Some(m) = entry.iter_mut().find(|m| m.cc == cc) {
                    m.param = p;
                    m.target = target;
                    m.scale = scale;
                } else {
                    entry.push(crate::matrix::CcMapping { cc, param: p, target, scale });
                }
            }
            None => entry.retain(|m| m.cc != cc),
        }
        let map: Vec<Value> = st.cc_maps.get(&(source, node))
            .map(|v| v.iter().map(|m| json!({"cc": m.cc, "param": m.param, "target": m.target.as_str(), "toggle": m.scale.toggle, "range": m.scale.range_json(), "input_range": m.scale.input_range_json()})).collect())
            .unwrap_or_default();
        if map.is_empty() {
            st.cc_maps.remove(&(source, node));
        }
        ok_json(json!({"node": node, "source": source_str, "cc": cc, "param": param, "target": target.as_str(), "cc_map": map}))
    }

    /// Clear one or all CC bindings on a matrix rule.
    fn clear_cc_map(
        &self,
        node: NodeId,
        source_str: String,
        cc_arg: Option<u8>,
        target_arg: Option<String>,
        knob: Option<String>,
        mix: Option<String>,
    ) -> Result<CallToolResult, McpError> {
        if let Some(cc) = cc_arg {
            if cc > 127 {
                return tool_err("cc must be 0..=127");
            }
        }
        let remote = {
            let st = self.state.lock().unwrap();
            matches!(st.backend, Backend::Remote)
        };
        if remote {
            return Self::ui_bridge_tool(
                "route_midi",
                json!({
                    "action": "clear_cc_map",
                    "node": node,
                    "source": source_str,
                    "cc": cc_arg,
                    "target": target_arg,
                    "knob": knob,
                    "mix": mix,
                }),
            );
        }
        let source = match Self::parse_rule_source(&source_str) {
            Ok(s) => s,
            Err(e) => return tool_err(e),
        };
        let target_filter = match target_arg.as_deref() {
            Some(t) => match Self::parse_cc_target(Some(t)) {
                Ok(tt) => Some(tt),
                Err(e) => return tool_err(e),
            },
            None => None,
        };
        let mut st = self.state.lock().unwrap();
        let Some(node_kind) = st.graph.node(node).map(|n| n.kind.clone()) else {
            return tool_err(format!("node {node} does not exist"));
        };
        let knob_param = match (mix.as_deref(), knob.as_deref()) {
            (Some(m), _) => match Self::resolve_headless_mix(&node_kind, m) {
                Ok(p) => Some((p, crate::matrix::CcTarget::Mix)),
                Err(e) => return tool_err(e),
            },
            (None, Some(k)) => match Self::resolve_headless_knob(&node_kind, k) {
                Ok(pair) => Some(pair),
                Err(e) => return tool_err(e),
            },
            (None, None) => None,
        };
        let ccs: Vec<u8> = match cc_arg {
            Some(c) => vec![c],
            None => st.cc_maps.get(&(source, node))
                .map(|v| {
                    v.iter()
                        .filter(|m| {
                            knob_param.map_or(true, |(kp, kt)| m.param == kp && m.target == kt)
                                && target_filter.map_or(true, |tf| m.target == tf)
                        })
                        .map(|m| m.cc)
                        .collect()
                })
                .unwrap_or_default(),
        };
        for cc in ccs {
            if let Err(e) = send_cmd(&mut st, Command::MatrixCcMap { source, dest: node, cc, param: None, target: crate::matrix::CcTarget::PluginParam, scale: Default::default() }) {
                return tool_err(e);
            }
            if let Some(v) = st.cc_maps.get_mut(&(source, node)) {
                v.retain(|m| m.cc != cc);
            }
        }
        if st.cc_maps.get(&(source, node)).is_some_and(|v| v.is_empty()) {
            st.cc_maps.remove(&(source, node));
        }
        let map: Vec<Value> = st.cc_maps.get(&(source, node))
            .map(|v| v.iter().map(|m| json!({"cc": m.cc, "param": m.param, "target": m.target.as_str()})).collect())
            .unwrap_or_default();
        ok_json(json!({"node": node, "source": source_str, "cc_map": map}))
    }

    /// List active CC bindings.
    fn list_cc_maps(&self, node_filter: Option<NodeId>, source_filter: Option<String>) -> Result<CallToolResult, McpError> {
        let remote = {
            let st = self.state.lock().unwrap();
            matches!(st.backend, Backend::Remote)
        };
        if remote {
            return Self::ui_bridge_tool("inspect", json!({"what": "cc_maps", "node": node_filter, "source": source_filter}));
        }
        let filter_src = match source_filter.as_deref() {
            Some(s) => match Self::parse_rule_source(s) {
                Ok(src) => Some(src),
                Err(e) => return tool_err(e),
            },
            None => None,
        };
        let st = self.state.lock().unwrap();
        let entries: Vec<Value> = st.cc_maps.iter()
            .filter(|((src, node), v)| {
                !v.is_empty()
                    && node_filter.map_or(true, |n| n == *node)
                    && filter_src.map_or(true, |s| s == *src)
            })
            .map(|((src, node), v)| json!({
                "source": match src {
                    SourceId::Keys => "keys".to_string(),
                    SourceId::Hardware(d) => format!("hw:{d}"),
                    other => format!("{other:?}"),
                },
                "node": node,
                "bindings": v.iter().map(|m| json!({"cc": m.cc, "param": m.param, "target": m.target.as_str(), "toggle": m.scale.toggle, "range": m.scale.range_json(), "input_range": m.scale.input_range_json()})).collect::<Vec<_>>(),
            }))
            .collect();
        ok_json(json!({"cc_maps": entries}))
    }

    /// List bindable/editable parameter ids, names, values, ranges and options for a node.
    fn list_params(
        &self,
        node: NodeId,
        query: Option<String>,
        module: Option<String>,
        only_modified: Option<bool>,
        include_options: Option<bool>,
        limit_arg: Option<usize>,
    ) -> Result<CallToolResult, McpError> {
        let remote = {
            let st = self.state.lock().unwrap();
            matches!(st.backend, Backend::Remote)
        };
        if remote {
            return Self::ui_bridge_tool("inspect", json!({
                "what": "params",
                "node": node,
                "query": query,
                "module": module,
                "only_modified": only_modified,
                "include_options": include_options,
                "limit": limit_arg,
            }));
        }
        let st = self.state.lock().unwrap();
        let Some(n) = st.graph.node(node) else {
            return tool_err(format!("node {node} does not exist"));
        };
        let q = query.unwrap_or_default().to_lowercase();
        let words: Vec<&str> = q.split_whitespace().collect();
        let limit = limit_arg.map(|l| l.clamp(1, 200)).unwrap_or(50);

        let (total, params): (usize, Vec<Value>) = match &n.kind {
            NodeKind::Dsp(dk) => {
                let specs = crate::dsp::dsp_param_specs(dk);
                let list: Vec<Value> = specs
                    .iter()
                    .filter(|s| {
                        if words.is_empty() { return true; }
                        let hay = format!("{} {} {} {}", s.label, s.name, s.description, s.unit).to_lowercase();
                        words.iter().all(|w| hay.contains(w))
                    })
                    .take(limit)
                    .map(|s| json!({
                        "id": s.engine_param,
                        "key": s.name,
                        "name": s.label,
                        "value": s.default,
                        "text": crate::dsp::format_dsp_value(dk, s.native_param, s.default),
                        "default": s.default,
                        "min": 0.0,
                        "max": 1.0,
                        "unit": s.unit,
                        "range": s.range,
                        "description": s.description,
                    }))
                    .collect();
                (specs.len(), list)
            }
            kind if let Some(ports) = kind.knob_ports() => {
                let infos = ports.infos_blocking();
                let list: Vec<Value> = infos
                    .iter()
                    .filter(|i| {
                        if words.is_empty() { return true; }
                        let hay = format!("{} {} {}", i.name, i.symbol, i.unit).to_lowercase();
                        words.iter().all(|w| hay.contains(w))
                    })
                    .take(limit)
                    .map(|i| json!({
                        "id": i.index as u32,
                        "symbol": i.symbol,
                        "name": i.name,
                        "value": i.default,
                        "text": crate::lv2::format_lv2_control_value(i, i.default),
                        "default": i.default,
                        "min": i.min,
                        "max": i.max,
                        "unit": i.unit,
                        "toggled": i.toggled,
                        "integer": i.integer,
                        "logarithmic": i.logarithmic,
                        "options": i.scale_points.iter().map(|sp| json!({"value": sp.value, "label": sp.label})).collect::<Vec<_>>(),
                    }))
                    .collect();
                (infos.len(), list)
            }
            NodeKind::Clap { .. } | NodeKind::Vst3 { .. } => {
                return tool_err("CLAP/VST3 parameter listing needs the running app (kabelsalat mcp --attach)");
            }
            other => {
                let choices: Vec<(u32, String)> = match other {
                    NodeKind::MasterOut => vec![(3, "Volume".into()), (4, "Warmth".into())],
                    NodeKind::AudioIn { .. } => vec![(crate::engine::P_AUDIO_IN_GAIN, "Gain".into()), (crate::engine::P_AUDIO_IN_MONITOR, "Monitor".into())],
                    NodeKind::SystemAudio => vec![(crate::engine::P_SYSTEM_GAIN, "Gain".into())],
                    NodeKind::Arp => vec![
                        (crate::arp::P_ARP_MODE, "Mode (up/down/up-down/chord/random)".into()),
                        (crate::arp::P_ARP_RATE, "Rate (1/4|1/8|1/8T|1/16|1/16T|1/32)".into()),
                        (crate::arp::P_ARP_OCTAVE, "Octaves (1-4)".into()),
                        (crate::arp::P_ARP_GATE, "Gate".into()),
                        (crate::arp::P_ARP_SWING, "Swing".into()),
                        (crate::arp::P_ARP_CHORD, "Chord (maj|min|sus2|sus4|7|maj7|min7|power)".into()),
                    ],
                    NodeKind::MidiFx { plugin: crate::control::MidiFxPlugin::Builtin { .. } } => {
                        vec![(crate::engine::P_MIDIFX_SEMI, "Transpose".into())]
                    }
                    _ => Vec::new(),
                };
                let tot = choices.len();
                let list: Vec<Value> = choices
                    .into_iter()
                    .filter(|(_, name)| words.iter().all(|w| name.to_lowercase().contains(w)))
                    .take(limit)
                    .map(|(id, name)| json!({"id": id, "name": name}))
                    .collect();
                (tot, list)
            }
        };
        let mut knobs: Vec<Value> = crate::engine::knob_specs(&n.kind)
            .iter()
            .filter_map(|k| k.param.map(|p| {
                let mut j = json!({"label": k.label, "param": p, "target": "knob"});
                if k.steps == 2 && !k.hidden {
                    j["switch"] = json!(true);
                }
                j
            }))
            .collect();
        // Headless inspection describes the initial control defaults.
        let found = match &n.kind {
            kind if let Some(ports) = kind.knob_ports() => {
                ports.main_blocking()
            }
            _ => Default::default(),
        };
        let main_controls: Vec<Value> = found
            .controls
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let knob = (i < crate::main_controls::FACE_MAIN_CONTROLS).then(|| crate::main_controls::knob_label(&c.name));
                json!({
                    "page": c.page, "name": c.name, "id": c.id, "value": c.default, "text": format!("{:.3}", c.default),
                    "min": c.min, "max": c.max, "target": "knob", "knob": knob, "switch": c.is_switch(),
                })
            })
            .collect();
        knobs.extend(found.face().iter().map(|c| json!({"label": crate::main_controls::knob_label(&c.name), "param": c.id, "target": "knob"})));
        let source = (!main_controls.is_empty()).then_some(found.source.as_str());
        ok_json(json!({
            "node": node,
            "main_controls_source": source,
            "main_controls": main_controls,
            "total": total,
            "params": params,
            "knobs": knobs,
        }))
    }

    /// Deep technical and musical inspection of any plugin (built-in DSP, CLAP, VST3, LV2, or live node).
    fn inspect_plugin(&self, query_arg: Option<String>, format_arg: Option<String>, node: Option<NodeId>) -> Result<CallToolResult, McpError> {
        let remote = {
            let st = self.state.lock().unwrap();
            matches!(st.backend, Backend::Remote)
        };
        if remote {
            return Self::ui_bridge_tool("inspect", json!({
                "what": "plugin_details",
                "query": query_arg,
                "format": format_arg,
                "node": node,
            }));
        }
        if let Some(node) = node {
            return self.list_params(node, query_arg, None, None, Some(true), Some(80));
        }
        let format = format_arg.unwrap_or_else(|| "all".into()).to_ascii_lowercase();
        let query = query_arg.unwrap_or_default();
        let q_low = query.trim().to_ascii_lowercase();
        let words: Vec<&str> = q_low.split_whitespace().collect();
        if words.is_empty() {
            let builtins: Vec<Value> = crate::dsp::dsp_catalog()
                .iter()
                .map(|s| json!({"kind": s.kind, "name": s.name, "category": s.category, "summary": s.summary, "param_count": s.params.len()}))
                .collect();
            return ok_json(json!({"builtin_dsp": builtins}));
        }
        let mut matches: Vec<Value> = Vec::new();
        if matches!(format.as_str(), "all" | "builtin") {
            let exact = crate::dsp::dsp_kind_from_str(&query);
            for spec in crate::dsp::dsp_catalog() {
                let hay = format!("{} {} {} {}", spec.kind, spec.name, spec.category, spec.summary).to_lowercase();
                if exact.as_ref().is_some_and(|dk| crate::dsp::dsp_spec(dk).kind == spec.kind)
                    || words.iter().all(|w| hay.contains(w))
                {
                    matches.push(json!({
                        "format": "builtin",
                        "kind": spec.kind,
                        "name": spec.name,
                        "category": spec.category,
                        "summary": spec.summary,
                        "latency_ms": spec.latency_ms,
                        "params": spec.params.iter().map(|p| json!({
                            "id": p.engine_param, "key": p.name, "name": p.label,
                            "unit": p.unit, "range": p.range, "default": p.default, "description": p.description,
                        })).collect::<Vec<_>>(),
                    }));
                }
            }
        }
        append_headless_plugin_details(
            &mut matches, &format, &words, crate::host::list_clap_plugins, crate::lv2::discover,
        );
        if matches!(format.as_str(), "all" | "vst3" | "vst") {
            for p in crate::vst3::list_vst3_plugins() {
                let hay = format!("{} {} {} {}", p.cid, p.name, p.vendor, p.sub_categories.join(" ")).to_lowercase();
                if words.iter().all(|w| hay.contains(w)) {
                    matches.push(json!({
                        "format": "vst3",
                        "cid": p.cid,
                        "name": p.name,
                        "vendor": p.vendor,
                        "version": p.version,
                        "sub_categories": p.sub_categories,
                        "is_yabridge": p.is_yabridge,
                        "is_instrument": crate::plugins::vst3_is_instrument(&p),
                        "is_effect": crate::plugins::vst3_is_audio_insert(&p),
                    }));
                }
            }
        }
        ok_json(json!({"query": query, "count": matches.len(), "matches": matches}))
    }

    /// Reset parameters (full plugin/DSP specs, or rack face knobs when target='knob') back to defaults.
    fn reset_params_action(
        &self,
        node: NodeId,
        module: Option<String>,
        query: Option<String>,
        target: Option<String>,
    ) -> Result<CallToolResult, McpError> {
        let remote = {
            let st = self.state.lock().unwrap();
            matches!(st.backend, Backend::Remote)
        };
        if remote {
            return Self::ui_bridge_tool("patch", json!({
                "action": "reset_params",
                "node": node,
                "module": module,
                "query": query,
                "target": target,
            }));
        }
        if target.as_deref().is_some_and(|t| t.eq_ignore_ascii_case("knob")) && module.is_none() && query.is_none() {
            return self.reset_node_params(node);
        }
        let mut st = self.state.lock().unwrap();
        let Some(node_entry) = st.graph.node(node).cloned() else {
            return tool_err(format!("node {node} does not exist"));
        };
        let q = query.unwrap_or_default().to_lowercase();
        let words: Vec<&str> = q.split_whitespace().collect();
        let mut reset_names = Vec::new();
        match &node_entry.kind {
            NodeKind::Dsp(dk) => {
                for spec in crate::dsp::dsp_param_specs(dk) {
                    if !words.is_empty() && !words.iter().all(|w| format!("{} {}", spec.label, spec.name).to_lowercase().contains(w)) {
                        continue;
                    }
                    if let Err(e) = send_cmd(&mut st, Command::SetParam { node, param: spec.engine_param, value: spec.default as f64 }) {
                        return tool_err(e);
                    }
                    reset_names.push(spec.label.to_string());
                }
            }
            kind if let Some(ports) = kind.knob_ports() => {
                for info in ports.infos_blocking() {
                    if !words.is_empty() && !words.iter().all(|w| format!("{} {}", info.name, info.symbol).to_lowercase().contains(w)) {
                        continue;
                    }
                    let def_norm = crate::lv2::lv2_native_to_norm(&info, info.default) as f64;
                    if let Err(e) = send_cmd(&mut st, Command::SetParam { node, param: info.index as u32, value: def_norm }) {
                        return tool_err(e);
                    }
                    reset_names.push(info.name);
                }
            }
            NodeKind::MasterOut => {
                for &(pid, pname, def) in &[(crate::engine::P_VOL, "Volume", 0.8), (crate::engine::P_WARM, "Warmth", 0.25)] {
                    if !words.is_empty() && !words.iter().all(|w| pname.to_lowercase().contains(w)) { continue; }
                    if let Err(e) = send_cmd(&mut st, Command::SetParam { node, param: pid, value: def }) {
                        return tool_err(e);
                    }
                    reset_names.push(pname.to_string());
                }
            }
            NodeKind::Clap { .. } | NodeKind::Vst3 { .. } => {
                return tool_err("CLAP/VST3 parameter reset needs the running app (kabelsalat mcp --attach)");
            }
            _ => return tool_err("this node has no resettable parameters"),
        }
        ok_json(json!({"ok": true, "node": node, "reset_count": reset_names.len(), "params": reset_names}))
    }

    /// Arm MIDI-learn in the running GUI app.
    #[allow(clippy::too_many_arguments)]
    fn learn_cc(
        &self,
        node: Option<NodeId>,
        source: Option<String>,
        param: Option<u32>,
        target: Option<String>,
        knob: Option<String>,
        mix: Option<String>,
        cancel: Option<bool>,
    ) -> Result<CallToolResult, McpError> {
        if !matches!(self.state.lock().unwrap().backend, Backend::Remote) {
            return tool_err("route_midi(action='learn_cc') needs the running app (kabelsalat mcp --attach)");
        }
        Self::ui_bridge_tool(
            "route_midi",
            json!({
                "action": "learn_cc",
                "node": node,
                "source": source,
                "param": param,
                "target": target,
                "knob": knob,
                "mix": mix,
                "cancel": cancel,
            }),
        )
    }

    /// Macros and rig morphs (#289, #214): served by the running app.
    fn list_macros(&self) -> Result<CallToolResult, McpError> {
        if !matches!(self.state.lock().unwrap().backend, Backend::Remote) {
            return tool_err("inspect(what='macros') needs the running app (kabelsalat mcp --attach)");
        }
        Self::ui_bridge_tool("inspect", json!({"what": "macros"}))
    }

    /// Per-rig mixer (the overview strip's vol/pan/mute/solo).
    fn set_rig_mix(
        &self,
        rig: u8,
        vol: Option<f32>,
        pan: Option<f32>,
        mute: Option<bool>,
        solo: Option<bool>,
    ) -> Result<CallToolResult, McpError> {
        let mut st = self.state.lock().unwrap();
        if let Err(e) = send_cmd(&mut st, Command::SetRigMix { rig, vol, pan, mute, solo }) {
            return tool_err(e);
        }
        ok_json(json!({"rig": rig, "vol": vol, "pan": pan, "mute": mute, "solo": solo}))
    }

    /// Load several independent rigs at once.
    fn load_rigs(&self, rigs_arg: Vec<RigArg>, active_arg: Option<usize>) -> Result<CallToolResult, McpError> {
        let active = active_arg.unwrap_or(0);
        let mut rigs = Vec::with_capacity(rigs_arg.len());
        for r in rigs_arg {
            let mut gv = r.graph;
            if let Err(e) = normalize_rig_graph(&mut gv) {
                return tool_err(format!("rig '{}': {e}", r.name));
            }
            let graph: Graph = match serde_json::from_value(gv) {
                Ok(g) => g,
                Err(e) => return tool_err(format!("rig '{}': invalid graph: {e}", r.name)),
            };
            rigs.push(Rig::new(r.name, graph, r.midi_device));
        }
        // Plain-language integrity check (names, active range, cable wiring).
        if let Err(e) = crate::session::MultiRigSession::new("mcp", rigs.clone(), active).validate() {
            return tool_err(format!("{e}"));
        }
        let mut st = self.state.lock().unwrap();
        if let Err(e) = send_cmd(&mut st, Command::LoadRigs { rigs: rigs.clone(), active }) {
            return tool_err(e);
        }
        // Mirror the merged patch locally so follow-up edits validate against
        // the real (offset) node ids.
        let merged = merge_rigs(&rigs);
        let summary = json!({
            "loaded": rigs.len(),
            "active": active,
            "nodes": merged.nodes.len(),
            "edges": merged.edges.len(),
        });
        st.graph = merged;
        if matches!(st.backend, Backend::Local(_)) {
            st.hw_ports.clear();
            // Immediate consistency; the engine re-publishes the same state
            // when it drains the command at the next block boundary.
            if let Ok(mut s) = st.rigs.lock() {
                s.rigs = rigs.iter().map(|r| crate::control::RigMeta {
                    name: r.name.clone(),
                    midi_device: r.midi_device,
                }).collect();
                s.active = active;
            }
        }
        let mut summary = summary;
        note_silent_claps(&st, &mut summary);
        ok_json(summary)
    }

    fn undo(&self) -> Result<CallToolResult, McpError> {
        if matches!(self.state.lock().unwrap().backend, Backend::Remote) {
            return Self::ui_bridge_tool("manage_session", json!({"action": "undo"}));
        }
        tool_err("manage_session(action='undo') needs the running app (kabelsalat mcp --attach)")
    }

    fn redo(&self) -> Result<CallToolResult, McpError> {
        if matches!(self.state.lock().unwrap().backend, Backend::Remote) {
            return Self::ui_bridge_tool("manage_session", json!({"action": "redo"}));
        }
        tool_err("manage_session(action='redo') needs the running app (kabelsalat mcp --attach)")
    }

    /// Add a standard rig to the running setup.
    fn add_rig(&self, name: Option<String>, plugin_id: Option<String>, cid: Option<String>) -> Result<CallToolResult, McpError> {
        let remote = matches!(self.state.lock().unwrap().backend, Backend::Remote);
        if remote {
            // The running app adds the rig itself: it keeps every rig's knobs
            // and synth state and loads non-Surge plugins on its UI thread.
            let mut a = json!({"action": "add"});
            if let Some(n) = &name { a["name"] = json!(n); }
            if let Some(p) = &plugin_id { a["plugin_id"] = json!(p); }
            if let Some(c) = &cid { a["cid"] = json!(c); }
            return Self::ui_bridge_tool("manage_racks", a);
        }
        if plugin_id.is_some() || cid.is_some() {
            return tool_err("manage_racks(action='add') with plugin_id/cid needs the running app (kabelsalat mcp --attach)");
        }
        self.edit_rigs(None, name)
    }

    /// Clone an existing rig into a new independent rig.
    fn clone_rig(&self, rig: Option<usize>, name_arg: Option<String>) -> Result<CallToolResult, McpError> {
        if matches!(self.state.lock().unwrap().backend, Backend::Remote) {
            let mut a = json!({"action": "clone"});
            if let Some(r) = rig { a["rig"] = json!(r); }
            if let Some(n) = &name_arg { a["name"] = json!(n); }
            return Self::ui_bridge_tool("manage_racks", a);
        }
        let mut st = self.state.lock().unwrap();
        let meta = match rig_meta(&st) { Ok(m) => m, Err(e) => return tool_err(e) };
        let (graphs, _) = control::split_rigs(&st.graph);
        let active_now = st.rigs.lock().map(|s| s.active).unwrap_or(0);
        let src = rig.unwrap_or(active_now);
        if src >= graphs.len() {
            return tool_err(format!("no rig {src}: there are {}", graphs.len()));
        }
        if graphs.len() >= control::MAX_RIGS {
            return tool_err(format!("at most {} rigs", control::MAX_RIGS));
        }
        let mut rigs: Vec<Rig> = graphs.into_iter().enumerate().map(|(i, g)| {
            let m = meta.get(i);
            let name = m.map(|m| m.name.clone()).filter(|n| !n.is_empty())
                .unwrap_or_else(|| format!("Rig {}", control::rig_letter(i)));
            Rig::new(name, g, m.and_then(|m| m.midi_device))
        }).collect();
        let used: Vec<String> = rigs.iter().map(|r| r.name.clone()).collect();
        let clone_name = name_arg
            .map(|s| s.trim().chars().take(24).collect::<String>())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| control::unique_clone_rig_name(&rigs[src].name, &used));
        let cloned = Rig::new(clone_name, rigs[src].graph.clone(), rigs[src].midi_device);
        rigs.push(cloned);
        let target = rigs.len() - 1;
        let mut mixes = [crate::engine::RigMix::DEFAULT; control::MAX_RIGS];
        if let Some(gp) = &st.graph_pub {
            if let Ok(g) = gp.lock() { mixes = g.mix; }
        }
        mixes[target.min(control::MAX_RIGS - 1)] = mixes[src.min(control::MAX_RIGS - 1)];
        if let Err(e) = send_cmd(&mut st, Command::LoadRigs { rigs: rigs.clone(), active: target }) {
            return tool_err(e);
        }
        for (i, m) in mixes.iter().enumerate().take(rigs.len()) {
            let _ = send_cmd(&mut st, Command::SetRigMix {
                rig: i as u8, vol: Some(m.vol), pan: Some(m.pan), mute: Some(m.mute), solo: Some(m.solo),
            });
        }
        st.graph = merge_rigs(&rigs);
        // The clone keeps its source's mark (#198).
        if let Some(mark) = st.rig_types.get(src).copied().flatten() {
            st.rig_types.resize(target + 1, None);
            st.rig_types[target] = Some(mark);
        }
        let metas: Vec<crate::control::RigMeta> = rigs.iter()
            .map(|r| crate::control::RigMeta { name: r.name.clone(), midi_device: r.midi_device }).collect();
        if matches!(st.backend, Backend::Local(_)) {
            if let Ok(mut s) = st.rigs.lock() { s.rigs = metas.clone(); s.active = target; }
        }
        let mut result = json!({"rigs": metas, "active": target});
        note_silent_claps(&st, &mut result);
        ok_json(result)
    }

    /// Rename one rig.
    fn rename_rig(&self, rig: usize, raw_name: String) -> Result<CallToolResult, McpError> {
        if matches!(self.state.lock().unwrap().backend, Backend::Remote) {
            return Self::ui_bridge_tool("manage_racks", json!({"action": "rename", "rig": rig, "name": raw_name}));
        }
        let name: String = raw_name.trim().chars().take(24).collect();
        if name.is_empty() { return tool_err("a rig name cannot be empty"); }
        let mut st = self.state.lock().unwrap();
        if let Err(e) = send_cmd(&mut st, Command::RenameRig { rig: rig.min(255) as u8, name: name_bytes(&name) }) {
            return tool_err(e);
        }
        ok_json(json!({"rig": rig, "name": name}))
    }

    /// Per-source strip mix (#73).
    fn set_strip_mix(&self, node: NodeId, pan: Option<f32>, mute: Option<bool>, solo: Option<bool>) -> Result<CallToolResult, McpError> {
        let mut st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            drop(st);
            return Self::ui_bridge_tool("mix", json!({
                "action": "set_strip_mix", "node": node, "pan": pan, "mute": mute, "solo": solo,
            }));
        }
        if st.graph.node(node).is_none() {
            return tool_err(format!("no node {node} in the patch (see inspect(what='graph'))"));
        }
        if let Err(e) = send_cmd(&mut st, Command::SetStripMix { node, pan, mute, solo }) {
            return tool_err(e);
        }
        ok_json(json!({"node": node, "pan": pan, "mute": mute, "solo": solo}))
    }

    /// Add an aux bus (issue #5).
    fn add_bus(&self, name_arg: Option<String>, rig_arg: Option<u8>) -> Result<CallToolResult, McpError> {
        let mut st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            drop(st);
            return Self::ui_bridge_tool("mix", json!({"action": "add_bus", "name": name_arg, "rig": rig_arg}));
        }
        let rig = rig_arg.unwrap_or(0);
        if !st.graph.nodes.iter().any(|n| n.rig == rig && matches!(n.kind, NodeKind::MasterOut)) {
            return tool_err(format!("rig {rig} has no master out for the bus to return to (see inspect(what='rigs'))"));
        }
        let buses = st.graph.nodes.iter().filter(|n| matches!(n.kind, NodeKind::Dsp(DspKind::Bus))).count();
        if buses >= crate::engine::MAX_BUSES {
            return tool_err(format!("at most {} aux buses", crate::engine::MAX_BUSES));
        }
        let label = name_arg.as_deref().map(str::trim).filter(|n| !n.is_empty()).map(|n| n.chars().take(24).collect::<String>())
            .unwrap_or_else(|| format!("BUS {}", (b'A' + buses as u8) as char));
        let name = name_bytes(&label);
        let kind = NodeKind::Dsp(DspKind::Bus);
        if let Err(e) = send_cmd(&mut st, Command::AddNode { kind: kind.clone(), name, rig, wire: true }) {
            return tool_err(e);
        }
        let id = st.graph.add_node(kind, name);
        st.graph.set_rig(id, rig);
        let before = st.graph.edges.len();
        st.graph.wire_bus(id);
        let cables: Vec<u32> = st.graph.edges[before..].iter().map(|e| e.id).collect();
        ok_json(json!({"bus": id, "name": label, "rig": rig, "cables": cables}))
    }

    /// Set one send into an aux bus (issue #5).
    fn set_send(&self, bus: NodeId, rig: Option<u8>, node: Option<NodeId>, level: Option<f32>, pre: Option<bool>) -> Result<CallToolResult, McpError> {
        let mut st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            drop(st);
            return Self::ui_bridge_tool("mix", json!({
                "action": "set_send", "bus": bus, "rig": rig, "node": node, "level": level, "pre": pre,
            }));
        }
        let from = match (rig, node) {
            (Some(r), None) => SendSource::Rig(r),
            (None, Some(n)) => SendSource::Node(n),
            _ => return tool_err("mix(action='set_send') needs exactly one source: rig (0-based index) or node (a node id)"),
        };
        if !st.graph.is_bus(bus) {
            return tool_err(format!("node {bus} is not an aux bus (mix(action='add_bus') makes one; inspect(what='sends') lists them)"));
        }
        match from {
            SendSource::Rig(r) if !st.graph.nodes.iter().any(|n| n.rig == r) => {
                return tool_err(format!("no rig {r} (see inspect(what='rigs'))"));
            }
            SendSource::Node(n) if st.graph.node(n).is_none() => return tool_err(format!("no node {n} in the patch (see inspect(what='graph'))")),
            SendSource::Node(n) if st.graph.is_bus(n) || st.graph.after_bus(n) => {
                return tool_err(format!("node {n} is a bus or one of a bus's inserts: it cannot send into a bus (feedback)"));
            }
            _ => {}
        }
        if let Err(e) = send_cmd(&mut st, Command::SetSend { from, bus, level, pre }) {
            return tool_err(e);
        }
        ok_json(json!({"bus": bus, "rig": rig, "node": node, "level": level, "pre": pre}))
    }

    /// List aux buses and sends (issue #5).
    fn get_sends(&self) -> Result<CallToolResult, McpError> {
        let st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            drop(st);
            return Self::ui_bridge_tool("inspect", json!({"what": "sends"}));
        }
        let buses: Vec<Value> = st.graph.nodes.iter().filter(|n| matches!(n.kind, NodeKind::Dsp(DspKind::Bus)))
            .map(|n| json!({"bus": n.id, "name": name_str(&n.name), "rig": n.rig})).collect();
        let sends: Vec<Value> = st.graph_pub.as_ref().and_then(|p| p.lock().ok().map(|g| g.sends)).iter().flatten()
            .filter(|x| x.bus != NodeId::MAX)
            .map(|x| {
                let from = match x.from {
                    SendSource::Rig(r) => json!({"rig": r}),
                    SendSource::Node(n) => json!({"node": n}),
                };
                json!({"from": from, "bus": x.bus, "level": x.level, "pre": x.pre})
            }).collect();
        ok_json(json!({"buses": buses, "sends": sends, "max_buses": crate::engine::MAX_BUSES}))
    }

    /// Place a source on output channels of the audio interface (#399).
    #[allow(clippy::too_many_arguments)]
    fn set_output_route(
        &self,
        source_arg: Option<String>,
        rig_arg: Option<u8>,
        bus_arg: Option<u32>,
        output_arg: Option<u32>,
        mono_arg: Option<bool>,
        level_db_arg: Option<f32>,
        pan_arg: Option<f32>,
    ) -> Result<CallToolResult, McpError> {
        let raw = json!({"source": source_arg, "rig": rig_arg, "bus": bus_arg, "output": output_arg, "mono": mono_arg, "level_db": level_db_arg, "pan": pan_arg});
        // Absent fields stay absent for the shared argument reader.
        let mut raw = Value::Object(raw.as_object().into_iter().flatten().filter(|(k, v)| !v.is_null() || k.as_str() == "output").map(|(k, v)| (k.clone(), v.clone())).collect());
        let mut st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            drop(st);
            raw["action"] = json!("set_output_route");
            return Self::ui_bridge_tool("mix", raw);
        }
        let source = match crate::out_routes::parse_source(&raw) {
            Ok(s) => s,
            Err(e) => return tool_err(e),
        };
        match source {
            OutSource::Bus(SendSource::Rig(r)) if !st.graph.nodes.iter().any(|n| n.rig == r) => return tool_err(format!("no rig {r} (see inspect(what='rigs'))")),
            OutSource::Bus(SendSource::Node(n)) if !st.graph.is_bus(n) => return tool_err(format!("node {n} is not an aux bus (inspect(what='output_routes') lists the buses; a rig bus is rig=)")),
            _ => {}
        }
        let to = match crate::out_routes::parse_target(&raw) {
            Ok(t) => t,
            Err(e) => return tool_err(e),
        };
        if to.is_some() {
            let held = st.graph_pub.as_ref().and_then(|p| p.lock().ok().map(|g| g.out_routes));
            let n = held.iter().flatten().flatten().filter(|r| r.source != source).count();
            if n >= crate::engine::MAX_OUT_ROUTES {
                return tool_err(format!("{} sources already have outputs of their own, the most kabelsalat serves at once", crate::engine::MAX_OUT_ROUTES));
            }
        }
        if let Err(e) = send_cmd(&mut st, Command::SetOutRoute { source, to }) {
            return tool_err(e);
        }
        let channels = st.graph_pub.as_ref().and_then(|p| p.lock().ok().map(|g| g.out_channels as usize)).unwrap_or(2);
        ok_json(crate::out_routes::route_json(source, "", to, channels))
    }

    /// List the stage output matrix (#399).
    fn get_output_routes(&self) -> Result<CallToolResult, McpError> {
        let st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            drop(st);
            return Self::ui_bridge_tool("inspect", json!({"what": "output_routes"}));
        }
        let (held, channels) = st.graph_pub.as_ref().and_then(|p| p.lock().ok().map(|g| (g.out_routes, g.out_channels as usize)))
            .unwrap_or(([None; crate::engine::MAX_OUT_ROUTES], 2));
        let one = |s: OutSource, name: &str| crate::out_routes::route_json(s, name, held.iter().flatten().find(|r| r.source == s).map(|r| r.to), channels);
        let mut sources = vec![one(OutSource::Master, "Master"), one(OutSource::Click, "Click"), one(OutSource::Player, "Backing track")];
        let mut rigs: Vec<u8> = st.graph.nodes.iter().map(|n| n.rig).collect();
        rigs.sort();
        rigs.dedup();
        sources.extend(rigs.iter().map(|&r| one(OutSource::Bus(SendSource::Rig(r)), &format!("rig {r}"))));
        sources.extend(st.graph.nodes.iter().filter(|n| matches!(n.kind, NodeKind::Dsp(DspKind::Bus)))
            .map(|n| one(OutSource::Bus(SendSource::Node(n.id)), name_str(&n.name))));
        ok_json(json!({"output_channels": channels, "sources": sources, "max_assignments": crate::engine::MAX_OUT_ROUTES}))
    }

    /// Remove an aux bus (issue #5).
    fn remove_bus(&self, bus: NodeId) -> Result<CallToolResult, McpError> {
        let mut st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            drop(st);
            return Self::ui_bridge_tool("mix", json!({"action": "remove_bus", "bus": bus}));
        }
        if !st.graph.is_bus(bus) {
            return tool_err(format!("node {bus} is not an aux bus (inspect(what='sends') lists them)"));
        }
        if let Err(e) = send_cmd(&mut st, Command::RemoveNode(bus)) {
            return tool_err(e);
        }
        st.graph.remove_node(bus);
        ok_json(json!({"removed": bus}))
    }

    /// Bypass one rack unit (#74, #305).
    fn set_node_bypass(&self, node: NodeId, bypass_arg: Option<bool>) -> Result<CallToolResult, McpError> {
        let mut st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            drop(st);
            return Self::ui_bridge_tool("patch", json!({"action": "set_bypass", "node": node, "bypass": bypass_arg}));
        }
        if st.graph.node(node).is_none() {
            return tool_err(format!("no node {node} in the patch (see inspect(what='graph'))"));
        }
        let bypass = bypass_arg.unwrap_or(true);
        if let Err(e) = send_cmd(&mut st, Command::SetStripBypass { node, bypass }) {
            return tool_err(e);
        }
        ok_json(json!({"node": node, "bypass": bypass}))
    }

    /// Duplicate one rack unit (#305).
    fn duplicate_node(&self, node: NodeId, rig_arg: Option<u8>, name_arg: Option<String>) -> Result<CallToolResult, McpError> {
        let mut st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            drop(st);
            let mut a = json!({"action": "duplicate_node", "node": node});
            if let Some(r) = rig_arg { a["rig"] = json!(r); }
            if let Some(n) = &name_arg { a["name"] = json!(n); }
            return Self::ui_bridge_tool("patch", a);
        }
        let Some(src) = st.graph.node(node).cloned() else {
            return tool_err(format!("no node {node} in the patch (see inspect(what='graph'))"));
        };
        if matches!(src.kind, NodeKind::Keys | NodeKind::MasterOut) {
            return tool_err(format!("node {node} ({}) cannot be duplicated", name_str(&src.name)));
        }
        let rig = rig_arg.unwrap_or(src.rig);
        let base_name = name_arg.as_deref().map(str::trim).filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| {
                let raw = name_str(&src.name).trim();
                let mut n = 2usize;
                loop {
                    let cand = format!("{raw} {n}");
                    let short: String = cand.chars().take(24).collect();
                    if !st.graph.nodes.iter().any(|x| name_str(&x.name).eq_ignore_ascii_case(&short)) {
                        break short;
                    }
                    n += 1;
                }
            });
        let name = name_bytes(&base_name);
        let wire = match &src.kind {
            NodeKind::Clap { plugin_id } => {
                !crate::plugins::clap_id_is_effect(plugin_id.as_str(), &crate::host::list_clap_plugins())
            }
            NodeKind::Vst3 { plugin_id } => {
                !crate::plugins::vst3_id_is_effect(plugin_id.as_str(), &crate::vst3::list_vst3_plugins())
            }
            NodeKind::Lv2 { uri } => {
                crate::lv2::discover().iter().any(|p| p.uri == uri.as_str() && p.is_instrument)
            }
            NodeKind::Dsp(DspKind::Bus) => true,
            _ => false,
        };
        if let Err(e) = send_cmd(&mut st, Command::AddNode { kind: src.kind.clone(), name, rig, wire }) {
            return tool_err(e);
        }
        let id = st.graph.add_node(src.kind.clone(), name);
        st.graph.set_rig(id, rig);
        let before = st.graph.edges.len();
        if wire {
            if matches!(src.kind, NodeKind::Dsp(DspKind::Bus)) {
                st.graph.wire_bus(id);
            } else {
                let _ = st.graph.wire_instrument(id);
            }
        }
        let cables: Vec<u32> = st.graph.edges[before..].iter().map(|e| e.id).collect();
        let mut result = json!({
            "node": id,
            "source": node,
            "name": name_str(&name),
            "rig": rig,
            "cables": cables,
        });
        note_silent_claps(&st, &mut result);
        ok_json(result)
    }

    /// Initialize (reset) a unit's rack knobs to defaults (#305).
    fn reset_node_params(&self, node_id: NodeId) -> Result<CallToolResult, McpError> {
        let mut st = self.state.lock().unwrap();
        let Some(node) = st.graph.node(node_id).cloned() else {
            return tool_err(format!("no node {node_id} in the patch (see inspect(what='graph'))"));
        };
        let specs = crate::engine::knob_specs(&node.kind);
        let mut reset: Vec<Value> = Vec::new();
        for k in specs {
            if let Some(param) = k.param {
                let val = k.default as f64;
                if let Err(e) = send_cmd(&mut st, Command::SetParam { node: node_id, param, value: val }) {
                    return tool_err(e);
                }
                reset.push(json!({"label": k.label, "param": param, "value": k.default}));
            }
        }
        if reset.is_empty() {
            if let NodeKind::Lv2 { uri } = &node.kind {
                for c in crate::lv2::control_descs_for_uri(uri.as_str()) {
                    let span = (c.max - c.min).abs();
                    let norm = if span > 1e-9 { ((c.default - c.min) / (c.max - c.min)).clamp(0.0, 1.0) } else { 0.0 };
                    if let Err(e) = send_cmd(&mut st, Command::SetParam { node: node_id, param: c.index as u32, value: norm as f64 }) {
                        return tool_err(e);
                    }
                    reset.push(json!({"label": c.name, "param": c.index, "value": norm}));
                }
            }
        }
        ok_json(json!({
            "node": node_id,
            "name": name_str(&node.name),
            "reset_count": reset.len(),
            "knobs": reset,
        }))
    }

    /// Randomize a unit's parameters within sensible musical bounds (#305).
    fn randomize_node_params(&self, node_id: NodeId, amount_arg: Option<f64>, seed_arg: Option<u64>) -> Result<CallToolResult, McpError> {
        let mut st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            drop(st);
            let mut a = json!({"action": "randomize_params", "node": node_id});
            if let Some(amt) = amount_arg { a["amount"] = json!(amt); }
            if let Some(seed) = seed_arg { a["seed"] = json!(seed); }
            return Self::ui_bridge_tool("patch", a);
        }
        let Some(node) = st.graph.node(node_id).cloned() else {
            return tool_err(format!("no node {node_id} in the patch (see inspect(what='graph'))"));
        };
        let amount = amount_arg.unwrap_or(1.0).clamp(0.0, 1.0) as f32;
        let mut rng = seed_arg.unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos() as u64)
                .unwrap_or(0x5eed_cafe)
                ^ ((node_id as u64).wrapping_mul(0x9e37_79b9))
        });
        let specs = crate::engine::knob_specs(&node.kind);
        let has_other = specs.len() > 1;
        let mut changed: Vec<Value> = Vec::new();
        for k in specs {
            if k.hidden { continue; }
            let Some((lo, hi)) = crate::engine::knob_random_bounds(&node.kind, k.label, k.param, has_other) else { continue };
            let Some(param) = k.param else { continue };
            let r = crate::engine::next_rand_f32(&mut rng);
            let target = lo + r * (hi - lo);
            let mut val = k.default + (target - k.default) * amount;
            if k.steps >= 2 {
                let n = (k.steps - 1) as f32;
                val = (val.clamp(0.0, 1.0) * n).round() / n;
            } else {
                val = val.clamp(0.0, 1.0);
            }
            if let Err(e) = send_cmd(&mut st, Command::SetParam { node: node_id, param, value: val as f64 }) {
                return tool_err(e);
            }
            changed.push(json!({"label": k.label, "param": param, "value": val}));
        }
        if changed.is_empty() {
            if let NodeKind::Lv2 { uri } = &node.kind {
                for c in crate::lv2::control_descs_for_uri(uri.as_str()).into_iter().take(12) {
                    let r = crate::engine::next_rand_f32(&mut rng);
                    let target = 0.15 + r * 0.70;
                    let span = (c.max - c.min).abs();
                    let def_norm = if span > 1e-9 { ((c.default - c.min) / (c.max - c.min)).clamp(0.0, 1.0) } else { 0.5 };
                    let val = (def_norm + (target - def_norm) * amount).clamp(0.0, 1.0);
                    if let Err(e) = send_cmd(&mut st, Command::SetParam { node: node_id, param: c.index as u32, value: val as f64 }) {
                        return tool_err(e);
                    }
                    changed.push(json!({"label": c.name, "param": c.index, "value": val}));
                }
            }
        }
        ok_json(json!({
            "node": node_id,
            "name": name_str(&node.name),
            "randomized_count": changed.len(),
            "knobs": changed,
        }))
    }

    /// Add an insert to a strip's chain (#74).
    #[allow(clippy::too_many_arguments)]
    fn add_insert(
        &self,
        source: Option<NodeId>,
        kind: String,
        dsp: Option<String>,
        uri: Option<String>,
        plugin_id: Option<String>,
        cid: Option<String>,
        name: Option<String>,
    ) -> Result<CallToolResult, McpError> {
        let mut a = json!({"action": "add_insert", "kind": kind});
        if let Some(s) = source { a["source"] = json!(s); }
        if let Some(d) = &dsp { a["dsp"] = json!(d); }
        if let Some(u) = &uri { a["uri"] = json!(u); }
        if let Some(p) = &plugin_id { a["plugin_id"] = json!(p); }
        if let Some(c) = &cid { a["cid"] = json!(c); }
        if let Some(n) = &name { a["name"] = json!(n); }
        if !matches!(self.state.lock().unwrap().backend, Backend::Remote) {
            return tool_err("patch(action='add_insert') needs the running app (kabelsalat mcp --attach): it edits the rack's cables");
        }
        Self::ui_bridge_tool("patch", a)
    }

    /// Remove an insert from a strip's chain (#74).
    fn remove_insert(&self, fx: NodeId, source: Option<NodeId>) -> Result<CallToolResult, McpError> {
        let mut a = json!({"action": "remove_insert", "fx": fx});
        if let Some(s) = source { a["source"] = json!(s); }
        if !matches!(self.state.lock().unwrap().backend, Backend::Remote) {
            return tool_err("patch(action='remove_insert') needs the running app (kabelsalat mcp --attach): it edits the rack's cables");
        }
        Self::ui_bridge_tool("patch", a)
    }

    /// Rename one strip/node (#77).
    fn rename_strip(&self, node: NodeId, raw_name: String) -> Result<CallToolResult, McpError> {
        if matches!(self.state.lock().unwrap().backend, Backend::Remote) {
            return Self::ui_bridge_tool("patch", json!({"action": "rename_node", "node": node, "name": raw_name}));
        }
        let name: String = raw_name.trim().chars().take(24).collect();
        if name.is_empty() { return tool_err("a node/strip name cannot be empty"); }
        let mut st = self.state.lock().unwrap();
        if st.graph.node(node).is_none() {
            return tool_err(format!("no node {node} in the patch (see inspect(what='graph'))"));
        }
        if let Err(e) = send_cmd(&mut st, Command::RenameNode { node, name: name_bytes(&name) }) {
            return tool_err(e);
        }
        if let Some(n) = st.graph.nodes.iter_mut().find(|n| n.id == node) {
            n.name = name_bytes(&name);
        }
        ok_json(json!({"node": node, "name": name}))
    }

    /// Set a strip's colour (#77).
    fn set_strip_color(&self, node: NodeId, color: String) -> Result<CallToolResult, McpError> {
        if !matches!(self.state.lock().unwrap().backend, Backend::Remote) {
            return tool_err("mix(action='set_strip_color') needs the running app (kabelsalat mcp --attach): the colour is session state the app owns");
        }
        Self::ui_bridge_tool("mix", json!({"action": "set_strip_color", "node": node, "color": color}))
    }

    /// Move a strip in the display order (#77).
    fn move_strip(&self, node: NodeId, to: u64) -> Result<CallToolResult, McpError> {
        if !matches!(self.state.lock().unwrap().backend, Backend::Remote) {
            return tool_err("mix(action='move_strip') needs the running app (kabelsalat mcp --attach): the order is session state the app owns");
        }
        Self::ui_bridge_tool("mix", json!({"action": "move_strip", "node": node, "to": to}))
    }

    /// Collapse a strip (#77).
    fn collapse_strip(&self, node: NodeId, collapsed: Option<bool>) -> Result<CallToolResult, McpError> {
        if !matches!(self.state.lock().unwrap().backend, Backend::Remote) {
            return tool_err("mix(action='collapse_strip') needs the running app (kabelsalat mcp --attach): the collapse flag is session state the app owns");
        }
        Self::ui_bridge_tool("mix", json!({"action": "collapse_strip", "node": node, "collapsed": collapsed}))
    }

    /// Query quick knobs on mixer strips (#107).
    fn get_strip_knobs(&self, node_arg: Option<NodeId>) -> Result<CallToolResult, McpError> {
        if !matches!(self.state.lock().unwrap().backend, Backend::Remote) {
            return tool_err("inspect(what='strip_knobs') needs the running app (kabelsalat mcp --attach): quick knob assignments are session state the app owns");
        }
        let mut a = json!({"what": "strip_knobs"});
        if let Some(node) = node_arg { a["node"] = json!(node); }
        Self::ui_bridge_tool("inspect", a)
    }

    /// Assign a mixer strip slot's quick knob (#107).
    fn set_strip_knob(&self, node: NodeId, knob: String) -> Result<CallToolResult, McpError> {
        if !matches!(self.state.lock().unwrap().backend, Backend::Remote) {
            return tool_err("mix(action='set_strip_knob') needs the running app (kabelsalat mcp --attach): quick knob assignments are session state the app owns");
        }
        Self::ui_bridge_tool("mix", json!({"action": "set_strip_knob", "node": node, "knob": knob}))
    }

    /// Delete one rig.
    fn delete_rig(&self, rig: usize, confirm: bool) -> Result<CallToolResult, McpError> {
        if !confirm {
            return tool_err("not deleted: pass confirm=true (ask the user first)");
        }
        if matches!(self.state.lock().unwrap().backend, Backend::Remote) {
            // The running app deletes the rig itself: every other rig keeps
            // its knobs, synth state and type mark (#198).
            return Self::ui_bridge_tool("manage_racks", json!({"action": "delete", "rig": rig, "confirm": true}));
        }
        self.edit_rigs(Some(rig), None)
    }

    /// Save one rig as a named rig preset.
    fn save_rig(&self, name: String, rig: Option<usize>) -> Result<CallToolResult, McpError> {
        if matches!(self.state.lock().unwrap().backend, Backend::Remote) {
            let mut a = json!({"action": "save_preset", "name": name});
            if let Some(r) = rig { a["rig"] = json!(r); }
            return Self::ui_bridge_tool("manage_racks", a);
        }
        let st = self.state.lock().unwrap();
        let meta = match rig_meta(&st) { Ok(m) => m, Err(e) => return tool_err(e) };
        let (graphs, _) = control::split_rigs(&st.graph);
        let active = st.rigs.lock().map(|s| s.active).unwrap_or(0);
        let rig = rig.unwrap_or(active);
        if rig >= graphs.len() {
            return tool_err(format!("no rig {rig}: there are {}", graphs.len()));
        }
        let rig_name = meta.get(rig).map(|m| m.name.clone()).filter(|n| !n.is_empty())
            .unwrap_or_else(|| format!("Rig {}", control::rig_letter(rig)));
        let sess = crate::session::Session::new(name.trim(), graphs[rig].clone());
        let mut preset = crate::session::RigPreset::new(name.trim(), rig_name.clone(), sess);
        preset.midi_device = meta.get(rig).and_then(|m| m.midi_device);
        if let Some(gp) = &st.graph_pub {
            if let Ok(g) = gp.lock() {
                preset.mix = g.mix[rig.min(control::MAX_RIGS - 1)];
            }
        }
        if let Err(e) = crate::config::libraries::check_folder(&st.rig_presets_dir) {
            return tool_err(format!("save_preset failed: {e}"));
        }
        let path = match crate::session::RigPreset::package_path(&st.rig_presets_dir, &name) {
            Ok(p) => p,
            Err(e) => return tool_err(format!("{e:#}")),
        };
        if let Err(e) = preset.save(&path) {
            return tool_err(format!("save_preset failed: {e:#}"));
        }
        ok_json(json!({"saved": preset.name, "rig": rig, "rig_name": rig_name, "path": path.display().to_string()}))
    }

    /// Load a saved rig preset (as a new rig or replacing an existing rig).
    fn load_rig(&self, name: String, rig: Option<usize>) -> Result<CallToolResult, McpError> {
        if matches!(self.state.lock().unwrap().backend, Backend::Remote) {
            let mut a = json!({"action": "load_preset", "name": name});
            if let Some(r) = rig { a["rig"] = json!(r); }
            return Self::ui_bridge_tool("manage_racks", a);
        }
        let mut st = self.state.lock().unwrap();
        let path = match crate::session::RigPreset::package_path(&st.rig_presets_dir, &name) {
            Ok(p) => p,
            Err(e) => return tool_err(format!("{e:#}")),
        };
        let preset = match crate::session::RigPreset::load(&path) {
            Ok(p) => p,
            Err(e) => return tool_err(format!("load_preset failed: {e:#}")),
        };
        let meta = match rig_meta(&st) { Ok(m) => m, Err(e) => return tool_err(e) };
        let (graphs, _) = control::split_rigs(&st.graph);
        let mut rigs: Vec<Rig> = graphs.into_iter().enumerate().map(|(i, g)| {
            let m = meta.get(i);
            let name = m.map(|m| m.name.clone()).filter(|n| !n.is_empty())
                .unwrap_or_else(|| format!("Rig {}", control::rig_letter(i)));
            Rig::new(name, g, m.and_then(|m| m.midi_device))
        }).collect();
        let mut mixes = [crate::engine::RigMix::DEFAULT; control::MAX_RIGS];
        if let Some(gp) = &st.graph_pub {
            if let Ok(g) = gp.lock() { mixes = g.mix; }
        }
        let preset_rig_name = if preset.rig_name.trim().is_empty() { preset.name.clone() } else { preset.rig_name.clone() };
        let loaded_rig = Rig::new(preset_rig_name.clone(), preset.session.graph.clone(), preset.midi_device);
        let target = match rig {
            None => {
                if rigs.len() >= control::MAX_RIGS { return tool_err(format!("at most {} rigs", control::MAX_RIGS)); }
                rigs.push(loaded_rig);
                rigs.len() - 1
            }
            Some(r) => {
                if r >= rigs.len() { return tool_err(format!("no rig {r}: there are {}", rigs.len())); }
                rigs[r] = loaded_rig;
                r
            }
        };
        mixes[target.min(control::MAX_RIGS - 1)] = preset.mix;
        let bases = control::rig_bases(&rigs);
        if let Err(e) = send_cmd(&mut st, Command::LoadRigs { rigs: rigs.clone(), active: target }) {
            return tool_err(e);
        }
        for p in preset.session.params() {
            let _ = send_cmd(&mut st, Command::SetParam { node: bases[target] + p.node, param: p.param, value: p.value });
        }
        for (i, m) in mixes.iter().enumerate().take(rigs.len()) {
            let _ = send_cmd(&mut st, Command::SetRigMix {
                rig: i as u8, vol: Some(m.vol), pan: Some(m.pan), mute: Some(m.mute), solo: Some(m.solo),
            });
        }
        st.graph = merge_rigs(&rigs);
        let metas: Vec<crate::control::RigMeta> = rigs.iter()
            .map(|r| crate::control::RigMeta { name: r.name.clone(), midi_device: r.midi_device }).collect();
        if let Ok(mut s) = st.rigs.lock() { s.rigs = metas.clone(); s.active = target; }
        ok_json(json!({"loaded": preset.name, "rig": target, "rigs": metas, "active": target}))
    }

    /// Load a starter template, replacing the patch.
    fn load_template(&self, name: String) -> Result<CallToolResult, McpError> {
        if matches!(self.state.lock().unwrap().backend, Backend::Remote) {
            return Self::ui_bridge_tool("manage_session", json!({"action": "load_template", "name": name}));
        }
        let raw_name = name;
        let name = raw_name.to_lowercase();
        if matches!(name.as_str(), "demo" | "multi_rig" | "rigs") {
            return tool_err(format!("demo and multi_rig are demo patches of the running app; headless templates are {}", template_ids()));
        }
        let Some(t) = crate::session::Template::from_name(&name) else {
            return tool_err(format!("unknown template '{}' (use {}, demo, multi_rig)", raw_name, template_ids()));
        };
        let s = t.session();
        let mut st = self.state.lock().unwrap();
        if let Err(e) = send_cmd(&mut st, Command::LoadGraph { graph: s.graph.clone() }) {
            return tool_err(e);
        }
        for p in s.params() {
            let _ = send_cmd(&mut st, Command::SetParam { node: p.node, param: p.param, value: p.value });
        }
        st.graph = s.graph.clone();
        for x in s.sends() {
            let _ = send_cmd(&mut st, Command::SetSend { from: x.from, bus: x.bus, level: Some(x.level), pre: Some(x.pre) });
        }
        st.open_session = None;
        st.setlist = s.setlist.clone();
        if st.setlist.has_gates() {
            let _ = send_setlist_zones(&mut st);
        }
        // A single-graph load leaves no rig list (the app's multi-rig path
        // owns rig names; LoadGraph resets the engine's list too).
        if let Ok(mut r) = st.rigs.lock() { r.rigs.clear(); r.active = 0; }
        let mut result = json!({
            "loaded": t.title(),
            "nodes": s.graph.nodes.iter().map(|n| json!({"id": n.id, "name": name_str(&n.name), "rig": n.rig})).collect::<Vec<_>>(),
            "edges": s.graph.edges.len(),
        });
        note_silent_claps(&st, &mut result);
        ok_json(result)
    }

    /// List saved FX chains (#429).
    fn list_fx_chains(&self) -> Result<CallToolResult, McpError> {
        let st = self.state.lock().unwrap();
        if !matches!(st.backend, Backend::Remote) {
            let dir = st.fx_chains_dir.clone();
            drop(st);
            let chains: Vec<_> = crate::ui::list_chain_units(&dir).into_iter()
                .map(|(name, units)| json!({"name": name, "units": units})).collect();
            return ok_json(json!({"chains": chains}));
        }
        drop(st);
        Self::ui_bridge_tool("inspect", json!({"what": "fx_chains"}))
    }

    /// List saved single-rig presets.
    fn list_rig_presets(&self) -> Result<CallToolResult, McpError> {
        let st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            return Self::ui_bridge_tool("inspect", json!({"what": "rig_presets"}));
        }
        let presets = crate::session::list_rig_presets(&st.rig_presets_dir);
        ok_json(json!({"presets": presets}))
    }

    fn get_rigs(&self) -> Result<CallToolResult, McpError> {
        let st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            let reply = match bridge::request(&json!({"op": "query", "name": "get_rigs"})) {
                Ok(r) => r,
                Err(e) => return tool_err(format!("{e:#}")),
            };
            if reply.get("ok").and_then(Value::as_bool) != Some(true) {
                return tool_err(
                    reply.get("error").and_then(Value::as_str).unwrap_or("bridge query failed"),
                );
            }
            let data = reply.get("data").cloned().unwrap_or(Value::Null);
            // The rig types live in the app (#198): ask it, and answer
            // without them only when it cannot say.
            let types = bridge::request(&json!({"op": "ui", "tool": "inspect", "args": {"what": "keyboard"}})).ok()
                .and_then(|r| r.get("data").cloned())
                .and_then(|d| d.as_str().and_then(|s| serde_json::from_str::<Value>(s).ok()).or(Some(d)))
                .and_then(|d| d.get("rigs").and_then(Value::as_array).cloned())
                .unwrap_or_default();
            return ok_json(with_rig_types(data, &types));
        }
        let snap = match st.rigs.lock() {
            Ok(s) => serde_json::to_value(&*s),
            Err(_) => return tool_err("rig snapshot lock poisoned"),
        };
        let types: Vec<Value> = (0..headless_rig_count(&st)).map(|r| headless_rig_type(&st, r)).collect();
        match snap {
            Ok(v) => ok_json(with_rig_types(v, &types)),
            Err(e) => tool_err(format!("serializing rig snapshot: {e}")),
        }
    }

    /// The Navigator's rows (#108).
    fn list_channels(&self, filter: Option<String>) -> Result<CallToolResult, McpError> {
        if !matches!(self.state.lock().unwrap().backend, Backend::Remote) {
            return tool_err("inspect(what='channels') needs the running app (kabelsalat mcp --attach): strip names, colours and order are session state the app owns; headless, use inspect(what='rigs') and inspect(what='graph')");
        }
        Self::ui_bridge_tool("inspect", json!({ "what": "channels", "filter": filter }))
    }

    /// List built-in units and installed CLAP, VST3, and LV2 plugins, organized by type.
    fn list_plugins(
        &self,
        plugin_type: Option<String>,
        category: Option<String>,
        format: Option<String>,
        query: Option<String>,
        limit: Option<u64>,
        shelf: Option<String>,
    ) -> Result<CallToolResult, McpError> {
        let filter_args = json!({
            "type": plugin_type,
            "category": category,
            "format": format,
            "query": query,
            "limit": limit,
            "shelf": shelf,
        });
        // The shelf is the config file's, which the app and headless MCP share.
        let filter = match crate::plugins::PluginListFilter::from_args(&filter_args) {
            Ok(f) => f.on_shelf(&crate::plugins::Shelf::load()),
            Err(e) => return tool_err(e),
        };
        let clap = crate::host::list_clap_plugins();
        let lv2 = crate::lv2::discover();
        let vst3 = crate::vst3::list_vst3_plugins();
        ok_json(crate::plugins::list_plugins_json(&clap, &lv2, &vst3, &filter))
    }

    /// List the MIDI-effect units a rig can host.
    fn list_midi_fx(&self) -> Result<CallToolResult, McpError> {
        let lv2: Vec<_> = crate::lv2::discover()
            .into_iter()
            .filter(|p| p.is_midi_fx)
            .map(|p| json!({"uri": p.uri, "name": p.name}))
            .collect();
        let clap: Vec<_> = crate::host::list_clap_plugins()
            .into_iter()
            .filter(crate::host::is_note_effect)
            .map(|p| json!({"plugin_id": p.id, "name": p.name, "vendor": p.vendor}))
            .collect();
        ok_json(json!({
            "builtin": [{"name": "Transpose", "add_with": "patch(action='add_node', kind='midi_fx', semis=...)"}],
            "lv2": lv2,
            "clap": clap,
        }))
    }

    /// Where plugins are searched (#414).
    fn list_plugin_folders(&self) -> Result<CallToolResult, McpError> {
        if matches!(self.state.lock().unwrap().backend, Backend::Remote) {
            return Self::ui_bridge_tool("inspect", json!({"what": "plugin_folders"}));
        }
        ok_json(crate::plugin_dirs::describe(&crate::plugin_dirs::current(), |p| Some(p.is_dir())))
    }

    /// Press a key.
    fn note_on(&self, note: u8, velocity_arg: Option<f32>, source_arg: Option<String>) -> Result<CallToolResult, McpError> {
        if note > 127 {
            return tool_err("note must be 0..=127");
        }
        let source = match parse_source(source_arg.as_deref()) {
            Ok(s) => s,
            Err(e) => return tool_err(e),
        };
        let velocity = velocity_arg.unwrap_or(0.8).clamp(0.0, 1.0);
        let mut st = self.state.lock().unwrap();
        if let Err(e) = send_cmd(&mut st, Command::NoteOn { note, velocity, source, channel: 0 }) {
            return tool_err(e);
        }
        ok_json(json!({"note": note, "velocity": velocity, "source": format!("{source:?}")}))
    }

    /// Release a key.
    fn note_off(&self, note: u8, source_arg: Option<String>) -> Result<CallToolResult, McpError> {
        if note > 127 {
            return tool_err("note must be 0..=127");
        }
        let source = match parse_source(source_arg.as_deref()) {
            Ok(s) => s,
            Err(e) => return tool_err(e),
        };
        let mut st = self.state.lock().unwrap();
        if let Err(e) = send_cmd(&mut st, Command::NoteOff { note, source, channel: 0 }) {
            return tool_err(e);
        }
        ok_json(json!({"note": note, "source": format!("{source:?}")}))
    }

    /// Start the transport.
    fn transport_play(&self) -> Result<CallToolResult, McpError> {
        let mut st = self.state.lock().unwrap();
        if let Err(e) = send_cmd(&mut st, Command::TransportPlay) {
            return tool_err(e);
        }
        st.playing = !st.count_in_enabled;
        st.graph.set_all_playing(true);
        ok_json(json!({
            "playing": st.playing,
            "counting_in": st.count_in_enabled,
            "count_in_enabled": st.count_in_enabled,
            "count_in_bars": st.count_in_bars,
        }))
    }

    /// Stop the transport.
    fn transport_stop(&self) -> Result<CallToolResult, McpError> {
        let mut st = self.state.lock().unwrap();
        if let Err(e) = send_cmd(&mut st, Command::TransportStop) {
            return tool_err(e);
        }
        st.playing = false;
        st.graph.set_all_playing(false);
        ok_json(json!({"playing": false, "counting_in": false}))
    }

    /// Per-instrument transport: start/stop one node.
    fn set_node_playing(&self, node: NodeId, playing: bool) -> Result<CallToolResult, McpError> {
        let mut st = self.state.lock().unwrap();
        if let Err(e) = refresh_remote(&mut st) {
            return tool_err(e);
        }
        match st.graph.node(node) {
            None => return tool_err(format!("node {node} does not exist")),
            Some(n) if !n.kind.supports_transport() => {
                return tool_err(format!("node {node} ({}) has no transport (only metronomes start/stop)", name_str(&n.name)))
            }
            Some(_) => {}
        }
        if let Err(e) = send_cmd(&mut st, Command::SetNodePlaying { node, playing }) {
            return tool_err(e);
        }
        st.graph.set_playing(node, playing);
        ok_json(json!({"node": node, "playing": playing}))
    }

    /// Set the metronome tempo.
    fn set_bpm(&self, bpm_arg: f32) -> Result<CallToolResult, McpError> {
        let mut st = self.state.lock().unwrap();
        let bpm = bpm_arg.clamp(20.0, 300.0);
        if let Err(e) = send_cmd(&mut st, Command::SetBpm { bpm }) {
            return tool_err(e);
        }
        ok_json(json!({"bpm": bpm}))
    }

    /// Set the time signature.
    fn set_time_signature(&self, numerator: u8, denominator: u8) -> Result<CallToolResult, McpError> {
        let sig = match crate::transport::TimeSig::checked(numerator as u64, denominator as u64) {
            Ok(sig) => sig,
            Err(e) => return tool_err(e),
        };
        let mut st = self.state.lock().unwrap();
        if let Err(e) = send_cmd(&mut st, Command::SetTimeSignature { num: sig.num, den: sig.den }) {
            return tool_err(e);
        }
        ok_json(sig.to_json())
    }

    /// Open or leave Show mode, the locked stage screen (#210).
    fn set_show_mode(&self, on: bool) -> Result<CallToolResult, McpError> {
        let st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            drop(st);
            return Self::ui_bridge_tool("manage_setlist", json!({"action": "set_show_mode", "on": on}));
        }
        tool_err("Show mode is a screen of the running app (connect with --attach)")
    }

    /// Lock or unlock the rack for editing.
    fn set_rack_locked(&self, locked: bool) -> Result<CallToolResult, McpError> {
        let st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            drop(st);
            return Self::ui_bridge_tool("manage_session", json!({"action": "set_rack_locked", "locked": locked}));
        }
        tool_err("Rack edit lock is a state of the running app (connect with --attach)")
    }

    /// Star or unstar a plugin (#307).
    fn set_plugin_favorite(&self, plugin: String, favorite: bool) -> Result<CallToolResult, McpError> {
        let remote = matches!(self.state.lock().unwrap().backend, Backend::Remote);
        if remote {
            return Self::ui_bridge_tool("patch", json!({"action": "set_plugin_favorite", "plugin": plugin, "favorite": favorite}));
        }
        // Headless: the same config file the app reads at start.
        let clap = crate::host::list_clap_plugins();
        let lv2 = crate::lv2::discover();
        let vst3 = crate::vst3::list_vst3_plugins();
        let all = crate::plugins::entries(&clap, &lv2, &vst3);
        let e = match crate::plugins::find_plugin(&all, &plugin) {
            Ok(e) => e,
            Err(e) => return tool_err(e),
        };
        let mut shelf = crate::plugins::Shelf::load();
        if shelf.set_favorite(&e.key(), favorite) {
            if let Err(err) = shelf.save() {
                return tool_err(format!("favorites not saved: {err}"));
            }
        }
        ok_json(json!({
            "plugin": e.key(),
            "name": e.name(),
            "favorite": favorite,
            "favorites": shelf.keys(crate::plugins::ShelfView::Favorites),
        }))
    }

    /// All notes off on every rig (#210).
    fn panic(&self) -> Result<CallToolResult, McpError> {
        let mut st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            drop(st);
            return Self::ui_bridge_tool("play_notes", json!({"action": "panic"}));
        }
        if let Err(e) = send_cmd(&mut st, Command::Panic) {
            return tool_err(e);
        }
        ok_json(json!({"panic": true}))
    }

    /// Read the session's setlist (#204).
    fn get_setlist(&self) -> Result<CallToolResult, McpError> {
        let st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            drop(st);
            return Self::ui_bridge_tool("inspect", json!({"what": "setlist"}));
        }
        ok_json(setlist_json(&st))
    }

    /// Add, update, reorder, or remove a song in the setlist (#204).
    fn set_setlist_song(&self, args: ManageSetlistArgs) -> Result<CallToolResult, McpError> {
        let mut st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            drop(st);
            let mut v = serde_json::to_value(&args).unwrap_or_else(|_| json!({}));
            v["action"] = json!("set_song");
            return Self::ui_bridge_tool("manage_setlist", v);
        }
        if let Err(e) = apply_setlist_song_headless(&mut st, &args) {
            return tool_err(e);
        }
        if st.setlist.active.is_some() {
            if let Err(e) = send_setlist_zones(&mut st) {
                return tool_err(e);
            }
        }
        ok_json(setlist_json(&st))
    }

    /// Audio Doctor (#211): read-only Linux audio diagnostic (PipeWire quantum/rate,
    /// realtime priority, CPU governor, USB audio autosuspend, buffer/xruns).
    fn run_audio_doctor(&self) -> Result<CallToolResult, McpError> {
        let st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            drop(st);
            return Self::ui_bridge_tool_within("audio_doctor", json!({}), std::time::Duration::from_secs(20));
        }
        let choice = crate::config::load_audio_backend();
        let c = crate::engine_info::EngineCounters::load();
        let cfg_frames = crate::bridge::configured_buffer_frames();
        let stats = crate::engine_info::EngineStats::build(c, st.node_times.as_deref(), 0, |node| {
            st.graph.node(node).map(|n| name_str(&n.name).to_string())
        });
        let engine_facts = crate::audio_doctor::EngineFacts::from_stats(
            choice,
            crate::bridge::active_audio_backend(),
            cfg_frames,
            &stats,
            st.sample_rate,
        );
        drop(st);
        let t = std::time::Instant::now();
        let facts = crate::audio_doctor::gather_facts(engine_facts);
        let report = crate::audio_doctor::DoctorReport::from_facts(facts, t.elapsed());
        ok_json(report.json())
    }

    /// Select or step the active setlist song/part without a gap (#204).
    fn select_setlist_part(&self, step: Option<String>, song: Option<usize>, part: Option<usize>) -> Result<CallToolResult, McpError> {
        let mut st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            drop(st);
            return Self::ui_bridge_tool(
                "manage_setlist",
                json!({"action": "select_part", "step": step, "song": song, "part": part}),
            );
        }
        match step.as_deref() {
            Some("next_part") => { st.setlist.next_part(); }
            Some("prev_part") => { st.setlist.prev_part(); }
            Some("next_song") => { st.setlist.next_song(); }
            Some("prev_song") => { st.setlist.prev_song(); }
            Some("clear") => { st.setlist.active = None; }
            Some(other) => return tool_err(format!("unknown step '{other}' (use next_part, prev_part, next_song, prev_song or clear)")),
            None => {
                let Some(song_idx) = song else {
                    return tool_err("pass either step or song");
                };
                let part_idx = part.unwrap_or(0);
                if st.setlist.select(song_idx, part_idx).is_none() {
                    return tool_err(format!("song {song_idx} part {part_idx} is out of range"));
                }
            }
        }
        if let Err(e) = send_setlist_zones(&mut st) {
            return tool_err(e);
        }
        if st.setlist.current().is_some() {
            recall_song_clock(&mut st);
            for pr in st.setlist.recalled_rigs() {
                let _ = send_cmd(&mut st, Command::SetRigMix { rig: pr.rig, vol: Some(pr.level), pan: pr.pan, mute: None, solo: None });
            }
            for fx in st.setlist.recalled_fx(&st.graph) {
                let _ = send_cmd(&mut st, Command::SetStripBypass { node: fx.node, bypass: fx.bypass });
            }
        }
        ok_json(setlist_json(&st))
    }

    /// Import a saved session's rigs into the current gig as a new setlist song (#204, #275).
    fn add_song_from_session(&self, session: String, name: Option<String>, share: Option<bool>) -> Result<CallToolResult, McpError> {
        let st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            drop(st);
            let mut body = json!({"action": "add_song_from_session", "session": session});
            if let Some(n) = name { body["name"] = json!(n); }
            if let Some(s) = share { body["share"] = json!(s); }
            return Self::ui_bridge_tool("manage_setlist", body);
        }
        tool_err("manage_setlist(action='add_song_from_session') requires the running app (connect with --attach)")
    }

    /// Every show action and its control (#277, #437).
    fn get_show_controls(&self) -> Result<CallToolResult, McpError> {
        let st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            drop(st);
            return Self::ui_bridge_tool("inspect", json!({"what": "show_controls"}));
        }
        ok_json(headless_show_controls(&st))
    }

    /// Bind or clear one show action's control, or choose a program-change device (#277, #208, #437).
    fn set_show_control(&self, args: &ManageSetlistArgs) -> Result<CallToolResult, McpError> {
        let remote = matches!(self.state.lock().unwrap().backend, Backend::Remote);
        if remote {
            let mut v = serde_json::to_value(args).unwrap_or_else(|_| json!({}));
            v["action"] = json!("set_show_control");
            return Self::ui_bridge_tool("manage_setlist", v);
        }
        let mut st = self.state.lock().unwrap();
        let Some(show_action) = args.show_action.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
            return tool_err("manage_setlist(action='set_show_control') needs 'show_action'");
        };
        let mut v = json!({"action": show_action});
        if let Some(c) = args.cc { v["cc"] = json!(c); }
        if let Some(n) = &args.note { v["note"] = json!(n); }
        if let Some(p) = args.program { v["program"] = json!(p); }
        if let Some(ch) = args.channel { v["channel"] = json!(ch); }
        if let Some(d) = args.device { v["device"] = json!(d); }
        if let Some(dp) = &args.device_port { v["device_port"] = json!(dp); }
        if let Some(sc) = &args.scope { v["scope"] = json!(sc); }
        if let Some(cl) = args.clear { v["clear"] = json!(cl); }
        if let Some(on) = args.on { v["on"] = json!(on); }
        let (parsed, global_scope) = match crate::setlist::parse_show_control_args(&v) {
            Ok(p) => p,
            Err(e) => return tool_err(e),
        };
        if !global_scope {
            return match st.setlist.set_show_control(&v) {
                Ok(done) => {
                    let mut out = headless_show_controls(&st);
                    out["changed"] = json!(done);
                    ok_json(out)
                }
                Err(e) => tool_err(e),
            };
        }
        let done = match parsed {
            crate::setlist::ParsedShowControl::SongOfProgram { device, device_port, on } => {
                if let Some(port) = device_port {
                    let already = st.show_controls_cfg.program_selects_port(&port);
                    let used = st.show_controls_cfg.program_devices.len()
                        + st.show_controls_cfg.program_device_indices.len();
                    if on && !already && used >= crate::setlist::MAX_PROGRAM_DEVICES {
                        return tool_err(format!("at most {} devices pick songs: turn one off first", crate::setlist::MAX_PROGRAM_DEVICES));
                    }
                    st.show_controls_cfg.set_program_port(port.clone(), on);
                    if let Some(idx) = device {
                        st.setlist.set_program_selects_song(idx, false);
                    }
                    let _ = crate::config::save_show_controls(&st.show_controls_cfg);
                    format!("{port}'s program change {} the song (saved to config.json)", if on { "now picks" } else { "no longer picks" })
                } else if let Some(d) = device {
                    let already = st.show_controls_cfg.program_selects_index(d);
                    let used = st.show_controls_cfg.program_devices.len()
                        + st.show_controls_cfg.program_device_indices.len();
                    if on && !already && used >= crate::setlist::MAX_PROGRAM_DEVICES {
                        return tool_err(format!("at most {} devices pick songs: turn one off first", crate::setlist::MAX_PROGRAM_DEVICES));
                    }
                    st.show_controls_cfg.set_program_index(d, on);
                    st.setlist.set_program_selects_song(d, false);
                    let _ = crate::config::save_show_controls(&st.show_controls_cfg);
                    format!("device {d}'s program change {} the song (saved to config.json)", if on { "now picks" } else { "no longer picks" })
                } else {
                    return tool_err("song_of_program needs 'device' or 'device_port'");
                }
            }
            crate::setlist::ParsedShowControl::Clear { action } => {
                st.show_controls_cfg.clear_binding(action);
                st.setlist.forget(action);
                let _ = crate::config::save_show_controls(&st.show_controls_cfg);
                format!("{} cleared (saved to config.json)", action.label())
            }
            crate::setlist::ParsedShowControl::Bind { action, msg, device, device_port, channel } => {
                let port = device_port.filter(|s| !s.trim().is_empty());
                let idx = if port.is_some() { None } else { device };
                st.setlist.controls.retain(|c| c.action != action);
                let displaced = st.show_controls_cfg.set_binding(action, msg, port.clone(), idx, channel);
                let _ = crate::config::save_show_controls(&st.show_controls_cfg);
                let from = port
                    .or_else(|| device.map(|d| format!("device {d}")))
                    .unwrap_or_else(|| "any device".into());
                let ch = channel.map_or(String::new(), |c| format!(" ch {}", c + 1));
                let lbl = crate::setlist::msg_label(msg);
                match displaced {
                    Some(other) => format!("{lbl} from {from}{ch} now does {} (moved from {}; saved to config.json)", action.label(), other.label()),
                    None => format!("{lbl} from {from}{ch} now does {} (saved to config.json)", action.label()),
                }
            }
        };
        let mut out = headless_show_controls(&st);
        out["changed"] = json!(done);
        ok_json(out)
    }

    /// Read permanent configuration in `~/.config/kabelsalat/config.json` (#437).
    fn get_config(&self) -> Result<CallToolResult, McpError> {
        let st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            drop(st);
            return Self::ui_bridge_tool("inspect", json!({"what": "config"}));
        }
        ok_json(headless_config_json(&st))
    }

    /// Update permanent configuration in `~/.config/kabelsalat/config.json` (#437).
    fn set_config(&self, args: &AudioSettingsArgs) -> Result<CallToolResult, McpError> {
        let mut v = serde_json::to_value(args).unwrap_or_else(|_| json!({}));
        let mut st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            drop(st);
            v["action"] = json!("set_config");
            return Self::ui_bridge_tool("audio_settings", v);
        }
        match headless_set_config(&mut st, &v) {
            Ok(out) => ok_json(out),
            Err(e) => tool_err(e),
        }
    }

    /// Configure master transport count-in.
    fn set_count_in(&self, enabled_arg: Option<bool>, bars_arg: Option<u8>) -> Result<CallToolResult, McpError> {
        let mut st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            if let Ok(reply) = bridge::request(&json!({"op": "query", "name": "get_status"})) {
                if let Some(en) = reply.pointer("/data/count_in_enabled").and_then(Value::as_bool) {
                    st.count_in_enabled = en;
                }
                if let Some(b) = reply.pointer("/data/count_in_bars").and_then(Value::as_u64) {
                    st.count_in_bars = b.clamp(1, crate::transport::MAX_COUNT_IN_BARS as u64) as u8;
                }
            }
        }
        let (enabled, bars) = match bars_arg {
            Some(0) => (false, st.count_in_bars.clamp(1, crate::transport::MAX_COUNT_IN_BARS)),
            Some(b) => (
                enabled_arg.unwrap_or(true),
                b.clamp(1, crate::transport::MAX_COUNT_IN_BARS),
            ),
            None => (
                enabled_arg.unwrap_or(!st.count_in_enabled),
                st.count_in_bars.clamp(1, crate::transport::MAX_COUNT_IN_BARS),
            ),
        };
        if let Err(e) = send_cmd(&mut st, Command::SetCountIn { enabled, bars }) {
            return tool_err(e);
        }
        st.count_in_enabled = enabled;
        st.count_in_bars = bars;
        let _ = crate::config::save_count_in(enabled, bars);
        ok_json(json!({"enabled": enabled, "bars": bars}))
    }

    /// Read the hot-wire MIDI matrix (sources x instrument sinks, MIDI cables, hardware devices, splits, and rules).
    fn get_matrix(&self) -> Result<CallToolResult, McpError> {
        let st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            drop(st);
            return Self::ui_bridge_tool("inspect", json!({"what": "matrix"}));
        }
        let sinks: Vec<Value> = st
            .graph
            .nodes
            .iter()
            .filter(|n| matches!(n.kind, NodeKind::Clap { .. } | NodeKind::Vst3 { .. } | NodeKind::Lv2 { .. }))
            .map(|n| {
                let gate = st
                    .graph
                    .edges
                    .iter()
                    .any(|e| e.kind == PortKind::Midi && e.to.node == n.id);
                let kind = match n.kind {
                    NodeKind::Clap { .. } => "clap",
                    NodeKind::Vst3 { .. } => "vst3",
                    NodeKind::Lv2 { .. } => "lv2",
                    _ => "other",
                };
                json!({
                    "node": n.id,
                    "name": name_str(&n.name),
                    "rig": n.rig,
                    "kind": kind,
                    "midi_cable": gate,
                    "keys": gate,
                    "hw_all": gate,
                })
            })
            .collect();
        let cc_maps: Vec<Value> = st
            .cc_maps
            .iter()
            .map(|((src, node), maps)| {
                json!({
                    "source": format!("{src:?}"),
                    "node": node,
                    "cc_map": maps.iter().map(|m| json!({"cc": m.cc, "param": m.param, "target": m.target.as_str()})).collect::<Vec<_>>(),
                })
            })
            .collect();
        ok_json(json!({
            "sources": ["keys", "hw_all", "hw:<device index>"],
            "keys": "the computer keyboard: on-screen clicks and laptop typing are one source",
            "hw_devices": [],
            "midi_inputs": [],
            "midi_input_names": st.midi_input_names,
            "sinks": sinks,
            "cc_maps": cc_maps,
        }))
    }

    /// Hot-wire one MIDI matrix cell live.
    fn set_matrix_cell(&self, node: NodeId, source_str: String, on: bool) -> Result<CallToolResult, McpError> {
        let mut st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            drop(st);
            return Self::ui_bridge_tool(
                "route_midi",
                json!({"action": "set_cell", "node": node, "source": source_str, "on": on}),
            );
        }
        if st.graph.node(node).is_none() {
            return tool_err(format!("node {node} does not exist"));
        }
        match source_str.as_str() {
            "keys" | "keyboard" | "laptop" => {
                if let Err(e) = send_cmd(
                    &mut st,
                    Command::SetRigSource {
                        node,
                        keyboard: on,
                        hardware: true,
                    },
                ) {
                    return tool_err(e);
                }
            }
            "hw_all" => {
                if let Err(e) = send_cmd(
                    &mut st,
                    Command::SetRigSource {
                        node,
                        keyboard: true,
                        hardware: on,
                    },
                ) {
                    return tool_err(e);
                }
                if on {
                    if let Err(e) = send_cmd(
                        &mut st,
                        Command::SetRigDevice { node, device: None },
                    ) {
                        return tool_err(e);
                    }
                }
            }
            s if s.starts_with("hw:") => {
                let Ok(dev) = s[3..].parse::<u32>() else {
                    return tool_err(format!("bad source '{source_str}'"));
                };
                if let Err(e) = send_cmd(
                    &mut st,
                    Command::SetRigSource {
                        node,
                        keyboard: true,
                        hardware: on,
                    },
                ) {
                    return tool_err(e);
                }
                let device = if on { Some(dev) } else { None };
                if let Err(e) = send_cmd(
                    &mut st,
                    Command::SetRigDevice { node, device },
                ) {
                    return tool_err(e);
                }
            }
            _ => return tool_err(format!("unknown source '{source_str}' (keys|hw_all|hw:<d>)")),
        }
        ok_json(json!({"node": node, "source": source_str, "on": on}))
    }

    /// Select which rig (rack) is in view, optionally enabling "only the shown rig plays".
    fn select_rig(&self, rig: usize, only: Option<bool>) -> Result<CallToolResult, McpError> {
        let st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            drop(st);
            let mut body = json!({"action": "select", "rig": rig});
            if let Some(o) = only {
                body["only"] = json!(o);
            }
            return Self::ui_bridge_tool("manage_racks", body);
        }
        let meta = match rig_meta(&st) {
            Ok(m) => m,
            Err(e) => return tool_err(e),
        };
        let count = meta.len().max(1);
        if rig >= count {
            return tool_err(format!("no rack {rig}: there are {count}"));
        }
        if let Ok(mut snap) = st.rigs.lock() {
            snap.active = rig;
        }
        let name = meta
            .get(rig)
            .map(|m| m.name.clone())
            .unwrap_or_else(|| format!("Rig {}", control::rig_letter(rig)));
        ok_json(json!({"rig": rig, "name": name, "only": only.unwrap_or(false)}))
    }

    /// List saved session packages in ~/kabelsalat-sessions.
    fn list_sessions(&self) -> Result<CallToolResult, McpError> {
        let st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            drop(st);
            return Self::ui_bridge_tool("inspect", json!({"what": "sessions"}));
        }
        let sessions = list_saved_sessions_in(&st.sessions_dir);
        ok_json(json!({
            "folder": crate::plugin_dirs::display(&st.sessions_dir),
            "sessions": sessions,
        }))
    }

    /// Save the current patch, knobs, rigs, mix, and setlist as a named session package (.ksalat).
    fn save_session(&self, name: String, collect_backings: bool) -> Result<CallToolResult, McpError> {
        let mut st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            drop(st);
            return Self::ui_bridge_tool("manage_session", json!({"action": "save", "name": name, "collect_backings": collect_backings}));
        }
        let trimmed = name.trim().to_string();
        if trimmed.is_empty() {
            return tool_err("manage_session(action='save') needs a non-empty name");
        }
        let sess = match capture_headless_session(&st, &trimmed) {
            Ok(s) => s,
            Err(e) => return tool_err(e),
        };
        let root = st.open_session.as_ref().filter(|(n, _)| n == &trimmed)
            .map_or_else(|| st.sessions_dir.clone(), |(_, dir)| dir.clone());
        if let Err(e) = crate::config::libraries::check_folder(&root) {
            return tool_err(format!("save_session failed: {e}"));
        }
        let path = match crate::session::Session::package_path(&root, &trimmed) {
            Ok(p) => p,
            Err(e) => return tool_err(format!("{e:#}")),
        };
        match sess.save_with_backings(&path, collect_backings) {
            Ok(updated) => {
                st.setlist = updated;
                st.open_session = Some((trimmed.clone(), root));
            }
            Err(e) => return tool_err(format!("save_session failed: {e:#}")),
        }
        ok_json(json!({
            "saved": trimmed,
            "path": path.to_string_lossy(),
        }))
    }

    /// Load a saved session package by name, restoring rigs, knobs, plugin state, mix, and setlist.
    fn load_session(&self, name: String) -> Result<CallToolResult, McpError> {
        let mut st = self.state.lock().unwrap();
        if matches!(st.backend, Backend::Remote) {
            drop(st);
            return Self::ui_bridge_tool("manage_session", json!({"action": "load", "name": name}));
        }
        let path = match crate::session::Session::package_path(&st.sessions_dir, &name) {
            Ok(p) => p,
            Err(e) => return tool_err(format!("{e:#}")),
        };
        let sess = match crate::session::Session::load(&path) {
            Ok(s) => s,
            Err(e) => return tool_err(format!("load_session failed: {e:#}")),
        };
        let loaded_name = sess.name.clone();
        let rigs = match apply_headless_session(&mut st, sess) {
            Ok(n) => n,
            Err(e) => return tool_err(e),
        };
        st.open_session = Some((name.trim().to_owned(), st.sessions_dir.clone()));
        ok_json(json!({
            "loaded": loaded_name,
            "rigs": rigs,
        }))
    }

    /// Flip the rack view between front (perform) and back (patch cables) in the running app.
    fn flip_rack(&self) -> Result<CallToolResult, McpError> {
        if matches!(self.state.lock().unwrap().backend, Backend::Remote) {
            return Self::ui_bridge_tool("patch", json!({"action": "flip_rack"}));
        }
        tool_err("patch(action='flip_rack') needs the running app (kabelsalat mcp --attach)")
    }

    /// Set the computer-keyboard base octave in the running app.
    fn set_octave(&self, octave: u8) -> Result<CallToolResult, McpError> {
        let oct = octave.clamp(1, 7);
        if matches!(self.state.lock().unwrap().backend, Backend::Remote) {
            return Self::ui_bridge_tool("play_notes", json!({"action": "set_octave", "octave": oct}));
        }
        tool_err("play_notes(action='set_octave') needs the running app (kabelsalat mcp --attach)")
    }

}

fn build_audio_tool_result(
    mut meta: Value,
    audio_b64: Option<String>,
    raw_wav: Option<Vec<u8>>,
    include_audio: bool,
    save_wav: bool,
) -> Result<CallToolResult, McpError> {
    if save_wav {
        let wav_opt = match raw_wav {
            Some(bytes) => Some(bytes),
            None => match audio_b64.as_deref() {
                Some(b64) => match crate::master_tap::base64_decode(b64) {
                    Ok(bytes) => Some(bytes),
                    Err(e) => return tool_err(format!("decoding captured WAV for save_wav: {e}")),
                },
                None => None,
            },
        };
        if let Some(wav) = wav_opt {
            match crate::master_tap::save_monitor_wav(&wav) {
                Ok(path) => {
                    meta["wav_path"] = json!(path.display().to_string());
                }
                Err(e) => return tool_err(format!("saving monitor WAV: {e}")),
            }
        }
    }
    let mut blocks = vec![ContentBlock::text(meta.to_string())];
    if include_audio {
        if let Some(b64) = audio_b64 {
            blocks.push(ContentBlock::audio(b64, "audio/wav"));
        }
    }
    Ok(CallToolResult::success(blocks))
}

impl McpServer {
    fn handle_listen_master(&self, args: ListenMasterArgs) -> Result<CallToolResult, McpError> {
        let req = crate::master_tap::CaptureRequest {
            source: args.source,
            device: args.device,
            seconds: args.seconds,
            wait_for_signal: args.wait_for_signal,
            wait_secs: args.wait_secs,
            threshold_db: args.threshold_db,
            sample_rate: args.sample_rate,
            channels: args.channels,
            include_audio: args.include_audio,
            save_wav: args.save_wav,
        };
        let opts = match req.validate() {
            Ok(o) => o,
            Err(e) => return tool_err(e),
        };
        let (is_remote, master_capture, graph_pub) = {
            let st = self.state.lock().unwrap();
            (
                matches!(st.backend, Backend::Remote),
                st.master_capture.clone(),
                st.graph_pub.clone(),
            )
        };
        if is_remote {
            let wait_secs = if opts.wait_for_signal { opts.wait_secs } else { 0.0 } + opts.seconds + 5.0;
            let reply = match bridge::request_within(
                &json!({"op": "query", "name": "capture_master", "args": req}),
                Duration::from_secs_f32(wait_secs),
            ) {
                Ok(r) => r,
                Err(e) => return tool_err(format!("listen_master failed: {e:#}")),
            };
            if reply.get("ok").and_then(Value::as_bool) != Some(true) {
                let err = reply
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("capture_master failed");
                return tool_err(err);
            }
            let data = reply.get("data").cloned().unwrap_or(Value::Null);
            let meta = data.get("meta").cloned().unwrap_or_else(|| json!({}));
            let b64 = data
                .get("audio_base64")
                .and_then(Value::as_str)
                .map(str::to_string);
            return build_audio_tool_result(meta, b64, None, opts.include_audio, opts.save_wav);
        }
        let captured = if opts.source == crate::master_tap::CaptureSource::System {
            match crate::master_tap::capture_system_monitor(&opts) {
                Ok(c) => c,
                Err(e) => return tool_err(e),
            }
        } else {
            let Some(cap) = master_capture else {
                return tool_err("master audio capture is unavailable in this process");
            };
            let armed = match cap.arm() {
                Ok(a) => a,
                Err(e) => return tool_err(e),
            };
            match armed.record(&opts) {
                Ok(c) => c,
                Err(e) => return tool_err(e),
            }
        };
        let master_mute = graph_pub
            .as_ref()
            .and_then(|p| p.lock().ok())
            .map(|g| g.master_mute)
            .unwrap_or(false);
        let enc = crate::master_tap::encode_capture(&captured, &opts, master_mute);
        build_audio_tool_result(enc.meta, enc.audio_base64, enc.wav_bytes, opts.include_audio, opts.save_wav)
    }

    #[allow(clippy::too_many_arguments)]
    fn play_note_with_options(
        &self,
        note_arg: Option<u8>,
        notes_arg: Option<Vec<u8>>,
        ms_arg: Option<u64>,
        velocity_arg: Option<f32>,
        source_arg: Option<String>,
        listen_secs: Option<f32>,
        sample_rate: Option<u32>,
        channels: Option<String>,
        save_wav: Option<bool>,
    ) -> Result<CallToolResult, McpError> {
        let mut notes: Vec<u8> = match notes_arg {
            Some(list) => {
                if list.is_empty() || list.len() > 12 {
                    return tool_err("notes must contain between 1 and 12 MIDI note numbers");
                }
                if let Some(&bad) = list.iter().find(|&&n| n > 127) {
                    return tool_err(format!("note must be 0..=127, got {bad}"));
                }
                list
            }
            None => {
                let Some(n) = note_arg else {
                    return tool_err("play_notes(action='play_note') needs 'note' or 'notes'");
                };
                if n > 127 {
                    return tool_err("note must be 0..=127");
                }
                vec![n]
            }
        };
        notes.sort_unstable();
        notes.dedup();
        let ms = ms_arg.unwrap_or(500).clamp(20, 8000);
        let velocity = velocity_arg.unwrap_or(0.8).clamp(0.0, 1.0);

        let Some(secs) = listen_secs else {
            if matches!(self.state.lock().unwrap().backend, Backend::Remote) {
                let mut body = json!({"action": "play_note", "ms": ms, "velocity": velocity});
                if notes.len() == 1 {
                    body["note"] = json!(notes[0]);
                } else {
                    body["notes"] = json!(notes);
                }
                if let Some(s) = source_arg {
                    body["source"] = json!(s);
                }
                return Self::ui_bridge_tool("play_notes", body);
            }
            let source = match parse_source(source_arg.as_deref()) {
                Ok(s) => s,
                Err(e) => return tool_err(e),
            };
            {
                let mut st = self.state.lock().unwrap();
                for &note in &notes {
                    if let Err(e) = send_cmd(&mut st, Command::NoteOn { note, velocity, source, channel: 0 }) {
                        return tool_err(e);
                    }
                }
            }
            let state = self.state.clone();
            let off_notes = notes.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(ms));
                if let Ok(mut st) = state.lock() {
                    for note in off_notes {
                        let _ = send_cmd(&mut st, Command::NoteOff { note, source, channel: 0 });
                    }
                }
            });
            return if notes.len() == 1 {
                ok_json(json!({"note": notes[0], "ms": ms, "velocity": velocity, "source": format!("{source:?}")}))
            } else {
                ok_json(json!({"notes": notes, "ms": ms, "velocity": velocity, "source": format!("{source:?}")}))
            };
        };

        let cap_req = crate::master_tap::CaptureRequest {
            seconds: Some(secs),
            wait_for_signal: Some(false),
            sample_rate,
            channels,
            include_audio: Some(true),
            save_wav,
            ..Default::default()
        };
        let opts = match cap_req.validate() {
            Ok(o) => o,
            Err(e) => return tool_err(e),
        };
        let (is_remote, master_capture, graph_pub) = {
            let st = self.state.lock().unwrap();
            (
                matches!(st.backend, Backend::Remote),
                st.master_capture.clone(),
                st.graph_pub.clone(),
            )
        };
        if is_remote {
            let mut play_body = json!({"action": "play_note", "ms": ms, "velocity": velocity});
            if notes.len() == 1 {
                play_body["note"] = json!(notes[0]);
            } else {
                play_body["notes"] = json!(notes);
            }
            if let Some(s) = source_arg {
                play_body["source"] = json!(s);
            }
            let reply = match bridge::request_within(
                &json!({"op": "play_and_capture", "play": play_body, "capture": cap_req}),
                Duration::from_secs_f32(opts.seconds + 6.0),
            ) {
                Ok(r) => r,
                Err(e) => return tool_err(format!("play_note with listen_secs failed: {e:#}")),
            };
            if reply.get("ok").and_then(Value::as_bool) != Some(true) {
                let err = reply
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("play_and_capture failed");
                return tool_err(err);
            }
            let data = reply.get("data").cloned().unwrap_or(Value::Null);
            let mut meta = data.get("meta").cloned().unwrap_or_else(|| json!({}));
            meta["played"] = json!({"notes": notes, "ms": ms, "velocity": velocity});
            let b64 = data
                .get("audio_base64")
                .and_then(Value::as_str)
                .map(str::to_string);
            return build_audio_tool_result(meta, b64, None, true, opts.save_wav);
        }

        let source = match parse_source(source_arg.as_deref()) {
            Ok(s) => s,
            Err(e) => return tool_err(e),
        };
        let Some(cap) = master_capture else {
            return tool_err("master audio capture is unavailable in this process");
        };
        // Arm before NoteOn so the initial attack transient is captured cleanly.
        let armed = match cap.arm() {
            Ok(a) => a,
            Err(e) => return tool_err(e),
        };
        {
            let mut st = self.state.lock().unwrap();
            for &note in &notes {
                if let Err(e) = send_cmd(&mut st, Command::NoteOn { note, velocity, source, channel: 0 }) {
                    drop(armed);
                    return tool_err(e);
                }
            }
        }
        let state = self.state.clone();
        let off_notes = notes.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(ms));
            if let Ok(mut st) = state.lock() {
                for note in off_notes {
                    let _ = send_cmd(&mut st, Command::NoteOff { note, source, channel: 0 });
                }
            }
        });
        let captured = match armed.record(&opts) {
            Ok(c) => c,
            Err(e) => return tool_err(e),
        };
        let master_mute = graph_pub
            .as_ref()
            .and_then(|p| p.lock().ok())
            .map(|g| g.master_mute)
            .unwrap_or(false);
        let mut enc = crate::master_tap::encode_capture(&captured, &opts, master_mute);
        enc.meta["played"] = json!({"notes": notes, "ms": ms, "velocity": velocity, "source": format!("{source:?}")});
        build_audio_tool_result(enc.meta, enc.audio_base64, enc.wav_bytes, true, opts.save_wav)
    }
}

impl McpServer {
    fn handle_inspect(&self, args: InspectArgs) -> Result<CallToolResult, McpError> {
        match args.what.trim() {
            "graph" => self.get_graph(),
            "status" => self.get_status(),
            "engine_info" => self.get_engine_info(),
            "rigs" => self.get_rigs(),
            "channels" => self.list_channels(args.filter),
            "plugins" => self.list_plugins(
                args.plugin_type,
                args.category,
                args.format,
                args.query,
                args.limit.map(|l| l as u64),
                args.shelf,
            ),
            "midi_fx" => self.list_midi_fx(),
            "plugin_details" => self.inspect_plugin(args.query, args.format, args.node),
            "params" => {
                let Some(node) = args.node else {
                    return tool_err("inspect(what='params') needs 'node'");
                };
                self.list_params(
                    node,
                    args.query,
                    args.module,
                    args.only_modified,
                    args.include_options,
                    args.limit,
                )
            }
            "sessions" => self.list_sessions(),
            "songs" | "song_checks" => {
                let st = self.state.lock().unwrap();
                if matches!(st.backend, Backend::Remote) {
                    drop(st);
                    return Self::ui_bridge_tool("inspect", json!({
                        "what":args.what.trim(), "query":args.query, "group":args.group, "filter":args.filter
                    }));
                }
                if args.what.trim() == "song_checks" {
                    return tool_err("song_checks needs the running app (kabelsalat mcp --attach)");
                }
                let dir = st.songs_dir.clone();
                drop(st);
                match crate::song_file::inspect(&dir, args.query.as_deref(), args.group.as_deref(), args.filter.as_deref()) {
                    Ok(value) => ok_json(value),
                    Err(e) => tool_err(format!("{e:#}")),
                }
            }
            "rig_presets" => self.list_rig_presets(),
            "fx_chains" => self.list_fx_chains(),
            "sends" => self.get_sends(),
            "output_routes" => self.get_output_routes(),
            "strip_knobs" => self.get_strip_knobs(args.node),
            "matrix" => self.get_matrix(),
            "cc_maps" => self.list_cc_maps(args.node, args.source),
            "instrument_profiles" => self.list_instrument_profiles(),
            "instruments" => {
                if !matches!(self.state.lock().unwrap().backend, Backend::Remote) {
                    return tool_err("inspect(what='instruments') needs the running app (kabelsalat mcp --attach)");
                }
                Self::ui_bridge_tool("inspect", json!({"what": "instruments"}))
            }
            "setlist" => self.get_setlist(),
            "show_controls" => self.get_show_controls(),
            "keyboard" => self.get_keyboard_state(),
            "macros" => self.list_macros(),
            "audio_outputs" => self.list_audio_outputs(),
            "audio_devices" => self.list_audio_devices(),
            "midi_clock" => self.get_midi_clock(),
            "plugin_folders" => self.list_plugin_folders(),
            "config" => self.get_config(),
            other => tool_err(format!(
                "unknown inspect target '{other}' (use graph|status|engine_info|rigs|channels|plugins|midi_fx|plugin_details|params|instruments|sessions|rig_presets|fx_chains|sends|output_routes|strip_knobs|matrix|cc_maps|instrument_profiles|setlist|show_controls|keyboard|macros|audio_outputs|audio_devices|midi_clock|plugin_folders|config)"
            )),
        }
    }

    fn handle_patch(&self, args: PatchArgs) -> Result<CallToolResult, McpError> {
        match args.action.trim() {
            "add_node" => self.add_node(&args),
            "remove_node" => {
                let Some(node) = args.node else {
                    return tool_err("patch(action='remove_node') needs 'node'");
                };
                self.remove_node(node)
            }
            "duplicate_node" => {
                let Some(node) = args.node else {
                    return tool_err("patch(action='duplicate_node') needs 'node'");
                };
                let rig = match args.rig {
                    Some(r) => match u8::try_from(r) {
                        Ok(v) => Some(v),
                        Err(_) => return tool_err(format!("rig {r} out of range")),
                    },
                    None => None,
                };
                self.duplicate_node(node, rig, args.name)
            }
            "rename_node" | "rename_strip" => {
                let (Some(node), Some(name)) = (args.node, args.name) else {
                    return tool_err("patch(action='rename_node') needs 'node' and 'name'");
                };
                self.rename_strip(node, name)
            }
            "set_bypass" => {
                let Some(node) = args.node else {
                    return tool_err("patch(action='set_bypass') needs 'node'");
                };
                self.set_node_bypass(node, args.bypass)
            }
            "connect" => {
                let (Some(from_node), Some(to_node)) = (args.from_node, args.to_node) else {
                    return tool_err("patch(action='connect') needs 'from_node' and 'to_node'");
                };
                self.connect(from_node, to_node, args.from_port, args.to_port, args.kind)
            }
            "disconnect" => {
                let Some(edge) = args.edge else {
                    return tool_err("patch(action='disconnect') needs 'edge'");
                };
                self.disconnect(edge)
            }
            "add_insert" => {
                let Some(kind) = args.kind else {
                    return tool_err("patch(action='add_insert') needs 'kind'");
                };
                self.add_insert(
                    args.source,
                    kind,
                    args.dsp,
                    args.uri,
                    args.plugin_id,
                    args.cid,
                    args.name,
                )
            }
            "remove_insert" => {
                let Some(fx) = args.fx else {
                    return tool_err("patch(action='remove_insert') needs 'fx'");
                };
                self.remove_insert(fx, args.source)
            }
            "save_fx_chain" | "insert_fx_chain" => {
                let action = args.action.trim();
                let Some(name) = args.name else {
                    return tool_err(format!("patch(action='{action}') needs 'name'"));
                };
                let rig = match args.rig {
                    Some(r) => match u8::try_from(r) {
                        Ok(v) => Some(v),
                        Err(_) => return tool_err(format!("rig {r} out of range")),
                    },
                    None => None,
                };
                self.fx_chain_bridge(action, &name, rig, args.source)
            }
            "set_param" => self.set_param(&args),
            "reset_params" => {
                let Some(node) = args.node else {
                    return tool_err("patch(action='reset_params') needs 'node'");
                };
                self.reset_params_action(node, args.module, args.query, args.target)
            }
            "randomize_params" => {
                let Some(node) = args.node else {
                    return tool_err("patch(action='randomize_params') needs 'node'");
                };
                self.randomize_node_params(node, args.amount, args.seed)
            }
            "set_audio_in" => {
                let Some(node) = args.node else {
                    return tool_err("patch(action='set_audio_in') needs 'node'");
                };
                self.set_audio_in(node, args.device, args.channels, args.gain, args.monitor)
            }
            "set_plugin_favorite" => {
                let (Some(plugin), Some(favorite)) = (args.plugin, args.favorite) else {
                    return tool_err("patch(action='set_plugin_favorite') needs 'plugin' and 'favorite'");
                };
                self.set_plugin_favorite(plugin, favorite)
            }
            "flip_rack" => self.flip_rack(),
            other => tool_err(format!(
                "unknown patch action '{other}' (use add_node|remove_node|duplicate_node|rename_node|set_bypass|connect|disconnect|add_insert|remove_insert|save_fx_chain|insert_fx_chain|set_param|reset_params|randomize_params|set_audio_in|set_plugin_favorite|flip_rack)"
            )),
        }
    }

    fn handle_manage_racks(&self, args: ManageRacksArgs) -> Result<CallToolResult, McpError> {
        match args.action.trim() {
            action @ ("set_groups" | "set_variants" | "select_sound" | "save_group" | "load_group") => {
                if !matches!(self.state.lock().unwrap().backend, Backend::Remote) {
                    return tool_err(format!("{action} needs the running app (kabelsalat mcp --attach)"));
                }
                Self::ui_bridge_tool("manage_racks", json!({
                    "action": action, "source": args.source, "rig": args.rig, "name": args.name,
                    "groups": args.groups, "folded": args.folded, "alternatives": args.alternatives,
                    "subgroup": args.subgroup, "confirm": args.confirm,
                }))
            }
            "add" => self.add_rig(args.name, args.plugin_id, args.cid),
            "clone" => self.clone_rig(args.rig, args.name),
            "rename" => {
                let (Some(rig), Some(name)) = (args.rig, args.name) else {
                    return tool_err("manage_racks(action='rename') needs 'rig' and 'name'");
                };
                self.rename_rig(rig, name)
            }
            "delete" => {
                let Some(rig) = args.rig else {
                    return tool_err("manage_racks(action='delete') needs 'rig'");
                };
                self.delete_rig(rig, args.confirm.unwrap_or(false))
            }
            "select" => {
                let Some(rig) = args.rig else {
                    return tool_err("manage_racks(action='select') needs 'rig'");
                };
                self.select_rig(rig, args.only)
            }
            "save_preset" => {
                let Some(name) = args.name else {
                    return tool_err("manage_racks(action='save_preset') needs 'name'");
                };
                self.save_rig(name, args.rig)
            }
            "load_preset" => {
                let Some(name) = args.name else {
                    return tool_err("manage_racks(action='load_preset') needs 'name'");
                };
                self.load_rig(name, args.rig)
            }
            "load_rigs" => {
                let Some(rigs) = args.rigs else {
                    return tool_err("manage_racks(action='load_rigs') needs 'rigs'");
                };
                self.load_rigs(rigs, args.active)
            }
            other => tool_err(format!(
                "unknown manage_racks action '{other}' (use add|clone|rename|delete|select|save_preset|load_preset|load_rigs|set_groups|set_variants|select_sound|save_group|load_group)"
            )),
        }
    }

    fn handle_manage_session(&self, args: ManageSessionArgs) -> Result<CallToolResult, McpError> {
        match args.action.trim() {
            "save" => {
                let Some(name) = args.name else {
                    return tool_err("manage_session(action='save') needs 'name'");
                };
                self.save_session(name, args.collect_backings)
            }
            "load" => {
                let Some(name) = args.name else {
                    return tool_err("manage_session(action='load') needs 'name'");
                };
                self.load_session(name)
            }
            "load_template" => {
                let Some(name) = args.name else {
                    return tool_err("manage_session(action='load_template') needs 'name'");
                };
                self.load_template(name)
            }
            "undo" => self.undo(),
            "redo" => self.redo(),
            "set_rack_locked" => {
                let Some(locked) = args.locked else {
                    return tool_err("manage_session(action='set_rack_locked') needs 'locked'");
                };
                self.set_rack_locked(locked)
            }
            other => tool_err(format!(
                "unknown manage_session action '{other}' (use save|load|load_template|undo|redo|set_rack_locked)"
            )),
        }
    }

    fn handle_mix(&self, args: MixArgs) -> Result<CallToolResult, McpError> {
        match args.action.trim() {
            "set_rig_mix" => {
                let Some(rig) = args.rig else {
                    return tool_err("mix(action='set_rig_mix') needs 'rig'");
                };
                self.set_rig_mix(rig, args.vol, args.pan, args.mute, args.solo)
            }
            "set_strip_mix" => {
                let Some(node) = args.node else {
                    return tool_err("mix(action='set_strip_mix') needs 'node'");
                };
                self.set_strip_mix(node, args.pan, args.mute, args.solo)
            }
            "add_bus" => self.add_bus(args.name, args.rig),
            "remove_bus" => {
                let Some(bus) = args.bus else {
                    return tool_err("mix(action='remove_bus') needs 'bus'");
                };
                self.remove_bus(bus)
            }
            "set_send" => {
                let Some(bus) = args.bus else {
                    return tool_err("mix(action='set_send') needs 'bus'");
                };
                self.set_send(bus, args.rig, args.node, args.level, args.pre)
            }
            "set_output_route" => self.set_output_route(
                args.source,
                args.rig,
                args.bus,
                args.output,
                args.mono,
                args.level_db,
                args.pan,
            ),
            "set_system_audio" => {
                let Some(gain) = args.gain else {
                    return tool_err("mix(action='set_system_audio') needs 'gain'");
                };
                self.set_system_audio(gain)
            }
            "set_master_mute" => {
                let Some(muted) = args.muted else {
                    return tool_err("mix(action='set_master_mute') needs 'muted'");
                };
                self.set_master_mute(muted)
            }
            "set_strip_color" => {
                let (Some(node), Some(color)) = (args.node, args.color) else {
                    return tool_err("mix(action='set_strip_color') needs 'node' and 'color'");
                };
                self.set_strip_color(node, color)
            }
            "move_strip" => {
                let (Some(node), Some(to)) = (args.node, args.to) else {
                    return tool_err("mix(action='move_strip') needs 'node' and 'to'");
                };
                self.move_strip(node, to)
            }
            "collapse_strip" => {
                let Some(node) = args.node else {
                    return tool_err("mix(action='collapse_strip') needs 'node'");
                };
                self.collapse_strip(node, args.collapsed)
            }
            "set_strip_knob" => {
                let (Some(node), Some(knob)) = (args.node, args.knob) else {
                    return tool_err("mix(action='set_strip_knob') needs 'node' and 'knob'");
                };
                self.set_strip_knob(node, knob)
            }
            other => tool_err(format!(
                "unknown mix action '{other}' (use set_rig_mix|set_strip_mix|add_bus|remove_bus|set_send|set_output_route|set_system_audio|set_master_mute|set_strip_color|move_strip|collapse_strip|set_strip_knob)"
            )),
        }
    }

    fn handle_route_midi(&self, args: RouteMidiArgs) -> Result<CallToolResult, McpError> {
        match args.action.trim() {
            "set_cell" => {
                let (Some(node), Some(source), Some(on)) = (args.node, args.source, args.on) else {
                    return tool_err("route_midi(action='set_cell') needs 'node', 'source', and 'on'");
                };
                self.set_matrix_cell(node, source, on)
            }
            "set_rule" => {
                let (Some(node), Some(source)) = (args.node, args.source) else {
                    return tool_err("route_midi(action='set_rule') needs 'node' and 'source'");
                };
                self.set_matrix_rule(
                    node,
                    source,
                    args.channel,
                    args.transpose,
                    args.key_lo,
                    args.key_hi,
                    args.vel_lo,
                    args.vel_hi,
                    args.enabled,
                )
            }
            "set_rig_source" => {
                let Some(node) = args.node else {
                    return tool_err("route_midi(action='set_rig_source') needs 'node'");
                };
                self.set_rig_source(node, args.rig_source_pair())
            }
            "set_rack_input" => {
                let (Some(rig), Some(device)) = (args.rig, args.device) else {
                    return tool_err("set_rack_input needs rig and device");
                };
                if !matches!(self.state.lock().unwrap().backend, Backend::Remote) {
                    return tool_err("set_rack_input needs the running app (kabelsalat mcp --attach)");
                }
                Self::ui_bridge_tool("route_midi", json!({"action":"set_rack_input", "rig":rig, "device":device}))
            }
            "set_rig_device" => {
                let Some(node) = args.node else {
                    return tool_err("route_midi(action='set_rig_device') needs 'node'");
                };
                self.set_rig_device(node, args.device)
            }
            "set_cc_map" => {
                let (Some(node), Some(source), Some(cc)) = (args.node, args.source, args.cc) else {
                    return tool_err("route_midi(action='set_cc_map') needs 'node', 'source', and 'cc'");
                };
                self.set_cc_map(
                    node,
                    source,
                    cc,
                    args.param,
                    args.target,
                    args.knob,
                    args.mix,
                    args.min,
                    args.max,
                    args.in_min,
                    args.in_max,
                    args.toggle.unwrap_or(false),
                )
            }
            "clear_cc_map" => {
                let (Some(node), Some(source)) = (args.node, args.source) else {
                    return tool_err("route_midi(action='clear_cc_map') needs 'node' and 'source'");
                };
                self.clear_cc_map(node, source, args.cc, args.target, args.knob, args.mix)
            }
            "learn_cc" => self.learn_cc(
                args.node,
                args.source,
                args.param,
                args.target,
                args.knob,
                args.mix,
                args.cancel,
            ),
            "set_device_instrument" => {
                let (Some(device), Some(profile)) = (args.device, args.profile) else {
                    return tool_err("route_midi(action='set_device_instrument') needs 'device' and 'profile'");
                };
                self.set_device_instrument(device, profile)
            }
            "set_input_name" => self.set_input_name(args.device, args.port, args.name),
            other => tool_err(format!(
                "unknown route_midi action '{other}' (use set_cell|set_rule|set_rig_source|set_rack_input|set_rig_device|set_cc_map|clear_cc_map|learn_cc|set_device_instrument|set_input_name)"
            )),
        }
    }

    fn handle_manage_setlist(&self, args: ManageSetlistArgs) -> Result<CallToolResult, McpError> {
        match args.action.trim() {
            "edit_song_group" => {
                let st = self.state.lock().unwrap();
                if matches!(st.backend, Backend::Remote) {
                    drop(st);
                    return Self::ui_bridge_tool("manage_setlist", json!(args));
                }
                let dir = st.songs_dir.clone();
                drop(st);
                let Some(edit) = args.group else { return tool_err("edit_song_group needs a group edit"); };
                match edit.save(&dir) {
                    Ok(catalog) => ok_json(catalog.listing(&dir, edit.target(), None)),
                    Err(e) => tool_err(format!("{e:#}")),
                }
            }
            "build_song" => {
                let st = self.state.lock().unwrap();
                if matches!(st.backend, Backend::Remote) {
                    drop(st);
                    return Self::ui_bridge_tool_within("manage_setlist", json!(args), crate::bridge::SONG_BUILD_WAIT);
                }
                let (racks, songs) = (st.rig_presets_dir.clone(), st.songs_dir.clone());
                drop(st);
                let Some(spec) = args.spec else { return tool_err("build_song needs a spec"); };
                match spec.build(None, &racks, &songs, args.replace.unwrap_or(false), args.check_only.unwrap_or(false), &[]) {
                    Ok(value) => ok_json(value),
                    Err(e) => tool_err(format!("{e:#}")),
                }
            }
            "set_song" => self.set_setlist_song(args),
            "select_sound" => {
                let mut st = self.state.lock().unwrap();
                if matches!(st.backend, Backend::Remote) {
                    drop(st);
                    return Self::ui_bridge_tool("manage_setlist", json!(args));
                }
                let (Some(song), Some(instrument), Some(rig)) = (args.song, args.instrument, args.rig) else {
                    return tool_err("select_sound needs song, instrument and rig");
                };
                let groups = match st.setlist.sound_choice(song, &instrument, rig) {
                    Ok(groups) => groups,
                    Err(e) => return tool_err(e),
                };
                if let Err(e) = check_headless_sounds(&st, &groups, &st.setlist.songs[song].sound_variants) {
                    return tool_err(e);
                }
                let old = std::mem::replace(&mut st.setlist.songs[song].sound_variants, groups);
                if let Err(e) = send_setlist_zones(&mut st) {
                    st.setlist.songs[song].sound_variants = old;
                    return tool_err(e);
                }
                ok_json(setlist_json(&st))
            }
            "seek_chord" | "set_jumps" | "save_song" | "open_song" | "add_song" | "assign_rig" | "prepare_song" => {
                if !matches!(self.state.lock().unwrap().backend, Backend::Remote) {
                    return tool_err(format!("{} needs the running app (kabelsalat mcp --attach)", args.action));
                }
                Self::ui_bridge_tool("manage_setlist", json!(args))
            }
            "select_part" => self.select_setlist_part(args.step, args.song, args.part),
            "add_song_from_session" => {
                let Some(session) = args.session else {
                    return tool_err("manage_setlist(action='add_song_from_session') needs 'session'");
                };
                self.add_song_from_session(session, args.name, args.share)
            }
            "set_show_mode" => {
                let Some(on) = args.on else {
                    return tool_err("manage_setlist(action='set_show_mode') needs 'on'");
                };
                self.set_show_mode(on)
            }
            "set_show_control" => self.set_show_control(&args),
            other => tool_err(format!(
                "unknown manage_setlist action '{other}' (use edit_song_group|build_song|save_song|open_song|add_song|assign_rig|prepare_song|set_song|select_part|select_sound|seek_chord|set_jumps|add_song_from_session|set_show_mode|set_show_control)"
            )),
        }
    }

    fn handle_transport(&self, args: TransportArgs) -> Result<CallToolResult, McpError> {
        match args.action.trim() {
            "play" => self.transport_play(),
            "stop" => self.transport_stop(),
            "set_node_playing" => {
                let (Some(node), Some(playing)) = (args.node, args.playing) else {
                    return tool_err("transport(action='set_node_playing') needs 'node' and 'playing'");
                };
                self.set_node_playing(node, playing)
            }
            "set_bpm" => {
                let Some(bpm) = args.bpm else {
                    return tool_err("transport(action='set_bpm') needs 'bpm'");
                };
                self.set_bpm(bpm)
            }
            "set_time_signature" => {
                let (Some(num), Some(den)) = (args.numerator, args.denominator) else {
                    return tool_err("transport(action='set_time_signature') needs 'numerator' and 'denominator'");
                };
                self.set_time_signature(num, den)
            }
            "set_count_in" => self.set_count_in(args.enabled, args.bars),
            "play_file" => {
                let Some(path) = args.path else {
                    return tool_err("transport(action='play_file') needs 'path'");
                };
                self.play_file(path, args.gain, args.loop_on, args.sync, args.beats, args.offset, args.bpm)
            }
            "stop_file" if args.file_id.is_none() => self.stop_file(),
            "pause_file" | "resume_file" | "restart_file" | "set_ab_loop" | "clear_ab_loop" | "set_practice" | "stop_file" => {
                if !matches!(self.state.lock().unwrap().backend, Backend::Remote) {
                    return tool_err(format!("{} needs the running app (kabelsalat mcp --attach)", args.action));
                }
                let Some(file) = args.file_id.filter(|id| *id != 0) else {
                    return tool_err("Use the current player.file_id from inspect status");
                };
                Self::ui_bridge_tool("transport", json!({
                    "action":args.action.trim(), "file_id":file,
                    "speed_percent": args.speed_percent, "semitones": args.semitones,
                    "start_seconds":args.start_seconds, "end_seconds":args.end_seconds
                }))
            }
            "set_player" => self.set_player(args.gain, args.loop_on, args.sync, args.beats, args.offset, args.bpm),
            other => tool_err(format!(
                "unknown transport action '{other}' (use play|stop|set_node_playing|set_bpm|set_time_signature|set_count_in|play_file|pause_file|resume_file|stop_file|restart_file|set_ab_loop|clear_ab_loop|set_practice|set_player)"
            )),
        }
    }

    fn handle_play_notes(&self, args: PlayNotesArgs) -> Result<CallToolResult, McpError> {
        match args.action.trim() {
            "play_note" => self.play_note_with_options(
                args.note,
                args.notes,
                args.ms,
                args.velocity,
                args.source,
                args.listen_secs,
                args.sample_rate,
                args.channels,
                args.save_wav,
            ),
            "note_on" => {
                let Some(note) = args.note else {
                    return tool_err("play_notes(action='note_on') needs 'note'");
                };
                self.note_on(note, args.velocity, args.source)
            }
            "note_off" => {
                let Some(note) = args.note else {
                    return tool_err("play_notes(action='note_off') needs 'note'");
                };
                self.note_off(note, args.source)
            }
            "panic" => self.panic(),
            "set_octave" => {
                let Some(octave) = args.octave else {
                    return tool_err("play_notes(action='set_octave') needs 'octave'");
                };
                self.set_octave(octave)
            }
            "set_keyboard_mode" => self.set_keyboard_mode(
                args.mode,
                args.rig,
                args.open,
                args.scale_fold,
                args.synth_drag,
            ),
            "set_split" => self.set_split(args.node, args.point, args.low_octave, args.high_octave),
            "set_scale" => self.set_scale(args.node, args.key, args.scale, args.off),
            "set_arp" => {
                let Some(node) = args.node else {
                    return tool_err("play_notes(action='set_arp') needs 'node'");
                };
                self.set_arp(node, args.mode, args.rate, args.octaves, args.gate, args.swing, args.chord)
            }
            other => tool_err(format!(
                "unknown play_notes action '{other}' (use play_note|note_on|note_off|panic|set_octave|set_keyboard_mode|set_split|set_scale|set_arp)"
            )),
        }
    }

    fn handle_macros(&self, args: MacrosArgs) -> Result<CallToolResult, McpError> {
        let action = args.action.trim();
        if !matches!(action, "set" | "delete" | "set_morph") {
            return tool_err(format!(
                "unknown macros action '{action}' (use set|delete|set_morph)"
            ));
        }
        if !matches!(self.state.lock().unwrap().backend, Backend::Remote) {
            return tool_err("macros require the running app (kabelsalat mcp --attach)");
        }
        let payload = serde_json::to_value(&args).unwrap_or_else(|_| json!({ "action": action }));
        Self::ui_bridge_tool("macros", payload)
    }

    fn handle_audio_settings(&self, args: AudioSettingsArgs) -> Result<CallToolResult, McpError> {
        match args.action.trim() {
            "set_output" => {
                if !matches!(self.state.lock().unwrap().backend, Backend::Remote) {
                    return tool_err("audio_settings(action='set_output') needs the running app (kabelsalat mcp --attach)");
                }
                Self::ui_bridge_tool("audio_settings", json!({"action": "set_output", "output": args.output}))
            }
            "set_backend" => {
                let Some(backend) = args.backend else {
                    return tool_err("audio_settings(action='set_backend') needs 'backend'");
                };
                if !matches!(self.state.lock().unwrap().backend, Backend::Remote) {
                    return tool_err("audio_settings(action='set_backend') needs the running app (kabelsalat mcp --attach)");
                }
                Self::ui_bridge_tool("audio_settings", json!({"action": "set_backend", "backend": backend}))
            }
            "set_buffer_size" => {
                let Some(frames) = args.frames else {
                    return tool_err("audio_settings(action='set_buffer_size') needs 'frames'");
                };
                if !matches!(self.state.lock().unwrap().backend, Backend::Remote) {
                    return tool_err("audio_settings(action='set_buffer_size') needs the running app (kabelsalat mcp --attach)");
                }
                Self::ui_bridge_tool("audio_settings", json!({"action": "set_buffer_size", "frames": frames}))
            }
            "set_midi_clock" => {
                if !matches!(self.state.lock().unwrap().backend, Backend::Remote) {
                    return tool_err("audio_settings(action='set_midi_clock') needs the running app (kabelsalat mcp --attach)");
                }
                Self::ui_bridge_tool("audio_settings", json!({
                    "action": "set_midi_clock",
                    "enabled": args.enabled,
                    "offset_ms": args.offset_ms,
                    "latency_mode": args.latency_mode,
                    "song_position": args.song_position,
                    "output": args.output,
                    "output_enabled": args.output_enabled,
                    "follow": args.follow,
                    "input": args.input,
                }))
            }
            "reset_peaks" => self.reset_engine_peaks(),
            "add_plugin_folder" | "remove_plugin_folder" => {
                let action = args.action.trim();
                let (Some(format), Some(path)) = (args.format, args.path) else {
                    return tool_err(format!("audio_settings(action='{action}') needs 'format' and 'path'"));
                };
                self.edit_plugin_folders(action, format, path)
            }
            "set_config" => self.set_config(&args),
            other => tool_err(format!(
                "unknown audio_settings action '{other}' (use set_output|set_backend|set_buffer_size|set_midi_clock|reset_peaks|add_plugin_folder|remove_plugin_folder|set_config)"
            )),
        }
    }

    fn handle_audio_doctor(&self) -> Result<CallToolResult, McpError> {
        self.run_audio_doctor()
    }
}

#[tool_router]
impl McpServer {
    /// Read-only state and catalog inspection across the live rack, engine, plugins, mixer, MIDI, setlist, and config.
    #[tool(name = "inspect", description = "Inspect kabelsalat state or plugin catalogs (read-only). For songs, omit group for all titles, use group and filter to browse, or query for an exact name. Set `what` to: graph | status | engine_info | rigs | channels | plugins | midi_fx | plugin_details | params | sessions | songs | song_checks | instruments | rig_presets | fx_chains | sends | output_routes | strip_knobs | matrix | cc_maps | instrument_profiles | setlist | show_controls | keyboard | macros | audio_outputs | audio_devices | midi_clock | plugin_folders | config.", annotations(read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    fn inspect(&self, Parameters(args): Parameters<InspectArgs>) -> Result<CallToolResult, McpError> {
        self.handle_inspect(args)
    }

    /// Edit nodes, cables, insert chains, parameters, Audio In, favorites, or rack flip.
    #[tool(name = "patch", description = "Modify the rack patch graph, insert chains, parameters, or Audio In settings. `action`: add_node | remove_node | duplicate_node | rename_node | set_bypass | connect | disconnect | add_insert | remove_insert | save_fx_chain | insert_fx_chain | set_param | reset_params | randomize_params | set_audio_in | set_plugin_favorite | flip_rack.", annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    fn patch(&self, Parameters(args): Parameters<PatchArgs>) -> Result<CallToolResult, McpError> {
        self.handle_patch(args)
    }

    /// Create, clone, rename, select, delete, or preset-manage racks (rigs).
    #[tool(name = "manage_racks", description = "Add, clone, rename, delete (requires `confirm: true`), select/focus (`only`), save/load single-rack presets, or bulk-load rigs. `action`: add | clone | rename | delete | select | save_preset | load_preset | load_rigs. With --attach, inspect instruments first. Use source with set_groups (name, folded, ordered groups), set_variants (alternatives, selected rig), select_sound (rig), save_group (name, optional subgroup, confirm to replace), or load_group (name) into the current song part or free play.", annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    fn manage_racks(&self, Parameters(args): Parameters<ManageRacksArgs>) -> Result<CallToolResult, McpError> {
        self.handle_manage_racks(args)
    }

    /// Save/load sessions and templates, undo/redo, or toggle rack editing lock.
    #[tool(name = "manage_session", description = "Save or load named session packages, load starter templates, undo/redo agent/app edits, or lock/unlock rack editing. `action`: save | load | load_template | undo | redo | set_rack_locked.", annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    fn manage_session(&self, Parameters(args): Parameters<ManageSessionArgs>) -> Result<CallToolResult, McpError> {
        self.handle_manage_session(args)
    }

    /// Adjust rack/strip mix, aux buses & sends, stage output routing, master mute, system audio, or strip layout.
    #[tool(name = "mix", description = "Mix rigs and source strips, manage aux reverb/delay buses and sends, configure multi-channel stage output routes, set system-audio capture or master mute, and customize strip layout/knobs. `action`: set_rig_mix | set_strip_mix | add_bus | remove_bus | set_send | set_output_route | set_system_audio | set_master_mute | set_strip_color | move_strip | collapse_strip | set_strip_knob.", annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    fn mix(&self, Parameters(args): Parameters<MixArgs>) -> Result<CallToolResult, McpError> {
        self.handle_mix(args)
    }

    /// Route MIDI sources, matrix rules, CC mappings, MIDI learn, hardware instrument profiles, and persistent port names.
    #[tool(name = "route_midi", description = "Configure MIDI matrix cells and shaping rules (channel/transpose/key/velocity/mute), per-rig source/device filters, CC mappings, MIDI learn, hardware instrument profiles, and persistent per-port custom input names. `source` and `device` accept renamed port names when attached. `action`: set_cell | set_rule | set_rig_source | set_rack_input (rig + device, --attach) | set_rig_device (voice filter) | set_cc_map | clear_cc_map | learn_cc | set_device_instrument | set_input_name.", annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false))]
    fn route_midi(&self, Parameters(args): Parameters<RouteMidiArgs>) -> Result<CallToolResult, McpError> {
        self.handle_route_midi(args)
    }

    /// Manage live setlist songs/parts, Show mode, and pedal/MIDI show controls.
    #[tool(name = "manage_setlist", description = "Use edit_song_group with group.op=create|update|remove to organize library songs without changing the set. Build a finished song offline with build_song(spec), using named rack presets, per-part group_presets and absolute paths. Edit songs/parts (splits, transpose, rig mix, backing track, notes, chart_timing, captured knobs), switch parts/songs or one instrument’s preloaded sound, seek a timed chord, import sessions as shared-instance songs, toggle Show mode or bind hardware show controls (`show_action`). `action`: edit_song_group | build_song | save_song | open_song | add_song | assign_rig | prepare_song | set_song | select_part | select_sound | seek_chord | set_jumps | add_song_from_session | set_show_mode | set_show_control.", annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    fn manage_setlist(&self, Parameters(args): Parameters<ManageSetlistArgs>) -> Result<CallToolResult, McpError> {
        self.handle_manage_setlist(args)
    }

    /// Control master transport, tempo, time signature, count-in, and backing-track player.
    #[tool(name = "transport", description = "Start/stop master transport or metronome nodes, set BPM, time signature, or count-in bars, and control the backing-track player. `action`: play | stop | set_node_playing | set_bpm | set_time_signature | set_count_in | play_file | pause_file | resume_file | stop_file | restart_file | set_ab_loop | clear_ab_loop | set_practice | set_player.", annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    fn transport(&self, Parameters(args): Parameters<TransportArgs>) -> Result<CallToolResult, McpError> {
        self.handle_transport(args)
    }

    /// Play notes, panic, and configure keyboard splits, scales, arpeggiator, and software keyboard dock.
    #[tool(name = "play_notes", description = "Trigger timed or held MIDI notes (`play_note`/`note_on` sound immediately — only play when asked; `play_note` accepts single `note` or `notes` chord array 1..=12, plus optional `listen_secs` to capture Master Out `audio/wav` + measurements from the attack), silence all notes (`panic`), set keyboard octave/mode, split a Keys node, snap notes to a scale, or configure an Arp node. `action`: play_note | note_on | note_off | panic | set_octave | set_keyboard_mode | set_split | set_scale | set_arp.", annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false))]
    async fn play_notes(&self, Parameters(args): Parameters<PlayNotesArgs>) -> Result<CallToolResult, McpError> {
        if args.listen_secs.is_some() {
            let this = self.clone();
            return match tokio::task::spawn_blocking(move || this.handle_play_notes(args)).await {
                Ok(res) => res,
                Err(e) => tool_err(format!("play_notes task failed: {e}")),
            };
        }
        self.handle_play_notes(args)
    }

    /// Create, edit, delete, or morph multi-target rack macros (requires --attach).
    #[tool(name = "macros", description = "Manage multi-target performance macros and rig A/B morphs in the running GUI app (needs `kabelsalat mcp --attach`). `action`: set | delete | set_morph.", annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false))]
    fn macros(&self, Parameters(args): Parameters<MacrosArgs>) -> Result<CallToolResult, McpError> {
        self.handle_macros(args)
    }

    /// Configure audio output/backend/buffer size, MIDI clock, peak counters, plugin folders, and app config.
    #[tool(name = "audio_settings", description = "Adjust audio device/backend/buffer size, MIDI clock sync, engine peak counters, plugin scan directories, and persistent app preferences. `action`: set_output | set_backend | set_buffer_size | set_midi_clock | reset_peaks | add_plugin_folder | remove_plugin_folder | set_config.", annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    fn audio_settings(&self, Parameters(args): Parameters<AudioSettingsArgs>) -> Result<CallToolResult, McpError> {
        self.handle_audio_settings(args)
    }

    /// Run read-only system audio/PipeWire/RT/xrun diagnostics.
    #[tool(name = "audio_doctor", description = "Run system audio/MIDI health diagnostics: checks PipeWire quantum & lock status, RT scheduling limits, CPU frequency governor, power profile, ALSA playback xruns, USB autosuspend, and engine late blocks. Read-only.", annotations(read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    fn audio_doctor(&self, Parameters(_args): Parameters<AudioDoctorArgs>) -> Result<CallToolResult, McpError> {
        self.handle_audio_doctor()
    }

    /// Capture live audio from Master Out or system output as native `audio/wav` plus objective measurements.
    #[tool(
        name = "listen_master",
        description = "Capture live audio from Master Out (`source: \"master\"`, default: post-inserts, post-limiter, post-volume) or unfiltered desktop/system output (`source: \"system\"` via PipeWire/PulseAudio `<sink>.monitor`, optional `device`) and return native `audio/wav` AudioContent plus objective level, stereo, pitch, and 4-band spectral measurements. Read-only. Supports immediate capture (`seconds`) or waiting for playing to start (`wait_for_signal: true` with 150 ms pre-roll).",
        annotations(read_only_hint = true, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
    )]
    async fn listen_master(&self, Parameters(args): Parameters<ListenMasterArgs>) -> Result<CallToolResult, McpError> {
        let this = self.clone();
        match tokio::task::spawn_blocking(move || this.handle_listen_master(args)).await {
            Ok(res) => res,
            Err(e) => tool_err(format!("listen_master task failed: {e}")),
        }
    }
}

/// Print the API without touching the runtime, settings, plugins or desktop.
pub fn print_reference() -> anyhow::Result<()> {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    serde_json::to_writer_pretty(&mut out, &reference::document())?;
    writeln!(out)?;
    Ok(())
}

/// Comprehensive domain guide delivered to external MCP clients in `ServerInfo::instructions`.
const MCP_INSTRUCTIONS: &str = "\
You are connected to kabelsalat, a live audio/MIDI rack and modular routing application for Linux \
(AUM-style routing with a Reason-style front/back rack flip, written in Rust). \
In `--attach` mode you drive the RUNNING GUI app live — touched units highlight in the rack, \
the user can pause external agents in one click, and `Ctrl+Z` (or `manage_session(action=\"undo\")`) \
reverts a burst of edits in a single step. In headless mode (`kabelsalat mcp`) you drive a \
standalone GraphEngine instance with the same 13 coarse workflow tools.

## The 13 workflow tools
- **`inspect`** (read-only): read `graph`, `status`, `engine_info`, `rigs`, `channels`, `plugins`, \
`midi_fx`, `plugin_details`, `params`, `sessions`, `songs`, `song_checks`, `rig_presets`, `fx_chains`, `sends`, \
`output_routes`, `strip_knobs`, `matrix`, `cc_maps`, `instrument_profiles`, `setlist`, \
`show_controls`, `keyboard`, `macros`, `audio_outputs`, `audio_devices`, `midi_clock`, \
`plugin_folders`, or `config`.
- **`patch`**: `add_node`, `remove_node`, `duplicate_node`, `rename_node`, `set_bypass`, \
`connect`, `disconnect`, `add_insert`, `remove_insert`, `save_fx_chain`, `insert_fx_chain`, \
`set_param`, `reset_params`, `randomize_params`, `set_audio_in`, `set_plugin_favorite`, `flip_rack`.
- **`manage_racks`**: `add`, `clone`, `rename`, `delete` (requires `confirm: true`), `select`, \
`save_preset`, `load_preset`, `load_rigs`. Attached instrument actions are `set_groups`, `set_variants`, `select_sound`, `save_group` and `load_group`.
- **`manage_session`**: `save`, `load`, `load_template`, `undo`, `redo`, `set_rack_locked`.
- **`mix`**: `set_rig_mix`, `set_strip_mix`, `add_bus`, `remove_bus`, `set_send`, \
`set_output_route`, `set_system_audio`, `set_master_mute`, `set_strip_color`, `move_strip`, \
`collapse_strip`, `set_strip_knob`.
- **`route_midi`**: `set_cell`, `set_rule`, `set_rig_source`, `set_rack_input`, `set_rig_device`, `set_cc_map`, \
`clear_cc_map`, `learn_cc`, `set_device_instrument`, `set_input_name`.
- **`manage_setlist`**: `edit_song_group`, `build_song`, `save_song`, `open_song`, `add_song`, `prepare_song`, `assign_rig`, \
`set_song`, `select_part`, `select_sound`, `seek_chord`, `set_jumps`, `add_song_from_session`, `set_show_mode`, \
`set_show_control`.
- **`transport`**: `play`, `stop`, `set_node_playing`, `set_bpm`, `set_time_signature`, \
`set_count_in`, `play_file`, `pause_file`, `resume_file`, `stop_file`, `restart_file`, `set_ab_loop`, `clear_ab_loop`, `set_practice`, `set_player`.
- **`play_notes`**: `play_note`, `note_on`, `note_off`, `panic`, `set_octave`, \
`set_keyboard_mode`, `set_split`, `set_scale`, `set_arp`.
- **`macros`**: `set`, `delete`, `set_morph` (`--attach` only).
- **`audio_settings`**: `set_output`, `set_backend`, `set_buffer_size`, `set_midi_clock`, \
`reset_peaks`, `add_plugin_folder`, `remove_plugin_folder`, `set_config`.
- **`audio_doctor`** (read-only): PipeWire quantum, RT priority, CPU governor, and xrun diagnostics.
- **`listen_master`** (read-only): capture live Master Out (`source: \"master\"`, default) or unfiltered desktop/system output (`source: \"system\"`, optional `device`) as native `audio/wav` AudioContent plus objective peak/RMS/crest/clip/stereo/pitch/4-band measurements.

## Listening to Master Out & system output
- Call `listen_master` to actually hear what kabelsalat is outputting right now (in both `--attach` and headless modes). Pass `source: \"system\"` (and optional `device`, defaulting to the system default sink's `.monitor`) to hear all desktop/system output alongside or outside kabelsalat. Pass `seconds` (`0.25..=15.0`, default `4.0`), `sample_rate` (default `24000`, clamped to engine rate), `channels` (`\"stereo\"` default or `\"mono\"`), `include_audio` (`false` returns objective metrics only), or `save_wav: true` to persist a rolling temp file (`wav_path`).
- When the user is about to play, pass `wait_for_signal: true` (`wait_secs`, `threshold_db`): the tap waits silently and keeps a 150 ms pre-roll so the first attack transient is preserved.
- To audition a sound change directly when the user asks you to test or play something, pass `listen_secs` (and optional chord `notes: [...]`) to `play_notes(action=\"play_note\")`: the tap arms before NoteOn so you hear the attack and tail in one round-trip.
- Pair what you hear with the returned measurements (`peak_dbfs`, `rms_dbfs`, `crest_db`, `clipped`, `near_ceiling_pct`, `stereo_correlation`, `lr_balance_db`, `spectral_centroid_hz`, `fundamental_hz`, `bands_db`) and the current patch (`inspect(what=\"graph\")`, `inspect(what=\"params\")`, `kabelsalat://mixer`).

## Core concepts & terminology
- **Racks (rigs):** The user and GUI call each independent channel/rack a \"rack\" (Rack A, rack 1, \
the organ rack), while tool arguments use 0-based `rig` indices (`rig=0` = Rack A / rack 1, \
`rig=1` = Rack B / rack 2). Always refer to them as \"racks\" when speaking to the user. Every \
rack sounds at once unless `manage_racks(action=\"select\", only=true)` or a setlist part gates them.
- **Graph & cables:** Nodes are Keys, CLAP/VST3/LV2 instruments (Surge XT, Dexed, Odin 2, YANES, …), \
built-in sampled instruments (`factory.piano`, `factory.epiano`, `factory.drums`), built-in DSP units \
(delay, reverb, eq3, filter, limiter, saturation, gain, pan, metronome, crossfade, split), CLAP/VST3/LV2 effects, \
Audio In (live mic/guitar/interface with tuner), system audio capture, file player, aux buses, \
and Master. Wire only nodes within the same rig. Call `inspect(what=\"graph\")` (or read `kabelsalat://graph`) \
before wiring so you have authoritative node and cable IDs.
- **Live MCP Resources:** Read current state directly via `kabelsalat://status`, \
`kabelsalat://graph`, `kabelsalat://rigs`, `kabelsalat://matrix`, `kabelsalat://setlist`, and `kabelsalat://mixer`.
- **Workflow Prompts:** Available via MCP prompts: `build-rig`, `setup-keyboard-split`, \
`mix-check`, `setup-setlist`, `troubleshoot-audio`, and `listen-and-improve`.

## Inspecting & shaping plugins
- Call `inspect(what=\"params\", node=...)` (or `inspect(what=\"plugin_details\", query=...)` before \
adding an unfamiliar plugin) instead of guessing parameter names. Pass `only_modified=true` to audit \
changes from defaults, `module=...` to slice large CLAP synths (e.g. Surge XT Scene A/B Oscillators, \
Filters, AEG/FEG, LFOs, FX), and `include_options=true` for stepped choices.
- `patch(action=\"set_param\")` works on CLAP/VST3 synths & FX, LV2 plugins, built-in DSP, \
Audio In, and Master — by param id OR name (+ optional module), accepting musical text \
(e.g. \"300 ms\", \"1.2 kHz\", \"+4 dB\", \"Ping-Pong\", \"Highpass\", \"6/8\"), \
native values, or normalized 0..1. Batch independent parameter edits cleanly.
- **Built-in DSP native controls:** Delay (`time` 50..2000 ms, `feedback` 0..95%, `mix`, \
`pingpong` Stereo/Ping-Pong, `damping` 20 kHz..500 Hz), Reverb (`size`, `damping`, `mix`, `width`), \
Eq3 (`low`/`mid`/`high` ±18 dB, frequencies, `mid_q`), Filter (`cutoff`, `resonance`, `mode` \
Lowpass/Highpass/DJ Combo), Limiter (`ceiling`, `drive`, `release`), Saturation (`drive`, `mix`, `output`).

## Instrument plugins
- When the user asks for a specific instrument plugin (e.g. Dexed, Odin 2, YANES, Surge XT), \
NEVER substitute another synth. Check `inspect(what=\"plugins\", type=\"instrument\")` for its `plugin_id` \
(CLAP), `cid` (VST3), or `uri` (LV2) and pass it to `manage_racks(action=\"add\")` or `patch(action=\"add_node\")`.
- Built-in sampled instruments (`factory.piano`, `factory.epiano`, `factory.drums`) are ready \
out of the box and also available via `manage_session(action=\"load_template\")` (`factory_piano`, `factory_epiano`).

## MIDI routing, splits, layers & arps
- With --attach, use `route_midi(action=\"set_rack_input\", rig=1, device=\"M2\")` to move a whole rack \
and its active routes. `set_rig_device` only selects a single voice's device.
- Use `inspect(what=\"matrix\")` (or `kabelsalat://matrix`) to see all sources, renamed individual \
hardware MIDI input ports (`midi_inputs`, `midi_input_names`), and per-sink routing (`hw_inputs`). \
`route_midi(action=\"set_input_name\")` assigns persistent per-port custom names across sessions. \
`route_midi(action=\"set_cell\")` (`keys`, `hw_all`, `hw:<index>`, or a renamed port name like \
`\"Nordklavier\"`), `route_midi(action=\"set_rule\")` (channel filter, transpose, key range, velocity \
layer, mute), `route_midi(action=\"set_rig_source\")`, `route_midi(action=\"set_rig_device\")`, \
and `route_midi(action=\"set_device_instrument\")` (prefer a hardware instrument profile from \
`inspect(what=\"instrument_profiles\")` over individual `set_cc_map` calls when a profile matches) \
all accept custom port names directly when attached.
- **Splits (`play_notes(action=\"set_split\")`):** splits a Keys node into two MIDI outputs — port 0 = LOW \
(below split), port 1 = HIGH (at/above split). Wire each output to its target instrument with \
`patch(action=\"connect\", from_port=0|1)`. When putting a bass sound on the LOW zone, set `low_octave: 1` \
unless the user asked for a deep sub-bass, because lower keys plus low-pitched bass presets otherwise sit too deep.
- **Scales & arpeggiators:** `play_notes(action=\"set_scale\")` snaps out-of-scale notes; add `kind=\"arp\"` \
into a rig via `patch(action=\"add_node\")` and configure with `play_notes(action=\"set_arp\")` \
(up/down/up-down/chord/random, tempo-synced rate, octaves, gate, swing).

## Mixing, sends & stage outputs
- **Inserts & strips:** `patch(action=\"add_insert\")` / `patch(action=\"remove_insert\")` manage linear \
effect chains (omit `source` for a Master insert before the limiter). `mix(action=\"set_strip_mix\")` sets \
pan/mute/solo per source strip; `mix(action=\"set_rig_mix\")` sets rack vol/pan/mute/solo; \
`patch(action=\"set_bypass\")` bypasses any FX/instrument/arp/MIDI-FX.
- **Aux sends:** create a shared reverb/delay bus with `mix(action=\"add_bus\")`, place a 100%-wet effect on it \
via `patch(action=\"add_insert\", source=<bus_id>)`, and feed it via `mix(action=\"set_send\", rig=...|node=..., bus=..., level=..., pre=...)`. \
Never wire a cable directly into a bus node (it has no input port).
- **Multi-channel stage outputs:** `mix(action=\"set_output_route\")` routes `master`, `click`, `player`, `rig`, \
or `bus` to numbered channels (e.g. `output=3` for 3-4, `mono=true` for 3 alone) on a multi-channel interface.

## Setlists, Show mode & live safety
- Prepare finished songs for the musician. Look up saved presets with `inspect(what=\"rig_presets\")` and files with `inspect(what=\"songs\")`. \
Use `manage_setlist(action=\"build_song\", spec=..., check_only=true)` with a name, absolute backing/ChordPro/timing paths and parts. \
Each part names its rigs by saved preset and can start at at_seconds or a one-based at_chord. Reuse a preset across parts. \
After validation, omit check_only to write the package. Verify with `inspect(what=\"songs\", query=<exact name>)`. \
Building, reading and checking a file leave the live set untouched. Only replace an existing file when requested. \
Use `inspect(what=\"songs\", group=..., filter=...)` to search within a library group. Omit group to see all songs. \
Use `manage_setlist(action=\"edit_song_group\", group={op, name, ...})` to create with songs, update with rename_to, add or remove, or remove the group. \
In the attached app, open_song replaces the working set, add_song appends, prepare_song cues silently, and inspect(what=\"song_checks\") checks the set.
- `inspect(what=\"setlist\")`, `manage_setlist(action=\"set_song\")`, and `manage_setlist(action=\"select_part\")` \
switch songs and parts without cutting held notes or effect tails (supporting per-part key splits, transpose, \
and stored knob recalls). `manage_setlist(action=\"add_song_from_session\")` shares identical instrument instances across songs.
- `inspect(what=\"show_controls\")` and `manage_setlist(action=\"set_show_control\", show_action=...)` bind pedals/CCs/notes/program changes to show actions; \
`manage_setlist(action=\"set_show_mode\", on=...)` opens the locked stage screen; \
`manage_session(action=\"set_rack_locked\", locked=...)` prevents accidental rack edits; \
`audio_doctor` diagnoses PipeWire quantum, RT priority, CPU governor, and xruns.
- **Sound & safety:** `play_notes(action=\"play_note\")` and `play_notes(action=\"note_on\")` produce immediate sound on the user's \
speakers — only trigger them when the user asked to hear something. Destructive actions (`manage_racks(action=\"delete\")`) require \
`confirm: true` — always ask the user before passing `confirm: true`.";

/// Unwrap a tool's `CallToolResult` text payload into a `serde_json::Value` for MCP resources.
fn extract_tool_json(res: Result<CallToolResult, McpError>) -> Result<Value, McpError> {
    let r = res?;
    let text = r
        .content
        .first()
        .and_then(|c| match c {
            ContentBlock::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .unwrap_or("");
    if r.is_error == Some(true) {
        return Err(McpError::internal_error(
            if text.is_empty() { "tool query failed".to_string() } else { text.to_string() },
            None,
        ));
    }
    Ok(serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_string())))
}

impl McpServer {
    /// Advertised read-only MCP resources exposing live kabelsalat state.
    fn resource_defs() -> Vec<Resource> {
        vec![
            Resource::new("kabelsalat://status", "status")
                .with_title("Engine & Transport Status")
                .with_description(
                    "Live engine status: node/edge counts, sample rate, live audio state, output peak, transport/BPM/count-in/time signature, buffer latency, xruns, and rig summary.",
                )
                .with_mime_type("application/json"),
            Resource::new("kabelsalat://graph", "graph")
                .with_title("Patch Graph")
                .with_description(
                    "Full live patch graph: nodes (id, name, kind, rig, transport/playing) and cables/edges (id, from/to port, midi|audio).",
                )
                .with_mime_type("application/json"),
            Resource::new("kabelsalat://rigs", "rigs")
                .with_title("Racks (Rigs)")
                .with_description(
                    "All loaded racks/rigs with indices, names, MIDI device bindings, and active rack index.",
                )
                .with_mime_type("application/json"),
            Resource::new("kabelsalat://matrix", "matrix")
                .with_title("MIDI Matrix & Input Ports")
                .with_description(
                    "Live MIDI routing matrix: individual hardware MIDI input ports with persistent custom names (`midi_inputs`, `midi_input_names`), sinks (`hw_inputs`), splits, shaping rules, and CC learn state.",
                )
                .with_mime_type("application/json"),
            Resource::new("kabelsalat://setlist", "setlist")
                .with_title("Live Setlist")
                .with_description(
                    "Current setlist: songs, parts, key splits/transpose/levels, active song/part, and show controls.",
                )
                .with_mime_type("application/json"),
            Resource::new("kabelsalat://mixer", "mixer")
                .with_title("Mixer & Sends")
                .with_description(
                    "Live mixer snapshot: aux buses & sends, and stage output routes.",
                )
                .with_mime_type("application/json"),
            Resource::new(reference::URI, "api")
                .with_title("Workflow API")
                .with_description("Compatibility version, tool schemas, operation arguments, availability and results.")
                .with_mime_type("application/json"),
        ]
    }

    /// Read one live MCP resource URI as pretty-printed JSON.
    fn read_resource_uri(&self, uri: &str) -> Result<ReadResourceResult, McpError> {
        let val = match uri {
            reference::URI => reference::document(),
            "kabelsalat://status" => extract_tool_json(self.handle_inspect(InspectArgs::what("status")))?,
            "kabelsalat://graph" => extract_tool_json(self.handle_inspect(InspectArgs::what("graph")))?,
            "kabelsalat://rigs" => extract_tool_json(self.handle_inspect(InspectArgs::what("rigs")))?,
            "kabelsalat://matrix" => extract_tool_json(self.handle_inspect(InspectArgs::what("matrix")))?,
            "kabelsalat://setlist" => extract_tool_json(self.handle_inspect(InspectArgs::what("setlist")))?,
            "kabelsalat://mixer" => {
                let sends = extract_tool_json(self.handle_inspect(InspectArgs::what("sends")))?;
                let output_routes = extract_tool_json(self.handle_inspect(InspectArgs::what("output_routes")))?;
                json!({
                    "sends": sends,
                    "output_routes": output_routes,
                })
            }
            _ => {
                return Err(McpError::resource_not_found(
                    format!("unknown kabelsalat resource URI '{uri}'"),
                    None,
                ));
            }
        };
        let text = serde_json::to_string_pretty(&val)
            .map_err(|e| McpError::internal_error(format!("serializing resource: {e}"), None))?;
        Ok(ReadResourceResult::new(vec![
            ResourceContents::text(text, uri).with_mime_type("application/json"),
        ]))
    }

    /// Advertised domain workflow prompts for external MCP clients.
    fn prompt_defs() -> Vec<Prompt> {
        vec![
            Prompt::new(
                "build-rig",
                Some("Build a new playable instrument and effect rack (rig) in kabelsalat"),
                Some(vec![
                    PromptArgument::new("instrument")
                        .with_description("Desired instrument or sound character (e.g. 'warm Rhodes', 'acoustic piano', 'analog pad')")
                        .with_required(false),
                    PromptArgument::new("effects")
                        .with_description("Optional effects chain (e.g. 'tape delay and hall reverb')")
                        .with_required(false),
                    PromptArgument::new("name")
                        .with_description("Optional rack name (e.g. 'Keys', 'Lead')")
                        .with_required(false),
                ]),
            )
            .with_title("Build a Rack / Rig"),
            Prompt::new(
                "setup-keyboard-split",
                Some("Configure a two-zone keyboard split across racks"),
                Some(vec![
                    PromptArgument::new("low_sound")
                        .with_description("Lower / left-hand zone instrument or sound (e.g. 'upright bass')")
                        .with_required(false),
                    PromptArgument::new("high_sound")
                        .with_description("Upper / right-hand zone instrument or sound (e.g. 'electric piano')")
                        .with_required(false),
                    PromptArgument::new("split_note")
                        .with_description("Split point note name or MIDI number (default 'C3' / 48)")
                        .with_required(false),
                ]),
            )
            .with_title("Set Up Keyboard Split"),
            Prompt::new(
                "mix-check",
                Some("Audit mix balance, aux sends, and stage output routes"),
                Some(vec![PromptArgument::new("target")
                    .with_description("Optional focus area (e.g. balance, aux sends, low-end separation, or stage outputs)")
                    .with_required(false)]),
            )
            .with_title("Mix & Routing Check"),
            Prompt::new(
                "setup-setlist",
                Some("Build finished song files from backing tracks, chord charts and rack presets, then prepare a live set"),
                Some(vec![PromptArgument::new("songs")
                    .with_description("Recordings, charts, timing files, sounds and parts, or names of finished library songs")
                    .with_required(false)]),
            )
            .with_title("Set Up Live Setlist"),
            Prompt::new(
                "troubleshoot-audio",
                Some("Diagnose audio crackles, xruns, high latency, silent units, or CPU hotspots"),
                Some(vec![PromptArgument::new("symptom")
                    .with_description("What is going wrong (e.g. 'crackling audio', 'no sound on rack 2', 'high latency')")
                    .with_required(false)]),
            )
            .with_title("Troubleshoot Audio & MIDI"),
            Prompt::new(
                "listen-and-improve",
                Some("Listen to live Master Out audio and propose or apply concrete sound/mix improvements"),
                Some(vec![PromptArgument::new("goal")
                    .with_description("Optional target sound or issue (e.g. 'warmer low end, less harsh highs')")
                    .with_required(false)]),
            )
            .with_title("Listen & Improve Sound"),
        ]
    }

    /// Materialize one prompt by name and optional arguments.
    fn build_prompt(name: &str, args: Option<&JsonObject>) -> Result<GetPromptResult, McpError> {
        let arg = |key: &str| -> Option<&str> {
            args.and_then(|m| m.get(key))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        };
        match name {
            "build-rig" => {
                let instrument = arg("instrument").unwrap_or("a playable instrument suited to the current session");
                let effects = arg("effects");
                let rig_name = arg("name");
                let mut text = format!(
                    "Build a new playable rack (rig) in kabelsalat for: {instrument}.\n"
                );
                if let Some(n) = rig_name {
                    text.push_str(&format!("Name the rack '{n}'.\n"));
                }
                if let Some(fx) = effects {
                    text.push_str(&format!("Insert and dial this effects chain: {fx}.\n"));
                }
                text.push_str(
                    "\nWorkflow:\n\
                     1. Read `kabelsalat://rigs` (or call `inspect(what=\"rigs\")`) and `inspect(what=\"plugins\", type=\"instrument\")` to see installed plugins.\n\
                     2. If a specific plugin is requested and installed, use its `plugin_id`/`cid`/`uri` — never substitute Surge.\n\
                     3. Create the rack with `manage_racks(action=\"add\")` (`plugin_id` / `cid`, or `patch(action=\"add_node\")` for LV2/built-in instruments, and `manage_racks(action=\"rename\")` if needed).\n\
                     4. Add any requested effects with `patch(action=\"add_insert\")`, inspect their controls with `inspect(what=\"params\", node=...)`, and sculpt them with `patch(action=\"set_param\")` using musical units.\n\
                     5. Verify wiring via `inspect(what=\"graph\")` and report the exact rack and unit names.",
                );
                Ok(GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)])
                    .with_description("Build a new playable instrument and effect rack"))
            }
            "setup-keyboard-split" => {
                let low = arg("low_sound").unwrap_or("bass");
                let high = arg("high_sound").unwrap_or("electric piano");
                let split = arg("split_note").unwrap_or("C3 (MIDI 48)");
                let text = format!(
                    "Configure a keyboard split in kabelsalat at {split}: lower zone = {low}, upper zone = {high}.\n\n\
                     Workflow:\n\
                     1. Inspect `kabelsalat://rigs`, `kabelsalat://graph`, and `inspect(what=\"matrix\")`.\n\
                     2. Ensure both instrument racks/units exist (`manage_racks(action=\"add\")`, `patch(action=\"add_node\")`).\n\
                     3. Either split the Keys node with `play_notes(action=\"set_split\")` (port 0 = LOW below split, port 1 = HIGH at/above; wire via `patch(action=\"connect\")` from_port 0/1; set `low_octave: 1` when putting a bass sound on the LOW zone unless deep sub-bass was asked) OR configure per-rig zones via `route_midi(action=\"set_rule\")` / `manage_setlist(action=\"set_song\")`.\n\
                     4. Confirm the resulting routing via `inspect(what=\"matrix\")` and summarize the split point, zones, and octave shifts."
                );
                Ok(GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)])
                    .with_description("Configure a two-zone keyboard split"))
            }
            "mix-check" => {
                let target_line = match arg("target") {
                    Some(t) => format!("Focus area: {t}.\n"),
                    None => "Audit rig/strip levels, aux sends, EQ separation, and stage output routing.\n".into(),
                };
                let text = format!(
                    "Perform a mix and routing check on the current kabelsalat session.\n{target_line}\n\
                     Workflow:\n\
                     1. Read `kabelsalat://mixer` (or call `inspect(what=\"sends\")`, `inspect(what=\"output_routes\")`) and `inspect(what=\"channels\")`.\n\
                     2. Call `listen_master` (e.g. `seconds=4`, `wait_for_signal=true` if waiting for playing) to hear the live Master Out and check levels, clipping, stereo correlation, and 4-band balance.\n\
                     3. Inspect rig/strip gain, pan, mute/solo states, pre/post send levels, and insert chains (e.g. `eq3` balance across overlapping rigs).\n\
                     4. Recommend or apply targeted fixes (`mix(action=\"set_rig_mix\")`, `mix(action=\"set_strip_mix\")`, `mix(action=\"set_send\")`, or `eq3` via `patch(action=\"set_param\")`), then re-check `kabelsalat://mixer` and `listen_master`."
                );
                Ok(GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)])
                    .with_description("Audit mix balance, aux sends, and stage output routes"))
            }
            "setup-setlist" => {
                let songs_line = match arg("songs") {
                    Some(s) => format!("Requested structure: {s}.\n"),
                    None => "Inspect saved songs and racks, then prepare the requested live set.\n".into(),
                };
                let text = format!(
                    "Set up a live performance setlist in kabelsalat.\n{songs_line}\n\
                     Workflow:\n\
                     1. Inspect songs, rig_presets, setlist and show_controls. Read existing songs with inspect(what=\"songs\", query=<name>).\n\
                     2. Prepare new files using manage_setlist(action=\"build_song\", spec=..., check_only=true). Supply name, absolute backing, chart_file and timing_file paths as available, plus parts with a name and rigs. Reference each saved rack by preset. Set splits, levels and transpose per part. For recorded cues use at_seconds or at_chord (one-based printed chord). Leave manual_start on.\n\
                     3. Resolve diagnostics, build without check_only and inspect the saved file. Use save_song for an arrangement already in the app. Preserve the running set unless asked to change it.\n\
                     4. In the attached app, open_song starts a new set, add_song appends, and prepare_song cues silently. Bind requested pedals using set_show_control. Check inspect(what=\"song_checks\") and report any unavailable audio, inputs or plugins."
                );
                Ok(GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)])
                    .with_description("Build a live setlist with parts, splits, and show controls"))
            }
            "troubleshoot-audio" => {
                let symptom_line = match arg("symptom") {
                    Some(s) => format!("Reported symptom: {s}.\n"),
                    None => "Diagnose audio/MIDI health and identify any routing, latency, or CPU issues.\n".into(),
                };
                let text = format!(
                    "Troubleshoot audio, MIDI, or performance issues in kabelsalat.\n{symptom_line}\n\
                     Workflow:\n\
                     1. Start with `inspect(what=\"status\")`, `inspect(what=\"engine_info\")`, `audio_doctor()`, `listen_master(seconds=2)` (if audio should be playing), and `inspect(what=\"graph\")` (plus `inspect(what=\"matrix\")` if MIDI notes aren't reaching an instrument).\n\
                     2. Check DSP %, `late_blocks`, `xruns`, `buffer_frames`, PipeWire quantum/RT scheduling, clipping/near-ceiling stats, and top CPU nodes.\n\
                     3. Check for missing MIDI/audio cables, muted/soloed strips or bypassed units, or stage output routes (`inspect(what=\"output_routes\")`).\n\
                     4. Explain the root cause concisely and propose concrete fixes (e.g. `audio_settings(action=\"set_buffer_size\")`, bypassing heavy FX via `patch(action=\"set_bypass\")`, or repairing cables via `patch(action=\"connect\")`)."
                );
                Ok(GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)])
                    .with_description("Diagnose audio crackles, xruns, latency, or silent routing"))
            }
            "listen-and-improve" => {
                let goal_line = match arg("goal") {
                    Some(g) => format!("Target sound/goal: {g}.\n"),
                    None => "Evaluate the current live sound critically and suggest practical sound-design and mix improvements.\n".into(),
                };
                let text = format!(
                    "Listen to kabelsalat's live Master Out audio and improve the sound.\n{goal_line}\n\
                     Workflow:\n\
                     1. Call `listen_master(seconds=4, wait_for_signal=true)` (pass `source=\"system\"` and optional `device` to hear all desktop/system audio instead of only Master Out, or `play_notes(action=\"play_note\", ..., listen_secs=...)` only if asked to audition notes).\n\
                     2. Inspect `inspect(what=\"graph\")`, `kabelsalat://mixer`, and `inspect(what=\"params\", node=..., only_modified=true)` for the active units.\n\
                     3. Describe clearly what you actually heard alongside the measured levels, crest factor, stereo correlation, pitch, and 4-band balance.\n\
                     4. Propose concrete, minimal edits (plugin/DSP parameters, EQ3, gain staging, sends, or bypasses) and apply them when requested, then listen again to confirm the improvement."
                );
                Ok(GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)])
                    .with_description("Listen to live Master Out audio and improve sound/mix"))
            }
            _ => Err(McpError::invalid_params(
                format!("unknown kabelsalat prompt '{name}'"),
                None,
            )),
        }
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for McpServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .enable_prompts()
                .build(),
        )
        .with_server_info(rmcp::model::Implementation::new(
            "kabelsalat",
            env!("CARGO_PKG_VERSION"),
        ))
        .with_instructions(format!(
            "{MCP_INSTRUCTIONS}\nWorkflow API {}. Read {} for tool schemas, attached-only actions and results.",
            reference::VERSION, reference::URI,
        ))
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, McpError> {
        Ok(ListResourcesResult::with_all_items(Self::resource_defs()))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, McpError> {
        self.read_resource_uri(&request.uri).map(Into::into)
    }

    async fn list_prompts(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, McpError> {
        Ok(ListPromptsResult::with_all_items(Self::prompt_defs()))
    }

    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, McpError> {
        Self::build_prompt(&request.name, request.arguments.as_ref()).map(Into::into)
    }
}

// ---------------------------------------------------------------------------
// Audio: live cpal output, or a dummy render loop when unavailable
// ---------------------------------------------------------------------------

struct AudioHandles {
    /// CLAP main-thread halves — must stay on the thread that loaded them.
    mains: Vec<ClapVoiceMain>,
    stream: Option<cpal::Stream>,
    bus: CommandBus,
    level: Arc<AtomicU32>,
    graph_pub: Arc<Mutex<GraphPub>>,
    node_times: Arc<crate::engine_info::NodeTimes>,
    master_capture: Arc<crate::master_tap::MasterCapture>,
    sample_rate: f64,
    live: bool,
}

/// Prefer the native PipeWire host (same policy as the app), fall back to
/// the default host.
fn preferred_host() -> cpal::Host {
    for id in cpal::available_hosts() {
        if id.name().to_lowercase().contains("pipewire") {
            if let Ok(h) = cpal::host_from_id(id) {
                return h;
            }
        }
    }
    cpal::default_host()
}

fn try_build_audio(rigs: Arc<Mutex<RigSnapshot>>) -> anyhow::Result<AudioHandles> {
    let host = preferred_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| anyhow::anyhow!("no output device"))?;
    let cfg = device.default_output_config()?;
    let sample_rate = cfg.sample_rate() as f64;
    let ch = cfg.channels() as usize;

    // Two instrument voices — one per demo channel stack (nodes 1 and 4).
    // A failed load degrades to fewer voices, not to no audio.
    let mut voices = Vec::new();
    let mut mains = Vec::new();
    for node in [1u32, 4] {
        match ClapVoice::new(sample_rate) {
            Ok((voice, main)) => {
                voices.push((node, voice));
                mains.push(main);
            }
            Err(e) => eprintln!("mcp: voice for node {node} unavailable: {e:#}"),
        }
    }

    let mut config: cpal::StreamConfig = cfg.into();
    config.buffer_size = cpal::BufferSize::Fixed(512);
    eprintln!(
        "mcp audio: host={} device={} rate={} ch={} buffer=512 frames voices={}",
        host.id().name(),
        device.description().map(|d| d.name().to_string()).unwrap_or_else(|_| "?".into()),
        sample_rate,
        ch,
        voices.len(),
    );

    let (bus, drain) = control::command_bus();
    let mut engine = GraphEngine::new(Graph::demo_patch(), drain, sample_rate, voices);
    engine.spawn_lv2_loader();
    engine.set_rig_snapshot(rigs);
    let graph_pub = Arc::new(Mutex::new(GraphPub { graph: Graph::demo_patch(), ..Default::default() }));
    engine.set_graph_pub(graph_pub.clone());
    let level = engine.level_handle();
    let node_times = engine.node_times_handle();
    let (master_tap, master_capture) = crate::master_tap::tap(sample_rate as u32);
    engine.set_master_tap(master_tap);
    bridge::SAMPLE_RATE.store(sample_rate as u32, Ordering::Relaxed);
    let stream = device.build_output_stream(
        config,
        move |data: &mut [f32], _| {
            let t0 = std::time::Instant::now();
            engine.render(data, ch);
            bridge::note_render(t0.elapsed(), data.len() / ch.max(1), sample_rate);
        },
        |e| {
            bridge::XRUNS.fetch_add(1, Ordering::Relaxed);
            eprintln!("mcp audio stream error: {e}");
        },
        None,
    )?;
    stream.play()?;
    Ok(AudioHandles { mains, stream: Some(stream), bus, level, graph_pub, node_times, master_capture, sample_rate, live: true })
}

/// No audio device (or plugin failure): keep the engine rendering into a
/// dummy buffer at block pace so commands drain and levels stay live.
fn dummy_audio(rigs: Arc<Mutex<RigSnapshot>>) -> AudioHandles {
    let sample_rate = 48_000.0;
    let (bus, drain) = control::command_bus();
    let mut engine = GraphEngine::new(Graph::demo_patch(), drain, sample_rate, vec![]);
    engine.spawn_lv2_loader();
    engine.set_rig_snapshot(rigs);
    let graph_pub = Arc::new(Mutex::new(GraphPub { graph: Graph::demo_patch(), ..Default::default() }));
    engine.set_graph_pub(graph_pub.clone());
    let level = engine.level_handle();
    let node_times = engine.node_times_handle();
    let (master_tap, master_capture) = crate::master_tap::tap(sample_rate as u32);
    engine.set_master_tap(master_tap);
    std::thread::Builder::new()
        .name("mcp-audio-dummy".into())
        .spawn(move || {
            let mut buf = vec![0.0f32; 512 * 2];
            loop {
                engine.render(&mut buf, 2);
                std::thread::sleep(Duration::from_millis(10));
            }
        })
        .expect("spawning dummy audio thread");
    AudioHandles { mains: vec![], stream: None, bus, level, graph_pub, node_times, master_capture, sample_rate, live: false }
}

fn build_audio(rigs: Arc<Mutex<RigSnapshot>>) -> AudioHandles {
    match try_build_audio(rigs.clone()) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("mcp: live audio unavailable ({e:#}) — serving with dummy render loop");
            dummy_audio(rigs)
        }
    }
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

/// stdout is the MCP JSON-RPC channel. The CLAP host logs to stdout while
/// loading plugins, so route fd 1 → stderr for the whole process and serve
/// MCP on a private duplicate of the original stdout.
fn reroute_stdout() -> anyhow::Result<std::fs::File> {
    unsafe {
        let saved = libc::dup(1);
        if saved < 0 {
            anyhow::bail!("dup(stdout) failed: {}", std::io::Error::last_os_error());
        }
        if libc::dup2(2, 1) < 0 {
            libc::close(saved);
            anyhow::bail!("dup2(stderr, stdout) failed: {}", std::io::Error::last_os_error());
        }
        Ok(std::fs::File::from_raw_fd(saved))
    }
}

/// Serve MCP over stdio on the private stdout duplicate (shared by both
/// backends — the tool definitions are identical).
///
/// `mains` are the hosted plugins of the headless backend. This thread
/// created them, so it is their main thread: between the server's wake-ups
/// it serves what they ask the host for (callbacks, restarts, flushes), at
/// the rate the app's frame does.
fn serve_stdio(server: McpServer, rpc_stdout: std::fs::File, mains: &mut [ClapVoiceMain]) -> anyhow::Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    // `block_on` polls this future on the calling thread, so it may hold
    // the plugins' main halves, which never leave it.
    rt.block_on(async move {
        let writer = tokio::io::BufWriter::new(tokio::fs::File::from_std(rpc_stdout));
        let transport = (tokio::io::stdin(), writer);
        let service = server.serve(transport).await?;
        let waiting = service.waiting();
        tokio::pin!(waiting);
        let mut tick = tokio::time::interval(std::time::Duration::from_millis(33));
        loop {
            tokio::select! {
                ended = &mut waiting => {
                    ended?;
                    break;
                }
                _ = tick.tick() => {
                    for main in mains.iter_mut() {
                        main.service();
                    }
                }
            }
        }
        Ok::<(), anyhow::Error>(())
    })
}

/// Headless mode: own engine + local model.
pub fn run() -> anyhow::Result<()> {
    let rpc_stdout = reroute_stdout()?;
    eprintln!("kabelsalat mcp: headless control-plane server (MCP over stdio)");
    let rigs = Arc::new(Mutex::new(RigSnapshot::default()));
    let mut audio = build_audio(rigs.clone());
    let (ci_enabled, ci_bars) = crate::config::load_count_in();
    if ci_enabled || ci_bars != 1 {
        let _ = audio.bus.send(Command::SetCountIn { enabled: ci_enabled, bars: ci_bars });
    }
    let state = Arc::new(Mutex::new(State {
        graph: Graph::demo_patch(),
        backend: Backend::Local(audio.bus),
        level: audio.level,
        sample_rate: audio.sample_rate,
        audio_live: audio.live,
        playing: false,
        rigs,
        graph_pub: Some(audio.graph_pub),
        node_times: Some(audio.node_times),
        master_capture: Some(audio.master_capture),
        count_in_enabled: ci_enabled,
        count_in_bars: ci_bars,
        cc_maps: std::collections::HashMap::new(),
        device_instruments: Default::default(),
        instrument_bound: Vec::new(),
        midi_input_names: crate::config::load_midi_input_names(),
        hw_ports: Default::default(),
        songs_dir: crate::config::libraries::Library::Songs.load(),
        rig_presets_dir: crate::session::rig_presets_dir(),
        sessions_dir: default_sessions_dir(),
        open_session: None,
        fx_chains_dir: crate::session::fx_chains_dir(),
        rig_types: Vec::new(),
        setlist: crate::setlist::Setlist::default(),
        show_mode_cfg: crate::config::load_show_mode(),
        show_controls_cfg: crate::config::load_show_controls(),
        reopen_last_session: crate::config::load_reopen_last_session(),
        reopen_last_rig: crate::config::load_reopen_last_rig(),
        ui_scale: crate::config::load_ui_scale(),
        system_ime: crate::config::load_system_ime(),
        reduce_motion: crate::config::load_reduce_motion(),
        autosave: crate::config::load_session_autosave(),
        cable_opacity: crate::config::load_cable_opacity(),
        cable_tension: crate::config::load_cable_tension(),
        cpu_overlay: crate::config::load_config_value("ui_cpu_overlay").and_then(|v| v.as_bool()).unwrap_or(false),
    }));
    let server = McpServer { state, tool_router: McpServer::tool_router() };
    let result = serve_stdio(server, rpc_stdout, &mut audio.mains);

    // The stream and the CLAP main-thread handles stayed alive on this (the
    // creating) thread for the whole session; tear them down last.
    drop(audio.stream);
    drop(audio.mains);
    result
}

/// Attach mode (`kabelsalat mcp --attach`): no local engine — the SAME
/// tools proxy to the running GUI app through the control bridge. Fails fast
/// with a clear message when the app isn't running.
pub fn run_attach() -> anyhow::Result<()> {
    let rpc_stdout = reroute_stdout()?;
    eprintln!("kabelsalat mcp: attaching to the running GUI app (control bridge)");
    let mut state = State {
        graph: Graph::default(),
        backend: Backend::Remote,
        level: Arc::new(AtomicU32::new(0)),
        sample_rate: 0.0,
        audio_live: true,
        playing: false,
        rigs: Arc::new(Mutex::new(RigSnapshot::default())),
        graph_pub: None,
        node_times: None,
        master_capture: None,
        count_in_enabled: false,
        count_in_bars: 1,
        cc_maps: std::collections::HashMap::new(),
        device_instruments: Default::default(),
        instrument_bound: Vec::new(),
        midi_input_names: crate::config::load_midi_input_names(),
        hw_ports: Default::default(),
        songs_dir: crate::config::libraries::Library::Songs.load(),
        rig_presets_dir: crate::session::rig_presets_dir(),
        sessions_dir: default_sessions_dir(),
        open_session: None,
        fx_chains_dir: crate::session::fx_chains_dir(),
        rig_types: Vec::new(),
        setlist: crate::setlist::Setlist::default(),
        show_mode_cfg: crate::config::load_show_mode(),
        show_controls_cfg: crate::config::load_show_controls(),
        reopen_last_session: crate::config::load_reopen_last_session(),
        reopen_last_rig: crate::config::load_reopen_last_rig(),
        ui_scale: crate::config::load_ui_scale(),
        system_ime: crate::config::load_system_ime(),
        reduce_motion: crate::config::load_reduce_motion(),
        autosave: crate::config::load_session_autosave(),
        cable_opacity: crate::config::load_cable_opacity(),
        cable_tension: crate::config::load_cable_tension(),
        cpu_overlay: crate::config::load_config_value("ui_cpu_overlay").and_then(|v| v.as_bool()).unwrap_or(false),
    };
    // Connect + pull the live graph before serving; a missing socket surfaces
    // here as an actionable error ("start the app"), not mid-tool-call.
    refresh_remote(&mut state).map_err(|e| anyhow::anyhow!("{e}"))?;
    if let Ok(reply) = bridge::request(&json!({"op": "query", "name": "get_status"})) {
        if let Some(sr) = reply.pointer("/data/sample_rate").and_then(Value::as_f64) {
            state.sample_rate = sr;
        }
        if let Some(en) = reply.pointer("/data/count_in_enabled").and_then(Value::as_bool) {
            state.count_in_enabled = en;
        }
        if let Some(bars) = reply.pointer("/data/count_in_bars").and_then(Value::as_u64) {
            state.count_in_bars = bars.clamp(1, crate::transport::MAX_COUNT_IN_BARS as u64) as u8;
        }
    }
    let server = McpServer {
        state: Arc::new(Mutex::new(state)),
        tool_router: McpServer::tool_router(),
    };
    serve_stdio(server, rpc_stdout, &mut [])
}

// ---------------------------------------------------------------------------
// Tests — headless load_rigs → get_rigs round trip through the real engine
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// A rig graph in the agent-friendly shape (string names, no counters).
    fn rig_graph_json(synth_name: &str) -> Value {
        json!({
            "nodes": [
                {"id": 0, "kind": "Keys", "name": "KEYS"},
                {"id": 1, "kind": {"Clap": {"plugin_id": SURGE_ID}}, "name": synth_name},
                {"id": 2, "kind": "MasterOut", "name": "MASTER"}
            ],
            "edges": [
                {"id": 1, "from": {"node": 0, "port": 0}, "to": {"node": 1, "port": 0}, "kind": "Midi"},
                {"id": 2, "from": {"node": 1, "port": 0}, "to": {"node": 2, "port": 0}, "kind": "Audio"}
            ]
        })
    }

    /// Unwrap a successful tool result's JSON payload.
    fn tool_json(res: &Result<CallToolResult, McpError>) -> Value {
        let r = res.as_ref().expect("tool result");
        let v = serde_json::to_value(r).unwrap();
        assert_ne!(v.get("isError").and_then(Value::as_bool), Some(true), "tool error: {v}");
        let text = v.pointer("/content/0/text").and_then(Value::as_str).expect("text content");
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn get_engine_info_reports_the_headless_engines_units_and_reset_zeroes_xruns() {
        let (server, mut engine) = local_server();
        let mut buf = vec![0.0f32; 256 * 2];
        for _ in 0..4 { engine.render(&mut buf, 2); }
        let info = tool_json(&server.inspect(Parameters(InspectArgs::what("engine_info"))));
        for key in ["audio_live", "sample_rate", "buffer_frames", "buffer_ms", "inputs", "outputs", "dsp_percent",
            "render_avg_us", "render_max_us", "late_blocks", "xruns", "midi_input_latency_ms", "nodes", "nodes_not_timed"] {
            assert!(info.get(key).is_some(), "get_engine_info missing '{key}': {info}");
        }
        assert_eq!(info["outputs"], 2);
        // The demo patch's two delays render (no CLAP voice is hosted here).
        let mut names: Vec<&str> = info["nodes"].as_array().unwrap().iter().map(|n| n["name"].as_str().unwrap()).collect();
        names.sort();
        assert_eq!(names, ["Delay A", "Delay B"], "units by display name: {info}");
        assert!(info["nodes"].as_array().unwrap().iter().all(|n| n["max_us"].as_f64().unwrap() >= n["avg_us"].as_f64().unwrap()), "{info}");

        bridge::XRUNS.store(5, Ordering::Relaxed);
        tool_json(&server.audio_settings(Parameters(AudioSettingsArgs { action: "reset_peaks".into(), ..Default::default() })));
        assert_eq!(tool_json(&server.inspect(Parameters(InspectArgs::what("engine_info"))))["xruns"], 0, "a reset zeroes the xrun count");
    }

    /// Local-backend server with a real (voice-less) engine the test drains
    /// by hand — no audio device or CLAP needed.
    fn local_server() -> (McpServer, GraphEngine) {
        let (bus, drain) = control::command_bus();
        let mut engine = GraphEngine::new(Graph::demo_patch(), drain, 48000.0, vec![]);
        let rigs = Arc::new(Mutex::new(RigSnapshot::default()));
        engine.set_rig_snapshot(rigs.clone());
        let graph_pub = Arc::new(Mutex::new(GraphPub { graph: Graph::demo_patch(), ..Default::default() }));
        engine.set_graph_pub(graph_pub.clone());
        let (master_tap, master_capture) = crate::master_tap::tap(48_000);
        engine.set_master_tap(master_tap);
        let state = State {
            graph: Graph::demo_patch(),
            backend: Backend::Local(bus),
            level: engine.level_handle(),
            sample_rate: 48000.0,
            audio_live: false,
            playing: false,
            rigs,
            graph_pub: Some(graph_pub),
            node_times: Some(engine.node_times_handle()),
            master_capture: Some(master_capture),
            count_in_enabled: false,
            count_in_bars: 1,
            cc_maps: std::collections::HashMap::new(),
        device_instruments: Default::default(),
        instrument_bound: Vec::new(),
            midi_input_names: crate::config::load_midi_input_names(),
            hw_ports: Default::default(),
            songs_dir: crate::config::libraries::Library::Songs.default_dir(),
            rig_presets_dir: {
                let dir = std::env::var_os("CARGO_TARGET_DIR")
                    .map(std::path::PathBuf::from)
                    .unwrap_or_else(std::env::temp_dir)
                    .join(format!("test-mcp-rig-presets-{}", std::process::id()));
                std::fs::create_dir_all(&dir).unwrap();
                dir
            },
            fx_chains_dir: crate::config::libraries::Library::Fx.default_dir(),
            open_session: None,
            sessions_dir: {
                static SESS_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                let dir = std::env::var_os("CARGO_TARGET_DIR")
                    .map(std::path::PathBuf::from)
                    .unwrap_or_else(std::env::temp_dir)
                    .join("test-mcp-sessions")
                    .join(format!("{}-{}", std::process::id(), SESS_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
                let _ = std::fs::remove_dir_all(&dir);
                std::fs::create_dir_all(&dir).unwrap();
                dir
            },
            rig_types: Vec::new(),
        setlist: crate::setlist::Setlist::default(),
            show_mode_cfg: crate::config::load_show_mode(),
            show_controls_cfg: crate::config::load_show_controls(),
            reopen_last_session: crate::config::load_reopen_last_session(),
            reopen_last_rig: crate::config::load_reopen_last_rig(),
            ui_scale: crate::config::load_ui_scale(),
            system_ime: crate::config::load_system_ime(),
            reduce_motion: crate::config::load_reduce_motion(),
            autosave: crate::config::load_session_autosave(),
            cable_opacity: crate::config::load_cable_opacity(),
            cable_tension: crate::config::load_cable_tension(),
            cpu_overlay: false,
        };
        let server = McpServer {
            state: Arc::new(Mutex::new(state)),
            tool_router: McpServer::tool_router(),
        };
        (server, engine)
    }

    /// #19: headless knob names are the rack labels (long names as aliases),
    /// and headless list_params lists the knobs like the attached app does.
    #[test]
    fn headless_knob_names_match_the_rack_labels() {
        let lim = NodeKind::Dsp(crate::control::DspKind::Limiter);
        assert_eq!(McpServer::resolve_headless_knob(&lim, "CEIL"), Ok((0, crate::matrix::CcTarget::Knob)));
        assert_eq!(McpServer::resolve_headless_knob(&lim, "ceiling"), Ok((0, crate::matrix::CcTarget::Knob)), "CEILING never binds DRIVE");
        assert_eq!(McpServer::resolve_headless_knob(&lim, "DRIVE"), Ok((1, crate::matrix::CcTarget::Knob)));
        let filter = NodeKind::Dsp(crate::control::DspKind::Filter);
        assert_eq!(McpServer::resolve_headless_knob(&filter, "RESO"), Ok((1, crate::matrix::CcTarget::Knob)));
        assert_eq!(McpServer::resolve_headless_knob(&filter, "Resonance"), Ok((1, crate::matrix::CcTarget::Knob)));
        assert!(McpServer::resolve_headless_knob(&NodeKind::Keys, "RATE").is_err(), "local-only knob");
        assert_eq!(McpServer::resolve_headless_knob(&NodeKind::SystemAudio, "GAIN"), Ok((crate::engine::P_SYSTEM_GAIN, crate::matrix::CcTarget::Knob)));

        let (server, _engine) = local_server();
        // Demo node 2 = DELAY A: two continuous knobs and PING.
        let out = tool_json(&server.inspect(Parameters(InspectArgs {
            what: "params".into(),
            node: Some(2),
            ..Default::default()
        })));
        let labels: Vec<&str> = out["knobs"].as_array().unwrap().iter().map(|k| k["label"].as_str().unwrap()).collect();
        assert_eq!(labels, ["TIME", "MIX", "PING"], "{out}");
        assert_eq!(out["knobs"][2]["switch"], true);
        assert_eq!(out["knobs"][0]["target"], json!("knob"));
        // set_cc_map with a rack label works headless.
        let set: RouteMidiArgs = serde_json::from_value(json!({"action": "set_cc_map", "node": 2, "source": "hw:0", "cc": 20, "knob": "mix"})).unwrap();
        let res = tool_json(&server.route_midi(Parameters(set)));
        assert_eq!(res["param"], json!(crate::engine::P_MIX), "{res}");
        assert_eq!(res["target"], json!("knob"));
    }

    /// An LV2 node's main controls reach a headless agent first, and their
    /// names bind like the app's face knobs (the same `MainControls::find`).
    #[test]
    fn headless_list_params_leads_with_an_lv2_plugins_main_controls() {
        use crate::main_controls::{MainControl, MainControls, MainSource};
        let uri = "urn:kabelsalat:test-headless-synth";
        let control = |id: u32, name: &str| MainControl { id, name: name.into(), page: String::new(), min: 0.0, max: 1.0, default: 0.5, stepped: false };
        crate::lv2::set_main_controls_for_test(uri, MainControls {
            source: MainSource::Designation,
            controls: vec![control(7, "Filter Cutoff"), control(2, "Resonance")],
        });
        let kind = NodeKind::Lv2 { uri: control::Lv2Uri::new(uri) };
        assert_eq!(McpServer::resolve_headless_knob(&kind, "filter cutoff"), Ok((7, crate::matrix::CcTarget::Knob)), "by full name");
        assert_eq!(McpServer::resolve_headless_knob(&kind, "RESO"), Ok((2, crate::matrix::CcTarget::Knob)), "by knob label");
        assert_eq!(McpServer::resolve_headless_knob(&kind, "swell"), Ok((11, crate::matrix::CcTarget::MidiCc)), "standard instrument CC");
        assert!(McpServer::resolve_headless_knob(&kind, "GAIN").is_err(), "no knob on port 0 by a made-up name");

        let (server, mut engine) = local_server();
        // Not through add_node: it refuses a URI no installed plugin has.
        let node = {
            let mut st = server.state.lock().unwrap();
            send_cmd(&mut st, Command::AddNode { kind: kind.clone(), name: name_bytes("Synth"), rig: 0, wire: false }).unwrap();
            st.graph.add_node(kind.clone(), name_bytes("Synth"))
        };
        engine.render(&mut vec![0.0f32; 64 * 2], 64);
        let out = tool_json(&server.inspect(Parameters(InspectArgs {
            what: "params".into(),
            node: Some(node),
            ..Default::default()
        })));
        assert_eq!(out["main_controls_source"], json!("designation"), "{out}");
        assert_eq!(out["main_controls"][0]["name"], json!("Filter Cutoff"));
        assert_eq!(out["main_controls"][0]["id"], json!(7));
        assert_eq!(out["main_controls"][1]["knob"], json!("RESO"));
        let labels: Vec<&str> = out["knobs"].as_array().unwrap().iter().map(|k| k["label"].as_str().unwrap()).collect();
        assert_eq!(labels, ["CUTOFF", "RESO"], "the knobs the app's face shows");
        // set_param by a main control's name sets it; a pedal name is a MIDI CC,
        // never sent as that number's parameter.
        let set = |name: &str| -> PatchArgs {
            serde_json::from_value(json!({"action": "set_param", "node": node, "name": name, "normalized": 0.5})).unwrap()
        };
        assert_eq!(tool_json(&server.patch(Parameters(set("filter cutoff"))))["param"], json!(7));
        let swell = serde_json::to_value(server.patch(Parameters(set("swell"))).unwrap()).unwrap();
        assert_eq!(swell["isError"], json!(true), "{swell}");
        assert!(swell.to_string().contains("MIDI CC 11"), "{swell}");
        // A node without a plugin has none, and says so with an empty list.
        let delay = tool_json(&server.inspect(Parameters(InspectArgs {
            what: "params".into(),
            node: Some(2),
            ..Default::default()
        })));
        assert_eq!(delay["main_controls"], json!([]));
        assert_eq!(delay["main_controls_source"], Value::Null);
    }

    #[test]
    fn headless_clap_note_uses_the_same_stepped_controls_for_inspect_patch_reset_and_cc() {
        use crate::main_controls::{MainControl, MainControls, MainSource};
        let plugin = "test.kabelsalat.note-params";
        let id = 1_985_924_970;
        crate::host::note_fx::remember(plugin, MainControls {
            source: MainSource::Fallback,
            controls: vec![MainControl { id, name: "Octave".into(), page: String::new(),
                min: 0., max: 5., default: 1., stepped: true }],
        });
        let kind = NodeKind::MidiFx { plugin: control::MidiFxPlugin::Clap { plugin_id: control::ClapId::new(plugin) } };
        assert_eq!(McpServer::resolve_headless_knob(&kind, "octave"), Ok((id, crate::matrix::CcTarget::Knob)));
        let (server, _engine) = local_server();
        let node = server.state.lock().unwrap().graph.add_node(kind, name_bytes("Note effect"));
        let out = tool_json(&server.inspect(Parameters(InspectArgs {
            what: "params".into(), node: Some(node), ..Default::default()
        })));
        assert_eq!(out["params"][0]["id"], id, "{out}");
        assert_eq!(out["params"][0]["integer"], true);
        assert_eq!(out["main_controls"][0]["id"], id);
        let patch = |args| server.patch(Parameters(serde_json::from_value(args).unwrap()));
        let by_name = tool_json(&patch(json!({"action":"set_param","node":node,"name":"Octave","value":2.7})));
        assert_eq!(by_name["param"], id);
        assert_eq!(by_name["value"], 3.0);
        let by_id = tool_json(&patch(json!({"action":"set_param","node":node,"param":id,"normalized":0.44})));
        assert_eq!(by_id["value"], 2.0);
        let unknown = patch(json!({"action":"set_param","node":node,"param":0,"value":1})).unwrap();
        assert_eq!(unknown.is_error, Some(true));
        let reset = tool_json(&patch(json!({"action":"reset_params","node":node})));
        assert_eq!(reset["params"], json!(["Octave"]));
    }

    #[test]
    fn headless_set_param_supports_name_id_and_rejects_clap_internal() {
        let (server, _engine) = local_server();
        // Set Delay MIX by name.
        let by_name: PatchArgs = serde_json::from_value(json!({"action": "set_param", "node": 2, "name": "MIX", "value": 0.4})).unwrap();
        let out = tool_json(&server.patch(Parameters(by_name)));
        assert_eq!(out["param"], json!(crate::engine::P_MIX), "{out}");
        assert!((out["value"].as_f64().unwrap() - 0.4).abs() < 1e-6, "{out}");
        // Set Delay TIME by id with normalized.
        let by_id: PatchArgs = serde_json::from_value(json!({"action": "set_param", "node": 2, "param": crate::engine::P_TIME, "normalized": 0.7})).unwrap();
        let out = tool_json(&server.patch(Parameters(by_id)));
        assert_eq!(out["param"], json!(crate::engine::P_TIME), "{out}");
        // CLAP internal param headless tells caller to use --attach.
        let clap_internal: PatchArgs = serde_json::from_value(json!({"action": "set_param", "node": 1, "param": 42, "value": 0.5})).unwrap();
        let err = server.patch(Parameters(clap_internal)).unwrap();
        assert_eq!(err.is_error, Some(true), "CLAP internal param rejected headless: {err:?}");
        // CLAP rack LEVEL knob (param 0 / name LEVEL) still works headless.
        let clap_level: PatchArgs = serde_json::from_value(json!({"action": "set_param", "node": 1, "name": "LEVEL", "value": 0.8})).unwrap();
        let out = tool_json(&server.patch(Parameters(clap_level)));
        assert_eq!(out["param"], json!(crate::engine::P_LEVEL), "{out}");
    }

    /// #22: play_file needs the app (the path cannot cross the command bus);
    /// stop_file still mutes the player headless.
    #[test]
    fn play_file_needs_the_app_and_stop_file_mutes_headless() {
        let (server, mut engine) = local_server();
        let res = serde_json::to_value(server.transport(Parameters(TransportArgs {
            action: "play_file".into(),
            path: Some("/x.wav".into()),
            ..Default::default()
        })).unwrap()).unwrap();
        assert_eq!(res["isError"], json!(true), "{res}");
        assert_eq!(tool_json(&server.transport(Parameters(TransportArgs { action: "stop_file".into(), ..Default::default() }))), json!({"stopped": true}));
        let mut buf = vec![0.0f32; 64 * 2];
        engine.render(&mut buf, 2);
    }

    #[test]
    fn set_rig_source_takes_keyboard_hardware_pair() {
        let (server, _engine) = local_server();
        let args = |v: Value| -> RouteMidiArgs { serde_json::from_value(v).unwrap() };
        let out = tool_json(&server.route_midi(Parameters(args(json!({"action": "set_rig_source", "node": 1, "keyboard": false})))));
        assert_eq!(out, json!({"node": 1, "keyboard": false, "hardware": true}));
        // Legacy triple: keyboard = keys || laptop.
        let out = tool_json(&server.route_midi(Parameters(args(json!({"action": "set_rig_source", "node": 1, "keys": false, "laptop": true, "hardware": false})))));
        assert_eq!(out, json!({"node": 1, "keyboard": true, "hardware": false}));
        assert_eq!(args(json!({"action": "set_rig_source", "node": 1, "keys": false, "laptop": false})).rig_source_pair(), (false, true));
        // The schema advertises keyboard & hardware (no laptop flag).
        let schema = serde_json::to_value(schemars::schema_for!(RouteMidiArgs)).unwrap();
        let props = schema["properties"].as_object().unwrap();
        assert!(props.contains_key("keyboard"), "{schema}");
        assert!(props.contains_key("hardware"), "{schema}");
        assert!(!props.contains_key("laptop"), "laptop stays hidden from schema: {schema}");
        // "laptop" is a legacy spelling of the one keyboard source.
        assert_eq!(parse_source(Some("laptop")), Ok(SourceId::Keys));
        assert_eq!(parse_source(Some("keys")), Ok(SourceId::Keys));
    }

    #[test]
    fn add_and_delete_rig_through_the_engine_headless() {
        let (server, mut engine) = local_server();
        let is_err = |res: Result<CallToolResult, McpError>| {
            let v = serde_json::to_value(res.unwrap()).unwrap();
            v.get("isError").and_then(Value::as_bool) == Some(true)
        };
        let mut buf = vec![0.0f32; 64 * 2];
        // Single-graph demo (2 Surge stacks) → becomes rig 0; rig 1 is new.
        let added = tool_json(&server.manage_racks(Parameters(ManageRacksArgs {
            action: "add".into(),
            name: Some("Bass".into()),
            ..Default::default()
        })));
        assert_eq!(added["rigs"].as_array().unwrap().len(), 2);
        assert_eq!(added["rigs"][1]["name"], json!("Bass"));
        assert_eq!(added["active"], json!(1));
        engine.render(&mut buf, 64);
        let g = engine.graph();
        let rig1: Vec<_> = g.nodes.iter().filter(|n| n.rig == 1).collect();
        assert_eq!(rig1.len(), 3, "Keys + Master + Surge");
        assert!(rig1.iter().any(|n| matches!(n.kind, NodeKind::Clap { .. })));
        assert_eq!(g.edges.iter().filter(|e| g.node(e.from.node).map(|n| n.rig) == Some(1)).count(), 3);
        // Delete needs confirm, then removes rig 0 and keeps "Bass".
        assert!(is_err(server.manage_racks(Parameters(ManageRacksArgs {
            action: "delete".into(),
            rig: Some(0),
            confirm: Some(false),
            ..Default::default()
        }))));
        let left = tool_json(&server.manage_racks(Parameters(ManageRacksArgs {
            action: "delete".into(),
            rig: Some(0),
            confirm: Some(true),
            ..Default::default()
        })));
        assert_eq!(left["rigs"].as_array().unwrap().len(), 1);
        assert_eq!(left["rigs"][0]["name"], json!("Bass"));
        engine.render(&mut buf, 64);
        assert_eq!(engine.graph().nodes.len(), 3);
        assert!(is_err(server.manage_racks(Parameters(ManageRacksArgs {
            action: "delete".into(),
            rig: Some(0),
            confirm: Some(true),
            ..Default::default()
        }))), "last rig stays");
    }

    #[test]
    fn clone_rig_through_the_engine_headless() {
        let (server, mut engine) = local_server();
        let is_err = |res: Result<CallToolResult, McpError>| {
            let v = serde_json::to_value(res.unwrap()).unwrap();
            v.get("isError").and_then(Value::as_bool) == Some(true)
        };
        let mut buf = vec![0.0f32; 64 * 2];
        let _ = tool_json(&server.manage_racks(Parameters(ManageRacksArgs {
            action: "add".into(),
            name: Some("Lead".into()),
            ..Default::default()
        })));
        engine.render(&mut buf, 64);
        let _ = tool_json(&server.mix(Parameters(MixArgs {
            action: "set_rig_mix".into(),
            rig: Some(1),
            vol: Some(0.55),
            pan: Some(-0.3),
            mute: Some(false),
            solo: Some(false),
            ..Default::default()
        })));
        engine.render(&mut buf, 64);

        // Clone active rig (1 = "Lead") with default name -> "Lead Copy".
        let cloned = tool_json(&server.manage_racks(Parameters(ManageRacksArgs {
            action: "clone".into(),
            ..Default::default()
        })));
        assert_eq!(cloned["rigs"].as_array().unwrap().len(), 3);
        assert_eq!(cloned["rigs"][2]["name"], json!("Lead Copy"));
        assert_eq!(cloned["active"], json!(2));
        engine.render(&mut buf, 64);
        let g = engine.graph();
        let rig1_n = g.nodes.iter().filter(|n| n.rig == 1).count();
        let rig2_n = g.nodes.iter().filter(|n| n.rig == 2).count();
        assert_eq!(rig2_n, rig1_n, "clone has same node count as source");

        // Second clone of rig 1 with custom name.
        let cloned2 = tool_json(&server.manage_racks(Parameters(ManageRacksArgs {
            action: "clone".into(),
            rig: Some(1),
            name: Some("Lead 2".into()),
            ..Default::default()
        })));
        assert_eq!(cloned2["rigs"][3]["name"], json!("Lead 2"));
        assert_eq!(cloned2["active"], json!(3));

        // Out-of-range rig fails cleanly.
        assert!(is_err(server.manage_racks(Parameters(ManageRacksArgs {
            action: "clone".into(),
            rig: Some(9),
            ..Default::default()
        }))));
    }

    #[test]
    fn save_load_list_rig_presets_headless() {
        let (server, mut engine) = local_server();
        let mut buf = vec![0.0f32; 64 * 2];
        let _ = tool_json(&server.manage_racks(Parameters(ManageRacksArgs {
            action: "add".into(),
            name: Some("Lead".into()),
            ..Default::default()
        })));
        engine.render(&mut buf, 64);
        let _ = tool_json(&server.mix(Parameters(MixArgs {
            action: "set_rig_mix".into(),
            rig: Some(1),
            vol: Some(0.6),
            pan: Some(-0.25),
            mute: Some(false),
            solo: Some(true),
            ..Default::default()
        })));
        engine.render(&mut buf, 64);

        let saved = tool_json(&server.manage_racks(Parameters(ManageRacksArgs {
            action: "save_preset".into(),
            name: Some("Lead Pack".into()),
            rig: Some(1),
            ..Default::default()
        })));
        assert_eq!(saved["saved"], json!("Lead Pack"));
        let listed = tool_json(&server.inspect(Parameters(InspectArgs::what("rig_presets"))));
        assert_eq!(listed["presets"], json!(["Lead Pack"]));

        let loaded = tool_json(&server.manage_racks(Parameters(ManageRacksArgs {
            action: "load_preset".into(),
            name: Some("Lead Pack".into()),
            rig: Some(0),
            ..Default::default()
        })));
        assert_eq!(loaded["rig"], json!(0));
        engine.render(&mut buf, 64);
        let rigs = tool_json(&server.inspect(Parameters(InspectArgs::what("rigs"))));
        assert_eq!(rigs["rigs"][0]["name"], json!("Lead"));
        let dir = server.state.lock().unwrap().rig_presets_dir.clone();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_rigs_get_rigs_round_trip_headless() {
        let (server, mut engine) = local_server();

        // Single-graph mode: empty rig list.
        let empty = tool_json(&server.inspect(Parameters(InspectArgs::what("rigs"))));
        assert_eq!(empty["rigs"].as_array().unwrap().len(), 0);
        assert_eq!(empty["active"], json!(0));

        let args = ManageRacksArgs {
            action: "load_rigs".into(),
            rigs: Some(vec![
                RigArg { name: "A".into(), graph: rig_graph_json("SURGE A"), midi_device: Some(2) },
                RigArg { name: "B".into(), graph: rig_graph_json("SURGE B"), midi_device: None },
            ]),
            active: Some(1),
            ..Default::default()
        };
        let loaded = tool_json(&server.manage_racks(Parameters(args)));
        assert_eq!(loaded["loaded"], json!(2));
        assert_eq!(loaded["active"], json!(1));
        assert_eq!(loaded["nodes"], json!(6));
        assert_eq!(loaded["edges"], json!(4));

        // Wipe the tool's immediate write: only the engine's block-boundary
        // publish may refill the snapshot.
        *server.state.lock().unwrap().rigs.lock().unwrap() = RigSnapshot::default();
        let mut buf = vec![0.0f32; 64 * 2];
        engine.render(&mut buf, 2); // drains LoadRigs → publishes

        let got = tool_json(&server.inspect(Parameters(InspectArgs::what("rigs"))));
        assert_eq!(got["active"], json!(1));
        assert_eq!(got["rigs"][0]["name"], json!("A"));
        assert_eq!(got["rigs"][0]["midi_device"], json!(2));
        assert_eq!(got["rigs"][1]["name"], json!("B"));
        assert_eq!(got["rigs"][1]["midi_device"], json!(Value::Null));

        // The model mirror is the merged graph: both masters, offset ids.
        let st = server.state.lock().unwrap();
        let masters: Vec<NodeId> = st.graph.nodes.iter()
            .filter(|n| matches!(n.kind, NodeKind::MasterOut)).map(|n| n.id).collect();
        assert_eq!(masters, vec![2, 5]);
        drop(st);

        // inspect(what="status") reports the rig count + active index.
        let status = tool_json(&server.inspect(Parameters(InspectArgs::what("status"))));
        assert_eq!(status["rigs"], json!(2));
        assert_eq!(status["active_rig"], json!(1));
    }

    #[test]
    fn set_node_playing_tool_drives_engine_and_graph() {
        let (server, mut engine) = local_server();
        // Add a metronome through the real tool path (model + engine).
        let added = tool_json(&server.patch(Parameters(PatchArgs {
            action: "add_node".into(),
            kind: Some("dsp".into()),
            name: Some("METRO".into()),
            dsp: Some("metronome".into()),
            ..Default::default()
        })));
        let id = added["id"].as_u64().unwrap() as NodeId;
        let mut buf = vec![0.0f32; 64 * 2];
        engine.render(&mut buf, 2);
        let node = |v: &Value| v["nodes"].as_array().unwrap().iter().find(|n| n["id"] == json!(id)).cloned().unwrap();
        let g = tool_json(&server.inspect(Parameters(InspectArgs::what("graph"))));
        assert_eq!(node(&g)["transport"], json!(true));
        assert_eq!(node(&g)["playing"], json!(false));

        let r = tool_json(&server.transport(Parameters(TransportArgs {
            action: "set_node_playing".into(),
            node: Some(id),
            playing: Some(true),
            ..Default::default()
        })));
        assert_eq!(r["playing"], json!(true));
        engine.render(&mut buf, 2);
        assert!(engine.graph().node(id).unwrap().playing, "engine received SetNodePlaying");
        assert_eq!(node(&tool_json(&server.inspect(Parameters(InspectArgs::what("graph")))))["playing"], json!(true));

        // Master stop clears it in the model mirror too.
        tool_json(&server.transport(Parameters(TransportArgs { action: "stop".into(), ..Default::default() })));
        engine.render(&mut buf, 2);
        assert!(!engine.graph().node(id).unwrap().playing);
        assert_eq!(node(&tool_json(&server.inspect(Parameters(InspectArgs::what("graph")))))["playing"], json!(false));

        // Non-transport and unknown nodes are rejected (nothing sent).
        let is_err = |res: Result<CallToolResult, McpError>| {
            let v = serde_json::to_value(res.unwrap()).unwrap();
            v.get("isError").and_then(Value::as_bool) == Some(true)
        };
        assert!(is_err(server.transport(Parameters(TransportArgs { action: "set_node_playing".into(), node: Some(2), playing: Some(true), ..Default::default() }))));
        assert!(is_err(server.transport(Parameters(TransportArgs { action: "set_node_playing".into(), node: Some(999), playing: Some(true), ..Default::default() }))));
    }

    #[test]
    fn set_split_tool_targets_the_keys_node() {
        let (server, mut engine) = local_server();
        let mut buf = vec![0.0f32; 64 * 2];
        let r = tool_json(&server.handle_play_notes(PlayNotesArgs {
            action: "set_split".into(),
            point: Some(60),
            ..Default::default()
        }));
        assert_eq!(r["node"], json!(0), "defaults to the first Keys node");
        assert_eq!(r["split"], json!(true));
        engine.render(&mut buf, 2);
        assert_eq!(engine.graph().node(0).unwrap().split, Some(60), "engine received SetNodeSplit");
        let keys = |v: &Value| v["nodes"].as_array().unwrap().iter().find(|n| n["id"] == json!(0)).cloned().unwrap();
        assert_eq!(keys(&tool_json(&server.inspect(Parameters(InspectArgs::what("graph")))))["split"], json!(60), "get_graph exposes split");
        tool_json(&server.handle_play_notes(PlayNotesArgs {
            action: "set_split".into(),
            node: Some(0),
            ..Default::default()
        }));
        engine.render(&mut buf, 2);
        assert_eq!(engine.graph().node(0).unwrap().split, None);
        assert_eq!(keys(&tool_json(&server.inspect(Parameters(InspectArgs::what("graph")))))["split"], Value::Null);
        // Non-Keys / unknown nodes and bad points are rejected.
        let is_err = |res: Result<CallToolResult, McpError>| {
            let v = serde_json::to_value(res.unwrap()).unwrap();
            v.get("isError").and_then(Value::as_bool) == Some(true)
        };
        assert!(is_err(server.handle_play_notes(PlayNotesArgs { action: "set_split".into(), node: Some(1), point: Some(60), ..Default::default() })));
        assert!(is_err(server.handle_play_notes(PlayNotesArgs { action: "set_split".into(), node: Some(999), point: Some(60), ..Default::default() })));
        assert!(is_err(server.handle_play_notes(PlayNotesArgs { action: "set_split".into(), point: Some(200), ..Default::default() })));
    }

    #[test]
    fn load_rigs_rejects_bad_args() {
        let (server, _engine) = local_server();
        let is_err = |res: Result<CallToolResult, McpError>| {
            let v = serde_json::to_value(res.unwrap()).unwrap();
            v.get("isError").and_then(Value::as_bool) == Some(true)
        };
        // Active index out of range.
        assert!(is_err(server.manage_racks(Parameters(ManageRacksArgs {
            action: "load_rigs".into(),
            rigs: Some(vec![RigArg { name: "A".into(), graph: rig_graph_json("S"), midi_device: None }]),
            active: Some(5),
            ..Default::default()
        }))));
        // Empty rig list.
        assert!(is_err(server.manage_racks(Parameters(ManageRacksArgs {
            action: "load_rigs".into(),
            rigs: Some(vec![]),
            ..Default::default()
        }))));
        // Dangling cable endpoint.
        let mut bad = rig_graph_json("S");
        bad["edges"][0]["to"]["node"] = json!(99);
        assert!(is_err(server.manage_racks(Parameters(ManageRacksArgs {
            action: "load_rigs".into(),
            rigs: Some(vec![RigArg { name: "A".into(), graph: bad, midi_device: None }]),
            ..Default::default()
        }))));
        // Malformed graph (not an object).
        assert!(is_err(server.manage_racks(Parameters(ManageRacksArgs {
            action: "load_rigs".into(),
            rigs: Some(vec![RigArg { name: "A".into(), graph: json!(42), midi_device: None }]),
            ..Default::default()
        }))));
    }

    #[test]
    fn cc_map_mcp_tools_drive_engine_headless() {
        let (server, mut engine) = local_server();
        let mut buf = vec![0.0f32; 64 * 2];
        let res = tool_json(&server.route_midi(Parameters(RouteMidiArgs {
            action: "set_cc_map".into(),
            node: Some(1),
            source: Some("keys".into()),
            cc: Some(74),
            param: Some(42),
            ..Default::default()
        })));
        assert_eq!(res["cc"], json!(74));
        assert_eq!(res["param"], json!(42));
        assert_eq!(res["target"], json!("plugin"));
        let res_knob = tool_json(&server.route_midi(Parameters(RouteMidiArgs {
            action: "set_cc_map".into(),
            node: Some(1),
            source: Some("hw:0".into()),
            cc: Some(7),
            knob: Some("LEVEL".into()),
            max: Some(0.6),
            ..Default::default()
        })));
        assert_eq!(res_knob["param"], json!(0));
        assert_eq!(res_knob["cc_map"][0]["range"], json!([0.0, 0.6]), "{res_knob}");
        assert_eq!(res_knob["target"], json!("knob"));
        let listed = tool_json(&server.inspect(Parameters(InspectArgs::what("cc_maps"))));
        let all_bindings: Vec<&Value> = listed["cc_maps"].as_array().unwrap().iter()
            .flat_map(|e| e["bindings"].as_array().unwrap().iter())
            .collect();
        assert!(all_bindings.iter().any(|b| b["cc"] == json!(74) && b["target"] == json!("plugin")));
        assert!(all_bindings.iter().any(|b| b["cc"] == json!(7) && b["target"] == json!("knob") && b["range"] == json!([0.0, 0.6])));
        let dsp = tool_json(&server.inspect(Parameters(InspectArgs {
            what: "params".into(),
            node: Some(2),
            query: Some("mix".into()),
            ..Default::default()
        })));
        assert_eq!(dsp["params"][0]["name"], json!("Mix"));
        engine.render(&mut buf, 2);
        let cleared = tool_json(&server.route_midi(Parameters(RouteMidiArgs {
            action: "clear_cc_map".into(),
            node: Some(1),
            source: Some("keys".into()),
            ..Default::default()
        })));
        assert_eq!(cleared["cc_map"].as_array().unwrap().len(), 0);
        let cleared_knob = tool_json(&server.route_midi(Parameters(RouteMidiArgs {
            action: "clear_cc_map".into(),
            node: Some(1),
            source: Some("hw:0".into()),
            target: Some("knob".into()),
            ..Default::default()
        })));
        assert_eq!(cleared_knob["cc_map"].as_array().unwrap().len(), 0);
        engine.render(&mut buf, 2);
        let empty = tool_json(&server.inspect(Parameters(InspectArgs::what("cc_maps"))));
        assert_eq!(empty["cc_maps"].as_array().unwrap().len(), 0);
    }

    /// #75: a mixer control binds headless too: the rig bus on the rig's
    /// Master out node, a source strip's pan/mute/solo on the source node.
    #[test]
    fn momentary_cc_map_is_binary_and_roundtrips_headlessly() {
        let (server, mut engine) = local_server();
        let node = server.state.lock().unwrap().graph.nodes.iter()
            .find(|n| matches!(n.kind, NodeKind::Dsp(crate::control::DspKind::Delay))).unwrap().id;
        let set = |knob: &str| server.route_midi(Parameters(RouteMidiArgs {
            action: "set_cc_map".into(), node: Some(node), source: Some("hw:0".into()),
            cc: Some(81), knob: Some(knob.into()), toggle: Some(true), ..Default::default()
        }));
        let answer = tool_json(&set("PING"));
        assert_eq!(answer["cc_map"][0]["toggle"], true, "{answer}");
        assert_eq!(set("MIX").unwrap().is_error, Some(true));
        for value in [127, 127, 0, 127, 0] {
            send_cmd(&mut server.state.lock().unwrap(), Command::Cc {
                source: SourceId::Hardware(0), channel: 0, cc: 81, value,
            }).unwrap();
        }
        engine.render(&mut [0.0; 128], 2);
        assert_eq!(engine.cc_log, vec![(node, 3, 1.0), (node, 3, 0.0)]);
    }

    #[test]
    fn a_mixer_control_binds_through_set_cc_map_headless() {
        let (server, mut engine) = local_server();
        let mut buf = vec![0.0f32; 64 * 2];
        let master = server.state.lock().unwrap().graph.nodes.iter()
            .find(|n| matches!(n.kind, NodeKind::MasterOut)).map(|n| n.id).unwrap();
        let set = |node: NodeId, cc: u8, mix: &str| server.route_midi(Parameters(RouteMidiArgs {
            action: "set_cc_map".into(),
            node: Some(node),
            source: Some("hw:0".into()),
            cc: Some(cc),
            mix: Some(mix.into()),
            ..Default::default()
        }));
        let res = tool_json(&set(master, 20, "vol"));
        assert_eq!((&res["target"], &res["param"]), (&json!("mix"), &json!(0)), "{res}");
        let res = tool_json(&set(master, 21, "mute"));
        assert_eq!(res["cc_map"].as_array().unwrap().len(), 2, "{res}");
        let res = tool_json(&set(1, 22, "pan"));
        assert_eq!(res["target"], json!("mix"), "{res}");
        // A source strip has no fader of its own: the answer says what to bind.
        let refused = set(1, 23, "vol").unwrap();
        assert_eq!(refused.is_error, Some(true));
        assert!(format!("{refused:?}").contains("LEVEL"), "{refused:?}");
        assert_eq!(set(master, 24, "width").unwrap().is_error, Some(true));
        // The engine got the bindings: the controllers move the mix.
        {
            let mut st = server.state.lock().unwrap();
            for (cc, value) in [(20u8, 64u8), (21, 127), (22, 0)] {
                send_cmd(&mut st, Command::Cc { source: SourceId::Hardware(0), channel: 0, cc, value }).unwrap();
            }
        }
        engine.render(&mut buf, 2);
        engine.render(&mut buf, 2);
        let cleared = tool_json(&server.route_midi(Parameters(RouteMidiArgs {
            action: "clear_cc_map".into(),
            node: Some(master),
            source: Some("hw:0".into()),
            mix: Some("mute".into()),
            ..Default::default()
        })));
        assert_eq!(cleared["cc_map"].as_array().unwrap().len(), 1, "only the mute binding is cleared: {cleared}");
        let published = server.state.lock().unwrap().graph_pub.clone().unwrap();
        let p = published.lock().unwrap();
        assert_eq!(p.mix[0], crate::engine::RigMix { vol: 64.0 / 127.0, pan: 0.0, mute: true, solo: false });
        assert!(p.strips.iter().any(|s| s.node == 1 && s.mix.pan == -1.0), "the source strip is panned hard left");
    }

    /// #56 headless: a wind instrument profile binds breath CC 2 -> ChannelPressure
    /// on hosted synths for that hardware device, and "none" takes the binding back.
    #[test]
    fn a_device_instrument_profile_binds_wind_breath_headless() {
        let graph = Graph::demo_patch();
        let synth = 1;
        let delay = 2;
        let (server, mut engine) = local_server();
        {
            let mut st = server.state.lock().unwrap();
            send_cmd(&mut st, Command::LoadGraph { graph: graph.clone() }).unwrap();
            st.graph = graph;
            for dev in [0, 1] {
                send_cmd(&mut st, Command::MatrixRule {
                    source: SourceId::Hardware(dev), dest: synth, channel: None, transpose: 0,
                    key_lo: 0, key_hi: 127, vel_lo: 0, vel_hi: 127, enabled: true,
                }).unwrap();
            }
        }
        let mut buf = vec![0.0f32; 64 * 2];
        engine.render(&mut buf, 2);

        let list = tool_json(&server.inspect(Parameters(InspectArgs::what("instrument_profiles"))));
        let ewi = list["profiles"].as_array().unwrap().iter().find(|p| p["id"] == "akai-ewi-4000s").expect("built-in wind profile");
        let surge_drive = ewi["drives"].as_array().unwrap().iter().find(|d| d["node"] == json!(synth)).expect("profile drives Surge node");
        assert!(surge_drive["controls"].as_array().unwrap().iter().any(|c| c["cc"] == json!(2)), "{ewi}");
        assert_eq!(list["devices"], json!([]), "nothing picked yet");

        let set = |device: u32, profile: &str| server.route_midi(Parameters(RouteMidiArgs {
            action: "set_device_instrument".into(),
            device: Some(json!(device)),
            profile: Some(profile.into()),
            ..Default::default()
        }));
        let unknown = set(1, "akai-ewi-9000").unwrap();
        assert!(unknown.is_error == Some(true) && format!("{unknown:?}").contains("akai-ewi-4000s"), "{unknown:?}");
        assert_eq!(set(99, "akai-ewi-4000s").unwrap().is_error, Some(true));

        let res = tool_json(&set(1, "Akai EWI 4000s"));
        assert_eq!((&res["profile"], &res["source"]), (&json!("akai-ewi-4000s"), &json!("hw:1")), "{res}");
        let maps = tool_json(&server.inspect(Parameters(InspectArgs {
            what: "cc_maps".into(),
            node: Some(synth),
            source: Some("hw:1".into()),
            ..Default::default()
        })));
        let bindings = maps["cc_maps"][0]["bindings"].as_array().unwrap();
        assert_eq!(bindings.len(), 1, "{maps}");
        assert_eq!(bindings[0]["cc"], json!(2));
        let list = tool_json(&server.inspect(Parameters(InspectArgs::what("instrument_profiles"))));
        assert_eq!((&list["devices"][0]["device"], &list["devices"][0]["profile"]), (&json!(1), &json!("akai-ewi-4000s")), "{list}");

        // A controller bound by hand stays; the profile's binding goes with "none".
        tool_json(&server.route_midi(Parameters(RouteMidiArgs {
            action: "set_cc_map".into(),
            node: Some(delay),
            source: Some("hw:1".into()),
            cc: Some(111),
            target: Some("knob".into()),
            knob: Some("TIME".into()),
            ..Default::default()
        })));
        let off = tool_json(&set(1, "none"));
        assert_eq!((&off["profile"], &off["drives"]), (&Value::Null, &json!([])), "{off}");
        let synth_maps = tool_json(&server.inspect(Parameters(InspectArgs {
            what: "cc_maps".into(),
            node: Some(synth),
            source: Some("hw:1".into()),
            ..Default::default()
        })));
        assert_eq!(synth_maps["cc_maps"], json!([]), "profile binding cleared: {synth_maps}");
        let delay_maps = tool_json(&server.inspect(Parameters(InspectArgs {
            what: "cc_maps".into(),
            node: Some(delay),
            source: Some("hw:1".into()),
            ..Default::default()
        })));
        let left: Vec<u64> = delay_maps["cc_maps"][0]["bindings"].as_array().unwrap().iter().map(|b| b["cc"].as_u64().unwrap()).collect();
        assert_eq!(left, [111], "{delay_maps}");
    }

    #[test]
    fn set_time_signature_reaches_the_engine_and_reads_back_headless() {
        let (server, mut engine) = local_server();
        let mut buf = vec![0.0f32; 480 * 2];
        engine.render(&mut buf, 2);
        assert_eq!(tool_json(&server.inspect(Parameters(InspectArgs::what("status"))))["time_signature"], json!({"numerator": 4, "denominator": 4}));
        let set = tool_json(&server.transport(Parameters(TransportArgs {
            action: "set_time_signature".into(),
            numerator: Some(6),
            denominator: Some(8),
            ..Default::default()
        })));
        assert_eq!(set, json!({"numerator": 6, "denominator": 8}));
        engine.render(&mut buf, 2);
        assert_eq!(engine.transport().sig, crate::transport::TimeSig { num: 6, den: 8 }, "the engine holds it");
        assert_eq!(tool_json(&server.inspect(Parameters(InspectArgs::what("status"))))["time_signature"], json!({"numerator": 6, "denominator": 8}));
        // A bar the clock cannot count is refused and changes nothing.
        for (n, d) in [(0, 4), (13, 4), (4, 3)] {
            let bad = server.transport(Parameters(TransportArgs {
                action: "set_time_signature".into(),
                numerator: Some(n),
                denominator: Some(d),
                ..Default::default()
            }));
            assert_eq!(bad.unwrap().is_error, Some(true), "{n}/{d} must be refused");
        }
        engine.render(&mut buf, 2);
        assert_eq!(engine.transport().sig, crate::transport::TimeSig { num: 6, den: 8 });
    }

    #[test]
    fn chart_timing_mcp_accepts_tsv_json_and_arrays_and_rejects_partial_updates() {
        let (server, _engine) = local_server();
        let edit = |v| server.manage_setlist(Parameters(serde_json::from_value(v).unwrap()));
        let added = tool_json(&edit(json!({
            "action":"set_song","name":"First","notes":"[G] [G]",
            "chart_timing":"seconds\tchord\n0\tG\n2.123\tG"
        })));
        assert_eq!(added["songs"][0]["chart_timing"][1]["seconds"], 2.123);
        let bad = edit(json!({
            "action":"set_song","song":0,"name":"Bad","notes":"[A]",
            "chart_timing":[{"seconds":1.3,"chord":"D"}]
        })).unwrap();
        assert_eq!(bad.is_error, Some(true));
        let saved = tool_json(&server.get_setlist());
        assert_eq!(saved["songs"], added["songs"]);
        let versioned = tool_json(&edit(json!({
            "action":"set_song","song":0,
            "chart_timing":{"version":1,"events":[
                {"ms":100,"chord":1},{"ms":250,"rest":true},{"ms":435,"chord":2}
            ]}
        })));
        let track = &versioned["songs"][0]["chart_timing"];
        assert_eq!(track[1]["chord"], "");
        assert_eq!(track[2]["seconds"], 0.435);
        let invalid = edit(json!({
            "action":"set_song","song":0,"notes":"[B]",
            "chart_timing":{"version":1,"events":[{"ms":0,"chord":2}]}
        })).unwrap();
        assert_eq!(invalid.is_error, Some(true));
        assert_eq!(tool_json(&server.get_setlist())["songs"], versioned["songs"]);
        let updated = tool_json(&edit(json!({
            "action":"set_song","song":0,"notes":"[Bm]",
            "chart_timing":[{"seconds":0.4,"chord":"Bm"}]
        })));
        assert_eq!(updated["songs"][0]["chart_timing"][0]["chord"], "Bm");
        let cleared = tool_json(&edit(json!({"action":"set_song","song":0,"chart_timing":null})));
        assert_eq!(cleared["songs"][0]["chart_timing"], json!([]));
        assert_eq!(cleared["songs"][0]["notes"], "[Bm]");
        assert_eq!(edit(json!({"action":"seek_chord","song":0,"file_id":1,"chord_index":0})).unwrap().is_error, Some(true));
        let status = tool_json(&server.get_status());
        assert_eq!(status["player"]["loaded"], false);
        assert_eq!(status["player"]["position_seconds"], 0.0);
    }

    #[test]
    fn sound_choices_mcp_are_saved_with_their_input_and_apply_to_the_active_song() {
        let (server, mut engine) = local_server();
        let load = ManageRacksArgs {
            action: "load_rigs".into(),
            rigs: Some([2, 7, 2, 7].into_iter().enumerate().map(|(i, d)| RigArg {
                name: format!("Sound {i}"), graph: rig_graph_json("Strings"), midi_device: Some(d),
            }).collect()),
            ..Default::default()
        };
        tool_json(&server.manage_racks(Parameters(load)));
        engine.render(&mut [0.0; 128], 2);
        let edit = |args| server.manage_setlist(Parameters(serde_json::from_value(args).unwrap()));
        let added = tool_json(&edit(json!({
            "action":"set_song","name":"Duo",
            "parts":[{"name":"Main","rigs":[{"rig":0},{"rig":1}]}],
            "sound_variants":[{"instrument":"Organ","rigs":[0,2],"selected":0},{"instrument":"Piano","rigs":[1,3],"selected":1}]
        })));
        let bad = edit(json!({
            "action":"set_song","song":0,"name":"Bad",
            "sound_variants":[{"instrument":"Organ","rigs":[0,1],"selected":1}]
        })).unwrap();
        assert_eq!(bad.is_error, Some(true));
        assert_eq!(tool_json(&server.get_setlist())["songs"], added["songs"]);
        let choose = |rig| edit(json!({"action":"select_sound","song":0,"instrument":"Organ","rig":rig}));
        assert_eq!(choose(2).unwrap().is_error, Some(true), "inactive song");
        tool_json(&edit(json!({"action":"select_part","song":0,"part":0})));
        assert_eq!(choose(3).unwrap().is_error, Some(true), "different input");
        let selected = tool_json(&choose(2));
        assert_eq!(selected["songs"][0]["sound_variants"][0]["selected"], 2);
        engine.render(&mut [0.0; 128], 2);
        {
            let mut st = server.state.lock().unwrap();
            let mut session = capture_headless_session(&st, "Duo").unwrap();
            session.set_hw_ports([(2, "Stage Organ".into()), (7, "Stage Piano".into())].into());
            assert_eq!(session.rig_devices, [Some(2), Some(7), Some(2), Some(7)]);
            assert_eq!(session.setlist.songs[0].sound_variants[0].selected, 2);
            assert!(!session.setlist.active_zones()[0].live);
            assert!(session.setlist.active_zones()[1].live && session.setlist.active_zones()[2].live);
            apply_headless_session(&mut st, session).unwrap();
        }
        engine.render(&mut [0.0; 128], 2);
        assert_eq!(tool_json(&choose(0))["songs"][0]["sound_variants"][0]["selected"], 0);
        let saved = capture_headless_session(&server.state.lock().unwrap(), "Duo").unwrap();
        assert_eq!(saved.hw_ports()[&2], "Stage Organ");
        assert_eq!(saved.hw_ports()[&7], "Stage Piano");
        let cleared = tool_json(&edit(json!({"action":"set_song","song":0,"sound_variants":[]})));
        assert_eq!(cleared["songs"][0]["sound_variants"], json!([]));
    }

    #[test]
    fn headless_agent_builds_and_reads_a_song_without_replacing_the_engine_graph() {
        let (server, _engine) = local_server();
        let dir = std::env::temp_dir().join(format!("ksalat-agent-build-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        server.state.lock().unwrap().songs_dir = dir.clone();
        let edit = |v| server.manage_setlist(Parameters(serde_json::from_value(v).unwrap()));
        let path = dir.join("song.wav");
        let clip = crate::analysis::Clip { sample_rate: 48000, channels: 1, samples: vec![0.1; 48000] };
        std::fs::write(&path, clip.wav()).unwrap();
        let request = json!({"action":"build_song","spec":{
            "name":"Solo","backing":path, "notes":"[G]First", "chart_timing":"seconds\tchord\n0.1\tG",
            "parts":[{"name":"Main","rigs":[]}]}});
        let saved = tool_json(&edit(request.clone()));
        assert_eq!(saved["written"], true);
        assert_eq!(saved["duration"], 1.0);
        assert_eq!(edit(request).unwrap().is_error,Some(true));
        let query = serde_json::from_value(json!({"what":"songs","query":"Solo"})).unwrap();
        let info = tool_json(&server.inspect(Parameters(query)));
        assert_eq!(saved["song"],info["song"]);
        assert_eq!(info["song"]["backing"], "audio/song.flac");
        assert!(server.state.lock().unwrap().setlist.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn headless_song_groups_search_assign_and_remove_without_changing_the_set() {
        let (server, _engine) = local_server();
        let dir = server.state.lock().unwrap().sessions_dir.join("songs");
        std::fs::create_dir(&dir).unwrap();
        server.state.lock().unwrap().songs_dir = dir.clone();
        let edit = |v| server.manage_setlist(Parameters(serde_json::from_value(v).unwrap()));
        let inspect = |v| server.inspect(Parameters(serde_json::from_value(v).unwrap()));
        for name in ["Dawn", "Midnight", "Noon"] {
            let spec = json!({"name":name, "notes":"Entry cue", "parts":[{"name":"Main"}]});
            assert_eq!(tool_json(&edit(json!({"action":"build_song","spec":spec})))["written"], true);
        }
        let group = |v: Value| edit(json!({"action":"edit_song_group","group":v}));
        let created = tool_json(&group(json!({"op":"create","name":"Winds","songs":["Dawn","Noon"]})));
        assert_eq!(created["songs"], json!(["Dawn","Noon"]));
        let updated = tool_json(&group(json!({
            "op":"update","name":"Winds","rename_to":"Duo","add":["Midnight"],"remove":["Dawn"]
        })));
        assert_eq!(updated["groups"], json!(["Duo"]));
        assert_eq!(updated["songs"], json!(["Midnight","Noon"]));
        let list = tool_json(&inspect(json!({"what":"songs","group":"Duo","filter":" MID "})));
        assert_eq!(list["songs"], json!(["Midnight"]));
        let info = tool_json(&inspect(json!({"what":"songs","query":"Midnight","group":"Duo"})));
        assert_eq!(info["groups"], json!(["Duo"]));
        assert_eq!(info["song"]["notes"], "Entry cue");
        assert_eq!(inspect(json!({"what":"songs","query":"Dawn","group":"Duo"})).unwrap().is_error, Some(true));
        assert_eq!(inspect(json!({"what":"songs","group":"Missing"})).unwrap().is_error, Some(true));
        assert_eq!(group(json!({"op":"update","name":"Duo","add":["../Dawn"]})).unwrap().is_error, Some(true));
        let all = tool_json(&group(json!({"op":"remove","name":"Duo"})));
        assert_eq!(all["groups"], json!([]));
        assert_eq!(all["songs"], json!(["Dawn","Midnight","Noon"]));
        assert!(server.state.lock().unwrap().setlist.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn song_playback_options_roundtrip_and_reject_bad_markers_atomically() {
        let (server, _engine) = local_server();
        let edit = |v| server.manage_setlist(Parameters(serde_json::from_value(v).unwrap()));
        let added = tool_json(&edit(json!({
            "action":"set_song", "name":"Solo", "backing_gain":0.45, "follow_parts":true,
            "parts":[{"name":"Intro"},{"name":"Solo","at_seconds":1.5}]
        })));
        let song = &added["songs"][0];
        assert_eq!(song["manual_start"], true);
        assert_eq!(song["follow_parts"], true);
        assert_eq!(song["parts"][1]["at_seconds"], 1.5);
        assert!((song["backing_gain"].as_f64().unwrap() - 0.45).abs() < 0.0001);
        for bad in [
            json!({"action":"set_song","name":"Bad","song":0,"backing_gain":1.1}),
            json!({"action":"set_song","name":"Bad","song":0,"parts":[{"name":"Intro","at_seconds":-1.0}]}),
            json!({"action":"set_song","name":"Bad","song":0,"parts":[
                {"name":"Intro","at_seconds":0.0}, {"name":"Verse","at_seconds":0.0}]}),
        ] {
            assert_eq!(edit(bad).unwrap().is_error, Some(true));
            assert_eq!(tool_json(&server.get_setlist())["songs"], added["songs"]);
        }
        let reset = tool_json(&edit(json!({
            "action":"set_song","song":0,"manual_start":false,"backing_gain":null,"follow_parts":false
        })));
        assert!(reset["songs"][0]["backing_gain"].is_null());
        assert_eq!(reset["songs"][0]["manual_start"], false);
        assert_eq!(reset["songs"][0]["follow_parts"], false);
        assert_eq!(reset["songs"][0]["parts"], song["parts"]);
        let inspect = |v| server.inspect(Parameters(serde_json::from_value(v).unwrap()));
        assert!(tool_json(&inspect(json!({"what":"songs"})))["songs"].is_array());
        assert_eq!(inspect(json!({"what":" song_checks "})).unwrap().is_error, Some(true));
    }

    #[test]
    fn setlist_tools_drive_engine_headless() {
        let (server, mut engine) = local_server();
        let mut buf = vec![0.0f32; 480 * 2];
        let added = tool_json(&server.manage_setlist(Parameters(ManageSetlistArgs {
            action: "set_song".into(),
            name: Some("Opener".into()),
            bpm: Some(Some(114.0)),
            time_signature: Some(Some(json!({"numerator": 3, "denominator": 4}))),
            backing: Some(Some("/gig/opener.wav".into())),
            stage_layout: Some(crate::setlist::StageLayout::Musician),
            notes: Some(Some("[C]In".into())),
            parts: Some(vec![
                SetlistPartArg {
                    name: "Verse".into(),
                    rigs: Some(vec![SetlistPartRigArg { rig: 0, key_lo: Some(36), key_hi: Some(84), transpose: Some(0), level: Some(0.9), pan: Some(-0.25) }]),
                    at_seconds: None,
                    capture_knobs: None,
                },
                SetlistPartArg {
                    name: "Chorus".into(),
                    rigs: Some(vec![SetlistPartRigArg {
                        rig: 1, key_lo: Some(48), key_hi: Some(96), transpose: Some(12), level: Some(0.8), pan: Some(0.25),
                    }]),
                    at_seconds: None,
                    capture_knobs: None,
                },
            ]),
            ..Default::default()
        })));
        assert_eq!(added["songs"].as_array().unwrap().len(), 1);
        assert_eq!(added["songs"][0]["stage_layout"], "musician");
        let rack_song = tool_json(&server.manage_setlist(Parameters(ManageSetlistArgs {
            action: "set_song".into(),
            song: Some(0),
            stage_layout: Some(serde_json::from_str("\"rack\"").unwrap()),
            ..Default::default()
        })));
        assert_eq!(rack_song["songs"][0]["stage_layout"], "rack");
        let legacy_perf = tool_json(&server.manage_setlist(Parameters(ManageSetlistArgs {
            action: "set_song".into(),
            song: Some(0),
            stage_layout: Some(serde_json::from_str("\"performance\"").unwrap()),
            ..Default::default()
        })));
        assert_eq!(legacy_perf["songs"][0]["stage_layout"], "rack");
        assert_eq!(added["songs"][0]["notes"], "[C]In");
        assert_eq!(added["songs"][0]["backing"], json!("/gig/opener.wav"), "a song names its backing track (#278)");
        let sel = tool_json(&server.manage_setlist(Parameters(ManageSetlistArgs {
            action: "select_part".into(),
            song: Some(0),
            part: Some(0),
            ..Default::default()
        })));
        assert_eq!(sel["active"]["part_name"], json!("Verse"));
        engine.render(&mut buf, 2);
        assert_eq!(engine.transport().sig, crate::transport::TimeSig { num: 3, den: 4 });
        let stepped = tool_json(&server.manage_setlist(Parameters(ManageSetlistArgs {
            action: "select_part".into(),
            step: Some("next_part".into()),
            ..Default::default()
        })));
        assert_eq!(stepped["active"]["part_name"], json!("Chorus"));
        let fs = tool_json(&server.manage_setlist(Parameters(ManageSetlistArgs {
            action: "set_show_control".into(),
            show_action: Some("next_part".into()),
            cc: Some(64),
            ..Default::default()
        })));
        assert!(fs["changed"].as_str().is_some_and(|t| t.contains("CC 64")), "{fs}");
        let tap = tool_json(&server.manage_setlist(Parameters(ManageSetlistArgs {
            action: "set_show_control".into(),
            show_action: Some("tap_tempo".into()),
            note: Some(json!("C1")),
            device: Some(2),
            ..Default::default()
        })));
        let row = |v: &Value, a: &str| v["actions"].as_array().unwrap().iter().find(|r| r["action"] == a).cloned().unwrap();
        assert_eq!((row(&tap, "tap_tempo")["control"]["note"].clone(), row(&tap, "tap_tempo")["control"]["device_name"].clone()), (json!(24), json!("hw:2")));
        assert_eq!(row(&tool_json(&server.inspect(Parameters(InspectArgs::what("show_controls")))), "next_part")["control"]["cc"], json!(64));
        let got = tool_json(&server.inspect(Parameters(InspectArgs::what("setlist"))));
        assert_eq!(got["active"]["part"], json!(1));
        let chorus = &got["songs"][0]["parts"][1]["rigs"][0];
        assert_eq!((&chorus["key_lo"], &chorus["key_hi"], &chorus["transpose"], &chorus["pan"]), (&json!(48), &json!(96), &json!(12), &json!(0.25)), "{chorus}");
        let bad = server.manage_setlist(Parameters(ManageSetlistArgs {
            action: "set_song".into(),
            song: Some(0),
            parts: Some(vec![SetlistPartArg {
                name: "Solo".into(),
                rigs: Some(vec![SetlistPartRigArg { rig: 99, key_lo: None, key_hi: None, transpose: None, level: None, pan: None }]),
                at_seconds: None,
                capture_knobs: None,
            }]),
            ..Default::default()
        }));
        assert_eq!(bad.unwrap().is_error, Some(true), "an out-of-range rig is refused");
    }

    #[test]
    fn set_count_in_and_status_drive_engine_headless() {
        let (server, mut engine) = local_server();
        let mut buf = vec![0.0f32; 480 * 2];

        let cfg = tool_json(&server.transport(Parameters(TransportArgs {
            action: "set_count_in".into(),
            enabled: Some(true),
            bars: Some(1),
            ..Default::default()
        })));
        assert_eq!(cfg, json!({"enabled": true, "bars": 1}));
        engine.render(&mut buf, 2);
        let st = tool_json(&server.inspect(Parameters(InspectArgs::what("status"))));
        assert_eq!(st["count_in_enabled"], json!(true));
        assert_eq!(st["count_in_bars"], json!(1));
        assert_eq!(st["counting_in"], json!(false));

        let played = tool_json(&server.transport(Parameters(TransportArgs { action: "play".into(), ..Default::default() })));
        assert_eq!(played["counting_in"], json!(true));
        engine.render(&mut buf, 2);
        let st2 = tool_json(&server.inspect(Parameters(InspectArgs::what("status"))));
        assert_eq!(st2["counting_in"], json!(true));
        assert_eq!(st2["transport_playing"], json!(false));
        assert_eq!(st2["count_in_beat"], json!(1));

        let stopped = tool_json(&server.transport(Parameters(TransportArgs { action: "stop".into(), ..Default::default() })));
        assert_eq!(stopped["counting_in"], json!(false));
        engine.render(&mut buf, 2);
        let st3 = tool_json(&server.inspect(Parameters(InspectArgs::what("status"))));
        assert_eq!(st3["counting_in"], json!(false));
        assert_eq!(st3["transport_playing"], json!(false));
    }

    #[test]
    fn strip_knob_tools_require_attached_app_when_headless() {
        let (server, _engine) = local_server();
        let is_err = |res: Result<CallToolResult, McpError>| {
            let v = serde_json::to_value(res.unwrap()).unwrap();
            v.get("isError").and_then(Value::as_bool) == Some(true)
        };
        assert!(is_err(server.inspect(Parameters(InspectArgs::what("strip_knobs")))));
        assert!(is_err(server.mix(Parameters(MixArgs {
            action: "set_strip_knob".into(),
            node: Some(1),
            knob: Some("LEVEL".into()),
            ..Default::default()
        }))));
    }

    #[test]
    fn list_channels_headless_points_at_the_attached_app() {
        let (server, _engine) = local_server();
        let res = server.inspect(Parameters(InspectArgs::what("channels")));
        assert!(format!("{res:?}").contains("mcp --attach"), "headless list_channels names the attach path: {res:?}");
    }

    #[test]
    fn list_plugins_validates_and_filters_by_type_and_format() {
        let (server, _engine) = local_server();
        let bad = server.inspect(Parameters(InspectArgs {
            what: "plugins".into(),
            plugin_type: Some("nonsense".into()),
            ..Default::default()
        }));
        assert!(serde_json::to_value(bad.unwrap()).unwrap()["isError"] == json!(true));

        let fx = tool_json(&server.inspect(Parameters(InspectArgs {
            what: "plugins".into(),
            plugin_type: Some("effect".into()),
            format: Some("builtin".into()),
            ..Default::default()
        })));
        let builtins = fx["builtin"].as_array().unwrap();
        assert!(builtins.iter().any(|b| b["name"] == "Delay"), "{fx}");
        assert!(builtins.iter().any(|b| b["name"] == "Reverb"), "{fx}");
        assert!(!builtins.iter().any(|b| b["name"] == "Metronome"), "Metronome is a utility, not an effect");
        assert_eq!(fx["counts"]["instrument"], json!(0));
        assert!(fx["effect_categories"]["delay_reverb"].as_u64().unwrap() >= 2);
    }

    #[test]
    fn mcp_inspect_set_and_reset_params_headless() {
        let (server, mut engine) = local_server();
        let mut buf = vec![0.0f32; 64 * 2];

        let insp = tool_json(&server.inspect(Parameters(InspectArgs {
            what: "plugin_details".into(),
            query: Some("eq3".into()),
            format: Some("builtin".into()),
            ..Default::default()
        })));
        assert_eq!(insp["matches"][0]["kind"], json!("eq3"));
        assert_eq!(insp["matches"][0]["params"].as_array().unwrap().len(), 7);

        let lp = tool_json(&server.inspect(Parameters(InspectArgs {
            what: "params".into(),
            node: Some(2),
            ..Default::default()
        })));
        assert_eq!(lp["total"], json!(5));

        let set = tool_json(&server.patch(Parameters(PatchArgs {
            action: "set_param".into(),
            node: Some(2),
            name: Some("pingpong".into()),
            text: Some("Ping-Pong".into()),
            ..Default::default()
        })));
        assert_eq!(set["ok"], json!(true));
        assert_eq!(set["param"], json!(3));
        assert_eq!(set["text"], json!("Ping-Pong"));

        let reset = tool_json(&server.patch(Parameters(PatchArgs {
            action: "reset_params".into(),
            node: Some(2),
            ..Default::default()
        })));
        assert_eq!(reset["ok"], json!(true));
        assert_eq!(reset["reset_count"], json!(5));
        engine.render(&mut buf, 2);
    }

    #[test]
    fn unit_actions_duplicate_reset_and_randomize_headless() {
        let (server, mut engine) = local_server();
        let mut buf = vec![0.0f32; 64 * 2];
        let is_err = |res: Result<CallToolResult, McpError>| {
            let v = serde_json::to_value(res.unwrap()).unwrap();
            v.get("isError").and_then(Value::as_bool) == Some(true)
        };

        // Demo patch has Delay A (node 2), Keys (node 0), MasterOut (node 3).
        let graph = tool_json(&server.inspect(Parameters(InspectArgs::what("graph"))));
        let delay = graph["nodes"].as_array().unwrap().iter()
            .find(|n| n["kind"] == json!({"type": "dsp", "dsp": "delay"}))
            .expect("delay node")["id"].as_u64().unwrap() as u32;
        let keys = graph["nodes"].as_array().unwrap().iter()
            .find(|n| n["kind"] == json!({"type": "keys"}))
            .expect("keys node")["id"].as_u64().unwrap() as u32;
        let master = graph["nodes"].as_array().unwrap().iter()
            .find(|n| n["kind"] == json!({"type": "master_out"}))
            .expect("master node")["id"].as_u64().unwrap() as u32;

        // Keys and Master cannot be duplicated; unknown nodes fail cleanly.
        assert!(is_err(server.patch(Parameters(PatchArgs { action: "duplicate_node".into(), node: Some(keys), ..Default::default() }))));
        assert!(is_err(server.patch(Parameters(PatchArgs { action: "duplicate_node".into(), node: Some(master), ..Default::default() }))));
        assert!(is_err(server.patch(Parameters(PatchArgs { action: "duplicate_node".into(), node: Some(999), ..Default::default() }))));

        // Duplicate Delay into rig 0.
        let dup = tool_json(&server.patch(Parameters(PatchArgs {
            action: "duplicate_node".into(),
            node: Some(delay),
            name: Some("Delay Copy".into()),
            ..Default::default()
        })));
        let dup_id = dup["node"].as_u64().unwrap() as u32;
        assert_ne!(dup_id, delay);
        assert_eq!(dup["source"], json!(delay));
        assert_eq!(dup["name"], json!("Delay Copy"));
        engine.render(&mut buf, 2);

        // Randomize with a deterministic seed returns bounded values.
        let rnd = tool_json(&server.patch(Parameters(PatchArgs {
            action: "randomize_params".into(),
            node: Some(dup_id),
            amount: Some(1.0),
            seed: Some(42),
            ..Default::default()
        })));
        assert_eq!(rnd["randomized_count"], json!(3));
        for k in rnd["knobs"].as_array().unwrap() {
            let v = k["value"].as_f64().unwrap();
            if k["label"] == "PING" {
                assert!(v == 0.0 || v == 1.0, "binary switch: {k}");
            } else {
                assert!((0.15..=0.85).contains(&v), "bounded delay knob: {k}");
            }
        }
        engine.render(&mut buf, 2);

        // Reset restores factory defaults (TIME 0.4, MIX 0.5).
        let rst = tool_json(&server.patch(Parameters(PatchArgs {
            action: "reset_params".into(),
            node: Some(dup_id),
            target: Some("knob".into()),
            ..Default::default()
        })));
        assert_eq!(rst["reset_count"], json!(3));
        assert_eq!(rst["knobs"][2]["value"], 0.0);
        let knobs = rst["knobs"].as_array().unwrap();
        assert!((knobs[0]["value"].as_f64().unwrap() - 0.4).abs() < 1e-5);
        assert!((knobs[1]["value"].as_f64().unwrap() - 0.5).abs() < 1e-5);
        engine.render(&mut buf, 2);

        // Bypass works on the duplicated unit.
        let byp = tool_json(&server.patch(Parameters(PatchArgs {
            action: "set_bypass".into(),
            node: Some(dup_id),
            bypass: Some(true),
            ..Default::default()
        })));
        assert_eq!(byp, json!({"node": dup_id, "bypass": true}));
        engine.render(&mut buf, 2);
    }

    #[test]
    fn mcp_vst3_add_node_graph_json_and_list_plugins() {
        let (server, mut engine) = local_server();
        let mut buf = vec![0.0f32; 64 * 2];
        let cid = "0123456789abcdef0123456789abcdef";
        let added = tool_json(&server.patch(Parameters(PatchArgs {
            action: "add_node".into(),
            kind: Some("vst3".into()),
            name: Some("Probe VST3".into()),
            cid: Some(cid.into()),
            rig: Some(0),
            ..Default::default()
        })));
        let node = added["id"].as_u64().unwrap() as u32;
        engine.render(&mut buf, 2);

        let graph = tool_json(&server.inspect(Parameters(InspectArgs::what("graph"))));
        let found = graph["nodes"].as_array().unwrap().iter().find(|n| n["id"] == json!(node)).unwrap();
        assert_eq!(found["kind"]["type"], json!("vst3"));
        assert_eq!(found["kind"]["cid"], json!(cid.to_ascii_uppercase()));

        let listed = tool_json(&server.inspect(Parameters(InspectArgs {
            what: "plugins".into(),
            format: Some("vst3".into()),
            ..Default::default()
        })));
        assert!(listed.get("vst3").is_some(), "{listed}");
        assert!(listed.get("vst3_count").is_some(), "{listed}");
    }

    #[test]
    fn headless_portable_backings_follow_the_open_session_across_library_changes() {
        let (server, mut engine) = local_server();
        let base = server.state.lock().unwrap().sessions_dir.clone();
        let track = base.join("jam.wav");
        std::fs::write(&track, crate::analysis::Clip {
            channels: 1, sample_rate: 48000, samples: vec![0.1; 480],
        }.wav()).unwrap();
        let mut song = crate::setlist::Song::new("Jam", vec![crate::setlist::Part::new("Main", vec![])]);
        song.backing = Some(track.display().to_string());
        song.bpm = Some(138.0);
        song.time_sig = Some(crate::transport::TimeSig { num: 6, den: 8 });
        server.state.lock().unwrap().setlist.songs.push(song);
        server.state.lock().unwrap().setlist.select(0, 0).unwrap();
        let manage = |args| tool_json(&server.manage_session(Parameters(serde_json::from_value(args).unwrap())));
        manage(json!({"action":"save", "name":"Show", "collect_backings":true}));
        std::fs::remove_file(track).unwrap();
        manage(json!({"action":"load", "name":"Show"}));
        engine.render(&mut [0.0; 512], 2);
        let t = engine.transport();
        assert_eq!((t.bpm, t.sig.num, t.sig.den), (138.0, 6, 8));
        assert!(!t.playing);
        let other = base.join("other");
        std::fs::create_dir_all(&other).unwrap();
        let args = serde_json::from_value(json!({"action":"set_config", "sessions_dir":other})).unwrap();
        tool_json(&server.audio_settings(Parameters(args)));
        assert_eq!(manage(json!({"action":"save", "name":"Show"}))["path"], json!(base.join("Show.ksalat")));
        assert!(!other.join("Show.ksalat").exists());
        manage(json!({"action":"save", "name":"Second"}));
        let copied = crate::session::Session::load(&other.join("Second.ksalat")).unwrap();
        assert_eq!(copied.setlist.songs[0].backing.as_deref(), Some("audio/jam.flac"));
        crate::player::load_file(&copied.setlist.songs[0].backing_file().unwrap().unwrap()).unwrap();
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn library_folders_govern_headless_saves_and_listings() {
        let (server, _engine) = local_server();
        let base = server.state.lock().unwrap().sessions_dir.clone();
        let [sessions, racks, fx] = ["sessions", "racks", "fx"].map(|s| base.join(s));
        for dir in [&sessions, &racks, &fx] { std::fs::create_dir_all(dir).unwrap(); }
        let args: AudioSettingsArgs = serde_json::from_value(json!({
            "action":"set_config", "sessions_dir": sessions, "rig_presets_dir": racks, "fx_chains_dir": fx
        })).unwrap();
        tool_json(&server.audio_settings(Parameters(args)));
        let config = tool_json(&server.inspect(Parameters(InspectArgs::what("config"))));
        assert_eq!(config["session"]["rig_presets_dir"], json!(racks));
        assert_eq!(config["session"]["fx_chains_dir"], json!(fx));
        let result = tool_json(&server.manage_session(Parameters(ManageSessionArgs {
            action: "save".into(), name: Some("Session".into()), ..Default::default()
        })));
        assert_eq!(result["path"], json!(sessions.join("Session.ksalat")));
        assert_eq!(tool_json(&server.inspect(Parameters(InspectArgs::what("fx_chains"))))["chains"], json!([]));
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn get_config_set_config_and_scoped_show_controls_work_headless() {
        let (server, mut engine) = local_server();
        let mut buf = vec![0.0f32; 64 * 2];
        let is_err = |res: Result<CallToolResult, McpError>| {
            let v = serde_json::to_value(res.unwrap()).unwrap();
            v.get("isError").and_then(Value::as_bool) == Some(true)
        };

        let initial = tool_json(&server.inspect(Parameters(InspectArgs::what("config"))));
        assert_eq!(initial["show_mode"]["clock_24h"], json!(true));
        assert_eq!(initial["session"]["reopen_last_rig"], json!(true));
        assert_eq!(initial["display"]["ui_scale"], Value::Null);

        let updated = tool_json(&server.audio_settings(Parameters(AudioSettingsArgs {
            action: "set_config".into(),
            show_leave_hold_secs: Some(2.5),
            show_clock_24h: Some(false),
            show_notes: Some(false),
            show_rig_meters: Some(false),
            start_in_show_mode: Some(true),
            reopen_last_session: Some(true),
            reopen_last_rig: Some(false),
            ui_scale: Some(json!(1.75)),
            plugin_sandbox: Some(false),
            midi_through: Some(true),
            ..Default::default()
        })));
        assert_eq!(updated["show_mode"]["leave_hold_secs"], json!(2.5));
        assert_eq!(updated["show_mode"]["clock_24h"], json!(false));
        assert_eq!(updated["session"]["reopen_last_rig"], json!(false));
        assert_eq!(updated["display"]["ui_scale"], json!(1.75));
        assert_eq!(updated["plugins"]["sandbox"], json!(false));
        assert_eq!(updated["midi"]["midi_through"], json!(true));
        engine.render(&mut buf, 2);

        // Explicit `ui_scale: null` resets back to Auto (null).
        let reset = tool_json(&server.audio_settings(Parameters(AudioSettingsArgs {
            action: "set_config".into(),
            ui_scale: Some(Value::Null),
            ..Default::default()
        })));
        assert_eq!(reset["display"]["ui_scale"], Value::Null);

        assert!(is_err(server.audio_settings(Parameters(AudioSettingsArgs {
            action: "set_config".into(),
            ..Default::default()
        }))));
        assert!(is_err(server.audio_settings(Parameters(AudioSettingsArgs {
            action: "set_config".into(),
            ui_scale: Some(json!(8.0)),
            ..Default::default()
        }))));

        // Scoped show control: global port-named ShowMode + channel, and session override.
        let global = tool_json(&server.manage_setlist(Parameters(ManageSetlistArgs {
            action: "set_show_control".into(),
            show_action: Some("show_mode".into()),
            cc: Some(86),
            channel: Some(3),
            device_port: Some("FCB1010:FCB1010 MIDI 1".into()),
            ..Default::default()
        })));
        let sm_row = global["actions"].as_array().unwrap().iter().find(|r| r["action"] == "show_mode").unwrap();
        assert_eq!(sm_row["scope"], json!("global"));
        assert_eq!(sm_row["control"]["cc"], json!(86));
        assert_eq!(sm_row["control"]["channel"], json!(3));
        assert_eq!(sm_row["control"]["device_port"], json!("FCB1010:FCB1010 MIDI 1"));

        let sess = tool_json(&server.manage_setlist(Parameters(ManageSetlistArgs {
            action: "set_show_control".into(),
            show_action: Some("panic".into()),
            note: Some(json!("C2")),
            device: Some(0),
            scope: Some("session".into()),
            ..Default::default()
        })));
        assert_eq!(sess["session_overrides"], json!(true));
    }

    #[test]
    fn get_info_advertises_tools_resources_prompts_and_rich_instructions() {
        let (server, _engine) = local_server();
        let info = server.get_info();
        assert_eq!(info.server_info.name, "kabelsalat");
        assert!(info.capabilities.tools.is_some(), "tools capability advertised");
        assert!(info.capabilities.resources.is_some(), "resources capability advertised");
        assert!(info.capabilities.prompts.is_some(), "prompts capability advertised");
        let instructions = info.instructions.expect("server instructions present");
        assert!(instructions.contains(reference::URI));
        assert!(instructions.contains(reference::VERSION));
        for needle in [
            "kabelsalat://status",
            "kabelsalat://graph",
            "kabelsalat://rigs",
            "kabelsalat://matrix",
            "kabelsalat://setlist",
            "kabelsalat://mixer",
            "build-rig",
            "setup-keyboard-split",
            "inspect",
            "patch",
            "manage_racks",
            "manage_session",
            "mix",
            "route_midi",
            "manage_setlist",
            "transport",
            "play_notes",
            "macros",
            "audio_settings",
            "audio_doctor",
            "listen_master",
            "listen-and-improve",
            "set_split",
            "low_octave: 1",
            "Dexed",
            "set_send",
            "confirm: true",
        ] {
            assert!(
                instructions.contains(needle),
                "ServerInfo::instructions missing '{needle}'"
            );
        }
        assert!(
            !instructions.contains("listen(")
                && !instructions.contains("listening model")
                && !instructions.contains("set_master_target")
                && !instructions.contains("measure_mix")
                && !instructions.contains("play_demo")
                && !instructions.contains("stop_demo")
                && !instructions.contains("install_instrument")
                && !instructions.contains("list_instruments")
                && !instructions.contains("list_sounds")
                && !instructions.contains("load_sound")
                && !instructions.contains("preshow_check")
                && !instructions.contains("set_bus_output")
                && !instructions.contains("set_level")
                && !instructions.contains("set_setlist_window")
                && !instructions.contains("set_part_sends"),
            "instructions should not reference removed tools"
        );
    }

    #[test]
    fn all_tools_have_annotations_and_listen_is_removed() {
        let (server, _engine) = local_server();
        let tools = server.tool_router.list_all();
        let mut names: Vec<&str> = tools.iter().map(|t| t.name.as_ref()).collect();
        names.sort_unstable();
        assert_eq!(
            names,
            [
                "audio_doctor",
                "audio_settings",
                "inspect",
                "listen_master",
                "macros",
                "manage_racks",
                "manage_session",
                "manage_setlist",
                "mix",
                "patch",
                "play_notes",
                "route_midi",
                "transport",
            ],
            "expected exact 13 coarse MCP tools, got {names:?}"
        );
        for t in &tools {
            let a = t
                .annotations
                .as_ref()
                .unwrap_or_else(|| panic!("tool '{}' is missing MCP ToolAnnotations", t.name));
            assert_eq!(a.open_world_hint, Some(false), "{} open_world_hint", t.name);
        }
        let by_name = |name: &str| {
            tools
                .iter()
                .find(|t| t.name.as_ref() == name)
                .unwrap_or_else(|| panic!("missing tool '{name}'"))
                .annotations
                .as_ref()
                .unwrap()
        };
        for ro in ["inspect", "audio_doctor"] {
            let a = by_name(ro);
            assert_eq!(a.read_only_hint, Some(true), "{ro} should be read_only");
            assert_eq!(a.destructive_hint, Some(false), "{ro} should not be destructive");
            assert_eq!(a.idempotent_hint, Some(true), "{ro} should be idempotent");
        }
        let lm = by_name("listen_master");
        assert_eq!(lm.read_only_hint, Some(true), "listen_master should be read_only");
        assert_eq!(lm.destructive_hint, Some(false), "listen_master should not be destructive");
        assert_eq!(lm.idempotent_hint, Some(false), "listen_master captures live audio");
        for (name, dest, idem) in [
            ("patch", true, false),
            ("manage_racks", true, false),
            ("manage_session", true, false),
            ("mix", true, false),
            ("route_midi", true, true),
            ("manage_setlist", true, false),
            ("transport", false, true),
            ("play_notes", false, false),
            ("macros", true, true),
            ("audio_settings", false, true),
        ] {
            let a = by_name(name);
            assert_eq!(a.read_only_hint, Some(false), "{name} should not be read_only");
            assert_eq!(a.destructive_hint, Some(dest), "{name} destructive_hint");
            assert_eq!(a.idempotent_hint, Some(idem), "{name} idempotent_hint");
        }
    }

    #[test]
    fn resources_list_and_read_all_live_uris() {
        let (server, mut engine) = local_server();
        let mut buf = vec![0.0f32; 256 * 2];
        for _ in 0..4 {
            engine.render(&mut buf, 2);
        }
        let defs = McpServer::resource_defs();
        let uris: Vec<&str> = defs.iter().map(|r| r.uri.as_str()).collect();
        assert_eq!(
            uris,
            [
                "kabelsalat://status",
                "kabelsalat://graph",
                "kabelsalat://rigs",
                "kabelsalat://matrix",
                "kabelsalat://setlist",
                "kabelsalat://mixer",
                reference::URI,
            ]
        );
        for def in &defs {
            assert_eq!(def.mime_type.as_deref(), Some("application/json"));
            let res = server.read_resource_uri(&def.uri).expect("read resource");
            assert_eq!(res.contents.len(), 1);
            let ResourceContents::TextResourceContents { uri, mime_type, text, .. } = &res.contents[0] else {
                panic!("expected text resource contents for {}", def.uri);
            };
            assert_eq!(uri, &def.uri);
            assert_eq!(mime_type.as_deref(), Some("application/json"));
            let parsed: Value = serde_json::from_str(text).expect("resource is valid JSON");
            match def.uri.as_str() {
                reference::URI => assert_eq!(parsed, reference::document()),
                "kabelsalat://status" => {
                    assert!(parsed.get("sample_rate").is_some(), "{parsed}");
                    assert!(parsed.get("nodes").is_some(), "{parsed}");
                    assert!(parsed.get("meter").is_none() && parsed.get("master_target").is_none(), "{parsed}");
                }
                "kabelsalat://graph" => {
                    assert!(parsed["nodes"].is_array(), "{parsed}");
                    assert!(parsed["edges"].is_array(), "{parsed}");
                }
                "kabelsalat://rigs" => {
                    assert!(parsed["rigs"].is_array(), "{parsed}");
                    assert!(parsed.get("active").is_some(), "{parsed}");
                }
                "kabelsalat://matrix" => {
                    assert!(parsed["sinks"].is_array(), "{parsed}");
                    assert!(parsed["midi_inputs"].is_array(), "{parsed}");
                    assert!(parsed["midi_input_names"].is_object(), "{parsed}");
                }
                "kabelsalat://setlist" => {
                    assert!(parsed["songs"].is_array(), "{parsed}");
                    assert!(parsed.get("show_controls").is_some(), "{parsed}");
                }
                "kabelsalat://mixer" => {
                    for k in ["sends", "output_routes"] {
                        assert!(parsed.get(k).is_some(), "mixer resource missing {k}: {parsed}");
                    }
                    assert!(
                        parsed.get("meter").is_none()
                            && parsed.get("master_target").is_none()
                            && parsed.get("bus_outputs").is_none(),
                        "{parsed}"
                    );
                }
                _ => unreachable!(),
            }
        }
        assert!(server.read_resource_uri("kabelsalat://nonexistent").is_err());
    }

    #[test]
    fn prompts_list_and_render_with_and_without_arguments() {
        let defs = McpServer::prompt_defs();
        let names: Vec<&str> = defs.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "build-rig",
                "setup-keyboard-split",
                "mix-check",
                "setup-setlist",
                "troubleshoot-audio",
                "listen-and-improve",
            ]
        );
        for name in &names {
            let res = McpServer::build_prompt(name, None).expect("build default prompt");
            assert!(res.description.is_some(), "prompt {name} missing description");
            assert_eq!(res.messages.len(), 1);
            assert_eq!(res.messages[0].role, Role::User);
        }

        let mut args = JsonObject::new();
        args.insert("instrument".into(), json!("Surge XT"));
        args.insert("effects".into(), json!("tape delay and hall reverb"));
        args.insert("name".into(), json!("Main Synth"));
        let res = McpServer::build_prompt("build-rig", Some(&args)).unwrap();
        let ContentBlock::Text(t) = &res.messages[0].content else { panic!("expected text"); };
        assert!(t.text.contains("Surge XT") && t.text.contains("Main Synth") && t.text.contains("tape delay"));
        assert!(t.text.contains("manage_racks") && t.text.contains("patch"));

        let mut split_args = JsonObject::new();
        split_args.insert("low_sound".into(), json!("upright bass"));
        split_args.insert("high_sound".into(), json!("Rhodes"));
        split_args.insert("split_note".into(), json!("F#3"));
        let res = McpServer::build_prompt("setup-keyboard-split", Some(&split_args)).unwrap();
        let ContentBlock::Text(t) = &res.messages[0].content else { panic!("expected text"); };
        assert!(t.text.contains("upright bass") && t.text.contains("Rhodes") && t.text.contains("F#3"));
        assert!(t.text.contains("play_notes") && t.text.contains("set_split"));

        assert!(McpServer::build_prompt("does-not-exist", None).is_err());
    }

    #[test]
    fn parity_tools_matrix_sessions_rigs_and_play_note_work_headless() {
        let (server, mut engine) = local_server();
        let mut buf = vec![0.0f32; 256 * 2];

        // inspect(matrix) & route_midi(set_cell)
        let mat = tool_json(&server.inspect(Parameters(InspectArgs::what("matrix"))));
        assert!(mat["sinks"].as_array().unwrap().len() >= 2, "{mat}");
        let cell = tool_json(&server.route_midi(Parameters(RouteMidiArgs {
            action: "set_cell".into(),
            node: Some(1),
            source: Some("keys".into()),
            on: Some(false),
            ..Default::default()
        })));
        assert_eq!(cell, json!({"node": 1, "source": "keys", "on": false}));
        let bad_cell = server.route_midi(Parameters(RouteMidiArgs {
            action: "set_cell".into(),
            node: Some(1),
            source: Some("bogus".into()),
            on: Some(true),
            ..Default::default()
        })).unwrap();
        assert_eq!(bad_cell.is_error, Some(true));

        // route_midi(set_input_name) & audio_settings(set_config.midi_input_names) & kabelsalat://matrix
        let port1 = "ESI MIDIMATE eX:ESI MIDIMATE eX MIDI 1";
        let renamed = tool_json(&server.route_midi(Parameters(RouteMidiArgs {
            action: "set_input_name".into(),
            port: Some(format!("{port1} 24:0")),
            name: Some("Nordklavier".into()),
            ..Default::default()
        })));
        assert_eq!(renamed["port_key"], json!(port1));
        assert_eq!(renamed["custom_name"], json!("Nordklavier"));
        let mat_res = server.read_resource_uri("kabelsalat://matrix").unwrap();
        let ResourceContents::TextResourceContents { text, .. } = &mat_res.contents[0] else {
            panic!("expected text resource");
        };
        let mat_json: Value = serde_json::from_str(text).unwrap();
        assert_eq!(mat_json["midi_input_names"][port1], json!("Nordklavier"));
        let cfg = tool_json(&server.inspect(Parameters(InspectArgs::what("config"))));
        assert_eq!(cfg["midi"]["input_names"][port1], json!("Nordklavier"));

        let patched = tool_json(&server.audio_settings(Parameters(AudioSettingsArgs {
            action: "set_config".into(),
            midi_input_names: Some(json!({
                port1: null,
                "ESI MIDIMATE eX:ESI MIDIMATE eX MIDI 2 24:1": "Yamaha N100"
            })),
            ..Default::default()
        })));
        assert!(patched["midi"]["input_names"].get(port1).is_none());
        assert_eq!(
            patched["midi"]["input_names"]["ESI MIDIMATE eX:ESI MIDIMATE eX MIDI 2"],
            json!("Yamaha N100")
        );
        let bad_patch = server.audio_settings(Parameters(AudioSettingsArgs {
            action: "set_config".into(),
            midi_input_names: Some(json!({"BadPort": 42})),
            ..Default::default()
        })).unwrap();
        assert_eq!(bad_patch.is_error, Some(true));

        let route_schema = serde_json::to_value(schemars::schema_for!(RouteMidiArgs)).unwrap();
        assert!(route_schema["properties"].get("port").is_some());
        assert!(route_schema["properties"].get("name").is_some());
        let audio_schema = serde_json::to_value(schemars::schema_for!(AudioSettingsArgs)).unwrap();
        assert!(audio_schema["properties"].get("midi_input_names").is_some());

        // manage_racks(select)
        let sel = tool_json(&server.manage_racks(Parameters(ManageRacksArgs {
            action: "select".into(),
            rig: Some(0),
            only: Some(false),
            ..Default::default()
        })));
        assert_eq!(sel["rig"], json!(0));
        let bad_sel = server.manage_racks(Parameters(ManageRacksArgs {
            action: "select".into(),
            rig: Some(99),
            ..Default::default()
        })).unwrap();
        assert_eq!(bad_sel.is_error, Some(true));

        // inspect(sessions) / manage_session(save, load) roundtrip
        let empty = tool_json(&server.inspect(Parameters(InspectArgs::what("sessions"))));
        assert_eq!(empty["sessions"], json!([]));
        let saved = tool_json(&server.manage_session(Parameters(ManageSessionArgs {
            action: "save".into(),
            name: Some("Gig One".into()),
            ..Default::default()
        })));
        assert_eq!(saved["saved"], json!("Gig One"));
        let listed = tool_json(&server.inspect(Parameters(InspectArgs::what("sessions"))));
        assert_eq!(listed["sessions"], json!(["Gig One"]));
        let loaded = tool_json(&server.manage_session(Parameters(ManageSessionArgs {
            action: "load".into(),
            name: Some("Gig One".into()),
            ..Default::default()
        })));
        assert_eq!(loaded["loaded"], json!("Gig One"));
        engine.render(&mut buf, 2);

        // play_notes(play_note) sends NoteOn and schedules automatic NoteOff
        let played = tool_json(&server.handle_play_notes(PlayNotesArgs {
            action: "play_note".into(),
            note: Some(60),
            ms: Some(25),
            velocity: Some(0.75),
            ..Default::default()
        }));
        assert_eq!(played["note"], json!(60));
        assert_eq!(played["ms"], json!(25));
        engine.render(&mut buf, 2);
        std::thread::sleep(Duration::from_millis(50));
        engine.render(&mut buf, 2);

        // UI-only actions fail clearly in headless mode
        assert_eq!(server.patch(Parameters(PatchArgs { action: "flip_rack".into(), ..Default::default() })).unwrap().is_error, Some(true));
        assert_eq!(server.handle_play_notes(PlayNotesArgs { action: "set_octave".into(), octave: Some(4), ..Default::default() }).unwrap().is_error, Some(true));

        // Master mute, set_audio_in, macros, audio_doctor, listen_master, and template loading cover all 13 tools headless
        let muted = tool_json(&server.mix(Parameters(MixArgs { action: "set_master_mute".into(), muted: Some(true), ..Default::default() })));
        assert_eq!(muted, json!({"master_mute": true}));
        engine.render(&mut buf, 2);
        assert_eq!(tool_json(&server.inspect(Parameters(InspectArgs::what("status"))))["master_mute"], json!(true));

        let ain = tool_json(&server.patch(Parameters(PatchArgs {
            action: "add_node".into(),
            kind: Some("audio_in".into()),
            channels: Some("in_1".into()),
            ..Default::default()
        })));
        let ain_id = ain["id"].as_u64().unwrap() as NodeId;
        let ain_edit = tool_json(&server.patch(Parameters(PatchArgs {
            action: "set_audio_in".into(),
            node: Some(ain_id),
            channels: Some("stereo".into()),
            gain: Some(0.5),
            monitor: Some(true),
            ..Default::default()
        })));
        assert_eq!(ain_edit["channels"], json!("stereo"));

        assert_eq!(server.macros(Parameters(MacrosArgs { action: "set".into(), node: Some(1), ..Default::default() })).unwrap().is_error, Some(true));
        let doc = tool_json(&server.audio_doctor(Parameters(AudioDoctorArgs {})));
        assert!(doc.get("summary").is_some() && doc.get("checks").is_some(), "{doc}");
        let tmpl = tool_json(&server.manage_session(Parameters(ManageSessionArgs {
            action: "load_template".into(),
            name: Some("factory_piano".into()),
            ..Default::default()
        })));
        assert!(tmpl.get("loaded").is_some(), "{tmpl}");
    }

    fn spawn_test_engine(mut engine: GraphEngine) -> (Arc<std::sync::atomic::AtomicBool>, std::thread::JoinHandle<()>) {
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_bg = stop.clone();
        let handle = std::thread::spawn(move || {
            let mut buf = vec![0.0f32; 256 * 2];
            while !stop_bg.load(Ordering::Relaxed) {
                engine.render(&mut buf, 2);
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        (stop, handle)
    }

    #[test]
    fn listen_master_captures_live_audio_and_returns_wav_content_block() {
        let (server, engine) = local_server();
        let (stop, handle) = spawn_test_engine(engine);

        // Add & wire a fast metronome so Master Out renders audible audio with no external plugins.
        let added = tool_json(&server.patch(Parameters(PatchArgs {
            action: "add_node".into(),
            kind: Some("dsp".into()),
            dsp: Some("metronome".into()),
            name: Some("Click".into()),
            ..Default::default()
        })));
        let metro = added["id"].as_u64().unwrap() as NodeId;
        tool_json(&server.patch(Parameters(PatchArgs {
            action: "connect".into(),
            from_node: Some(metro),
            to_node: Some(3),
            kind: Some("audio".into()),
            ..Default::default()
        })));
        tool_json(&server.transport(Parameters(TransportArgs {
            action: "set_bpm".into(),
            bpm: Some(240.0),
            ..Default::default()
        })));
        tool_json(&server.transport(Parameters(TransportArgs {
            action: "set_node_playing".into(),
            node: Some(metro),
            playing: Some(true),
            ..Default::default()
        })));

        let res = server
            .handle_listen_master(ListenMasterArgs {
                seconds: Some(0.45),
                sample_rate: Some(24_000),
                ..Default::default()
            })
            .expect("listen_master ok");
        stop.store(true, Ordering::Relaxed);
        handle.join().unwrap();

        assert_ne!(res.is_error, Some(true), "{res:?}");
        assert_eq!(res.content.len(), 2, "text metadata + audio/wav block");
        let meta: Value = serde_json::from_str(res.content[0].as_text().unwrap().text.as_str()).unwrap();
        assert_eq!(meta["source"], json!("master"), "{meta}");
        assert_eq!(meta["silent"], json!(false), "{meta}");
        assert_eq!(meta["sample_rate"], json!(24_000));
        assert_eq!(meta["channels"], json!(2));
        let audio = res.content[1].as_audio().expect("AudioContent block");
        assert_eq!(audio.mime_type, "audio/wav");
        let wav = crate::master_tap::base64_decode(&audio.data).expect("valid base64 wav");
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 24_000);
        assert_eq!(u16::from_le_bytes(wav[22..24].try_into().unwrap()), 2);

        let bad_source = server
            .handle_listen_master(ListenMasterArgs {
                source: Some("invalid_src".into()),
                ..Default::default()
            })
            .expect("returns tool error result");
        assert_eq!(bad_source.is_error, Some(true), "{bad_source:?}");
    }

    #[test]
    fn listen_master_wait_for_signal_triggers_and_handles_timeout() {
        let (server, engine) = local_server();
        let (stop, handle) = spawn_test_engine(engine);

        // Silent timeout returns triggered=false, silent=true, and only text block.
        let timeout_res = server
            .handle_listen_master(ListenMasterArgs {
                seconds: Some(0.25),
                wait_for_signal: Some(true),
                wait_secs: Some(0.5),
                threshold_db: Some(-40.0),
                ..Default::default()
            })
            .expect("timeout result");
        assert_ne!(timeout_res.is_error, Some(true), "{timeout_res:?}");
        assert_eq!(timeout_res.content.len(), 1);
        let tmeta: Value = serde_json::from_str(timeout_res.content[0].as_text().unwrap().text.as_str()).unwrap();
        assert_eq!(tmeta["triggered"], json!(false));
        assert_eq!(tmeta["silent"], json!(true));

        // Add a metronome triggered after ~120 ms.
        let added = tool_json(&server.patch(Parameters(PatchArgs {
            action: "add_node".into(),
            kind: Some("dsp".into()),
            dsp: Some("metronome".into()),
            ..Default::default()
        })));
        let metro = added["id"].as_u64().unwrap() as NodeId;
        tool_json(&server.patch(Parameters(PatchArgs {
            action: "connect".into(),
            from_node: Some(metro),
            to_node: Some(3),
            kind: Some("audio".into()),
            ..Default::default()
        })));
        tool_json(&server.transport(Parameters(TransportArgs {
            action: "set_bpm".into(),
            bpm: Some(240.0),
            ..Default::default()
        })));
        let srv2 = server.clone();
        let trigger_thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(120));
            let _ = srv2.transport(Parameters(TransportArgs {
                action: "set_node_playing".into(),
                node: Some(metro),
                playing: Some(true),
                ..Default::default()
            }));
        });
        let trig_res = server
            .handle_listen_master(ListenMasterArgs {
                seconds: Some(0.35),
                wait_for_signal: Some(true),
                wait_secs: Some(1.5),
                threshold_db: Some(-45.0),
                ..Default::default()
            })
            .expect("triggered result");
        trigger_thread.join().unwrap();
        stop.store(true, Ordering::Relaxed);
        handle.join().unwrap();

        assert_eq!(trig_res.content.len(), 2, "{trig_res:?}");
        let meta: Value = serde_json::from_str(trig_res.content[0].as_text().unwrap().text.as_str()).unwrap();
        assert_eq!(meta["triggered"], json!(true), "{meta}");
        assert_eq!(meta["silent"], json!(false), "{meta}");
    }

    #[test]
    fn listen_master_mono_and_metrics_only_and_save_wav() {
        let (server, engine) = local_server();
        let (stop, handle) = spawn_test_engine(engine);

        let metrics_only = server
            .handle_listen_master(ListenMasterArgs {
                seconds: Some(0.25),
                channels: Some("mono".into()),
                include_audio: Some(false),
                save_wav: Some(true),
                ..Default::default()
            })
            .expect("metrics only");
        stop.store(true, Ordering::Relaxed);
        handle.join().unwrap();

        assert_eq!(metrics_only.content.len(), 1, "no audio block when include_audio=false");
        let meta: Value = serde_json::from_str(metrics_only.content[0].as_text().unwrap().text.as_str()).unwrap();
        assert_eq!(meta["channels"], json!(1));
        let path = meta["wav_path"].as_str().expect("wav_path set when save_wav=true");
        let bytes = std::fs::read(path).expect("saved wav exists");
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(u16::from_le_bytes(bytes[22..24].try_into().unwrap()), 1);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn play_note_chord_with_listen_secs_captures_audio_and_releases_notes() {
        let (server, engine) = local_server();
        let (stop, handle) = spawn_test_engine(engine);

        let res = server
            .handle_play_notes(PlayNotesArgs {
                action: "play_note".into(),
                notes: Some(vec![60, 64, 67, 64]),
                ms: Some(40),
                velocity: Some(0.75),
                listen_secs: Some(0.3),
                sample_rate: Some(24_000),
                channels: Some("stereo".into()),
                ..Default::default()
            })
            .expect("chord audition");
        // Wait for the NoteOff timer thread to fire cleanly.
        std::thread::sleep(Duration::from_millis(80));
        stop.store(true, Ordering::Relaxed);
        handle.join().unwrap();

        assert_ne!(res.is_error, Some(true), "{res:?}");
        assert_eq!(res.content.len(), 2);
        let meta: Value = serde_json::from_str(res.content[0].as_text().unwrap().text.as_str()).unwrap();
        assert_eq!(meta["played"]["notes"], json!([60, 64, 67]));
        assert_eq!(meta["played"]["ms"], json!(40));
        let audio = res.content[1].as_audio().expect("AudioContent block");
        let wav = crate::master_tap::base64_decode(&audio.data).expect("valid wav");
        assert_eq!(&wav[0..4], b"RIFF");
    }
}
