//! Persistent application configuration stored in `~/.config/kabelsalat/config.json` (#437).
//!
//! Keeps machine- and player-wide preferences outside `.ksalat` session files:
//! - [`ShowModeConfig`]: Show mode exit hold duration, clock format, notes &
//!   meter visibility, and start-in-Show-mode preference.
//! - [`ShowControlsConfig`]: Permanent MIDI CC / Note / Program Change bindings
//!   for Show actions (`NextPart`, `ShowMode`, `Panic`, …) and program-change
//!   song-selection devices, keyed by stable MIDI port name (`midi_port_key`).
//! - App startup & behavior preferences: `reopen_last_session`, `last_session`,
//!   `reopen_last_rig`, `last_rig`, `ui_scale`, `system_ime`, `plugin_sandbox`,
//!   and `midi_through`.
//!
//! Rule 37: every `load_*()` / `save_*()` helper is a no-op returning defaults
//! under `cfg(test)`, backed by `*_from` / `*_to` path helpers for isolated
//! unit tests.
//! Rule 183: process-wide runtime flags (`plugin_sandbox`, `midi_through`) are
//! thread-local in tests so parallel tests never leak into each other.

use std::path::Path;

pub mod libraries;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::show::{
    ShowAction, ShowControl, ShowControls, ShowMsg, MAX_PROGRAM_DEVICES, NO_SHOW_CONTROLS,
};

/// User home directory (`$HOME`, falling back to `.`).
pub fn home_dir() -> std::path::PathBuf {
    std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("."))
}

pub fn config_path() -> std::path::PathBuf {
    home_dir()
        .join(".config")
        .join("kabelsalat")
        .join("config.json")
}

/// A string field of config.json (None in tests — they never read the
/// user's config, rule 37).
pub fn load_config_str(field: &str) -> Option<String> {
    if cfg!(test) {
        return None;
    }
    std::fs::read_to_string(config_path())
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.get(field).and_then(|m| m.as_str()).map(str::to_string))
        .filter(|m| !m.is_empty())
}

/// Any JSON field of config.json (None in tests, rule 37).
pub fn load_config_value(field: &str) -> Option<Value> {
    if cfg!(test) {
        return None;
    }
    std::fs::read_to_string(config_path())
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|mut v| v.get_mut(field).map(Value::take))
}

/// Merge one JSON field into config.json (no-op in tests, rule 37).
pub fn save_config_value(field: &str, value: Value) -> std::io::Result<()> {
    if cfg!(test) {
        return Ok(());
    }
    save_config_values_to(&config_path(), &[(field, value)])
}

/// Merge key/value pairs into a config JSON file (mode 0600), preserving
/// unrelated fields.
pub(crate) fn save_config_values_to(path: &Path, pairs: &[(&str, Value)]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut v: Value = std::fs::read_to_string(path)
        .ok()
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
/// other fields.
pub fn save_config_field(field: &str, value: &str) -> std::io::Result<()> {
    if cfg!(test) {
        return Ok(());
    } // tests never touch the user's real config
    save_config_values_to(&config_path(), &[(field, json!(value))])
}

/// Remove one field from a config JSON file (mode 0600), preserving other fields.
pub fn remove_config_field_from(path: &Path, field: &str) -> std::io::Result<()> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Ok(());
    };
    let mut v: Value = serde_json::from_str(&raw)
        .ok()
        .filter(|v: &Value| v.is_object())
        .unwrap_or_else(|| json!({}));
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
    if cfg!(test) {
        return Ok(());
    }
    remove_config_field_from(&config_path(), field)
}

/// Load persisted count-in `(enabled, bars)` from `path` (defaults: `(false, 1)`).
pub fn load_count_in_from(path: &Path) -> (bool, u8) {
    let v: Option<Value> =
        std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok());
    let enabled =
        v.as_ref().and_then(|v| v.get("count_in_enabled")).and_then(Value::as_bool).unwrap_or(false);
    let bars = v
        .as_ref()
        .and_then(|v| v.get("count_in_bars"))
        .and_then(Value::as_u64)
        .map(|b| b.clamp(1, crate::transport::MAX_COUNT_IN_BARS as u64) as u8)
        .unwrap_or(1);
    (enabled, bars)
}

pub fn save_count_in_to(path: &Path, enabled: bool, bars: u8) -> std::io::Result<()> {
    let bars = bars.clamp(1, crate::transport::MAX_COUNT_IN_BARS);
    save_config_values_to(path, &[("count_in_enabled", json!(enabled)), ("count_in_bars", json!(bars))])
}

/// Persisted count-in `(enabled, bars)` in config.json (test-safe no-op under cfg(test)).
pub fn load_count_in() -> (bool, u8) {
    if cfg!(test) {
        return (false, 1);
    }
    load_count_in_from(&config_path())
}

pub fn save_count_in(enabled: bool, bars: u8) -> std::io::Result<()> {
    if cfg!(test) {
        return Ok(());
    }
    save_count_in_to(&config_path(), enabled, bars)
}

pub fn load_reduce_motion_from(path: &Path) -> bool {
    let v: Option<Value> =
        std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok());
    v.as_ref().and_then(|v| v.get("ui_reduce_motion")).and_then(Value::as_bool).unwrap_or(false)
}

pub fn save_reduce_motion_to(path: &Path, reduce: bool) -> std::io::Result<()> {
    save_config_values_to(path, &[("ui_reduce_motion", json!(reduce))])
}

/// Persisted `ui_reduce_motion` flag in config.json (default false, test-safe no-op under cfg(test)).
pub fn load_reduce_motion() -> bool {
    if cfg!(test) {
        return false;
    }
    load_reduce_motion_from(&config_path())
}

pub fn save_reduce_motion(reduce: bool) -> std::io::Result<()> {
    if cfg!(test) {
        return Ok(());
    }
    save_reduce_motion_to(&config_path(), reduce)
}

/// Persisted `session_autosave` flag in config.json (default on; off in
/// tests, which never write the user's sessions, rule 37).
pub fn load_session_autosave() -> bool {
    if cfg!(test) {
        return false;
    }
    std::fs::read_to_string(config_path())
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.get("session_autosave").and_then(Value::as_bool))
        .unwrap_or(true)
}

pub fn save_session_autosave(on: bool) -> std::io::Result<()> {
    if cfg!(test) {
        return Ok(());
    }
    save_config_values_to(&config_path(), &[("session_autosave", json!(on))])
}

/// Load persisted `audio_buffer_frames` from `path` (default `bridge::BUFFER_FRAMES`).
pub fn load_buffer_frames_from(path: &Path) -> u32 {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.get("audio_buffer_frames").and_then(Value::as_u64))
        .map(|n| n as u32)
        .filter(|&n| crate::bridge::valid_buffer_frames(n))
        .unwrap_or(crate::bridge::BUFFER_FRAMES)
}

pub fn save_buffer_frames_to(path: &Path, frames: u32) -> std::io::Result<()> {
    let frames = if crate::bridge::valid_buffer_frames(frames) {
        frames
    } else {
        crate::bridge::BUFFER_FRAMES
    };
    save_config_values_to(path, &[("audio_buffer_frames", json!(frames))])
}

