//! Setlist: songs and parts over the loaded rigs (#204).
//!
//! A setlist lives inside a [`crate::session::Session`]. Every rig of the gig
//! is loaded once; a song only says which rigs are played, with what key range,
//! transpose, level, and stored knob values. Switching parts sends
//! [`crate::control::Command::SetRigZones`] (plus tempo, time signature, rig
//! levels, and knob values) without changing routing — held notes keep
//! sounding until released and reverb/delay tails ring out.

mod controls;
mod groups;
mod instances;
mod sounds;
mod timing;
pub(crate) use sounds::{check_sound_groups, SoundGroup};
pub(crate) use groups::{InstrumentLayout, Subgroup};
pub(crate) use timing::{validate_chart_timing, ChartCue, ChartTimingInput};
pub use controls::msg_label;
pub(crate) use controls::{control_json, parse_show_control_args, ParsedShowControl};
#[allow(unused_imports)]
pub use instances::{
    find_matching_rig, is_audio_effect, is_instrument_node, merge_rig_effects_into,
    rig_instrument_signature, FxBypass, InstrumentSig, MatchResult, RigInstances, SharingKind,
    ShowInstances, SoundChange,
};

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

use crate::control::{Graph, NodeId, RigZone};
use crate::session::ParamValue;
use crate::show::{ShowAction, ShowControl, ShowControls, ShowMsg, ShowPart, NO_SHOW_CONTROLS};
pub use crate::show::MAX_PROGRAM_DEVICES;
use crate::transport::TimeSig;

pub use crate::control::MAX_RIGS;

/// Which rig is played in a [`Part`], and how.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PartRig {
    /// 0-based rig index in the session.
    pub rig: u8,
    /// Lowest played MIDI note (inclusive, 0..=127, before transpose).
    pub key_lo: u8,
    /// Highest played MIDI note (inclusive, 0..=127, before transpose).
    pub key_hi: u8,
    /// Semitone transpose applied after matrix/strip transforms (-48..=48).
    pub transpose: i8,
    /// Rig mixer level (0.0..=1.0) applied when this part is recalled.
    pub level: f32,
    /// Optional rig mixer pan (-1.0 L ..= 1.0 R) applied on switch (#275).
    /// `None` leaves the rig's pan alone (sessions saved before #275).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pan: Option<f32>,
}

impl Default for PartRig {
    fn default() -> Self {
        Self {
            rig: 0,
            key_lo: 0,
            key_hi: 127,
            transpose: 0,
            level: 1.0,
            pan: None,
        }
    }
}

impl PartRig {
    pub fn new(rig: u8) -> Self {
        Self { rig, ..Self::default() }
    }

    /// Convert to the engine's [`RigZone`] (always `live: true`, range ordered).
    pub fn to_zone(self) -> RigZone {
        let (lo, hi) = (self.key_lo.min(127), self.key_hi.min(127));
        RigZone {
            live: true,
            key_lo: lo.min(hi),
            key_hi: lo.max(hi),
            transpose: self.transpose.clamp(-48, 48),
        }
    }
}

/// One musical section of a [`Song`] (e.g. Verse, Chorus, Solo).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Part {
    pub name: String,
    /// Optional cue in the original recording. Stays with this part when
    /// the performer changes the order used by the pedal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_seconds: Option<f64>,
    /// Default rigs for this part. A song's sound choice can take a listed
    /// rig's place. Closed gates still pass releases and let tails ring out.
    #[serde(default)]
    pub rigs: Vec<PartRig>,
    /// Stored knob values for the rigs in this part, recalled on switch.
    /// Keyed by node id like `Session::params` — remapped with the session.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<ParamValue>,
    /// Stored CLAP plugin parameter values recalled lock-free on switch (#275).
    /// Kept separate from `params` so CLAP param id 0 never collides with `P_LEVEL`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugin_params: Vec<ParamValue>,
    /// Per-part effect-chain bypass flags (#275): which audio effects on the
    /// part's rigs are active (`bypass: false`) or bypassed (`bypass: true`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fx: Vec<FxBypass>,
}

impl Part {
    pub fn new(name: impl Into<String>, rigs: Vec<PartRig>) -> Self {
        Self {
            name: name.into(),
            at_seconds: None,
            rigs,
            params: Vec::new(),
            plugin_params: Vec::new(),
            fx: Vec::new(),
        }
    }

    /// Build the base zone table before applying the song's sound choices.
    pub fn zones(&self) -> [RigZone; MAX_RIGS] {
        let mut zones = [RigZone { live: false, ..RigZone::OPEN }; MAX_RIGS];
        for pr in &self.rigs {
            if (pr.rig as usize) < MAX_RIGS {
                zones[pr.rig as usize] = pr.to_zone();
            }
        }
        zones
    }

    /// Upsert a rig entry in this part (one entry per rig index).
    pub fn set_rig(&mut self, entry: PartRig) {
        if let Some(existing) = self.rigs.iter_mut().find(|r| r.rig == entry.rig) {
            *existing = entry;
        } else {
            self.rigs.push(entry);
            self.rigs.sort_by_key(|r| r.rig);
        }
    }

    /// Remove a rig from this part.
    pub fn remove_rig(&mut self, rig: u8) -> bool {
        let before = self.rigs.len();
        self.rigs.retain(|r| r.rig != rig);
        self.rigs.len() != before
    }

    /// Upsert a stored knob value for this part.
    pub fn set_param(&mut self, node: NodeId, param: u32, value: f64) {
        if let Some(p) = self.params.iter_mut().find(|p| p.node == node && p.param == param) {
            p.value = value;
        } else {
            self.params.push(ParamValue { node, param, value });
            self.params.sort_by_key(|p| (p.node, p.param));
        }
    }

    /// Upsert a stored CLAP plugin parameter value for this part (#275).
    pub fn set_plugin_param(&mut self, node: NodeId, param: u32, value: f64) {
        if let Some(p) = self.plugin_params.iter_mut().find(|p| p.node == node && p.param == param) {
            p.value = value;
        } else {
            self.plugin_params.push(ParamValue { node, param, value });
            self.plugin_params.sort_by_key(|p| (p.node, p.param));
        }
    }

    /// Upsert one audio effect's bypass state for this part (#275).
    pub fn set_fx(&mut self, node: NodeId, bypass: bool) {
        if let Some(f) = self.fx.iter_mut().find(|f| f.node == node) {
            f.bypass = bypass;
        } else {
            self.fx.push(FxBypass { node, bypass });
            self.fx.sort_by_key(|f| f.node);
        }
    }

    /// Bypass state this part chose for `node`, if any.
    pub fn fx_bypass(&self, node: NodeId) -> Option<bool> {
        self.fx.iter().find(|f| f.node == node).map(|f| f.bypass)
    }
}

/// Initial on-stage view. Live overrides never edit the saved song.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StageLayout {
    #[default]
    Split,
    #[serde(alias = "performance")]
    Rack,
    Musician,
    Controls,
}

impl StageLayout {
    fn is_split(&self) -> bool { *self == Self::Split }
}

