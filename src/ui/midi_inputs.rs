//! Persistent per-port MIDI input names (#persistent-midi-input-names):
//! let players name individual hardware MIDI input ports (e.g. port 1 of a
//! multi-port interface as "Nordklavier", port 2 as "Yamaha N100") once in
//! `config.json` (`midi_input_names`, keyed by stable `midi_port_key`), edit
//! them in the MIDI Matrix or `Settings → MIDI`, publish them in MCP, and
//! route MIDI by custom name.

use super::*;
use crate::config::{normalize_midi_input_name, MAX_MIDI_INPUT_NAME_LEN};

/// State for the MIDI Matrix "Rename MIDI input" modal.
#[derive(Clone, Debug)]
pub(super) struct MidiPortRenameModal {
    pub(super) port_key: String,
    pub(super) hw_label: String,
    pub(super) text: String,
    pub(super) had_alias: bool,
}

/// Inline edit state on `Settings → MIDI`.
#[derive(Clone, Debug)]
pub(super) struct MidiInputInlineEdit {
    pub(super) port_key: String,
    pub(super) text: String,
    pub(super) focus: bool,
}

/// Deferred action emitted by `Settings → MIDI`.
pub(super) enum MidiInputAction {
    Rename { port_key: String, name: Option<String> },
}

impl DemoApp {
    /// Custom alias for an individual MIDI port (keyed by `midi_port_key`).
    pub(super) fn midi_input_alias_for_key(&self, port_or_raw: &str) -> Option<&str> {
        let key = midi_port_key(port_or_raw);
        self.midi_input_names
            .get(key)
            .map(String::as_str)
            .filter(|s| !s.is_empty())
    }

    /// Custom alias for connected/known hardware device index `d`.
    pub(super) fn midi_input_alias(&self, d: u32) -> Option<&str> {
        self.hw_devices
            .get(d as usize)
            .and_then(|raw| self.midi_input_alias_for_key(raw))
    }

    /// Default hardware display name for device `d`, with its port suffix when
    /// the device has several ports ("ESI MIDIMATE eX · Port 2").
    pub(super) fn hw_default_device_label(&self, d: u32) -> String {
        let Some(raw) = self.hw_devices.get(d as usize) else {
            return format!("Device {d}");
        };
        let n = midi_port_name(raw);
        match self.hw_port_shown(&n) {
            Some(port) => format!("{} · {port}", n.device),
            None => n.device,
        }
    }

    /// Display name for a port key that may currently be offline.
    pub(super) fn hw_port_display_for_key(&self, port_key: &str) -> String {
        let n = midi_port_name(port_key);
        if !n.port.is_empty() {
            format!("{} · {}", n.device, n.port)
        } else {
            n.device
        }
    }

    /// Human-readable display name for a matrix rule source.
    pub(super) fn source_display_name(&self, src: SourceId) -> String {
        match src {
            SourceId::Keys => "Keyboard".into(),
            SourceId::Hardware(d) => self.hw_device_label(d),
            other => format!("{other:?}"),
        }
    }

    /// Human-readable display name for a matrix row.
    pub(super) fn matrix_row_label(&self, row: MatrixRow) -> String {
        match row {
            MatrixRow::Keys => "Keyboard".into(),
            MatrixRow::HwAll => "All hardware".into(),
            MatrixRow::HwDev(d) => self.hw_device_label(d),
        }
    }

    /// Recompute `self.hw_status` from live ports using custom port names.
    pub(super) fn refresh_hw_status(&mut self) {
        let live: Vec<String> = self
            .hw_devices
            .iter()
            .enumerate()
            .filter(|(i, _)| self.hw_live.get(*i).copied().unwrap_or(true))
            .map(|(i, _)| self.hw_device_label(i as u32))
            .collect();
        self.hw_status = if live.is_empty() {
            "no hardware MIDI — laptop keys live".into()
        } else {
            format!("MIDI in: {}", live.join(", "))
        };
    }

    /// Set or clear a persistent custom name for one individual MIDI input port.
    /// Updates in-memory state immediately and persists to `config.json`.
    pub(super) fn set_midi_input_name(
        &mut self,
        port_key: &str,
        name: Option<&str>,
    ) -> Result<Option<String>, String> {
        let key = midi_port_key(port_key.trim()).trim().to_string();
        if key.is_empty() {
            return Err("MIDI input port key cannot be empty".into());
        }
        let clean = name.and_then(normalize_midi_input_name);
        match &clean {
            Some(alias) => {
                self.midi_input_names.insert(key, alias.clone());
            }
            None => {
                self.midi_input_names.remove(&key);
            }
        }
        self.refresh_hw_status();
        if let Err(e) = crate::config::save_midi_input_names(&self.midi_input_names) {
            return Err(format!("could not save midi_input_names: {e}"));
        }
        Ok(clean)
    }