/// Persisted `audio_buffer_frames` in config.json (default 256, test-safe under cfg(test), rule 37).
pub fn load_buffer_frames() -> u32 {
    if cfg!(test) {
        return crate::bridge::BUFFER_FRAMES;
    }
    load_buffer_frames_from(&config_path())
}

pub fn save_buffer_frames(frames: u32) -> std::io::Result<()> {
    if cfg!(test) {
        return Ok(());
    }
    save_buffer_frames_to(&config_path(), frames)
}

/// Load persisted `audio_backend` from `path` (default `Auto`).
pub fn load_audio_backend_from(path: &Path) -> crate::audio_backend::AudioBackendChoice {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.get("audio_backend").and_then(Value::as_str).map(str::to_string))
        .and_then(|s| crate::audio_backend::AudioBackendChoice::parse(&s))
        .unwrap_or_default()
}

pub fn save_audio_backend_to(
    path: &Path,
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
    if cfg!(test) {
        return Ok(());
    }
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
    if opacity.is_finite() {
        opacity.clamp(MIN_CABLE_OPACITY, MAX_CABLE_OPACITY)
    } else {
        DEFAULT_CABLE_OPACITY
    }
}

pub fn clamp_cable_tension(tension: f32) -> f32 {
    if tension.is_finite() {
        tension.clamp(MIN_CABLE_TENSION, MAX_CABLE_TENSION)
    } else {
        DEFAULT_CABLE_TENSION
    }
}

/// Load persisted `cable_opacity` from `path` (default `1.0`, clamped to `0.3..=1.0`).
pub fn load_cable_opacity_from(path: &Path) -> f32 {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.get("cable_opacity").and_then(Value::as_f64))
        .map(|v| clamp_cable_opacity(v as f32))
        .unwrap_or(DEFAULT_CABLE_OPACITY)
}

pub fn save_cable_opacity_to(path: &Path, opacity: f32) -> std::io::Result<()> {
    let clamped = (clamp_cable_opacity(opacity) * 100.0).round() / 100.0;
    save_config_values_to(path, &[("cable_opacity", json!(clamped))])
}

/// Persisted `cable_opacity` in config.json (default `1.0`, test-safe under cfg(test), rule 37).
pub fn load_cable_opacity() -> f32 {
    if cfg!(test) {
        return DEFAULT_CABLE_OPACITY;
    }
    load_cable_opacity_from(&config_path())
}

pub fn save_cable_opacity(opacity: f32) -> std::io::Result<()> {
    if cfg!(test) {
        return Ok(());
    }
    save_cable_opacity_to(&config_path(), opacity)
}

/// Load persisted `cable_tension` from `path` (default `0.5`, clamped to `0.0..=1.0`).
pub fn load_cable_tension_from(path: &Path) -> f32 {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.get("cable_tension").and_then(Value::as_f64))
        .map(|v| clamp_cable_tension(v as f32))
        .unwrap_or(DEFAULT_CABLE_TENSION)
}

pub fn save_cable_tension_to(path: &Path, tension: f32) -> std::io::Result<()> {
    let clamped = (clamp_cable_tension(tension) * 100.0).round() / 100.0;
    save_config_values_to(path, &[("cable_tension", json!(clamped))])
}

/// Persisted `cable_tension` in config.json (default `0.5`, test-safe under cfg(test), rule 37).
pub fn load_cable_tension() -> f32 {
    if cfg!(test) {
        return DEFAULT_CABLE_TENSION;
    }
    load_cable_tension_from(&config_path())
}

pub fn save_cable_tension(tension: f32) -> std::io::Result<()> {
    if cfg!(test) {
        return Ok(());
    }
    save_cable_tension_to(&config_path(), tension)
}

pub const SHOW_MODE_FIELD: &str = "show_mode";
pub const SHOW_CONTROLS_FIELD: &str = "show_controls";
pub const REOPEN_LAST_SESSION_FIELD: &str = "reopen_last_session";
pub const LAST_SESSION_FIELD: &str = "last_session";
pub const REOPEN_LAST_RIG_FIELD: &str = "reopen_last_rig";
pub const LAST_RIG_FIELD: &str = "last_rig";
pub const UI_SCALE_FIELD: &str = "ui_scale";
pub const SYSTEM_IME_FIELD: &str = "system_ime";
pub const PLUGIN_SANDBOX_FIELD: &str = "plugin_sandbox";
pub const MIDI_THROUGH_FIELD: &str = "midi_through";
pub const MIDI_INPUT_NAMES_FIELD: &str = "midi_input_names";
pub const MAX_MIDI_INPUT_NAME_LEN: usize = 48;

pub const LEAVE_HOLD_CHOICES: &[f32] = &[0.5, 1.0, 2.0, 3.0];
pub const DEFAULT_LEAVE_HOLD_SECS: f32 = 1.0;
pub const MIN_LEAVE_HOLD_SECS: f32 = 0.25;
pub const MAX_LEAVE_HOLD_SECS: f32 = 5.0;

pub const UI_SCALE_CHOICES: &[f32] = &[1.0, 1.25, 1.5, 1.6, 1.75, 2.0, 2.5];
pub const MIN_UI_SCALE: f32 = 1.0;
pub const MAX_UI_SCALE: f32 = 3.0;

/// Read a single JSON field from `path`.
pub(crate) fn load_config_value_from(path: &Path, field: &str) -> Option<Value> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|mut v| v.get_mut(field).map(Value::take))
}

/// Read a string field from `path` (empty strings count as `None`).
pub(crate) fn load_config_str_from(path: &Path, field: &str) -> Option<String> {
    load_config_value_from(path, field)
        .and_then(|v| v.as_str().map(str::to_string))
        .filter(|s| !s.trim().is_empty())
}

// ---------------------------------------------------------------------------
// Show mode preferences
// ---------------------------------------------------------------------------

/// Permanent preferences for the locked stage screen (`Settings → Show`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShowModeConfig {
    /// Seconds Esc must be held before releasing leaves Show mode (`0.25..=5.0`).
    pub leave_hold_secs: f32,
    /// Show the stage clock in 24-hour (`true`, e.g. `21:47`) or 12-hour format (`false`, `9:47 PM`).
    pub clock_24h: bool,
    /// Show the active song's notes / ChordPro chart panel in Show mode.
    pub show_notes: bool,
    /// Show per-rig meters below the Master meter in Show mode.
    pub show_rig_meters: bool,
    /// Open Show mode automatically when the app launches.
    pub start_in_show_mode: bool,
}

impl Default for ShowModeConfig {
    fn default() -> Self {
        Self {
            leave_hold_secs: DEFAULT_LEAVE_HOLD_SECS,
            clock_24h: true,
            show_notes: true,
            show_rig_meters: true,
            start_in_show_mode: false,
        }
    }
}

pub fn clamp_leave_hold_secs(secs: f32) -> f32 {
    if secs.is_finite() {
        (secs.clamp(MIN_LEAVE_HOLD_SECS, MAX_LEAVE_HOLD_SECS) * 100.0).round() / 100.0
    } else {
        DEFAULT_LEAVE_HOLD_SECS
    }
}