pub(crate) fn check_part_times(parts: &[Part]) -> Result<(), String> {
    let mut cues = std::collections::BTreeSet::new();
    for at in parts.iter().filter_map(|p| p.at_seconds) {
        if !at.is_finite() || at < 0.0 || !cues.insert(at.abs().to_bits()) {
            return Err("Part times must be distinct, non-negative seconds.".into());
        }
    }
    Ok(())
}

/// One song in the [`Setlist`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Song {
    pub name: String,
    #[serde(default, skip_serializing_if = "StageLayout::is_split")]
    pub stage_layout: StageLayout,
    /// Optional song tempo in BPM (20..=300). `None` leaves the transport BPM alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bpm: Option<f32>,
    /// Optional song time signature. `None` leaves the transport signature alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_sig: Option<TimeSig>,
    /// Ordered sections of the song (at least one).
    #[serde(default)]
    pub parts: Vec<Part>,
    /// External absolute path or a package-relative audio/<file> reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backing: Option<String>,
    /// Older setlists start the backing on song changes. A song prepared
    /// for a manual start waits for Play or the backing-track pedal.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub manual_start: bool,
    /// Opt out of automatic stage gain trims. Absent in older packages.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub manual_balance: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backing_gain: Option<f32>,
    /// Follow explicit part cues, independently of chart scrolling.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub follow_parts: bool,
    /// Origin of an embedded file. Never serialize machine-specific roots.
    #[serde(skip)]
    pub(crate) backing_package: Option<std::path::PathBuf>,
    /// Optional lyrics or ChordPro chart shown in Show mode.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
    /// One source timestamp per ChordPro tag plus optional silent intervals.
    /// Independent of the live parts, which may change the rack mix and routing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chart_timing: Vec<ChartCue>,
    /// Mutually exclusive sounds per hardware instrument. Each part still
    /// lists its ordinary default rack so earlier sessions work unchanged.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sound_variants: Vec<SoundGroup>,
    /// Presentation belongs to the song, even when two songs share sounds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub instruments: Vec<InstrumentLayout>,
    /// Confirmed hardware switch assignments, scoped to this song.
    #[serde(default, skip_serializing_if = "crate::sound_switch::empty")]
    pub sound_switches: crate::sound_switch::Bindings,
}

impl Song {
    /// Prepared songs have a predictable level even if the previous track
    /// was muted or very loud. Keep the shared level for legacy setlists.
    pub(crate) fn playback_gain(&self, previous: f32) -> f32 {
        self.backing_gain.unwrap_or(if self.manual_start || previous <= 0.0 { 0.8 } else { previous })
    }

    pub fn new(name: impl Into<String>, parts: Vec<Part>) -> Self {
        Self {
            name: name.into(),
            stage_layout: StageLayout::default(),
            bpm: None,
            time_sig: None,
            parts,
            backing: None,
            manual_start: false,
            manual_balance: false,
            backing_gain: None,
            follow_parts: false,
            backing_package: None,
            notes: String::new(),
            chart_timing: Vec::new(),
            sound_variants: Vec::new(),
            instruments: Vec::new(),
            sound_switches: Default::default(),
        }
    }
}

/// Kind of ChordPro `{directive:...}` line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChartDirective {
    Title,
    Subtitle,
    Section,
}

/// One inline piece of a lyric/chord line: an optional `[Chord]` tag or plain text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChartSegment {
    Chord(String),
    Text(String),
}

/// One parsed line of a song's notes / ChordPro chart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChartLine {
    Blank,
    Directive { kind: ChartDirective, text: String },
    Line(Vec<ChartSegment>),
}

/// Parse song notes / ChordPro text into structured lines for display.
///
/// Recognizes `{title:...}` / `{t:...}`, `{subtitle:...}` / `{st:...}`,
/// `{comment:...}` / `{c:...}` / `{comment_italic:...}` / `{ci:...}`,
/// `{start_of_chorus}` / `{soc}`, `{start_of_verse}` / `{sov}`,
/// `{start_of_bridge}` / `{sob}` (skipping closing `{end_of_...}` markers),
/// and inline `[Chord]` tags. Plain text without ChordPro markup is preserved
/// verbatim as `ChartLine::Line(vec![ChartSegment::Text(..)])`.
pub fn parse_chart(notes: &str) -> Vec<ChartLine> {
    let mut out = Vec::new();
    for raw in notes.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            out.push(ChartLine::Blank);
            continue;
        }
        if trimmed.starts_with('{') && trimmed.ends_with('}') && trimmed.len() >= 2 {
            let inner = trimmed[1..trimmed.len() - 1].trim();
            let (key_raw, val_raw) = match inner.split_once(':') {
                Some((k, v)) => (k.trim(), Some(v.trim())),
                None => (inner, None),
            };
            let key = key_raw.to_ascii_lowercase();
            match key.as_str() {
                "title" | "t" => {
                    if let Some(v) = val_raw.filter(|v| !v.is_empty()) {
                        out.push(ChartLine::Directive { kind: ChartDirective::Title, text: v.to_string() });
                    }
                    continue;
                }
                "subtitle" | "st" => {
                    if let Some(v) = val_raw.filter(|v| !v.is_empty()) {
                        out.push(ChartLine::Directive { kind: ChartDirective::Subtitle, text: v.to_string() });
                    }
                    continue;
                }
                "comment" | "c" | "comment_italic" | "ci" | "comment_box" | "cb" => {
                    if let Some(v) = val_raw.filter(|v| !v.is_empty()) {
                        out.push(ChartLine::Directive { kind: ChartDirective::Section, text: v.to_string() });
                    }
                    continue;
                }
                "start_of_chorus" | "soc" => {
                    let label = val_raw.filter(|v| !v.is_empty()).unwrap_or("Chorus");
                    out.push(ChartLine::Directive { kind: ChartDirective::Section, text: label.to_string() });
                    continue;
                }
                "start_of_verse" | "sov" => {
                    let label = val_raw.filter(|v| !v.is_empty()).unwrap_or("Verse");
                    out.push(ChartLine::Directive { kind: ChartDirective::Section, text: label.to_string() });
                    continue;
                }
                "start_of_bridge" | "sob" => {
                    let label = val_raw.filter(|v| !v.is_empty()).unwrap_or("Bridge");
                    out.push(ChartLine::Directive { kind: ChartDirective::Section, text: label.to_string() });
                    continue;
                }
                "end_of_chorus" | "eoc" | "end_of_verse" | "eov" | "end_of_bridge" | "eob" => {
                    continue;
                }
                _ => {
                    if let Some(v) = val_raw.filter(|v| !v.is_empty()) {
                        out.push(ChartLine::Directive { kind: ChartDirective::Section, text: format!("{key_raw}: {v}") });
                    }
                    continue;
                }
            }
        }
        out.push(ChartLine::Line(parse_chart_segments(raw)));
    }
    out
}