    /// Resolve a user/agent hardware input reference: `"hw:0"`, `"hw:Nordklavier"`,
    /// `"Nordklavier"`, `"Yamaha N100"`, hardware port label, port key, or unique
    /// case-insensitive substring.
    pub(super) fn resolve_hw_device_ref(&self, query: &str) -> Result<u32, String> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Err("MIDI input name or index cannot be empty".into());
        }
        let stripped = if trimmed.len() >= 3 && trimmed[..3].eq_ignore_ascii_case("hw:") {
            trimmed[3..].trim()
        } else {
            trimmed
        };
        if !stripped.is_empty() && stripped.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(d) = stripped.parse::<u32>() {
                return Ok(d);
            }
        }
        let q = stripped.to_lowercase();
        let format_matches = |hits: &[u32]| -> String {
            hits.iter()
                .map(|&d| {
                    let raw = &self.hw_devices[d as usize];
                    format!(
                        "hw:{d} '{}' ({})",
                        self.hw_device_label(d),
                        midi_port_key(raw)
                    )
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        let pick_unique = |hits: Vec<u32>| -> Result<Option<u32>, String> {
            match hits.as_slice() {
                [] => Ok(None),
                [one] => Ok(Some(*one)),
                _ => Err(format!(
                    "MIDI input '{trimmed}' is ambiguous; matches: {}",
                    format_matches(&hits)
                )),
            }
        };

        // Pass 1: exact case-insensitive match on custom alias.
        let hits: Vec<u32> = (0..self.hw_devices.len() as u32)
            .filter(|&d| self.midi_input_alias(d).is_some_and(|a| a.to_lowercase() == q))
            .collect();
        if let Some(d) = pick_unique(hits)? {
            return Ok(d);
        }
        // Pass 2: exact case-insensitive match on default label, port key, or raw string.
        let hits: Vec<u32> = (0..self.hw_devices.len() as u32)
            .filter(|&d| {
                let raw = &self.hw_devices[d as usize];
                self.hw_default_device_label(d).to_lowercase() == q
                    || midi_port_key(raw).to_lowercase() == q
                    || raw.to_lowercase() == q
            })
            .collect();
        if let Some(d) = pick_unique(hits)? {
            return Ok(d);
        }
        // Pass 3: unique case-insensitive substring match on custom alias.
        let hits: Vec<u32> = (0..self.hw_devices.len() as u32)
            .filter(|&d| {
                self.midi_input_alias(d)
                    .is_some_and(|a| a.to_lowercase().contains(&q))
            })
            .collect();
        if let Some(d) = pick_unique(hits)? {
            return Ok(d);
        }
        // Pass 4: unique case-insensitive substring match on display label, default label, or port key.
        let hits: Vec<u32> = (0..self.hw_devices.len() as u32)
            .filter(|&d| {
                let raw = &self.hw_devices[d as usize];
                self.hw_device_label(d).to_lowercase().contains(&q)
                    || self.hw_default_device_label(d).to_lowercase().contains(&q)
                    || midi_port_key(raw).to_lowercase().contains(&q)
            })
            .collect();
        if let Some(d) = pick_unique(hits)? {
            return Ok(d);
        }
        // Check if it names a saved alias or port key that is currently offline.
        if let Some((key, alias)) = self.midi_input_names.iter().find(|(k, a)| {
            a.to_lowercase() == q || k.to_lowercase() == q || a.to_lowercase().contains(&q)
        }) {
            return Err(format!(
                "MIDI input '{alias}' ({key}) is currently unplugged/offline"
            ));
        }
        if self.hw_devices.is_empty() {
            Err(format!(
                "no hardware MIDI inputs connected (cannot match '{trimmed}')"
            ))
        } else {
            let list: Vec<String> = (0..self.hw_devices.len() as u32)
                .map(|d| format!("hw:{d} '{}'", self.hw_device_label(d)))
                .collect();
            Err(format!(
                "no MIDI input matches '{trimmed}' (connected: {})",
                list.join(", ")
            ))
        }
    }

    /// Resolve a JSON device argument (number, string index, `"hw:<d>"`, custom alias, or port name).
    pub(super) fn resolve_hw_device_arg(
        &self,
        val: &serde_json::Value,
        allow_any: bool,
    ) -> Result<Option<u32>, String> {
        match val {
            serde_json::Value::Null => Ok(None),
            serde_json::Value::Number(n) => n
                .as_u64()
                .and_then(|u| u32::try_from(u).ok())
                .map(Some)
                .ok_or_else(|| "device must be a non-negative integer index or MIDI input name".into()),
            serde_json::Value::String(s) => {
                let t = s.trim();
                if allow_any
                    && (t.is_empty()
                        || t.eq_ignore_ascii_case("any")
                        || t.eq_ignore_ascii_case("all")
                        || t.eq_ignore_ascii_case("hw_all"))
                {
                    return Ok(None);
                }
                let exact_alias = (0..self.hw_devices.len() as u32).any(|d| {
                    self.midi_input_alias(d)
                        .is_some_and(|a| a.eq_ignore_ascii_case(t))
                });
                if !exact_alias && !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit()) {
                    if let Ok(d) = t.parse::<u32>() {
                        return Ok(Some(d));
                    }
                }
                self.resolve_hw_device_ref(t).map(Some)
            }
            _ => Err("device must be an integer index, a MIDI input name string, or null".into()),
        }
    }

    /// Resolve a matrix row string (`"keys"`, `"hw_all"`, `"hw:0"`, custom alias, or port name).
    pub(super) fn parse_matrix_row(&self, source: &str) -> Result<MatrixRow, String> {
        let s = source.trim();
        match s.to_ascii_lowercase().as_str() {
            // "laptop" is the legacy spelling of the one keyboard row.
            "keys" | "keyboard" | "laptop" => Ok(MatrixRow::Keys),
            "hw_all" | "hw:all" | "all_hardware" => Ok(MatrixRow::HwAll),
            _ => self.resolve_hw_device_ref(s).map(MatrixRow::HwDev),
        }
    }

    /// Resolve the target `(port_key, optional_device_index)` for renaming a MIDI input port.
    pub(super) fn resolve_midi_port_key_for_rename(
        &self,
        device: Option<&serde_json::Value>,
        port: Option<&str>,
    ) -> Result<(String, Option<u32>), String> {
        if let Some(p) = port.map(str::trim).filter(|s| !s.is_empty()) {
            if let Ok(d) = self.resolve_hw_device_ref(p) {
                if let Some(raw) = self.hw_devices.get(d as usize) {
                    return Ok((midi_port_key(raw).to_string(), Some(d)));
                }
            }
            let q = p.to_lowercase();
            let saved_hits: Vec<&String> = self
                .midi_input_names
                .iter()
                .filter(|(k, a)| k.to_lowercase() == q || a.to_lowercase() == q)
                .map(|(k, _)| k)
                .collect();
            if saved_hits.len() == 1 {
                return Ok((saved_hits[0].clone(), None));
            }
            let key = midi_port_key(p).trim().to_string();
            if key.is_empty() {
                return Err("port must be a non-empty MIDI port name or key".into());
            }
            return Ok((key, None));
        }
        if let Some(v) = device.filter(|v| !v.is_null()) {
            let d = self
                .resolve_hw_device_arg(v, false)?
                .ok_or_else(|| "device is required".to_string())?;
            let Some(raw) = self.hw_devices.get(d as usize) else {
                return Err(format!(
                    "no hardware MIDI device {d} ({} connected)",
                    self.hw_devices.len()
                ));
            };
            return Ok((midi_port_key(raw).to_string(), Some(d)));
        }
        Err("set_input_name needs 'device' (index or name) or 'port' (stable MIDI port key)".into())
    }

    /// Resolve a `device_port` passed to `set_show_control`: if it matches a
    /// saved custom alias (case-insensitive), map it to that port's stable key.
    pub(super) fn resolve_show_control_port(&self, port: Option<String>) -> Option<String> {
        let p = port?;
        let trimmed = p.trim();
        if trimmed.is_empty() {
            return None;
        }
        let q = trimmed.to_lowercase();
        let live_hits: Vec<String> = (0..self.hw_devices.len() as u32)
            .filter(|&d| self.midi_input_alias(d).is_some_and(|a| a.to_lowercase() == q))
            .map(|d| midi_port_key(&self.hw_devices[d as usize]).to_string())
            .collect();
        if live_hits.len() == 1 {
            return Some(live_hits[0].clone());
        }
        let saved_hits: Vec<String> = self
            .midi_input_names
            .iter()
            .filter(|(_, a)| a.to_lowercase() == q)
            .map(|(k, _)| k.clone())
            .collect();
        if saved_hits.len() == 1 {
            return Some(saved_hits[0].clone());
        }
        Some(midi_port_key(trimmed).to_string())
    }

    /// Structured per-port hardware MIDI input list published in `inspect(what="matrix")`
    /// and `kabelsalat://matrix`.
    pub(super) fn midi_inputs_json(&self) -> Vec<serde_json::Value> {
        self.hw_devices
            .iter()
            .enumerate()
            .map(|(i, raw)| {
                let d = i as u32;
                let live = self.hw_live.get(i).copied().unwrap_or(true);
                let profile = self.device_profile(d).map(|p| p.id.as_str());
                serde_json::json!({
                    "device": d,
                    "source": format!("hw:{d}"),
                    "name": self.hw_device_label(d),
                    "custom_name": self.midi_input_alias(d),
                    "hardware_name": self.hw_default_device_label(d),
                    "port_key": midi_port_key(raw),
                    "raw": raw,
                    "live": live,
                    "profile": profile,
                })
            })
            .collect()
    }

    /// `route_midi(action="set_input_name")` handler in the running GUI app.
    pub(super) fn set_midi_input_name_tool(
        &mut self,
        args: &serde_json::Value,
        origin: AgentOrigin,
        now: f32,
    ) -> String {
        let port = args.get("port").and_then(|v| v.as_str());
        let (port_key, dev_opt) = match self.resolve_midi_port_key_for_rename(args.get("device"), port) {
            Ok(pair) => pair,
            Err(e) => return format!("error: {e}"),
        };
        let requested_name = match args.get("name") {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(s)) => Some(s.as_str()),
            Some(_) => return "error: set_input_name 'name' must be a string or null".into(),
        };
        let custom_name = match self.set_midi_input_name(&port_key, requested_name) {
            Ok(v) => v,
            Err(e) => return format!("error: {e}"),
        };
        let hardware_name = dev_opt
            .map(|d| self.hw_default_device_label(d))
            .unwrap_or_else(|| self.hw_port_display_for_key(&port_key));
        let display_name = custom_name.clone().unwrap_or_else(|| hardware_name.clone());
        self.agent_activity.record(
            origin,
            match &custom_name {
                Some(n) => format!("MIDI input → {n}"),
                None => format!("MIDI input reset → {hardware_name}"),
            },
            Vec::new(),
            now,
        );
        serde_json::json!({
            "port_key": port_key,
            "custom_name": custom_name,
            "name": display_name,
            "device": dev_opt,
            "source": dev_opt.map(|d| format!("hw:{d}")),
            "hardware_name": hardware_name,
            "midi_input_names": self.midi_input_names,
        })
        .to_string()
    }

    /// Open the modal to rename hardware MIDI input port `d`.
    pub(super) fn open_rename_midi_port_modal(&mut self, d: u32) {
        let Some(raw) = self.hw_devices.get(d as usize) else {
            return;
        };
        let port_key = midi_port_key(raw).to_string();
        let hw_label = self.hw_default_device_label(d);
        let existing = self.midi_input_alias_for_key(&port_key).map(str::to_string);
        let had_alias = existing.is_some();
        let text = existing.unwrap_or_default();
        self.rename_midi_port_dialog = Some(MidiPortRenameModal {
            port_key,
            hw_label,
            text,
            had_alias,
        });
    }

    /// Modal opened from the MIDI Matrix (double-click port head or Rename button).
    pub(super) fn rename_midi_port_modal(&mut self, ctx: &egui::Context) {
        enum ModalDecision {
            Save(Option<String>),
            Cancel,
        }
        let Some(mut dlg) = self.rename_midi_port_dialog.take() else {
            return;
        };
        let mut decision: Option<ModalDecision> = None;
        let modal = egui::Modal::new(egui::Id::unique("rename_midi_port_modal")).show(ctx, |ui| {
            ui.set_width(360.0);
            ui.label(
                egui::RichText::new("Rename MIDI input")
                    .font(theme::medium_font(16.0))
                    .color(theme::INK),
            );
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(&dlg.hw_label)
                    .font(theme::medium_font(12.5))
                    .color(theme::CREAM_META),
            );
            ui.label(
                egui::RichText::new(&dlg.port_key)
                    .size(11.0)
                    .color(theme::INK_2),
            );
            ui.add_space(10.0);
            let edit = Self::recessed_input_with(
                ui,
                &mut dlg.text,
                320.0,
                "Custom name (e.g. Nordklavier)…",
                Some("rename_midi_port_text"),
                Some(MAX_MIDI_INPUT_NAME_LEN),
            );
            if !edit.has_focus() && !edit.lost_focus() {
                edit.request_focus();
            }
            if edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                decision = Some(ModalDecision::Save(normalize_midi_input_name(&dlg.text)));
            }
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new("Saved permanently across all sessions and published via MCP.")
                    .size(11.0)
                    .color(theme::INK_2),
            );
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if theme::primary_button(ui, "Save").clicked() {
                    decision = Some(ModalDecision::Save(normalize_midi_input_name(&dlg.text)));
                }
                if dlg.had_alias {
                    ui.add_space(6.0);
                    if theme::chip_button(ui, "Reset", false).clicked() {
                        decision = Some(ModalDecision::Save(None));
                    }
                }
                ui.add_space(6.0);
                if theme::chip_button(ui, "Cancel", false).clicked() {
                    decision = Some(ModalDecision::Cancel);
                }
            });
        });
        if modal.should_close() && decision.is_none() {
            decision = Some(ModalDecision::Cancel);
        }
        match decision {
            Some(ModalDecision::Save(name)) => {
                match self.set_midi_input_name(&dlg.port_key, name.as_deref()) {
                    Ok(Some(saved)) => {
                        self.notify_patch(&format!("Renamed MIDI input to '{saved}'"));
                    }
                    Ok(None) => {
                        self.notify_patch(&format!("Reset MIDI input name to {}", dlg.hw_label));
                    }
                    Err(e) => {
                        self.notify_patch(&format!("Saving MIDI input name failed: {e}"));
                    }
                }
            }
            Some(ModalDecision::Cancel) => {}
            None => self.rename_midi_port_dialog = Some(dlg),
        }
    }

    /// One-line rail summary for `Settings → MIDI`.
    pub(super) fn midi_settings_summary(&self) -> String {
        let renamed = self.midi_input_names.len();
        let ports = self.hw_devices.len();
        match (ports, renamed) {
            (0, 0) => "no ports connected".into(),
            (n, 0) => format!("{n} port{} connected", if n == 1 { "" } else { "s" }),
            (0, r) => format!("{r} saved · offline"),
            (n, r) => format!(
                "{n} port{} · {r} named",
                if n == 1 { "" } else { "s" }
            ),
        }
    }

    /// Apply a `Settings → MIDI` action after the frame drew.
    pub(super) fn apply_midi_input_action(&mut self, action: MidiInputAction) {
        match action {
            MidiInputAction::Rename { port_key, name } => {
                let hw_label = self
                    .hw_devices
                    .iter()
                    .enumerate()
                    .find(|(_, raw)| midi_port_key(raw) == port_key)
                    .map(|(i, _)| self.hw_default_device_label(i as u32))
                    .unwrap_or_else(|| self.hw_port_display_for_key(&port_key));
                self.settings_msg = match self.set_midi_input_name(&port_key, name.as_deref()) {
                    Ok(Some(saved)) => format!("Named MIDI input '{saved}' ({hw_label})"),
                    Ok(None) => format!("Reset MIDI input name to {hw_label}"),
                    Err(e) => format!("Saving MIDI input name failed: {e}"),
                };
            }
        }
    }

    /// `Settings → MIDI`: persistent names per individual hardware MIDI input
    /// port, plus the ALSA Midi Through toggle and config file path.
    pub(super) fn settings_midi_page(
        &mut self,
        ui: &mut egui::Ui,
        actions: &mut Vec<SettingsAction>,
    ) {
        theme::section_label(ui, "MIDI input ports");
        ui.add_space(2.0);
        ui.label(
            egui::RichText::new(
                "Each individual port can carry its own permanent name across all sessions and MCP.",
            )
            .size(11.5)
            .color(theme::INK_2),
        );
        ui.add_space(8.0);

        struct PortRow {
            port_key: String,
            display: String,
            hw_label: String,
            alias: Option<String>,
            live: bool,
            connected: bool,
        }

        let mut rows: Vec<PortRow> = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        for (i, raw) in self.hw_devices.iter().enumerate() {
            let d = i as u32;
            let key = midi_port_key(raw).to_string();
            seen.push(key.clone());
            let alias = self.midi_input_alias(d).map(str::to_string);
            let hw_label = self.hw_default_device_label(d);
            let display = alias.clone().unwrap_or_else(|| hw_label.clone());
            let live = self.hw_live.get(i).copied().unwrap_or(true);
            rows.push(PortRow {
                port_key: key,
                display,
                hw_label,
                alias,
                live,
                connected: true,
            });
        }
        for (key, alias) in &self.midi_input_names {
            if !seen.iter().any(|s| s == key) {
                rows.push(PortRow {
                    port_key: key.clone(),
                    display: alias.clone(),
                    hw_label: self.hw_port_display_for_key(key),
                    alias: Some(alias.clone()),
                    live: false,
                    connected: false,
                });
            }
        }

        if rows.is_empty() {
            ui.label(
                egui::RichText::new(
                    "No hardware MIDI inputs connected yet. Plug in a controller or interface to name each port here or in the MIDI Matrix.",
                )
                .size(11.5)
                .color(theme::CREAM_DIM),
            );
        } else {
            let mut start_edit: Option<(String, String)> = None;
            let mut cancel_edit = false;
            let mut save_edit: Option<(String, Option<String>)> = None;

            for row in &rows {
                let editing = self
                    .midi_input_edit
                    .as_ref()
                    .is_some_and(|e| e.port_key == row.port_key);
                let has_alias = row.alias.is_some();
                let gap = 6.0;
                let rename_w = theme::chip_button_width(ui, "Rename");
                let reset_w = if has_alias {
                    theme::chip_button_width(ui, "Reset") + gap
                } else {
                    0.0
                };
                let btns_w = rename_w + reset_w + 10.0;
                let text_w = (ui.available_width() - btns_w).max(80.0);

                let sub_text = if has_alias && !row.connected {
                    Some(format!("{} · offline", row.hw_label))
                } else if has_alias && !row.live {
                    Some(format!("{} · unplugged", row.hw_label))
                } else if has_alias {
                    Some(row.hw_label.clone())
                } else if !row.live {
                    Some("unplugged".to_string())
                } else {
                    None
                };
                let row_h = if sub_text.is_some() { 34.0 } else { 28.0 };

                ui.horizontal(|ui| {
                    ui.set_min_height(row_h);
                    let (dot_r, _) = ui.allocate_exact_size(egui::vec2(10.0, 20.0), egui::Sense::hover());
                    let dot_col = if row.live {
                        theme::LIVE_TEAL
                    } else {
                        theme::alpha(theme::CREAM_DIM, 0.45)
                    };
                    ui.painter().circle_filled(dot_r.center(), 3.0, dot_col);

                    let title_col = if row.live { theme::INK } else { theme::INK_2 };
                    let (tr, tresp) = ui.allocate_exact_size(egui::vec2(text_w - 14.0, row_h), egui::Sense::hover());
                    let p = ui.painter();
                    if let Some(sub) = &sub_text {
                        let tw = (tr.width() - 4.0).max(40.0);
                        let g_top = Self::ellipsized(p, &row.display, theme::medium_font(13.0), title_col, tw);
                        let g_sub = Self::ellipsized(p, sub, FontId::proportional(11.0), theme::INK_2, tw);
                        p.galley(Pos2::new(tr.left(), tr.top() + 1.0), g_top, title_col);
                        p.galley(Pos2::new(tr.left(), tr.bottom() - g_sub.size().y - 1.0), g_sub, theme::INK_2);
                    } else {
                        let tw = (tr.width() - 4.0).max(40.0);
                        let g = Self::ellipsized(p, &row.display, theme::medium_font(13.0), title_col, tw);
                        p.galley(Pos2::new(tr.left(), tr.center().y - g.size().y * 0.5), g, title_col);
                    }
                    let tip = if row.connected {
                        format!("{}\nPort key: {}", row.hw_label, row.port_key)
                    } else {
                        format!("{} (offline)\nPort key: {}", row.hw_label, row.port_key)
                    };
                    tresp.on_hover_text(tip);

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        if theme::chip_button(ui, "Rename", editing).clicked() {
                            if editing {
                                cancel_edit = true;
                            } else {
                                start_edit = Some((
                                    row.port_key.clone(),
                                    row.alias.clone().unwrap_or_default(),
                                ));
                            }
                        }
                        if has_alias && theme::chip_button(ui, "Reset", false).clicked() {
                            save_edit = Some((row.port_key.clone(), None));
                        }
                    });
                });

                if editing {
                    if let Some(edit) = self.midi_input_edit.as_mut() {
                        ui.add_space(4.0);
                        egui::Frame::new()
                            .fill(theme::DARK_PANEL_HI)
                            .stroke(Stroke::new(1.0, theme::HAIRLINE))
                            .corner_radius(theme::RADIUS_CARD)
                            .inner_margin(egui::Margin::symmetric(10, 8))
                            .show(ui, |ui| {
                                let input_w = (ui.available_width() - 160.0).clamp(120.0, 320.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    let resp = Self::recessed_input_with(
                                        ui,
                                        &mut edit.text,
                                        input_w,
                                        "Custom name (e.g. Nordklavier)…",
                                        Some("settings_midi_port_text"),
                                        Some(MAX_MIDI_INPUT_NAME_LEN),
                                    );
                                    if edit.focus {
                                        resp.request_focus();
                                        edit.focus = false;
                                    }
                                    if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                                        save_edit = Some((
                                            edit.port_key.clone(),
                                            normalize_midi_input_name(&edit.text),
                                        ));
                                    }
                                    if theme::primary_button(ui, "Save").clicked() {
                                        save_edit = Some((
                                            edit.port_key.clone(),
                                            normalize_midi_input_name(&edit.text),
                                        ));
                                    }
                                    if theme::chip_button(ui, "Cancel", false).clicked() {
                                        cancel_edit = true;
                                    }
                                });
                            });
                    }
                }
                ui.add_space(4.0);
            }

            if let Some((port_key, text)) = start_edit {
                self.midi_input_edit = Some(MidiInputInlineEdit {
                    port_key,
                    text,
                    focus: true,
                });
            }
            if cancel_edit {
                self.midi_input_edit = None;
            }
            if let Some((port_key, name)) = save_edit {
                self.midi_input_edit = None;
                actions.push(SettingsAction::MidiInput(MidiInputAction::Rename {
                    port_key,
                    name,
                }));
            }
        }

        Self::settings_gap(ui);
        let through_on = self.midi_through_pref;
        let through_env = std::env::var_os("KABELSALAT_MIDI_THROUGH").is_some();
        let through_desc = if through_env {
            "Lists ALSA's kernel Midi Through port as a hardware port (overridden by KABELSALAT_MIDI_THROUGH)."
        } else {
            "Lists ALSA's kernel Midi Through port alongside hardware controllers for loopback or virtual routing."
        };
        Self::settings_row(ui, "ALSA Midi Through", through_desc, |ui| {
            if theme::chip_button(ui, if through_on { "On" } else { "Off" }, through_on).clicked()
            {
                actions.push(SettingsAction::ToggleMidiThrough);
            }
        });
        Self::settings_gap(ui);
        let cfg_display = crate::plugin_dirs::display(&crate::config::config_path());
        Self::settings_row(
            ui,
            "Config file",
            "Permanent MIDI input names and settings are stored in this JSON file.",
            |ui| {
                ui.label(egui::RichText::new(cfg_display).size(11.5).color(theme::CREAM_META));
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use serde_json::json;

    const PORT_1_RAW: &str = "ESI MIDIMATE eX:ESI MIDIMATE eX MIDI 1 24:0";
    const PORT_2_RAW: &str = "ESI MIDIMATE eX:ESI MIDIMATE eX MIDI 2 24:1";
    const PORT_1_KEY: &str = "ESI MIDIMATE eX:ESI MIDIMATE eX MIDI 1";
    const PORT_2_KEY: &str = "ESI MIDIMATE eX:ESI MIDIMATE eX MIDI 2";

    fn app_with_two_ports() -> (DemoApp, crate::control::CommandDrain) {
        let mut app = DemoApp::new_with_sink(None);
        app.load_multi_rig_demo();
        let (bus, drain) = crate::control::command_bus();
        app.bus = Some(Arc::new(Mutex::new(bus)));
        *app.hw_midi.devices.lock().unwrap() = vec![
            (PORT_1_RAW.into(), true),
            (PORT_2_RAW.into(), true),
        ];
        app.hw_midi.rev.fetch_add(1, std::sync::atomic::Ordering::Release);
        app.adopt_hw_devices();
        (app, drain)
    }

    fn json(s: String) -> serde_json::Value {
        serde_json::from_str(&s).unwrap_or_else(|e| panic!("invalid JSON: {e}: {s}"))
    }

    fn run_frame(
        app: &mut DemoApp,
        ctx: &egui::Context,
        size: Vec2,
        events: Vec<egui::Event>,
    ) -> Vec<(String, Rect)> {
        super::super::settings_and_dropdown_tests::run_frame(app, ctx, size, events).0
    }

    fn click_at(app: &mut DemoApp, ctx: &egui::Context, size: Vec2, pos: Pos2) {
        super::super::settings_and_dropdown_tests::click_at(app, ctx, size, pos);
    }

    #[test]
    fn individual_ports_on_one_interface_rename_and_display_independently() {
        let (mut app, _drain) = app_with_two_ports();

        // Initially unrenamed: standard device + port grouping.
        assert_eq!(app.hw_device_label(0), "ESI MIDIMATE eX · Port 1");
        assert_eq!(app.hw_device_label(1), "ESI MIDIMATE eX · Port 2");

        // Rename ONLY port 0: port 1 must NOT keep a dangling elbow (`continues: false`).
        app.set_midi_input_name(PORT_1_RAW, Some("Nordklavier")).unwrap();
        assert_eq!(app.hw_device_label(0), "Nordklavier");
        assert_eq!(app.hw_device_label(1), "ESI MIDIMATE eX · Port 2");
        let hw: Vec<_> = app
            .matrix_rows()
            .into_iter()
            .filter(|r| matches!(r.row, MatrixRow::HwDev(_)))
            .collect();
        assert_eq!(hw.len(), 2);
        assert_eq!(hw[0].name, "Nordklavier");
        assert_eq!(hw[0].port.as_deref(), Some("ESI MIDIMATE eX · Port 1"));
        assert!(!hw[0].continues);
        assert_eq!(hw[1].name, "ESI MIDIMATE eX");
        assert_eq!(hw[1].port.as_deref(), Some("Port 2"));
        assert!(!hw[1].continues, "no dangling elbow under a renamed port");

        // Rename port 1 independently on the same physical USB interface.
        app.set_midi_input_name(PORT_2_RAW, Some("Yamaha N100")).unwrap();
        assert_eq!(app.hw_device_label(0), "Nordklavier");
        assert_eq!(app.hw_device_label(1), "Yamaha N100");
        let hw: Vec<_> = app
            .matrix_rows()
            .into_iter()
            .filter(|r| matches!(r.row, MatrixRow::HwDev(_)))
            .collect();
        assert_eq!(hw[1].name, "Yamaha N100");
        assert_eq!(hw[1].port.as_deref(), Some("ESI MIDIMATE eX · Port 2"));
        assert!(!hw[1].continues);

        // Live event text, status line, and hot-plug notices use the custom port name.
        assert_eq!(
            app.midi_event_text(SourceId::Hardware(0), "C4 v100"),
            "Nordklavier · C4 v100"
        );
        assert!(app.hw_status.contains("Nordklavier") && app.hw_status.contains("Yamaha N100"));
        let changes = super::super::hotplug::midi_changes_named(
            &[(PORT_1_RAW.into(), true), (PORT_2_RAW.into(), true)],
            &[(PORT_1_RAW.into(), false), (PORT_2_RAW.into(), true)],
            &app.midi_input_names,
        );
        assert_eq!(changes, vec![super::super::hotplug::MidiChange::Lost("Nordklavier".into())]);

        // Replug under a new ALSA client number: custom name survives because key strips `24:0`.
        *app.hw_midi.devices.lock().unwrap() = vec![
            ("ESI MIDIMATE eX:ESI MIDIMATE eX MIDI 1 40:0".into(), true),
            ("ESI MIDIMATE eX:ESI MIDIMATE eX MIDI 2 40:1".into(), true),
        ];
        app.hw_midi.rev.fetch_add(1, std::sync::atomic::Ordering::Release);
        app.adopt_hw_devices();
        assert_eq!(app.hw_device_label(0), "Nordklavier");
        assert_eq!(app.hw_device_label(1), "Yamaha N100");

        // Resetting port 0 restores hardware label and grouping when port 1 is also reset.
        app.set_midi_input_name(PORT_1_KEY, None).unwrap();
        app.set_midi_input_name(PORT_2_KEY, Some("")).unwrap();
        assert_eq!(app.hw_device_label(0), "ESI MIDIMATE eX · Port 1");
        assert_eq!(app.hw_device_label(1), "ESI MIDIMATE eX · Port 2");
        assert!(app.midi_input_names.is_empty());
    }

    #[test]
    fn mcp_publishes_renamed_matrix_and_routes_by_custom_name() {
        assert!(!tool_action_is_read_only(
            "route_midi",
            &json!({"action": "set_input_name"})
        ));
        assert!(tool_action_changes_only_system(
            "route_midi",
            &json!({"action": "set_input_name"})
        ));

        let (mut app, _drain) = app_with_two_ports();
        let sinks = app.matrix_sinks();
        let node1 = app.units[sinks[0]].node_id;
        let node2 = app.units[sinks[1]].node_id;

        // Works even when rack editing is locked (machine config, not a patch edit).
        let undo_before = app.undo_past.len();
        app.rack_locked = true;
        let r1 = json(app.exec_tool(
            "route_midi",
            &json!({"action": "set_input_name", "device": 0, "name": "Nordklavier"}),
        ));
        let r2 = json(app.exec_tool(
            "route_midi",
            &json!({"action": "set_input_name", "device": 1, "name": "Yamaha N100"}),
        ));
        assert_eq!(r1["name"], "Nordklavier");
        assert_eq!(r1["port_key"], PORT_1_KEY);
        assert_eq!(r2["name"], "Yamaha N100");
        assert_eq!(r2["port_key"], PORT_2_KEY);
        assert_eq!(app.undo_past.len(), undo_before, "renaming a port is system config, not undo");
        app.rack_locked = false;

        // inspect(what="matrix") publishes midi_inputs, midi_input_names, and per-sink hw_inputs.
        let mat = json(app.exec_tool("inspect", &json!({"what": "matrix"})));
        assert_eq!(mat["midi_inputs"].as_array().unwrap().len(), 2);
        assert_eq!(mat["midi_inputs"][0]["name"], "Nordklavier");
        assert_eq!(mat["midi_inputs"][0]["custom_name"], "Nordklavier");
        assert_eq!(mat["midi_inputs"][0]["port_key"], PORT_1_KEY);
        assert_eq!(mat["midi_inputs"][1]["name"], "Yamaha N100");
        assert_eq!(mat["midi_input_names"][PORT_1_KEY], "Nordklavier");
        assert_eq!(mat["midi_input_names"][PORT_2_KEY], "Yamaha N100");

        // Route first sound to "Nordklavier", second sound to "Yamaha N100" by custom name.
        app.exec_tool(
            "route_midi",
            &json!({"action": "set_cell", "node": node1, "source": "Nordklavier", "on": true}),
        );
        app.exec_tool(
            "route_midi",
            &json!({"action": "set_cell", "node": node2, "source": "yamaha", "on": true}),
        );
        let mat = json(app.exec_tool("inspect", &json!({"what": "matrix"})));
        assert_eq!(mat["sinks"][0]["hw_inputs"][0]["name"], "Nordklavier");
        assert_eq!(mat["sinks"][0]["hw_inputs"][0]["routed"], true);
        assert_eq!(mat["sinks"][0]["hw_inputs"][1]["routed"], false);
        assert_eq!(mat["sinks"][1]["hw_inputs"][1]["name"], "Yamaha N100");
        assert_eq!(mat["sinks"][1]["hw_inputs"][1]["routed"], true);
        assert_eq!(mat["sinks"][1]["hw_inputs"][0]["routed"], false);

        // Rule, CC map, set_rig_device, and list_cc_maps all accept & publish custom names.
        app.exec_tool(
            "route_midi",
            &json!({"action": "set_rule", "node": node1, "source": "Nordklavier", "transpose": 12}),
        );
        app.exec_tool(
            "route_midi",
            &json!({"action": "set_cc_map", "node": node2, "source": "Yamaha N100", "cc": 74, "param": 55}),
        );
        let maps = json(app.exec_tool(
            "inspect",
            &json!({"what": "cc_maps", "source": "Yamaha N100"}),
        ));
        assert_eq!(maps["cc_maps"][0]["source"], "hw:1");
        assert_eq!(maps["cc_maps"][0]["source_name"], "Yamaha N100");
        let mat = json(app.exec_tool("inspect", &json!({"what": "matrix"})));
        let nord_rule = mat["rule_edits"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["node"] == node1)
            .expect("rule for node1");
        assert_eq!(nord_rule["source_id"], "hw:0");
        assert_eq!(nord_rule["source_name"], "Nordklavier");

        let dev_res = app.exec_tool(
            "route_midi",
            &json!({"action": "set_rig_device", "node": node1, "device": "Nordklavier"}),
        );
        assert!(dev_res.contains("hardware device 0") && dev_res.contains("Nordklavier"), "{dev_res}");
        assert_eq!(app.rig_device_label(0), "HW: NORDKLAVIER");

        // instrument_profiles reports custom name too.
        let profs = json(app.exec_tool("inspect", &json!({"what": "instrument_profiles"})));
        assert_eq!(profs["devices"][0]["display_name"], "Nordklavier");
        assert_eq!(profs["devices"][0]["name"], "Nordklavier");
        assert_eq!(profs["devices"][0]["port_key"], PORT_1_KEY);

        // Ambiguous substring and offline saved alias return clear errors.
        let amb = app.exec_tool(
            "route_midi",
            &json!({"action": "set_cell", "node": node1, "source": "MIDIMATE", "on": true}),
        );
        assert!(amb.contains("ambiguous"), "{amb}");
        app.set_midi_input_name("FCB1010:FCB1010 MIDI 1", Some("Stage Pedal")).unwrap();
        let off = app.exec_tool(
            "route_midi",
            &json!({"action": "set_cell", "node": node1, "source": "Stage Pedal", "on": true}),
        );
        assert!(off.contains("offline") || off.contains("unplugged"), "{off}");

        // config get/set round-trip midi_input_names.
        let cfg = json(app.exec_tool("inspect", &json!({"what": "config"})));
        assert_eq!(cfg["midi"]["input_names"][PORT_1_KEY], "Nordklavier");
        let updated = json(app.exec_tool(
            "audio_settings",
            &json!({"action": "set_config", "midi_input_names": { PORT_1_KEY: "Nord Stage" }}),
        ));
        assert_eq!(updated["midi"]["input_names"][PORT_1_KEY], "Nord Stage");

        // Session capture still records stable ALSA port keys, never custom aliases.
        let saved = app.capture_session("alias-test").unwrap();
        let hw_ports = saved.hw_ports();
        for port in hw_ports.values() {
            assert!(
                port.contains("ESI MIDIMATE eX"),
                "sessions must store stable port keys, not alias: {port}"
            );
        }

        // Show controls resolve alias port names and expose them.
        let sc = json(app.exec_tool(
            "manage_setlist",
            &json!({"action": "set_show_control", "show_action": "show_mode", "cc": 80, "device_port": "Nord Stage"}),
        ));
        let row = sc["actions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["action"] == "show_mode")
            .unwrap();
        assert_eq!(row["control"]["device_port"], PORT_1_KEY);
    }

    #[test]
    fn matrix_rename_button_opens_modal_and_settings_midi_fits_all_sizes() {
        let (mut app, _drain) = app_with_two_ports();
        app.set_midi_input_name(PORT_1_KEY, Some("Nordklavier")).unwrap();
        app.set_midi_input_name(PORT_2_KEY, Some("Yamaha N100")).unwrap();
        app.set_midi_input_name("FCB1010:FCB1010 MIDI 1", Some("Stage Pedal")).unwrap();

        let ctx = egui::Context::default();
        // 1. Settings -> MIDI fits narrow and desktop viewports cleanly.
        app.stage_view = StageView::Settings;
        for size in [
            Vec2::new(781.0, 950.0),
            Vec2::new(760.0, 520.0),
            Vec2::new(781.0, 468.0),
            Vec2::new(1280.0, 900.0),
        ] {
            let (texts, _, _) =
                super::super::settings_and_dropdown_tests::open_settings_page(
                    &mut app,
                    &ctx,
                    size,
                    SettingsPage::Midi.label(),
                );
            super::super::settings_and_dropdown_tests::assert_settings_text_layout(
                &app, &texts, size,
            );
            assert!(
                texts.iter().any(|(t, _)| t == "Nordklavier"),
                "{size:?}: Nordklavier visible"
            );
            assert!(
                texts.iter().any(|(t, _)| t == "Yamaha N100"),
                "{size:?}: Yamaha N100 visible"
            );
            assert!(
                texts.iter().any(|(t, _)| t == "Stage Pedal"),
                "{size:?}: offline Stage Pedal visible"
            );
        }

        // Inline rename + save on Settings -> MIDI.
        let size = Vec2::new(1280.0, 900.0);
        let texts = run_frame(&mut app, &ctx, size, vec![]);
        let nord_y = texts.iter().find(|(t, _)| t == "Nordklavier").unwrap().1.center().y;
        let rename_pos = texts
            .iter()
            .find(|(t, r)| t == "Rename" && (r.center().y - nord_y).abs() < 20.0)
            .expect("Rename button on Nordklavier row")
            .1
            .center();
        click_at(&mut app, &ctx, size, rename_pos);
        assert_eq!(
            app.midi_input_edit.as_ref().map(|e| e.port_key.as_str()),
            Some(PORT_1_KEY)
        );
        app.midi_input_edit.as_mut().unwrap().text = "Nord Stage 3".into();
        let texts = run_frame(&mut app, &ctx, size, vec![]);
        let save_pos = texts
            .iter()
            .find(|(t, _)| t == "Save")
            .expect("inline Save button")
            .1
            .center();
        click_at(&mut app, &ctx, size, save_pos);
        assert_eq!(app.hw_device_label(0), "Nord Stage 3");
        assert!(app.midi_input_edit.is_none());

        // 2. Matrix Rename button opens the modal and saves cleanly.
        app.stage_view = StageView::Matrix;
        let mut texts = Vec::new();
        for _ in 0..3 {
            texts = run_frame(&mut app, &ctx, size, vec![]);
        }
        let yamaha_y = texts.iter().find(|(t, _)| t == "Yamaha N100").unwrap().1.center().y;
        let mat_rename = texts
            .iter()
            .find(|(t, r)| t == "Rename" && (r.center().y - yamaha_y).abs() < 20.0)
            .expect("Rename button on Yamaha N100 matrix row")
            .1
            .center();
        click_at(&mut app, &ctx, size, mat_rename);
        assert_eq!(
            app.rename_midi_port_dialog.as_ref().map(|d| d.port_key.as_str()),
            Some(PORT_2_KEY)
        );
        app.rename_midi_port_dialog.as_mut().unwrap().text = "Yamaha MODX".into();
        for _ in 0..2 {
            texts = run_frame(&mut app, &ctx, size, vec![]);
        }
        let save_btn = texts
            .iter()
            .find(|(t, _)| t == "Save")
            .expect("modal Save button")
            .1
            .center();
        click_at(&mut app, &ctx, size, save_btn);
        assert_eq!(app.hw_device_label(1), "Yamaha MODX");
        assert!(app.rename_midi_port_dialog.is_none());
    }

    /// `KABELSALAT_SHOTS=<dir> cargo test --bin kabelsalat midi_input_names_shots -- --ignored`
    #[test]
    #[ignore = "writes PNGs"]
    fn midi_input_names_shots() {
        let dir = std::path::PathBuf::from(
            std::env::var("KABELSALAT_SHOTS").expect("KABELSALAT_SHOTS=<dir>"),
        );
        std::fs::create_dir_all(&dir).unwrap();

        let make_app = || {
            let mut app = DemoApp::new_with_sink(None);
            app.load_multi_rig_demo();
            *app.hw_midi.devices.lock().unwrap() = vec![
                (PORT_1_RAW.into(), true),
                (PORT_2_RAW.into(), true),
                ("M-Wave FM-1:M-Wave FM-1 MIDI 1 32:0".into(), true),
            ];
            app.hw_midi.rev.fetch_add(1, std::sync::atomic::Ordering::Release);
            app.adopt_hw_devices();
            app.set_midi_input_name(PORT_1_KEY, Some("Nordklavier")).unwrap();
            app.set_midi_input_name(PORT_2_KEY, Some("Yamaha N100")).unwrap();
            app
        };

        let mut settings = make_app();
        settings.set_midi_input_name("FCB1010:FCB1010 MIDI 1", Some("Stage Pedal")).unwrap();
        settings.stage_view = StageView::Settings;
        settings.settings_page = SettingsPage::Midi;
        super::super::offline_shots::shot(
            &mut settings,
            Vec2::new(1280.0, 800.0),
            &dir.join("settings-midi.png"),
        );

        let mut settings_narrow = make_app();
        settings_narrow.set_midi_input_name("FCB1010:FCB1010 MIDI 1", Some("Stage Pedal")).unwrap();
        settings_narrow.stage_view = StageView::Settings;
        settings_narrow.settings_page = SettingsPage::Midi;
        super::super::offline_shots::shot(
            &mut settings_narrow,
            Vec2::new(781.0, 950.0),
            &dir.join("settings-midi-781x950.png"),
        );

        let mut settings_short = make_app();
        settings_short.set_midi_input_name("FCB1010:FCB1010 MIDI 1", Some("Stage Pedal")).unwrap();
        settings_short.stage_view = StageView::Settings;
        settings_short.settings_page = SettingsPage::Midi;
        super::super::offline_shots::shot(
            &mut settings_short,
            Vec2::new(781.0, 468.0),
            &dir.join("settings-midi-781x468.png"),
        );

        let mut matrix = make_app();
        let sinks = matrix.matrix_sinks();
        if sinks.len() >= 2 {
            matrix.matrix_toggle(sinks[0], MatrixRow::HwDev(0), true);
            matrix.matrix_toggle(sinks[1], MatrixRow::HwDev(1), true);
        }
        matrix.stage_view = StageView::Matrix;
        super::super::offline_shots::shot(
            &mut matrix,
            Vec2::new(1280.0, 800.0),
            &dir.join("matrix.png"),
        );
    }
}