impl ShowModeConfig {
    pub fn normalized(mut self) -> Self {
        self.leave_hold_secs = clamp_leave_hold_secs(self.leave_hold_secs);
        self
    }

    pub fn from_json(v: &Value) -> Self {
        let mut cfg = Self::default();
        if let Some(obj) = v.as_object() {
            if let Some(secs) = obj.get("leave_hold_secs").and_then(Value::as_f64) {
                cfg.leave_hold_secs = secs as f32;
            }
            if let Some(b) = obj.get("clock_24h").and_then(Value::as_bool) {
                cfg.clock_24h = b;
            }
            if let Some(b) = obj.get("show_notes").and_then(Value::as_bool) {
                cfg.show_notes = b;
            }
            if let Some(b) = obj.get("show_rig_meters").and_then(Value::as_bool) {
                cfg.show_rig_meters = b;
            }
            if let Some(b) = obj.get("start_in_show_mode").and_then(Value::as_bool) {
                cfg.start_in_show_mode = b;
            }
        }
        cfg.normalized()
    }

    pub fn to_json(&self) -> Value {
        serde_json::to_value(self.normalized()).unwrap_or_else(|_| json!({}))
    }
}

pub fn load_show_mode_from(path: &Path) -> ShowModeConfig {
    load_config_value_from(path, SHOW_MODE_FIELD)
        .map(|v| ShowModeConfig::from_json(&v))
        .unwrap_or_default()
}

pub fn save_show_mode_to(path: &Path, cfg: &ShowModeConfig) -> std::io::Result<()> {
    save_config_values_to(path, &[(SHOW_MODE_FIELD, cfg.to_json())])
}

pub fn load_show_mode() -> ShowModeConfig {
    if cfg!(test) {
        return ShowModeConfig::default();
    }
    load_show_mode_from(&config_path())
}

pub fn save_show_mode(cfg: &ShowModeConfig) -> std::io::Result<()> {
    if cfg!(test) {
        return Ok(());
    }
    save_show_mode_to(&config_path(), cfg)
}

// ---------------------------------------------------------------------------
// Permanent show controls (port-keyed across restarts and sessions)
// ---------------------------------------------------------------------------

/// One permanent MIDI show-control binding stored in `config.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedShowControl {
    pub action: ShowAction,
    pub msg: ShowMsg,
    /// Stable hardware MIDI port name (`midi_port_key`); `None` matches any device
    /// unless [`Self::device_index`] is set in memory for an unnamed device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// In-memory index fallback when bound from an unnamed device index in
    /// headless mode or tests.
    #[serde(skip)]
    pub device_index: Option<u32>,
    /// Optional MIDI channel `0..=15`; `None` matches any channel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<u8>,
}

/// Permanent show-control bindings and program-change song-selection ports.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShowControlsConfig {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bindings: Vec<SavedShowControl>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub program_devices: Vec<String>,
    /// In-memory device indices for `SongOfProgram` when bound without a port name.
    #[serde(skip)]
    pub program_device_indices: Vec<u32>,
}

fn valid_show_msg(msg: ShowMsg) -> bool {
    match msg {
        ShowMsg::Cc(n) | ShowMsg::Note(n) | ShowMsg::Program(n) => n <= 127,
        ShowMsg::AnyProgram => false,
    }
}

fn devices_overlap(
    a_port: Option<&str>,
    a_idx: Option<u32>,
    b_port: Option<&str>,
    b_idx: Option<u32>,
) -> bool {
    match (a_port, a_idx, b_port, b_idx) {
        (None, None, _, _) | (_, _, None, None) => true,
        (Some(ap), _, Some(bp), _) => ap == bp,
        (None, Some(ai), None, Some(bi)) => ai == bi,
        _ => false,
    }
}

fn channels_overlap(a: Option<u8>, b: Option<u8>) -> bool {
    match (a, b) {
        (None, _) | (_, None) => true,
        (Some(ac), Some(bc)) => (ac & 0x0F) == (bc & 0x0F),
    }
}

fn table_rank(c: &ShowControl) -> (usize, Option<u32>) {
    let pos = ShowAction::ALL
        .iter()
        .position(|&a| a == c.action)
        .unwrap_or(ShowAction::ALL.len());
    (pos, c.device)
}

impl ShowControlsConfig {
    pub fn is_empty(&self) -> bool {
        self.bindings.is_empty()
            && self.program_devices.is_empty()
            && self.program_device_indices.is_empty()
    }

    pub fn binding_of(&self, action: ShowAction) -> Option<&SavedShowControl> {
        self.bindings.iter().find(|b| b.action == action)
    }

    /// Bind `action` to `msg` on `(device, channel)`. Displaces any other
    /// action whose binding overlaps on `(msg, device, channel)` and returns it.
    pub fn set_binding(
        &mut self,
        action: ShowAction,
        msg: ShowMsg,
        device: Option<String>,
        device_index: Option<u32>,
        channel: Option<u8>,
    ) -> Option<ShowAction> {
        if action == ShowAction::SongOfProgram || !valid_show_msg(msg) {
            return None;
        }
        let device = device.filter(|s| !s.trim().is_empty());
        let device_index = if device.is_some() { None } else { device_index };
        let channel = channel.map(|c| c & 0x0F);
        let overlaps = |b: &SavedShowControl| {
            b.msg == msg
                && devices_overlap(
                    b.device.as_deref(),
                    b.device_index,
                    device.as_deref(),
                    device_index,
                )
                && channels_overlap(b.channel, channel)
        };
        let displaced = self
            .bindings
            .iter()
            .find(|b| b.action != action && overlaps(b))
            .map(|b| b.action);
        self.bindings.retain(|b| b.action != action && !overlaps(b));
        self.bindings.push(SavedShowControl {
            action,
            msg,
            device,
            device_index,
            channel,
        });
        self.sort_bindings();
        displaced
    }

    pub fn clear_binding(&mut self, action: ShowAction) -> bool {
        let before = self.bindings.len();
        self.bindings.retain(|b| b.action != action);
        self.bindings.len() != before
    }

    pub fn program_selects_port(&self, port_key: &str) -> bool {
        self.program_devices.iter().any(|p| p == port_key)
    }

    pub fn program_selects_index(&self, d: u32) -> bool {
        self.program_device_indices.contains(&d)
    }

    pub fn set_program_port(&mut self, port_key: String, on: bool) {
        let port_key = port_key.trim().to_string();
        if port_key.is_empty() {
            return;
        }
        self.program_devices.retain(|p| p != &port_key);
        if on && self.total_program_count() < MAX_PROGRAM_DEVICES {
            self.program_devices.push(port_key);
        }
    }

    pub fn set_program_index(&mut self, d: u32, on: bool) {
        self.program_device_indices.retain(|&x| x != d);
        if on && self.total_program_count() < MAX_PROGRAM_DEVICES {
            self.program_device_indices.push(d);
        }
    }

    fn total_program_count(&self) -> usize {
        self.program_devices.len() + self.program_device_indices.len()
    }

    fn sort_bindings(&mut self) {
        self.bindings.sort_by_key(|b| {
            ShowAction::LEARNED
                .iter()
                .position(|&a| a == b.action)
                .unwrap_or(ShowAction::LEARNED.len())
        });
    }