/// Split one line into inline `[Chord]` and plain text segments.
pub fn parse_chart_segments(line: &str) -> Vec<ChartSegment> {
    let mut segs = Vec::new();
    let mut rest = line;
    while let Some(open) = rest.find('[') {
        let before = &rest[..open];
        let after_open = &rest[open + 1..];
        if let Some(close) = after_open.find(']') {
            let chord = after_open[..close].trim();
            if !chord.is_empty() {
                if !before.is_empty() {
                    segs.push(ChartSegment::Text(before.to_string()));
                }
                segs.push(ChartSegment::Chord(chord.to_string()));
                rest = &after_open[close + 1..];
                continue;
            }
        }
        let literal = &rest[..open + 1];
        if let Some(ChartSegment::Text(prev)) = segs.last_mut() {
            prev.push_str(literal);
        } else {
            segs.push(ChartSegment::Text(literal.to_string()));
        }
        rest = after_open;
    }
    if !rest.is_empty() {
        if let Some(ChartSegment::Text(prev)) = segs.last_mut() {
            prev.push_str(rest);
        } else {
            segs.push(ChartSegment::Text(rest.to_string()));
        }
    }
    segs
}

/// Active position in a [`Setlist`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetlistPos {
    pub song: usize,
    pub part: usize,
}

/// A foot switch of a session saved before #277: a CC from any device.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FootSwitch {
    pub cc: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<u8>,
}

/// The session's setlist: ordered songs, active position, and show controls.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Setlist {
    pub songs: Vec<Song>,
    /// The common rack when no song is selected.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub free_instruments: Vec<InstrumentLayout>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub free_sounds: Vec<SoundGroup>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active: Option<SetlistPos>,
    /// Every show action's learned control, then the devices whose program
    /// change N selects song N+1 (#208), in table order (`normalize`).
    /// Devices are indices: a session names their ports (`hw_ports`, #227).
    #[serde(rename = "show_controls", skip_serializing_if = "Vec::is_empty")]
    pub controls: Vec<ShowControl>,
    /// The foot switches and program-change devices of a session saved before
    /// #277, read only: `normalize` moves them into `controls`.
    #[serde(skip_serializing)]
    pub(crate) next_cc: Option<FootSwitch>,
    #[serde(skip_serializing)]
    pub(crate) prev_cc: Option<FootSwitch>,
    #[serde(skip_serializing)]
    pub(crate) program_devices: Vec<u32>,
}

impl Setlist {
    /// True when the setlist holds nothing at all (so older/plain sessions
    /// omit the `"setlist"` field in `session.json`).
    pub fn is_empty(&self) -> bool {
        self.songs.is_empty()
            && self.free_instruments.is_empty()
            && self.free_sounds.is_empty()
            && self.controls.is_empty()
            && self.next_cc.is_none()
            && self.prev_cc.is_none()
            && self.program_devices.is_empty()
    }

    pub fn has_gates(&self) -> bool {
        self.active.is_some() || !self.free_sounds.is_empty()
    }

    /// Without an active part, every layer is open except standby variants.
    pub fn active_zones(&self) -> [RigZone; MAX_RIGS] {
        match self.current() {
            Some((song, part, _)) => song.zones_for(part),
            None => {
                let mut zones = [RigZone::OPEN; MAX_RIGS];
                for group in &self.free_sounds {
                    for &rig in &group.rigs {
                        if let Some(zone) = zones.get_mut(rig as usize) {
                            zone.live = rig == group.selected;
                        }
                    }
                }
                zones
            }
        }
    }

    /// The active part's rig entries (fader level, pan, key range).
    pub fn recalled_rigs(&self) -> Vec<PartRig> {
        self.current().map_or_else(Vec::new, |(_, part, _)| part.rigs.clone())
    }

    /// The active part's stored knobs whose unit is in `graph`.
    pub fn recalled_params(&self, graph: &Graph) -> Vec<ParamValue> {
        let Some((_, part, _)) = self.current() else { return Vec::new() };
        part.params.iter().filter(|p| graph.node(p.node).is_some()).copied().collect()
    }

    /// The active part's stored CLAP plugin knobs whose unit is in `graph` (#275).
    pub fn recalled_plugin_params(&self, graph: &Graph) -> Vec<ParamValue> {
        let Some((_, part, _)) = self.current() else { return Vec::new() };
        part.plugin_params.iter().filter(|p| graph.node(p.node).is_some()).copied().collect()
    }

    /// The active part's stored effect-chain bypasses whose effect is in `graph` (#275).
    pub fn recalled_fx(&self, graph: &Graph) -> Vec<FxBypass> {
        let Some((_, part, _)) = self.current() else { return Vec::new() };
        part.fx.iter().filter(|f| graph.node(f.node).is_some()).copied().collect()
    }

    /// Default rig index when creating a song/part with no explicit rigs.
    pub fn default_part_rig(&self, preferred: u8, rigs: usize) -> Option<u8> {
        let rigs = rigs.min(MAX_RIGS) as u8;
        if rigs == 0 {
            None
        } else if preferred < rigs {
            Some(preferred)
        } else {
            Some(0)
        }
    }

    /// The currently active `(song, part)` if any.
    pub fn current(&self) -> Option<(&Song, &Part, SetlistPos)> {
        let pos = self.active?;
        let song = self.songs.get(pos.song)?;
        let part = song.parts.get(pos.part)?;
        Some((song, part, pos))
    }

    /// Mutable access to the currently active `(part, pos)` if any.
    pub fn current_part_mut(&mut self) -> Option<(&mut Part, SetlistPos)> {
        let pos = self.active?;
        let song = self.songs.get_mut(pos.song)?;
        let part = song.parts.get_mut(pos.part)?;
        Some((part, pos))
    }

    /// Every part in setlist order as the engine steps through it on a foot
    /// switch (#261). Songs without parts add nothing.
    pub fn show_parts(&self) -> Vec<ShowPart> {
        self.iter_show_parts().collect()
    }