    pub fn normalize(&mut self) {
        for b in &mut self.bindings {
            if b.device.as_deref().is_some_and(|s| s.trim().is_empty()) {
                b.device = None;
            }
            if b.device.is_some() {
                b.device_index = None;
            }
        }
        self.bindings.retain(|b| {
            b.action != ShowAction::SongOfProgram
                && valid_show_msg(b.msg)
                && b.channel.is_none_or(|c| c <= 15)
        });
        self.sort_bindings();
        let mut seen_actions = Vec::new();
        self.bindings.retain(|b| {
            if seen_actions.contains(&b.action) {
                false
            } else {
                seen_actions.push(b.action);
                true
            }
        });
        self.program_devices.retain(|p| !p.trim().is_empty());
        let mut seen_ports = Vec::new();
        self.program_devices.retain(|p| {
            if seen_ports.contains(p) {
                false
            } else {
                seen_ports.push(p.clone());
                true
            }
        });
        self.program_devices.truncate(MAX_PROGRAM_DEVICES);
        let mut seen_idx = Vec::new();
        self.program_device_indices.retain(|&d| {
            if seen_idx.contains(&d) {
                false
            } else {
                seen_idx.push(d);
                true
            }
        });
        let rem = MAX_PROGRAM_DEVICES.saturating_sub(self.program_devices.len());
        self.program_device_indices.truncate(rem);
    }

    /// Resolve permanent bindings against `hw_devices`. Bindings naming a port
    /// that is not currently listed in `hw_devices` are skipped so an unplugged
    /// device never broadens to match another controller.
    pub fn resolve(
        &self,
        hw_devices: &[String],
        port_key_fn: impl for<'a> Fn(&'a str) -> &'a str,
    ) -> Vec<ShowControl> {
        let mut out = Vec::new();
        for b in &self.bindings {
            if b.action == ShowAction::SongOfProgram || !valid_show_msg(b.msg) {
                continue;
            }
            let device = match &b.device {
                Some(port) => {
                    match hw_devices.iter().position(|raw| port_key_fn(raw) == port) {
                        Some(idx) => Some(idx as u32),
                        None => continue, // offline port stays inactive until plugged in
                    }
                }
                None => b.device_index,
            };
            out.push(ShowControl {
                device,
                channel: b.channel.map(|c| c & 0x0F),
                msg: b.msg,
                action: b.action,
            });
        }
        for port in &self.program_devices {
            if let Some(idx) = hw_devices.iter().position(|raw| port_key_fn(raw) == port) {
                out.push(ShowControl {
                    device: Some(idx as u32),
                    channel: None,
                    msg: ShowMsg::AnyProgram,
                    action: ShowAction::SongOfProgram,
                });
            }
        }
        for &idx in &self.program_device_indices {
            out.push(ShowControl {
                device: Some(idx),
                channel: None,
                msg: ShowMsg::AnyProgram,
                action: ShowAction::SongOfProgram,
            });
        }
        out.sort_by_key(table_rank);
        let mut seen = Vec::new();
        out.retain(|c| {
            let key = if c.action == ShowAction::SongOfProgram {
                (c.action, c.device)
            } else {
                (c.action, None)
            };
            if seen.contains(&key) {
                false
            } else {
                seen.push(key);
                true
            }
        });
        out
    }

    /// Merge global permanent show controls with per-session overrides (`session_controls`),
    /// producing the fixed-size engine table. Session overrides replace global bindings
    /// for the same action (and displace colliding messages), and union program devices.
    pub fn merge_with_session(
        &self,
        session_controls: &[ShowControl],
        hw_devices: &[String],
        port_key_fn: impl for<'a> Fn(&'a str) -> &'a str,
    ) -> ShowControls {
        let mut merged = self.resolve(hw_devices, port_key_fn);
        for &sc in session_controls {
            if sc.action == ShowAction::SongOfProgram {
                if sc.device.is_some()
                    && !merged
                        .iter()
                        .any(|c| c.action == ShowAction::SongOfProgram && c.device == sc.device)
                {
                    merged.push(ShowControl {
                        msg: ShowMsg::AnyProgram,
                        channel: None,
                        ..sc
                    });
                }
                continue;
            }
            if sc.msg == ShowMsg::AnyProgram {
                continue;
            }
            let overlaps = |c: &ShowControl| {
                c.action != ShowAction::SongOfProgram
                    && c.msg == sc.msg
                    && (c.device.is_none() || sc.device.is_none() || c.device == sc.device)
                    && channels_overlap(c.channel, sc.channel)
            };
            merged.retain(|c| c.action == ShowAction::SongOfProgram || (c.action != sc.action && !overlaps(c)));
            merged.push(sc);
        }
        merged.sort_by_key(table_rank);
        let mut prog_count = 0usize;
        merged.retain(|c| {
            if c.action == ShowAction::SongOfProgram {
                prog_count += 1;
                prog_count <= MAX_PROGRAM_DEVICES
            } else {
                true
            }
        });
        let mut table = NO_SHOW_CONTROLS;
        for (slot, c) in table.iter_mut().zip(merged) {
            *slot = Some(c);
        }
        table
    }

    pub fn from_json(v: &Value) -> Self {
        let mut cfg = Self::default();
        if let Some(list) = v.get("bindings").and_then(Value::as_array) {
            for item in list {
                if let Ok(b) = serde_json::from_value::<SavedShowControl>(item.clone()) {
                    cfg.bindings.push(b);
                }
            }
        }
        if let Some(list) = v.get("program_devices").and_then(Value::as_array) {
            for item in list {
                if let Some(p) = item.as_str() {
                    cfg.program_devices.push(p.to_string());
                }
            }
        }
        cfg.normalize();
        cfg
    }

    pub fn to_json(&self) -> Value {
        let mut copy = self.clone();
        copy.normalize();
        serde_json::to_value(copy).unwrap_or_else(|_| json!({}))
    }
}

pub fn load_show_controls_from(path: &Path) -> ShowControlsConfig {
    load_config_value_from(path, SHOW_CONTROLS_FIELD)
        .map(|v| ShowControlsConfig::from_json(&v))
        .unwrap_or_default()
}

pub fn save_show_controls_to(path: &Path, cfg: &ShowControlsConfig) -> std::io::Result<()> {
    save_config_values_to(path, &[(SHOW_CONTROLS_FIELD, cfg.to_json())])
}

pub fn load_show_controls() -> ShowControlsConfig {
    if cfg!(test) {
        return ShowControlsConfig::default();
    }
    load_show_controls_from(&config_path())
}

pub fn save_show_controls(cfg: &ShowControlsConfig) -> std::io::Result<()> {
    if cfg!(test) {
        return Ok(());
    }
    save_show_controls_to(&config_path(), cfg)
}

// ---------------------------------------------------------------------------
// Additional permanent app options
// ---------------------------------------------------------------------------

pub fn load_reopen_last_session_from(path: &Path) -> bool {
    load_config_value_from(path, REOPEN_LAST_SESSION_FIELD)
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

pub fn save_reopen_last_session_to(path: &Path, on: bool) -> std::io::Result<()> {
    save_config_values_to(path, &[(REOPEN_LAST_SESSION_FIELD, json!(on))])
}

pub fn load_reopen_last_session() -> bool {
    if cfg!(test) {
        return false;
    }
    load_reopen_last_session_from(&config_path())
}

pub fn save_reopen_last_session(on: bool) -> std::io::Result<()> {
    if cfg!(test) {
        return Ok(());
    }
    save_reopen_last_session_to(&config_path(), on)
}

pub fn load_last_session_from(path: &Path) -> Option<String> {
    load_config_str_from(path, LAST_SESSION_FIELD)
}

pub fn save_last_session_to(path: &Path, name: Option<&str>) -> std::io::Result<()> {
    let val = name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| json!(s))
        .unwrap_or(Value::Null);
    save_config_values_to(path, &[(LAST_SESSION_FIELD, val)])
}

pub fn load_last_session() -> Option<String> {
    if cfg!(test) {
        return None;
    }
    load_last_session_from(&config_path())
}

pub fn save_last_session(name: Option<&str>) -> std::io::Result<()> {
    if cfg!(test) {
        return Ok(());
    }
    save_last_session_to(&config_path(), name)
}

pub fn load_reopen_last_rig_from(path: &Path) -> bool {
    load_config_value_from(path, REOPEN_LAST_RIG_FIELD)
        .and_then(|v| v.as_bool())
        .unwrap_or(true)
}

pub fn save_reopen_last_rig_to(path: &Path, on: bool) -> std::io::Result<()> {
    save_config_values_to(path, &[(REOPEN_LAST_RIG_FIELD, json!(on))])
}

pub fn load_reopen_last_rig() -> bool {
    if cfg!(test) {
        return true;
    }
    load_reopen_last_rig_from(&config_path())
}

pub fn save_reopen_last_rig(on: bool) -> std::io::Result<()> {
    if cfg!(test) {
        return Ok(());
    }
    save_reopen_last_rig_to(&config_path(), on)
}

pub fn load_last_rig_from(path: &Path) -> Option<String> {
    load_config_str_from(path, LAST_RIG_FIELD)
}

pub fn save_last_rig_to(path: &Path, name: Option<&str>) -> std::io::Result<()> {
    let val = name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| json!(s))
        .unwrap_or(Value::Null);
    save_config_values_to(path, &[(LAST_RIG_FIELD, val)])
}

pub fn load_last_rig() -> Option<String> {
    if cfg!(test) {
        return None;
    }
    load_last_rig_from(&config_path())
}

pub fn save_last_rig(name: Option<&str>) -> std::io::Result<()> {
    if cfg!(test) {
        return Ok(());
    }
    save_last_rig_to(&config_path(), name)
}

pub fn valid_ui_scale(scale: f32) -> bool {
    scale.is_finite() && (MIN_UI_SCALE..=MAX_UI_SCALE).contains(&scale)
}

pub fn normalize_ui_scale(scale: Option<f32>) -> Option<f32> {
    scale
        .filter(|&s| valid_ui_scale(s))
        .map(|s| (s * 100.0).round() / 100.0)
}

pub fn load_ui_scale_from(path: &Path) -> Option<f32> {
    load_config_value_from(path, UI_SCALE_FIELD)
        .and_then(|v| v.as_f64())
        .map(|s| s as f32)
        .filter(|&s| valid_ui_scale(s))
        .map(|s| (s * 100.0).round() / 100.0)
}

pub fn save_ui_scale_to(path: &Path, scale: Option<f32>) -> std::io::Result<()> {
    let val = normalize_ui_scale(scale).map(|s| json!(s)).unwrap_or(Value::Null);
    save_config_values_to(path, &[(UI_SCALE_FIELD, val)])
}

pub fn load_ui_scale() -> Option<f32> {
    if cfg!(test) {
        return None;
    }
    load_ui_scale_from(&config_path())
}

pub fn save_ui_scale(scale: Option<f32>) -> std::io::Result<()> {
    if cfg!(test) {
        return Ok(());
    }
    save_ui_scale_to(&config_path(), scale)
}