    /// The UI compares this stream with the published table every frame.
    pub(crate) fn iter_show_parts(&self) -> impl Iterator<Item = ShowPart> + '_ {
        self.songs
            .iter()
            .enumerate()
            .flat_map(|(i, song)| {
                song.parts.iter().map(move |part| ShowPart {
                    song: i,
                    at_seconds: if song.follow_parts { part.at_seconds } else { None },
                    zones: song.zones_for(part),
                })
            })
    }

    /// Replace a song's parts.
    pub fn replace_parts(&mut self, song: usize, parts: Vec<Part>) {
        if let Some(s) = self.songs.get_mut(song) {
            s.parts = parts;
        }
    }

    /// The active part's index in `show_parts`.
    pub fn active_index(&self) -> Option<usize> {
        let (_, _, pos) = self.current()?;
        Some(self.songs[..pos.song].iter().map(|s| s.parts.len()).sum::<usize>() + pos.part)
    }

    /// The position of `show_parts()[index]`.
    pub fn pos_at(&self, index: usize) -> Option<SetlistPos> {
        let mut first = 0;
        for (song, s) in self.songs.iter().enumerate() {
            if index < first + s.parts.len() {
                return Some(SetlistPos { song, part: index - first });
            }
            first += s.parts.len();
        }
        None
    }

    /// The show controls as the engine's table. `controls` is in table
    /// order: the learned actions first, so a control naming one program
    /// goes before a device that takes every program.
    pub fn show_controls(&self) -> ShowControls {
        let mut t = NO_SHOW_CONTROLS;
        for (slot, c) in t.iter_mut().zip(&self.controls) {
            *slot = Some(*c);
        }
        t
    }

    /// The control learned for `action`.
    pub fn control_of(&self, action: ShowAction) -> Option<ShowControl> {
        self.controls.iter().copied().find(|c| c.action == action && c.action != ShowAction::SongOfProgram)
    }

    /// Learn `msg` from `device` for `action` (one of `ShowAction::LEARNED`),
    /// in place of its control. Another action that took the same message
    /// lets go of it, so one press never does two things. Returns that action.
    pub fn learn(&mut self, action: ShowAction, device: Option<u32>, msg: ShowMsg) -> Option<ShowAction> {
        self.learn_with_channel(action, device, None, msg)
    }

    /// Learn `msg` from `(device, channel)` for `action`.
    pub fn learn_with_channel(
        &mut self,
        action: ShowAction,
        device: Option<u32>,
        channel: Option<u8>,
        msg: ShowMsg,
    ) -> Option<ShowAction> {
        let channel = channel.map(|c| c & 0x0F);
        let control = ShowControl { device, channel, msg, action };
        let overlaps = |c: &ShowControl| {
            c.msg == msg
                && (c.device.is_none() || device.is_none() || c.device == device)
                && (c.channel.is_none() || channel.is_none() || c.channel == channel)
        };
        let taken = self.controls.iter().find(|c| c.action != action && c.action != ShowAction::SongOfProgram && overlaps(c)).map(|c| c.action);
        self.controls.retain(|c| c.action == ShowAction::SongOfProgram || (c.action != action && !overlaps(c)));
        self.controls.push(control);
        self.sort_controls();
        taken
    }

    /// Clear the control learned for `action`.
    pub fn forget(&mut self, action: ShowAction) {
        self.controls.retain(|c| c.action != action || action == ShowAction::SongOfProgram);
    }

    /// Whether device `d`'s program change selects the song (#208).
    pub fn program_selects_song(&self, d: u32) -> bool {
        self.controls.iter().any(|c| c.action == ShowAction::SongOfProgram && c.device == Some(d))
    }

    /// The devices whose program change selects the song.
    pub fn program_devices(&self) -> impl Iterator<Item = u32> + '_ {
        self.controls.iter().filter(|c| c.action == ShowAction::SongOfProgram).filter_map(|c| c.device)
    }

    /// Past `MAX_PROGRAM_DEVICES`, turning one on does nothing.
    pub fn set_program_selects_song(&mut self, d: u32, on: bool) {
        self.controls.retain(|c| !(c.action == ShowAction::SongOfProgram && c.device == Some(d)));
        if on && self.program_devices().count() < MAX_PROGRAM_DEVICES {
            self.controls.push(ShowControl { device: Some(d), channel: None, msg: ShowMsg::AnyProgram, action: ShowAction::SongOfProgram });
            self.sort_controls();
        }
    }

    /// Table order: learned actions as `ShowAction::LEARNED` lists them,
    /// then program devices by index.
    fn sort_controls(&mut self) {
        let rank = |c: &ShowControl| (ShowAction::ALL.iter().position(|&a| a == c.action), c.device);
        self.controls.sort_by_key(rank);
    }

    /// Select `(song, part)` if it exists.
    pub fn select(&mut self, song: usize, part: usize) -> Option<SetlistPos> {
        let s = self.songs.get(song)?;
        if part >= s.parts.len() {
            return None;
        }
        let pos = SetlistPos { song, part };
        self.active = Some(pos);
        Some(pos)
    }

    /// Step to the next part (crossing into the next song's first part).
    /// If nothing is active yet and songs exist, activates `(0, 0)`.
    /// Returns `Some(new_pos)` if the active position changed, `None` at the end.
    pub fn next_part(&mut self) -> Option<SetlistPos> {
        let Some(pos) = self.active else {
            return self.first_non_empty_pos().inspect(|&p| self.active = Some(p));
        };
        if let Some(song) = self.songs.get(pos.song) {
            if pos.part + 1 < song.parts.len() {
                let next = SetlistPos { song: pos.song, part: pos.part + 1 };
                self.active = Some(next);
                return Some(next);
            }
        }
        for si in (pos.song + 1)..self.songs.len() {
            if self.playable(si) {
                let next = SetlistPos { song: si, part: 0 };
                self.active = Some(next);
                return Some(next);
            }
        }
        None
    }

    /// A song stepping can land on: it has parts.
    fn playable(&self, song: usize) -> bool {
        self.songs.get(song).is_some_and(|s| !s.parts.is_empty())
    }

    /// Step to the previous part (crossing into the previous song's last part).
    /// If nothing is active yet and songs exist, activates `(0, 0)`.
    /// Returns `Some(new_pos)` if the active position changed, `None` at the start.
    pub fn prev_part(&mut self) -> Option<SetlistPos> {
        let Some(pos) = self.active else {
            return self.first_non_empty_pos().inspect(|&p| self.active = Some(p));
        };
        if pos.part > 0 {
            let prev = SetlistPos { song: pos.song, part: pos.part - 1 };
            self.active = Some(prev);
            return Some(prev);
        }
        for si in (0..pos.song).rev() {
            let n = self.songs[si].parts.len();
            if self.playable(si) {
                let prev = SetlistPos { song: si, part: n - 1 };
                self.active = Some(prev);
                return Some(prev);
            }
        }
        None
    }

    /// Step to part 0 of the next song.
    pub fn next_song(&mut self) -> Option<SetlistPos> {
        let next = SetlistPos { song: self.upcoming_song()?, part: 0 };
        self.active = Some(next);
        Some(next)
    }

    /// The song [`Self::next_song`] steps to: the first playable song after
    /// the active one, or the first playable song when none is active.
    pub fn upcoming_song(&self) -> Option<usize> {
        let from = self.active.map_or(0, |p| p.song + 1);
        (from..self.songs.len()).find(|&si| self.playable(si))
    }

    /// Step to part 0 of the previous song.
    pub fn prev_song(&mut self) -> Option<SetlistPos> {
        let Some(pos) = self.active else {
            return self.first_non_empty_pos().inspect(|&p| self.active = Some(p));
        };
        for si in (0..pos.song).rev() {
            if self.playable(si) {
                let prev = SetlistPos { song: si, part: 0 };
                self.active = Some(prev);
                return Some(prev);
            }
        }
        None
    }

    fn first_non_empty_pos(&self) -> Option<SetlistPos> {
        (0..self.songs.len()).find(|&si| self.playable(si)).map(|song| SetlistPos { song, part: 0 })
    }

    /// Clamp or clear `active` so it always points to a valid `(song, part)`.
    pub fn clamp_active(&mut self) {
        let Some(pos) = self.active else { return };
        if self.songs.is_empty() {
            self.active = None;
            return;
        }
        let song = pos.song.min(self.songs.len() - 1);
        let parts = self.songs[song].parts.len();
        if parts == 0 {
            self.active = self.first_non_empty_pos();
        } else {
            self.active = Some(SetlistPos { song, part: pos.part.min(parts - 1) });
        }
    }

    /// Move a song from `from` to `to`, keeping `active` pointing at the same song.
    pub fn move_song(&mut self, from: usize, to: usize) -> bool {
        if from >= self.songs.len() || to >= self.songs.len() || from == to {
            return false;
        }
        let song = self.songs.remove(from);
        self.songs.insert(to, song);
        if let Some(pos) = &mut self.active {
            if pos.song == from {
                pos.song = to;
            } else if from < to && pos.song > from && pos.song <= to {
                pos.song -= 1;
            } else if to < from && pos.song >= to && pos.song < from {
                pos.song += 1;
            }
        }
        true
    }

    /// Reorder one part inside `song`, keeping `active` on the same part.
    pub fn move_part(&mut self, song: usize, from: usize, to: usize) -> bool {
        let Some(s) = self.songs.get_mut(song) else {
            return false;
        };
        if from >= s.parts.len() || to >= s.parts.len() || from == to {
            return false;
        }
        let part = s.parts.remove(from);
        s.parts.insert(to, part);
        if let Some(pos) = &mut self.active {
            if pos.song == song {
                if pos.part == from {
                    pos.part = to;
                } else if from < to && pos.part > from && pos.part <= to {
                    pos.part -= 1;
                } else if to < from && pos.part >= to && pos.part < from {
                    pos.part += 1;
                }
            }
        }
        true
    }

    /// Duplicate part `index` in `song` right after the original, keeping `active` on the same part.
    pub fn duplicate_part(&mut self, song: usize, index: usize) -> Option<usize> {
        let s = self.songs.get_mut(song)?;
        let mut copy = s.parts.get(index)?.clone();
        copy.name = format!("{} copy", copy.name);
        copy.at_seconds = None;
        let at = index + 1;
        s.parts.insert(at, copy);
        if let Some(pos) = &mut self.active {
            if pos.song == song && pos.part > index {
                pos.part += 1;
            }
        }
        Some(at)
    }

    /// Remove song `index`, updating `active` cleanly.
    pub fn remove_song(&mut self, index: usize) -> Option<Song> {
        if index >= self.songs.len() {
            return None;
        }
        let removed = self.songs.remove(index);
        if let Some(pos) = self.active {
            if self.songs.is_empty() {
                self.active = None;
            } else if pos.song == index {
                let song = index.min(self.songs.len() - 1);
                let part = 0;
                self.active = if self.songs[song].parts.is_empty() {
                    self.first_non_empty_pos()
                } else {
                    Some(SetlistPos { song, part })
                };
            } else if pos.song > index {
                self.active = Some(SetlistPos { song: pos.song - 1, part: pos.part });
            }
        }
        Some(removed)
    }

    /// Remap every rig index and node id (rule 44: rig add/delete, canonicalization).
    pub fn remap(
        &self,
        rig_map: impl Fn(u8) -> Option<u8>,
        node_map: impl Fn(NodeId) -> Option<NodeId>,
    ) -> Self {
        let mut out = self.clone();
        groups::remap(&mut out.free_instruments, &node_map);
        sounds::remap_choices(&mut out.free_sounds, &mut [], &rig_map);
        for song in &mut out.songs {
            groups::remap(&mut song.instruments, &node_map);
            song.remap_sounds(&rig_map);
            for part in &mut song.parts {
                let mut rigs = Vec::with_capacity(part.rigs.len());
                for pr in &part.rigs {
                    if let Some(new_rig) = rig_map(pr.rig) {
                        if !rigs.iter().any(|r: &PartRig| r.rig == new_rig) {
                            rigs.push(PartRig { rig: new_rig, ..*pr });
                        }
                    }
                }
                rigs.sort_by_key(|r| r.rig);
                part.rigs = rigs;

                let mut params = Vec::with_capacity(part.params.len());
                for p in &part.params {
                    if let Some(new_node) = node_map(p.node) {
                        params.push(ParamValue { node: new_node, ..*p });
                    }
                }
                params.sort_by_key(|p| (p.node, p.param));
                params.dedup_by_key(|p| (p.node, p.param));
                part.params = params;

                let mut plugin_params = Vec::with_capacity(part.plugin_params.len());
                for p in &part.plugin_params {
                    if let Some(new_node) = node_map(p.node) {
                        plugin_params.push(ParamValue { node: new_node, ..*p });
                    }
                }
                plugin_params.sort_by_key(|p| (p.node, p.param));
                plugin_params.dedup_by_key(|p| (p.node, p.param));
                part.plugin_params = plugin_params;

                let mut fx = Vec::with_capacity(part.fx.len());
                for f in &part.fx {
                    if let Some(new_node) = node_map(f.node) {
                        fx.push(FxBypass { node: new_node, bypass: f.bypass });
                    }
                }
                fx.sort_by_key(|f| f.node);
                fx.dedup_by_key(|f| f.node);
                part.fx = fx;
            }
        }
        out.clamp_active();
        out
    }

    /// Drop references to rigs or nodes no longer present in `graph`.
    pub fn prune_to_graph(&mut self, graph: &Graph) {
        let has_rig = |r: u8| graph.nodes.iter().any(|n| n.rig == r);
        let keep = |id| graph.node(id).map(|_| id);
        groups::remap(&mut self.free_instruments, keep);
        sounds::remap_choices(&mut self.free_sounds, &mut [], |r| has_rig(r).then_some(r));
        for song in &mut self.songs {
            groups::remap(&mut song.instruments, keep);
            song.remap_sounds(|r| has_rig(r).then_some(r));
            for part in &mut song.parts {
                part.rigs.retain(|pr| has_rig(pr.rig));
                part.params.retain(|p| graph.node(p.node).is_some());
                part.plugin_params.retain(|p| graph.node(p.node).is_some());
                part.fx.retain(|f| graph.node(f.node).is_some());
            }
        }
        self.clamp_active();
    }

    /// Normalize hand-edited values on load (time signatures, key bounds, etc.).
    pub fn normalize(&mut self) {
        for song in &mut self.songs {
            if let Some(bpm) = song.bpm {
                song.bpm = Some(bpm.clamp(20.0, 300.0));
            }
            if let Some(sig) = song.time_sig {
                song.time_sig = Some(TimeSig::normalized(sig.num, sig.den));
            }
            for part in &mut song.parts {
                for pr in &mut part.rigs {
                    let lo = pr.key_lo.min(127);
                    let hi = pr.key_hi.min(127);
                    pr.key_lo = lo.min(hi);
                    pr.key_hi = lo.max(hi);
                    pr.transpose = pr.transpose.clamp(-48, 48);
                    if !pr.level.is_finite() {
                        pr.level = 1.0;
                    } else {
                        pr.level = pr.level.clamp(0.0, 1.0);
                    }
                    pr.pan = pr.pan.filter(|p| p.is_finite()).map(|p| p.clamp(-1.0, 1.0));
                }
                part.rigs.sort_by_key(|r| r.rig);
                part.rigs.dedup_by_key(|r| r.rig);
                part.plugin_params.sort_by_key(|p| (p.node, p.param));
                part.plugin_params.dedup_by_key(|p| (p.node, p.param));
                part.fx.sort_by_key(|f| f.node);
                part.fx.dedup_by_key(|f| f.node);
            }
        }
        self.normalize_controls();
        self.clamp_active();
    }

    /// One control per learned action and one per program device, at most
    /// as many as the engine's table has slots, in table order. A session
    /// saved before #277 brings its foot switches and program-change devices.
    fn normalize_controls(&mut self) {
        for (fs, action) in [(self.next_cc.take(), ShowAction::NextPart), (self.prev_cc.take(), ShowAction::PrevPart)] {
            if let Some(fs) = fs.filter(|_| self.control_of(action).is_none()) {
                self.controls.push(ShowControl { device: None, channel: fs.channel, msg: ShowMsg::Cc(fs.cc), action });
            }
        }
        for d in std::mem::take(&mut self.program_devices) {
            self.controls.push(ShowControl { device: Some(d), channel: None, msg: ShowMsg::AnyProgram, action: ShowAction::SongOfProgram });
        }
        for c in &mut self.controls {
            c.channel = c.channel.map(|ch| ch & 0x0F);
            c.msg = match c.msg {
                ShowMsg::Cc(n) => ShowMsg::Cc(n & 0x7F),
                ShowMsg::Note(n) => ShowMsg::Note(n & 0x7F),
                ShowMsg::Program(n) => ShowMsg::Program(n & 0x7F),
                ShowMsg::AnyProgram => ShowMsg::AnyProgram,
            };
        }
        let program_row = |c: &ShowControl| c.msg == ShowMsg::AnyProgram && c.device.is_some();
        self.controls.retain(|c| (c.action == ShowAction::SongOfProgram) == program_row(c));
        self.sort_controls();
        let mut seen = Vec::new();
        self.controls.retain(|c| {
            let key = if c.action == ShowAction::SongOfProgram { (c.action, c.device) } else { (c.action, None) };
            let first = !seen.contains(&key);
            seen.push(key);
            first
        });
        let mut programs = 0;
        self.controls.retain(|c| {
            programs += usize::from(c.action == ShowAction::SongOfProgram);
            programs <= MAX_PROGRAM_DEVICES || c.action != ShowAction::SongOfProgram
        });
    }

    /// Plain-language integrity check run by `Session::validate`.
    pub fn validate(&self, graph: &Graph) -> Result<()> {
        groups::validate(&self.free_instruments, graph)?;
        if let Err(message) = sounds::check_layout(&self.free_sounds, |rig| graph.nodes.iter().any(|n| n.rig == rig)) {
            bail!("Free play. {message}");
        }
        for (si, song) in self.songs.iter().enumerate() {
            groups::validate(&song.instruments, graph)?;
            if song.name.trim().is_empty() {
                bail!("Setlist song {} needs a name.", si + 1);
            }
            if song.parts.is_empty() {
                bail!("Setlist song '{}' needs at least one part.", song.name);
            }
            if song.backing_gain.is_some_and(|gain| !(0.0..=1.0).contains(&gain)) {
                bail!("Song '{}' needs a playback level between 0 and 1.", song.name);
            }
            if let Err(e) = check_part_times(&song.parts) { bail!("Song '{}'. {e}", song.name); }
            if let Err(message) = sounds::check_layout(&song.sound_variants, |rig| graph.nodes.iter().any(|n| n.rig == rig)) {
                bail!("Setlist song '{}'. {message}", song.name);
            }
            if let Some(bpm) = song.bpm {
                if !bpm.is_finite() || !(20.0..=300.0).contains(&bpm) {
                    bail!("Setlist song '{}' has a tempo outside 20..300 BPM.", song.name);
                }
            }
            for (pi, part) in song.parts.iter().enumerate() {
                if part.name.trim().is_empty() {
                    bail!("Setlist song '{}' part {} needs a name.", song.name, pi + 1);
                }
                for pr in &part.rigs {
                    if pr.rig as usize >= MAX_RIGS {
                        bail!(
                            "Setlist song '{}' part '{}' references rack {} (at most {} racks).",
                            song.name,
                            part.name,
                            usize::from(pr.rig) + 1,
                            MAX_RIGS
                        );
                    }
                    if !pr.level.is_finite() || !(0.0..=1.0).contains(&pr.level) {
                        bail!(
                            "Setlist song '{}' part '{}' has a rack level outside 0..1.",
                            song.name,
                            part.name
                        );
                    }
                    if let Some(pan) = pr.pan {
                        if !pan.is_finite() || !(-1.0..=1.0).contains(&pan) {
                            bail!(
                                "Setlist song '{}' part '{}' has a rack pan outside -1..1.",
                                song.name,
                                part.name
                            );
                        }
                    }
                }
                for p in &part.params {
                    if graph.node(p.node).is_none() {
                        bail!(
                            "Setlist song '{}' part '{}' stores a knob for node {} which is no longer in the patch.",
                            song.name,
                            part.name,
                            p.node
                        );
                    }
                    if !p.value.is_finite() {
                        bail!(
                            "Setlist song '{}' part '{}' has a non-finite knob value.",
                            song.name,
                            part.name
                        );
                    }
                }
                for p in &part.plugin_params {
                    if graph.node(p.node).is_none() {
                        bail!(
                            "Setlist song '{}' part '{}' stores a plugin knob for node {} which is no longer in the patch.",
                            song.name,
                            part.name,
                            p.node
                        );
                    }
                    if !p.value.is_finite() {
                        bail!(
                            "Setlist song '{}' part '{}' has a non-finite plugin knob value.",
                            song.name,
                            part.name
                        );
                    }
                }
                for f in &part.fx {
                    if graph.node(f.node).is_none() {
                        bail!(
                            "Setlist song '{}' part '{}' stores an effect bypass for node {} which is no longer in the patch.",
                            song.name,
                            part.name,
                            f.node
                        );
                    }
                }
            }
        }
        if let Some(pos) = self.active {
            match self.songs.get(pos.song) {
                Some(s) if pos.part < s.parts.len() => {}
                _ => bail!("Setlist active position ({}, {}) is out of range.", pos.song, pos.part),
            }
        }
        Ok(())
    }
}

/// A song's backing track as a tool gives it: an absolute path, or
/// nothing (None or empty clears it).
pub fn backing_path(path: Option<&str>) -> Result<Option<String>, String> {
    match path.map(str::trim).filter(|p| !p.is_empty()) {
        None => Ok(None),
        Some(p) if std::path::Path::new(p).is_absolute() => Ok(Some(p.to_string())),
        Some(p) => Err(format!("backing must be the absolute path of an audio file, not '{p}'")),
    }
}

/// Format a MIDI note number (0..=127) as a short name like `"C3"`, `"F#4"`.
pub fn note_label(note: u8) -> String {
    const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    let n = note.min(127);
    let oct = (n as i32 / 12) - 1;
    format!("{}{oct}", NAMES[(n % 12) as usize])
}

/// Parse a MIDI note number or name (`"60"`, `"C4"`, `"F#3"`, `"Bb2"`).
pub fn parse_note(s: &str) -> Option<u8> {
    let t = s.trim();
    if let Ok(n) = t.parse::<u8>() {
        return (n <= 127).then_some(n);
    }
    let bytes = t.as_bytes();
    if bytes.len() < 2 {
        return None;
    }
    let base: i32 = match bytes[0].to_ascii_uppercase() {
        b'C' => 0,
        b'D' => 2,
        b'E' => 4,
        b'F' => 5,
        b'G' => 7,
        b'A' => 9,
        b'B' => 11,
        _ => return None,
    };
    let (acc, rest) = match bytes[1] {
        b'#' => (1, &t[2..]),
        b'b' | b'B' => (-1, &t[2..]),
        _ => (0, &t[1..]),
    };
    let oct: i32 = rest.parse().ok()?;
    let midi = (oct + 1) * 12 + base + acc;
    (0..=127).contains(&midi).then_some(midi as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_setlist() -> Setlist {
        let mut s1 = Song::new(
            "Opener",
            vec![
                Part::new("Verse", vec![PartRig::new(0)]),
                Part::new(
                    "Chorus",
                    vec![
                        PartRig { rig: 0, key_lo: 0, key_hi: 59, transpose: 0, level: 0.9, ..PartRig::default() },
                        PartRig { rig: 1, key_lo: 60, key_hi: 127, transpose: 12, level: 0.8, ..PartRig::default() },
                    ],
                ),
            ],
        );
        s1.bpm = Some(118.0);
        s1.time_sig = Some(TimeSig::normalized(4, 4));
        let mut s2 = Song::new("Ballad", vec![Part::new("Main", vec![PartRig::new(1)])]);
        s2.bpm = Some(74.0);
        s2.time_sig = Some(TimeSig::normalized(3, 4));
        Setlist { songs: vec![s1, s2], ..Setlist::default() }
    }

    /// #208: each device chosen for it becomes a control that takes every
    /// program change from that device, after the learned actions.
    #[test]
    fn devices_chosen_for_program_changes_become_song_select_controls_and_are_saved() {
        let mut sl = sample_setlist();
        sl.learn(ShowAction::PrevPart, Some(2), ShowMsg::Cc(81));
        sl.set_program_selects_song(4, true);
        sl.set_program_selects_song(1, true);
        sl.set_program_selects_song(4, true);
        assert_eq!(sl.program_devices().collect::<Vec<_>>(), [1, 4]);
        let song_select = |d| Some(ShowControl { device: Some(d), channel: None, msg: ShowMsg::AnyProgram, action: ShowAction::SongOfProgram });
        let t = sl.show_controls();
        assert!(t[0].is_some_and(|c| c.msg == ShowMsg::Cc(81) && c.action == ShowAction::PrevPart));
        assert_eq!(t[1..4], [song_select(1), song_select(4), None]);

        let text = serde_json::to_string(&sl).unwrap();
        assert!(text.contains(r#"{"device":1,"msg":"any_program","action":"song_of_program"}"#), "{text}");
        assert_eq!(serde_json::from_str::<Setlist>(&text).unwrap(), sl);
        sl.set_program_selects_song(1, false);
        sl.set_program_selects_song(4, false);
        sl.forget(ShowAction::PrevPart);
        assert!(!serde_json::to_string(&sl).unwrap().contains("show_controls"), "nothing chosen, nothing saved");
        let mut only = Setlist::default();
        only.set_program_selects_song(0, true);
        assert!(!only.is_empty(), "a setlist that only chose a device is saved");

        for action in ShowAction::LEARNED {
            sl.learn(action, None, ShowMsg::Note(action as u8));
        }
        for d in 0..16 {
            sl.set_program_selects_song(d, true);
        }
        assert_eq!(sl.program_devices().count(), MAX_PROGRAM_DEVICES, "no more devices than the table has slots");
        let t = sl.show_controls();
        assert!(sl.program_devices().all(|d| t.contains(&song_select(d))), "every device that shows On selects songs");
        assert!(ShowAction::LEARNED.iter().all(|&a| t.iter().flatten().any(|c| c.action == a)), "and every action keeps its control");
    }

    /// #277: one control per action; learning a message another action had
    /// moves it, so one press never does two things.
    #[test]
    fn a_learned_message_belongs_to_one_action() {
        let mut sl = Setlist::default();
        assert_eq!(sl.learn(ShowAction::NextPart, Some(1), ShowMsg::Cc(80)), None);
        assert_eq!(sl.learn(ShowAction::NextPart, Some(1), ShowMsg::Note(36)), None, "a relearn replaces the action's control");
        assert_eq!(sl.control_of(ShowAction::NextPart).map(|c| c.msg), Some(ShowMsg::Note(36)));
        assert_eq!(sl.learn(ShowAction::Panic, None, ShowMsg::Note(36)), Some(ShowAction::NextPart));
        assert_eq!(sl.control_of(ShowAction::NextPart), None);
        sl.learn(ShowAction::MasterMute, Some(2), ShowMsg::Note(37));
        assert_eq!(sl.learn(ShowAction::Tuner, Some(3), ShowMsg::Note(37)), None, "the same note on another device is another control");
        assert_eq!(sl.controls.len(), 3);
        assert_eq!(sl.show_controls().iter().flatten().map(|c| c.action).collect::<Vec<_>>(), [ShowAction::Panic, ShowAction::Tuner, ShowAction::MasterMute]);
    }

    /// A session saved before #277 kept two foot switches and a program_devices
    /// list (#208) beside the controls.
    #[test]
    fn a_session_with_the_old_foot_switches_loads_them_as_controls() {
        let mut sl: Setlist = serde_json::from_str(r#"{"next_cc":{"cc":80},"prev_cc":{"cc":209,"channel":3},"program_devices":[2,1,2]}"#).unwrap();
        assert!(!sl.is_empty());
        sl.normalize();
        assert_eq!(sl.control_of(ShowAction::NextPart), Some(ShowControl { device: None, channel: None, msg: ShowMsg::Cc(80), action: ShowAction::NextPart }));
        assert_eq!(sl.control_of(ShowAction::PrevPart), Some(ShowControl { device: None, channel: Some(3), msg: ShowMsg::Cc(81), action: ShowAction::PrevPart }));
        assert_eq!(sl.program_devices().collect::<Vec<_>>(), [1, 2]);
        let text = serde_json::to_string(&sl).unwrap();
        assert!(!text.contains("next_cc") && !text.contains("program_devices") && text.contains(r#""msg":{"cc":80}"#) && text.contains(r#""action":"song_of_program""#), "{text}");
    }

    #[test]
    fn stepping_crosses_song_boundaries_and_stops_at_ends() {
        let mut sl = sample_setlist();
        assert_eq!(sl.active_zones(), [RigZone::OPEN; MAX_RIGS], "inactive setlist leaves every rack open");
        assert_eq!(sl.next_part(), Some(SetlistPos { song: 0, part: 0 }));
        assert_eq!(sl.next_part(), Some(SetlistPos { song: 0, part: 1 }));
        let z = sl.active_zones();
        assert!(z[0].live && z[0].key_lo == 0 && z[0].key_hi == 59);
        assert!(z[1].live && z[1].key_lo == 60 && z[1].key_hi == 127 && z[1].transpose == 12);
        assert!(!z[2].live, "rack 2 is not in this part");
        assert_eq!(sl.next_part(), Some(SetlistPos { song: 1, part: 0 }));
        assert_eq!(sl.next_part(), None, "stops at the end");
        assert_eq!(sl.prev_part(), Some(SetlistPos { song: 0, part: 1 }));
        assert_eq!(sl.prev_part(), Some(SetlistPos { song: 0, part: 0 }));
        assert_eq!(sl.prev_part(), None, "stops at the start");
        assert_eq!(sl.upcoming_song(), Some(1));
        assert_eq!(sl.next_song(), Some(SetlistPos { song: 1, part: 0 }));
        assert_eq!(sl.upcoming_song(), None, "the last song has none after it");
        assert_eq!(sl.prev_song(), Some(SetlistPos { song: 0, part: 0 }));
    }

    #[test]
    fn the_engines_part_table_steps_like_next_part() {
        let mut sl = sample_setlist();
        sl.songs.insert(1, Song::new("Empty", vec![]));
        let parts = sl.show_parts();
        assert_eq!(parts.len(), 3, "a song without parts adds none");
        assert_eq!(sl.active_index(), None);
        let mut i = 0;
        sl.next_part();
        loop {
            assert_eq!((sl.active_index(), sl.pos_at(i)), (Some(i), sl.active));
            assert_eq!(parts[i].zones, sl.active_zones(), "the level-aware zones of the part");
            if sl.next_part().is_none() {
                break;
            }
            i += 1;
        }
        assert_eq!((i, sl.active), (2, Some(SetlistPos { song: 2, part: 0 })));
        assert_eq!(sl.pos_at(3), None);
    }

    #[test]
    fn remap_follows_rig_deletion_and_node_renumbering() {
        let mut sl = sample_setlist();
        sl.songs[0].parts[1].set_param(10, 0, 0.42);
        sl.songs[0].parts[1].set_param(20, 1, 0.77);
        sl.active = Some(SetlistPos { song: 0, part: 1 });
        // Delete rig 0 (rig 1 shifts to rig 0), node 20 shifts to 5, node 10 gone.
        let remapped = sl.remap(
            |r| if r == 0 { None } else { Some(r - 1) },
            |n| if n == 20 { Some(5) } else { None },
        );
        let chorus = &remapped.songs[0].parts[1];
        assert_eq!(chorus.rigs.len(), 1);
        assert_eq!(chorus.rigs[0].rig, 0);
        assert_eq!(chorus.rigs[0].transpose, 12);
        assert_eq!(chorus.params, vec![ParamValue { node: 5, param: 1, value: 0.77 }]);
    }

    #[test]
    fn move_and_remove_song_keep_active_cursor_sane() {
        let mut sl = sample_setlist();
        sl.active = Some(SetlistPos { song: 0, part: 1 });
        assert!(sl.move_song(0, 1));
        assert_eq!(sl.active, Some(SetlistPos { song: 1, part: 1 }));
        assert!(sl.remove_song(1).is_some());
        assert_eq!(sl.active, Some(SetlistPos { song: 0, part: 0 }));
    }

    #[test]
    fn move_and_duplicate_part_keep_active_cursor_sane() {
        let mut sl = sample_setlist();
        sl.songs[0].parts.push(Part::new("Bridge", vec![PartRig::new(1)]));
        sl.active = Some(SetlistPos { song: 0, part: 1 });
        assert!(sl.move_part(0, 1, 0));
        assert_eq!(sl.songs[0].parts[0].name, "Chorus");
        assert_eq!(sl.active, Some(SetlistPos { song: 0, part: 0 }));
        assert!(sl.move_part(0, 2, 0));
        assert_eq!(sl.active, Some(SetlistPos { song: 0, part: 1 }));
        assert_eq!(sl.duplicate_part(0, 0), Some(1));
        assert_eq!(sl.songs[0].parts[1].name, "Bridge copy");
        assert_eq!(sl.active, Some(SetlistPos { song: 0, part: 2 }));
    }

    #[test]
    fn note_label_and_parse_round_trip() {
        assert_eq!(note_label(60), "C4");
        assert_eq!(parse_note("C4"), Some(60));
        assert_eq!(parse_note("F#3"), Some(54));
        assert_eq!(parse_note("Bb2"), Some(46));
        assert_eq!(parse_note("60"), Some(60));
        assert_eq!(parse_note("128"), None);
    }

    #[test]
    fn song_notes_round_trip_and_backwards_compat() {
        // Old session JSON without `notes` deserializes cleanly to empty string.
        let legacy = r#"{"name":"Old Song","parts":[{"name":"Main","rigs":[]}]}"#;
        let old: Song = serde_json::from_str(legacy).unwrap();
        assert_eq!(old.notes, "");
        assert_eq!(old.stage_layout, StageLayout::Split);
        assert!(serde_json::to_value(&old).unwrap().get("stage_layout").is_none());

        // Empty notes are omitted from serialized JSON.
        let json_empty = serde_json::to_string(&old).unwrap();
        assert!(!json_empty.contains("\"notes\""), "empty notes should be skipped: {json_empty}");

        // Non-empty notes round-trip verbatim.
        let mut s = Song::new("Charted", vec![Part::new("Verse", vec![PartRig::new(0)])]);
        s.stage_layout = StageLayout::Controls;
        s.notes = "{c: Intro}\n[Am]Let's [G]go".into();
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains("\"notes\""));
        let back: Song = serde_json::from_str(&json).unwrap();
        assert_eq!(back, s);

        // `rack` is canonical; legacy `performance` still deserializes to Rack.
        let mut r = Song::new("Modelled", vec![Part::new("Main", vec![PartRig::new(0)])]);
        r.stage_layout = StageLayout::Rack;
        let r_json = serde_json::to_string(&r).unwrap();
        assert!(r_json.contains("\"stage_layout\":\"rack\""), "{r_json}");
        assert_eq!(serde_json::from_str::<Song>(&r_json).unwrap().stage_layout, StageLayout::Rack);
        let legacy_perf = r#"{"name":"Legacy Perf","stage_layout":"performance","parts":[{"name":"Main","rigs":[]}]}"#;
        assert_eq!(serde_json::from_str::<Song>(legacy_perf).unwrap().stage_layout, StageLayout::Rack);
    }

    #[test]
    fn chordpro_parser_extracts_chords_comments_and_plain_lines() {
        let text = "\
{title: Moonlight Drive}
{st: Key of Am}
{c: Verse 1}
[Am]Let's swim to the [G]moon, uh [Fmaj7]huh

{soc}
Plain lyric line without chords
[C][G/B]Two chords together
{eoc}
Unclosed [bracket stays literal
";
        let lines = parse_chart(text);
        assert_eq!(
            lines,
            vec![
                ChartLine::Directive { kind: ChartDirective::Title, text: "Moonlight Drive".into() },
                ChartLine::Directive { kind: ChartDirective::Subtitle, text: "Key of Am".into() },
                ChartLine::Directive { kind: ChartDirective::Section, text: "Verse 1".into() },
                ChartLine::Line(vec![
                    ChartSegment::Chord("Am".into()),
                    ChartSegment::Text("Let's swim to the ".into()),
                    ChartSegment::Chord("G".into()),
                    ChartSegment::Text("moon, uh ".into()),
                    ChartSegment::Chord("Fmaj7".into()),
                    ChartSegment::Text("huh".into()),
                ]),
                ChartLine::Blank,
                ChartLine::Directive { kind: ChartDirective::Section, text: "Chorus".into() },
                ChartLine::Line(vec![ChartSegment::Text("Plain lyric line without chords".into())]),
                ChartLine::Line(vec![
                    ChartSegment::Chord("C".into()),
                    ChartSegment::Chord("G/B".into()),
                    ChartSegment::Text("Two chords together".into()),
                ]),
                ChartLine::Line(vec![ChartSegment::Text("Unclosed [bracket stays literal".into())]),
            ]
        );
    }
}