pub fn load_system_ime_from(path: &Path) -> bool {
    load_config_value_from(path, SYSTEM_IME_FIELD)
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

pub fn save_system_ime_to(path: &Path, on: bool) -> std::io::Result<()> {
    save_config_values_to(path, &[(SYSTEM_IME_FIELD, json!(on))])
}

pub fn load_system_ime() -> bool {
    if cfg!(test) {
        return false;
    }
    load_system_ime_from(&config_path())
}

pub fn save_system_ime(on: bool) -> std::io::Result<()> {
    if cfg!(test) {
        return Ok(());
    }
    save_system_ime_to(&config_path(), on)
}

// ---------------------------------------------------------------------------
// Process-wide flags (with rule 183 per-thread isolation under cfg(test))
// ---------------------------------------------------------------------------

#[cfg(not(test))]
static PLUGIN_SANDBOX: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

#[cfg(not(test))]
static MIDI_THROUGH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
thread_local! {
    static PLUGIN_SANDBOX_TL: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
    static MIDI_THROUGH_TL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub fn load_plugin_sandbox_from(path: &Path) -> bool {
    load_config_value_from(path, PLUGIN_SANDBOX_FIELD)
        .and_then(|v| v.as_bool())
        .unwrap_or(true)
}

pub fn save_plugin_sandbox_to(path: &Path, on: bool) -> std::io::Result<()> {
    save_config_values_to(path, &[(PLUGIN_SANDBOX_FIELD, json!(on))])
}

pub fn plugin_sandbox() -> bool {
    #[cfg(not(test))]
    {
        PLUGIN_SANDBOX.load(std::sync::atomic::Ordering::Relaxed)
    }
    #[cfg(test)]
    {
        PLUGIN_SANDBOX_TL.with(|c| c.get())
    }
}

pub fn set_plugin_sandbox(on: bool) {
    #[cfg(not(test))]
    {
        PLUGIN_SANDBOX.store(on, std::sync::atomic::Ordering::Relaxed);
    }
    #[cfg(test)]
    {
        PLUGIN_SANDBOX_TL.with(|c| c.set(on));
    }
}

pub fn save_plugin_sandbox(on: bool) -> std::io::Result<()> {
    set_plugin_sandbox(on);
    if cfg!(test) {
        return Ok(());
    }
    save_plugin_sandbox_to(&config_path(), on)
}

pub fn load_midi_through_from(path: &Path) -> bool {
    load_config_value_from(path, MIDI_THROUGH_FIELD)
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

pub fn save_midi_through_to(path: &Path, on: bool) -> std::io::Result<()> {
    save_config_values_to(path, &[(MIDI_THROUGH_FIELD, json!(on))])
}

pub fn midi_through() -> bool {
    #[cfg(not(test))]
    {
        MIDI_THROUGH.load(std::sync::atomic::Ordering::Relaxed)
    }
    #[cfg(test)]
    {
        MIDI_THROUGH_TL.with(|c| c.get())
    }
}

pub fn set_midi_through(on: bool) {
    #[cfg(not(test))]
    {
        MIDI_THROUGH.store(on, std::sync::atomic::Ordering::Relaxed);
    }
    #[cfg(test)]
    {
        MIDI_THROUGH_TL.with(|c| c.set(on));
    }
}

pub fn save_midi_through(on: bool) -> std::io::Result<()> {
    set_midi_through(on);
    if cfg!(test) {
        return Ok(());
    }
    save_midi_through_to(&config_path(), on)
}

// ---------------------------------------------------------------------------
// Persistent per-port MIDI input names (keyed by individual stable port key)
// ---------------------------------------------------------------------------

/// Clean a custom MIDI input port name: replace control characters with spaces,
/// trim whitespace, and clamp to [`MAX_MIDI_INPUT_NAME_LEN`] characters.
/// Returns `None` when empty so empty strings clear an alias.
pub fn normalize_midi_input_name(name: &str) -> Option<String> {
    let cleaned: String = name
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    let limited: String = trimmed.chars().take(MAX_MIDI_INPUT_NAME_LEN).collect();
    let final_name = limited.trim();
    (!final_name.is_empty()).then(|| final_name.to_string())
}

/// Normalize a map of individual MIDI input port aliases, stripping trailing
/// ALSA `client:port` numbers from keys and dropping empty keys or aliases.
pub fn normalize_midi_input_names(
    raw: std::collections::BTreeMap<String, String>,
) -> std::collections::BTreeMap<String, String> {
    let mut out = std::collections::BTreeMap::new();
    for (raw_key, raw_name) in raw {
        let key = crate::clocksend::midi_port_key(raw_key.trim()).trim();
        if key.is_empty() {
            continue;
        }
        if let Some(name) = normalize_midi_input_name(&raw_name) {
            out.insert(key.to_string(), name);
        }
    }
    out
}

/// Validate and apply a JSON object patch onto `target` (`midi_input_names`).
/// String values set/normalize aliases (empty string clears); `null` clears.
/// Validation runs completely before mutating `target`. Returns sorted changed keys.
pub fn apply_midi_input_names_patch(
    target: &mut std::collections::BTreeMap<String, String>,
    patch: &serde_json::Map<String, Value>,
) -> Result<Vec<String>, String> {
    let mut updates: Vec<(String, Option<String>)> = Vec::with_capacity(patch.len());
    for (raw_key, val) in patch {
        let key = crate::clocksend::midi_port_key(raw_key.trim()).trim();
        if key.is_empty() {
            return Err("midi_input_names keys must be non-empty MIDI port keys".into());
        }
        let next = match val {
            Value::Null => None,
            Value::String(s) => normalize_midi_input_name(s),
            _ => {
                return Err(format!(
                    "midi_input_names['{raw_key}'] must be a string or null"
                ));
            }
        };
        updates.push((key.to_string(), next));
    }
    let mut changed = Vec::new();
    for (key, next) in updates {
        let prev = target.get(&key).cloned();
        if prev != next {
            match next {
                Some(name) => {
                    target.insert(key.clone(), name);
                }
                None => {
                    target.remove(&key);
                }
            }
            changed.push(key);
        } else if next.is_none() {
            target.remove(&key);
        }
    }
    changed.sort();
    changed.dedup();
    Ok(changed)
}

/// Load persisted per-port MIDI input aliases from `path`. Malformed entries
/// are ignored individually so a single bad value never drops the whole map.
pub fn load_midi_input_names_from(path: &Path) -> std::collections::BTreeMap<String, String> {
    let mut raw = std::collections::BTreeMap::new();
    if let Some(Value::Object(obj)) = load_config_value_from(path, MIDI_INPUT_NAMES_FIELD) {
        for (k, v) in obj {
            if let Some(s) = v.as_str() {
                raw.insert(k, s.to_string());
            }
        }
    }
    normalize_midi_input_names(raw)
}

/// Persist normalized per-port MIDI input aliases to `path`, preserving unrelated fields.
pub fn save_midi_input_names_to(
    path: &Path,
    names: &std::collections::BTreeMap<String, String>,
) -> std::io::Result<()> {
    let clean = normalize_midi_input_names(names.clone());
    save_config_values_to(path, &[(MIDI_INPUT_NAMES_FIELD, json!(clean))])
}

/// Persisted per-port MIDI input aliases in config.json (empty under `cfg(test)`, rule 37).
pub fn load_midi_input_names() -> std::collections::BTreeMap<String, String> {
    if cfg!(test) {
        return std::collections::BTreeMap::new();
    }
    load_midi_input_names_from(&config_path())
}

/// Save per-port MIDI input aliases to config.json (no-op under `cfg(test)`, rule 37).
pub fn save_midi_input_names(
    names: &std::collections::BTreeMap<String, String>,
) -> std::io::Result<()> {
    if cfg!(test) {
        return Ok(());
    }
    save_midi_input_names_to(&config_path(), names)
}

/// Read process-wide config flags once at startup (no-op under `cfg(test)`, rule 37).
pub fn init() {
    if cfg!(test) {
        return;
    }
    let path = config_path();
    set_plugin_sandbox(load_plugin_sandbox_from(&path));
    set_midi_through(load_midi_through_from(&path));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct ScratchDir(PathBuf);

    impl ScratchDir {
        fn new(tag: &str) -> Self {
            static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "ksalat-config-{tag}-{}-{n}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn port_key(raw: &str) -> &str {
        crate::clocksend::midi_port_key(raw)
    }

    #[test]
    fn show_mode_and_scalar_prefs_round_trip_and_preserve_unrelated_fields() {
        let dir = ScratchDir::new("roundtrip");
        let path = dir.0.join("config.json");
        std::fs::write(
            &path,
            r#"{"openrouter_api_key": "sk-or-secret", "audio_buffer_frames": 128}"#,
        )
        .unwrap();

        let show_mode = ShowModeConfig {
            leave_hold_secs: 2.5,
            clock_24h: false,
            show_notes: false,
            show_rig_meters: false,
            start_in_show_mode: true,
        };
        // Defaults when config.json does not exist yet.
        assert!(load_reopen_last_rig_from(&path));
        assert_eq!(load_last_rig_from(&path), None);

        save_show_mode_to(&path, &show_mode).unwrap();
        save_reopen_last_session_to(&path, true).unwrap();
        save_last_session_to(&path, Some("Friday Gig")).unwrap();
        save_reopen_last_rig_to(&path, false).unwrap();
        save_last_rig_to(&path, Some("Lead Synth")).unwrap();
        save_ui_scale_to(&path, Some(1.75)).unwrap();
        save_system_ime_to(&path, true).unwrap();
        save_plugin_sandbox_to(&path, false).unwrap();
        save_midi_through_to(&path, true).unwrap();

        assert_eq!(load_show_mode_from(&path), show_mode);
        assert!(load_reopen_last_session_from(&path));
        assert_eq!(load_last_session_from(&path).as_deref(), Some("Friday Gig"));
        assert!(!load_reopen_last_rig_from(&path));
        assert_eq!(load_last_rig_from(&path).as_deref(), Some("Lead Synth"));
        save_last_rig_to(&path, None).unwrap();
        assert_eq!(load_last_rig_from(&path), None);
        assert_eq!(load_ui_scale_from(&path), Some(1.75));
        assert!(load_system_ime_from(&path));
        assert!(!load_plugin_sandbox_from(&path));
        assert!(load_midi_through_from(&path));

        // Saving null for ui_scale restores Auto (None), and unrelated keys remain.
        save_ui_scale_to(&path, None).unwrap();
        assert_eq!(load_ui_scale_from(&path), None);
        let raw: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(raw["openrouter_api_key"], "sk-or-secret");
        assert_eq!(raw["audio_buffer_frames"], 128);
    }

    #[test]
    fn broken_and_out_of_range_config_values_fall_back_safely() {
        let dir = ScratchDir::new("broken");
        let path = dir.0.join("config.json");
        std::fs::write(
            &path,
            r#"{
                "show_mode": {
                    "leave_hold_secs": 99.0,
                    "clock_24h": "yes",
                    "show_notes": false
                },
                "show_controls": {
                    "bindings": [
                        {"action": "next_part", "msg": {"cc": 200}, "device": "Bad"},
                        {"action": "song_of_program", "msg": "any_program"},
                        {"action": "panic", "msg": {"note": 36}, "channel": 25},
                        {"action": "show_mode", "msg": {"cc": 80}, "device": "FCB1010:FCB1010 MIDI 1", "channel": 2},
                        {"action": "show_mode", "msg": {"cc": 81}, "device": "Duplicate"}
                    ],
                    "program_devices": ["", "FCB1010:FCB1010 MIDI 1", "FCB1010:FCB1010 MIDI 1"]
                },
                "ui_scale": 9.5
            }"#,
        )
        .unwrap();

        let sm = load_show_mode_from(&path);
        assert_eq!(sm.leave_hold_secs, MAX_LEAVE_HOLD_SECS);
        assert!(sm.clock_24h);
        assert!(!sm.show_notes);
        assert_eq!(load_ui_scale_from(&path), None);

        let sc = load_show_controls_from(&path);
        assert_eq!(sc.bindings.len(), 1);
        assert_eq!(sc.bindings[0].action, ShowAction::ShowMode);
        assert_eq!(sc.bindings[0].msg, ShowMsg::Cc(80));
        assert_eq!(sc.bindings[0].channel, Some(2));
        assert_eq!(sc.program_devices, vec!["FCB1010:FCB1010 MIDI 1"]);
    }

    #[test]
    fn show_controls_resolve_by_port_name_skip_offline_and_merge_session_overrides() {
        let dir = ScratchDir::new("controls");
        let path = dir.0.join("config.json");

        let mut cfg = ShowControlsConfig::default();
        assert_eq!(
            cfg.set_binding(
                ShowAction::NextPart,
                ShowMsg::Cc(80),
                Some("FCB1010:FCB1010 MIDI 1".into()),
                None,
                Some(1),
            ),
            None
        );
        // Same CC on a different device does NOT displace NextPart.
        assert_eq!(
            cfg.set_binding(
                ShowAction::ShowMode,
                ShowMsg::Cc(80),
                Some("Launchkey:Launchkey MIDI 1".into()),
                None,
                None,
            ),
            None
        );
        // Same CC on Any device overlaps and displaces both? Test displacement on same port+channel.
        assert_eq!(
            cfg.set_binding(
                ShowAction::PrevPart,
                ShowMsg::Cc(80),
                Some("FCB1010:FCB1010 MIDI 1".into()),
                None,
                None, // any channel overlaps channel 1
            ),
            Some(ShowAction::NextPart)
        );
        // Re-bind NextPart cleanly to CC 81 on FCB1010.
        cfg.set_binding(
            ShowAction::NextPart,
            ShowMsg::Cc(81),
            Some("FCB1010:FCB1010 MIDI 1".into()),
            None,
            None,
        );
        cfg.set_binding(ShowAction::Panic, ShowMsg::Note(36), None, None, None);
        cfg.set_program_port("FCB1010:FCB1010 MIDI 1".into(), true);

        save_show_controls_to(&path, &cfg).unwrap();
        let reloaded = load_show_controls_from(&path);
        assert_eq!(reloaded, cfg);

        // Scan order 1: Launchkey is 0, FCB1010 is 1 (ALSA client numbers stripped).
        let hw1 = vec![
            "Launchkey:Launchkey MIDI 1 24:0".to_string(),
            "FCB1010:FCB1010 MIDI 1 32:0".to_string(),
        ];
        let table1 = reloaded.merge_with_session(&[], &hw1, port_key);
        let items1: Vec<ShowControl> = table1.into_iter().flatten().collect();
        assert!(items1.contains(&ShowControl {
            device: Some(1),
            channel: None,
            msg: ShowMsg::Cc(81),
            action: ShowAction::NextPart,
        }));
        assert!(items1.contains(&ShowControl {
            device: Some(0),
            channel: None,
            msg: ShowMsg::Cc(80),
            action: ShowAction::ShowMode,
        }));
        assert!(items1.contains(&ShowControl {
            device: None,
            channel: None,
            msg: ShowMsg::Note(36),
            action: ShowAction::Panic,
        }));
        assert!(items1.contains(&ShowControl {
            device: Some(1),
            channel: None,
            msg: ShowMsg::AnyProgram,
            action: ShowAction::SongOfProgram,
        }));

        // Scan order 2: FCB1010 is unplugged — its bindings stay inactive (never broaden to device 0 or None).
        let hw2 = vec!["Launchkey:Launchkey MIDI 1 28:0".to_string()];
        let table2 = reloaded.merge_with_session(&[], &hw2, port_key);
        let items2: Vec<ShowControl> = table2.into_iter().flatten().collect();
        assert!(!items2.iter().any(|c| c.action == ShowAction::NextPart));
        assert!(!items2.iter().any(|c| c.action == ShowAction::SongOfProgram));
        assert!(items2.iter().any(|c| c.action == ShowAction::ShowMode && c.device == Some(0)));
        assert!(items2.iter().any(|c| c.action == ShowAction::Panic && c.device.is_none()));

        // Session override replaces global Panic and unions program devices.
        let session_override = [
            ShowControl {
                device: Some(0),
                channel: None,
                msg: ShowMsg::Note(48),
                action: ShowAction::Panic,
            },
            ShowControl {
                device: Some(0),
                channel: None,
                msg: ShowMsg::AnyProgram,
                action: ShowAction::SongOfProgram,
            },
        ];
        let table3 = reloaded.merge_with_session(&session_override, &hw1, port_key);
        let items3: Vec<ShowControl> = table3.into_iter().flatten().collect();
        let panic = items3.iter().find(|c| c.action == ShowAction::Panic).unwrap();
        assert_eq!((panic.device, panic.msg), (Some(0), ShowMsg::Note(48)));
        assert_eq!(
            items3.iter().filter(|c| c.action == ShowAction::SongOfProgram).count(),
            2
        );
    }

    #[test]
    fn runtime_flags_are_isolated_per_test_thread() {
        set_plugin_sandbox(false);
        set_midi_through(true);
        assert!(!plugin_sandbox());
        assert!(midi_through());
        let (other_sb, other_mt) = std::thread::spawn(|| (plugin_sandbox(), midi_through()))
            .join()
            .unwrap();
        assert!(other_sb);
        assert!(!other_mt);
    }

    #[test]
    fn count_in_persists_in_config_json_preserving_other_fields() {
        let dir = ScratchDir::new("count-in");
        let p = dir.0.join("config.json");
        std::fs::write(&p, r#"{"other_field":"keep-me"}"#).unwrap();

        assert_eq!(load_count_in_from(&p), (false, 1));
        save_count_in_to(&p, true, 2).unwrap();
        assert_eq!(load_count_in_from(&p), (true, 2));
        let raw: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(raw["other_field"], json!("keep-me"));

        save_count_in_to(&p, false, 9).unwrap();
        assert_eq!(load_count_in_from(&p), (false, crate::transport::MAX_COUNT_IN_BARS));
    }

    #[test]
    fn reduce_motion_persists_in_config_json_preserving_other_fields() {
        let dir = ScratchDir::new("reduce-motion");
        let p = dir.0.join("config.json");
        std::fs::write(&p, r#"{"other_field":"keep-me"}"#).unwrap();

        assert!(!load_reduce_motion_from(&p));
        save_reduce_motion_to(&p, true).unwrap();
        assert!(load_reduce_motion_from(&p));
        let raw: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(raw["other_field"], json!("keep-me"));
        assert_eq!(raw["ui_reduce_motion"], json!(true));
    }

    #[test]
    fn remove_config_field_removes_only_target_and_preserves_mode() {
        let dir = ScratchDir::new("rm-field");
        let p = dir.0.join("config.json");
        std::fs::write(&p, r#"{"target_field":"gone","kept_field":"stay"}"#).unwrap();

        remove_config_field_from(&p, "target_field").unwrap();
        let raw: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert!(raw.get("target_field").is_none());
        assert_eq!(raw["kept_field"], json!("stay"));
    }

    #[test]
    fn buffer_frames_persists_to_config_and_rejects_invalid_values() {
        let dir = ScratchDir::new("buffer-frames");
        let p = dir.0.join("config.json");

        assert_eq!(load_buffer_frames_from(&p), crate::bridge::BUFFER_FRAMES);
        save_buffer_frames_to(&p, 512).unwrap();
        assert_eq!(load_buffer_frames_from(&p), 512);
        save_buffer_frames_to(&p, 128).unwrap();
        assert_eq!(load_buffer_frames_from(&p), 128);
        // Invalid config values fall back to default.
        std::fs::write(&p, r#"{"audio_buffer_frames": 300}"#).unwrap();
        assert_eq!(load_buffer_frames_from(&p), crate::bridge::BUFFER_FRAMES);
    }

    #[test]
    fn audio_backend_persists_to_config_and_rejects_invalid_values() {
        use crate::audio_backend::AudioBackendChoice;
        let dir = ScratchDir::new("audio-backend");
        let p = dir.0.join("config.json");

        assert_eq!(load_audio_backend_from(&p), AudioBackendChoice::Auto);
        for c in [
            AudioBackendChoice::PipeWire,
            AudioBackendChoice::Jack,
            AudioBackendChoice::Alsa,
            AudioBackendChoice::Auto,
        ] {
            save_audio_backend_to(&p, c).unwrap();
            assert_eq!(load_audio_backend_from(&p), c);
        }
        std::fs::write(&p, r#"{"audio_backend": "oss"}"#).unwrap();
        assert_eq!(load_audio_backend_from(&p), AudioBackendChoice::Auto);
    }

    #[test]
    fn cable_opacity_and_tension_persist_and_clamp_in_config() {
        let dir = ScratchDir::new("cable-cfg");
        let p = dir.0.join("config.json");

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
    }

    #[test]
    fn midi_input_names_persist_per_port_normalize_and_preserve_unrelated_fields() {
        let dir = ScratchDir::new("midi-input-names");
        let p = dir.0.join("config.json");
        std::fs::write(&p, r#"{"openrouter_api_key": "keep-secret"}"#).unwrap();

        let port1_raw = "ESI MIDIMATE eX:ESI MIDIMATE eX MIDI 1 24:0";
        let port2_raw = "ESI MIDIMATE eX:ESI MIDIMATE eX MIDI 2 24:1";
        let port1_key = "ESI MIDIMATE eX:ESI MIDIMATE eX MIDI 1";
        let port2_key = "ESI MIDIMATE eX:ESI MIDIMATE eX MIDI 2";

        let mut names = std::collections::BTreeMap::new();
        names.insert(port1_raw.into(), "  Nord\nklavier  ".into());
        names.insert(port2_raw.into(), "Yamaha N100".into());
        names.insert("   ".into(), "Dropped Empty Key".into());
        names.insert("EmptyAlias:Port 1 12:0".into(), "   \t\n  ".into());
        names.insert("Long:Port 1".into(), "A".repeat(80));
        save_midi_input_names_to(&p, &names).unwrap();

        let loaded = load_midi_input_names_from(&p);
        assert_eq!(loaded.get(port1_key).map(String::as_str), Some("Nord klavier"));
        assert_eq!(loaded.get(port2_key).map(String::as_str), Some("Yamaha N100"));
        assert_eq!(loaded.get("Long:Port 1").map(String::len), Some(MAX_MIDI_INPUT_NAME_LEN));
        assert_eq!(loaded.len(), 3, "empty key and empty alias dropped");

        let raw: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(raw["openrouter_api_key"], "keep-secret");
        assert!(raw[MIDI_INPUT_NAMES_FIELD].get(port1_key).is_some());
        assert!(raw[MIDI_INPUT_NAMES_FIELD].get(port2_key).is_some());

        // Malformed non-string entries are ignored on load without losing valid aliases.
        std::fs::write(
            &p,
            r#"{
                "midi_input_names": {
                    "ESI MIDIMATE eX:ESI MIDIMATE eX MIDI 1 28:0": "Nordklavier",
                    "ESI MIDIMATE eX:ESI MIDIMATE eX MIDI 2 28:1": 42,
                    "Broken:Port": null
                }
            }"#,
        )
        .unwrap();
        let mut target = load_midi_input_names_from(&p);
        assert_eq!(target.len(), 1);
        assert_eq!(target.get(port1_key).map(String::as_str), Some("Nordklavier"));

        // Patching validates atomically before mutating.
        let bad = serde_json::from_value::<serde_json::Map<String, Value>>(json!({
            port2_raw: "Yamaha N100",
            "BadPort": 123
        }))
        .unwrap();
        assert!(apply_midi_input_names_patch(&mut target, &bad).is_err());
        assert!(!target.contains_key(port2_key), "failed patch must not partially mutate");

        // Patching sets, clears via null, and clears via empty string.
        let patch = serde_json::from_value::<serde_json::Map<String, Value>>(json!({
            port1_raw: null,
            port2_raw: "Yamaha N100",
            "Third:Port 1 30:0": "   "
        }))
        .unwrap();
        let changed = apply_midi_input_names_patch(&mut target, &patch).unwrap();
        assert_eq!(changed, vec![port1_key.to_string(), port2_key.to_string()]);
        assert!(!target.contains_key(port1_key));
        assert_eq!(target.get(port2_key).map(String::as_str), Some("Yamaha N100"));
        assert_eq!(target.len(), 1);
    }
}
