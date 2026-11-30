//! Exhaustive held-note check — every reachable routing state, not samples.
//!
//! Property: once a key is released, nothing that key started is still
//! sounding on any instrument, whatever routing edits (split, matrix rule,
//! MIDI cable, template load) happened while it was held.
//! Harm if broken: a stuck note drones until the rack is reloaded.
//!
//! Method: breadth-first search over the REAL `GraphEngine::apply` (the same
//! function `render` drains every command into). Each state is the engine's
//! graph + matrix plus the held keys and the sounding notes; the search runs
//! until no new state appears, so every interleaving of the alphabet below is
//! covered at every length. Sounding notes are observed through the
//! test-only `note_log` (delivered note-on / note-off / all-notes-off).
//!
//! Two scenarios share the machinery. The routing scenario is the plain rack
//! (Keys → two synths). The arp scenario (issue #90) starts from the same rack
//! and adds time (`Tick`), the arp unit (inserted, tuned, unplugged, removed)
//! and the Keys scale snap to the alphabet; there a generated note belongs to
//! no key, so the property is stronger: when the LAST key is released nothing
//! sounds at all.
//!
//! The MIDI-FX scenarios (issue #86) start from a rack with a MIDI strip (a
//! built-in transposer) between the Keys and Surge A, and add the unit's own
//! edits: its knob, its matrix legs, its cables, its removal and the rig's
//! source switch. The routing edits of the plain rack run once more with the
//! strip present. The full product of both halves has no fixpoint a test can
//! reach, so the halves run separately and the FX half records every edit as
//! one kind (which kinds a key saw is part of the state).
//!
//! The zones scenario (#204) puts Surge B in rig 1 and switches songs: each
//! `SetRigZones` sets both rigs (live or not, key range, transpose), next to
//! the routing edits whose transforms the zone transpose stacks on.
//!
//! The foot-switch scenario (#261) has the same rigs and `SONGS` as the
//! setlist's parts; two foot switches step through them in the engine, next
//! to songs picked with `SetRigZones` and the routing edits the zone
//! transpose stacks on. A step taps a switch (press, then release): only the
//! press moves the zones, the release moves nothing. The switches' device
//! also selects songs by program change (#208), one with no song included.
//!
//! The layers scenario (#276) plays the same two rigs soft and hard through
//! velocity layers, velocity curves and a floating split, whose hands
//! (where each rig last saw a note-on) are part of the state.
//!
//! The pedal scenario (#274) switches songs both ways the app does, with
//! the whole command list of a `Setlist`'s gates and with its foot switches
//! stepping in the engine, while the sustain pedal goes down and up: a note
//! released under the pedal keeps sounding until the pedal comes up at its
//! instrument. When the last key and the pedal are up, nothing sounds.
//!
//! Run + interpret: `.agents/skills/verify-held-notes/SKILL.md`.

use super::GraphEngine;
use crate::arp::{Scale, ScaleChoice};
use crate::control::{command_bus, name_bytes, Command, Graph, MidiFxPlugin, NodeKind, PortKind, PortRef, RigZone};
use crate::layer::VelCurve;
use crate::matrix::SourceId;
use crate::setlist::{Part, PartRig, Setlist, Song};
use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::hash::{Hash, Hasher};

const KEYS: u32 = 0;
const SURGE_A: u32 = 1;
const SURGE_B: u32 = 3;
/// The arp node the scenario's `AddArp` creates (the next free id).
const ARP: u32 = 4;
/// The MIDI-FX unit (built-in transposer) of the MIDI-FX scenarios.
const FX: u32 = 4;
/// The audio effect node on rig 0 in the shared-instrument scenario (#275).
const SHARED_FX: u32 = 3;
/// Marks a note the arp generated (no key owns it).
const GENERATED: u8 = 255;
/// Played keys: either side of the C4 split point, and both ≥ 48.
const NOTES: [u8; 2] = [59, 60];

/// What kind of routing edit happened while a key was held.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum Kind {
    Split,
    Matrix,
    Cable,
    Node,
    Load,
    Scale,
    Arp,
    /// A MIDI-FX unit's own edit (knob, rule, cable, removal).
    Fx,
    /// A rig source switch (keyboard / hardware) of an instrument.
    Source,
    /// Starting or stopping a rig demo phrase (#200).
    Demo,
    /// A song switch (`SetRigZones`).
    Zone,
    /// Toggling unit bypass (`SetStripBypass`, #305).
    Bypass,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    On(u8),
    /// A soft press (velocity 0.3 = 38) of a key: another velocity layer.
    Soft(u8),
    Off(u8),
    Edit(Edit),
    /// Time passes: every arp steps through a window that holds its next onset.
    Tick,
    /// The sustain pedal (CC 64 from the hardware keyboard) goes down or up.
    Pedal(bool),
    /// A setlist switch to `setlist_switch(n)`.
    Song(u8),
    /// The foot switches' device's key `PAD` down or up (#277): a note a
    /// show control may be learned for while it is held.
    Pad(bool),
    /// A shared-instrument setlist switch to `shared_switch(n)` (#275).
    SharedSong(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Edit {
    /// SetNodeSplit on the Keys node.
    Split(Option<u8>),
    /// SetZoneOctave on the Keys node (acts only while split).
    ZoneOctave { zone: u8, octave: i8 },
    /// MatrixRule Keys → dest (full key/velocity range).
    Rule { dest: u32, transpose: i8, enabled: bool },
    /// Disconnect a MIDI cable by edge id (1 = Keys→A, 6 = Keys→B).
    Unplug(u32),
    /// Connect a MIDI cable Keys.port → dest with this edge id.
    Plug { id: u32, port: u8, dest: u32 },
    /// RemoveNode of an instrument.
    Remove(u32),
    /// LoadGraph of the start patch (template load).
    LoadStart,
    /// SetKeysScale on the Keys node.
    Scale(Option<ScaleChoice>),
    /// AddNode of an arp, wired like the app's `add_node` (takes over the
    /// rig's Keys → synth cables). Once per load (see `Run::arp_added`).
    AddArp,
    /// SetParam on the arp node; `pct` = knob value in percent.
    ArpParam { param: u32, pct: u8 },
    /// Connect a MIDI cable `from` → `to` (port 0 both) with this edge id.
    Wire { id: u32, from: u32, to: u32 },
    /// The transposer's SEMIS knob (SetParam), in semitones.
    FxSemis(i8),
    /// MatrixRule Keys → FX (the unit's input leg).
    RuleFxIn { enabled: bool },
    /// MatrixRule FX → Surge A (the unit's output leg), with a transpose.
    RuleFxOut { transpose: i8, enabled: bool },
    /// Connect cable 8 (Keys → FX) or 9 (FX → Surge A).
    PlugFx(u32),
    /// RemoveNode of the MIDI-FX unit (the chain heals).
    RemoveFx,
    /// SetRigSource on Surge A: keyboard on/off.
    Source { keyboard: bool },
    /// Start a demo phrase on rig 0 (#200).
    DemoPlay(crate::demo::PhraseKind),
    /// Stop the running demo phrase (#200).
    DemoStop,
    /// SetRigZones with `SONGS[n]` for rigs 0 (Surge A) and 1 (Surge B).
    Zones(u8),
    /// SetRigZones with `LAYER_SONGS[n]`, like `Zones`.
    Layers(u8),
    /// SetStripBypass on a node (#305).
    Bypass(u32, bool),
    /// A tap on a foot switch: hardware CC `NEXT_CC` or `PREV_CC` down, then up.
    Switch(u8),
    /// A program change from the foot switches' device: selects song N+1.
    Program(u8),
    /// The show controls with (true) or without the `PAD` key learned for
    /// the next part (#277).
    LearnPad(bool),
    /// Per-setlist hosted-rig window mask (#207).
    HostedRigs(Option<u64>),
    /// "Only the shown rig plays" (`SetFocusRig`).
    Focus(Option<u8>),
}

/// Which scenario a search runs: the plain rack, the arp (#90), the rack
/// with a MIDI strip (#86), or the rig demo phrase player (#200).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scenario {
    Routing,
    Arp,
    RoutingWithStrip,
    Fx,
    Demo,
    Zones,
    Layers,
    Bypass,
    FootSwitch,
    Pedal,
    Shared,
}

/// C# major pentatonic: B (59) snaps down to A#, C (60) up to C#. Two keys
/// that snapped to ONE pitch would share its note (releasing one rightly
/// leaves the other's sounding), which the observer cannot attribute.
const PENTATONIC: ScaleChoice = ScaleChoice { scale: Scale::MajorPentatonic, key: 1 };

const EDITS: [Edit; 15] = [
    Edit::Split(None),
    Edit::Split(Some(60)),
    Edit::Split(Some(48)),
    Edit::ZoneOctave { zone: 0, octave: 1 },
    Edit::Rule { dest: SURGE_A, transpose: 0, enabled: true },
    Edit::Rule { dest: SURGE_A, transpose: 12, enabled: true },
    Edit::Rule { dest: SURGE_A, transpose: 0, enabled: false },
    Edit::Rule { dest: SURGE_B, transpose: 0, enabled: true },
    Edit::Rule { dest: SURGE_B, transpose: -12, enabled: true },
    Edit::Unplug(1),
    Edit::Unplug(6),
    Edit::Plug { id: 1, port: 0, dest: SURGE_A },
    Edit::Plug { id: 6, port: 0, dest: SURGE_B },
    Edit::Plug { id: 6, port: 1, dest: SURGE_B },
    Edit::Remove(SURGE_B),
];
// LoadStart is appended separately so the edit list stays readable.

/// Edits of the MIDI-FX scenario: the unit's own, with the few routing edits
/// that change what reaches it.
const FX_EDITS: [Edit; 18] = [
    Edit::Split(None),
    Edit::Split(Some(60)),
    Edit::Rule { dest: SURGE_A, transpose: 0, enabled: false },
    Edit::Rule { dest: SURGE_A, transpose: 0, enabled: true },
    Edit::Unplug(1),
    Edit::Unplug(8),
    Edit::Unplug(9),
    Edit::Plug { id: 1, port: 0, dest: SURGE_A },
    Edit::FxSemis(12),
    Edit::FxSemis(0),
    Edit::RuleFxIn { enabled: false },
    Edit::RuleFxIn { enabled: true },
    Edit::RuleFxOut { transpose: 12, enabled: true },
    Edit::RuleFxOut { transpose: 0, enabled: false },
    Edit::PlugFx(8),
    Edit::PlugFx(9),
    Edit::RemoveFx,
    Edit::Source { keyboard: false },
];

const OFF: RigZone = RigZone { live: false, ..RigZone::OPEN };

/// The foot-switch scenario's switches (#261): next and previous part.
const NEXT_CC: u8 = 80;
const PREV_CC: u8 = 81;
/// A key of the foot switches' device that a show control is learned for.
const PAD: u8 = 72;

/// The songs of the zones scenario, as (rig 0, rig 1): live flips both ways,
/// a key range per rig, and transposes that move while notes are held. The
/// last one sends rig 1 a transpose while taking it out of the song: the
/// stored one must stay, or its held note is released at the wrong pitch.
const SONGS: [[RigZone; 2]; 5] = [
    [RigZone::OPEN, RigZone::OPEN],
    [RigZone::OPEN, OFF],
    [OFF, RigZone::OPEN],
    [
        RigZone { key_hi: 59, ..RigZone::OPEN },
        RigZone { key_lo: 60, transpose: 12, ..RigZone::OPEN },
    ],
    [RigZone { transpose: 2, ..RigZone::OPEN }, RigZone { transpose: -12, ..OFF }],
];

/// The songs of the layers scenario (#276), as (rig 0, rig 1): both open, a
/// soft and a hard layer with their curves, the same layers swapped, a split
/// at C4 floating two keys (59 and 60 are each inside the other side's
/// float) with rig 1 transposed, and that split with rig 1 out of the song.
const LAYER_SONGS: [[RigZone; 2]; 5] = [
    [RigZone::OPEN, RigZone::OPEN],
    [
        RigZone { vel_hi: 63, curve: VelCurve::Soft, ..RigZone::OPEN },
        RigZone { vel_lo: 64, curve: VelCurve::Hard, ..RigZone::OPEN },
    ],
    [RigZone { vel_lo: 64, ..RigZone::OPEN }, RigZone { vel_hi: 63, ..RigZone::OPEN }],
    [
        RigZone { key_hi: 59, float: 2, ..RigZone::OPEN },
        RigZone { key_lo: 60, float: 2, transpose: 12, ..RigZone::OPEN },
    ],
    [RigZone { key_hi: 59, float: 2, ..RigZone::OPEN }, RigZone { key_lo: 60, float: 2, transpose: 12, ..OFF }],
];

/// Edits of the zones scenario: every song, and the routing edits that
/// change what the zone's transpose is added to (matrix transpose, split
/// port) or whether a note reaches the rig at all (cable).
const ZONE_EDITS: [Edit; 11] = [
    Edit::Zones(0),
    Edit::Zones(1),
    Edit::Zones(2),
    Edit::Zones(3),
    Edit::Zones(4),
    Edit::Rule { dest: SURGE_A, transpose: 12, enabled: true },
    Edit::Rule { dest: SURGE_A, transpose: 0, enabled: true },
    Edit::Split(Some(60)),
    Edit::Split(None),
    Edit::Unplug(6),
    Edit::Plug { id: 6, port: 0, dest: SURGE_B },
];

/// Edits of the focus run ("only the shown rig plays"): the view moving
/// between the rigs and the mode off, over the songs whose transpose a rig
/// out of focus must keep, and a matrix transpose. Its own run: with the
/// whole zones alphabet the product passes the bound (rule 146).
const FOCUS_EDITS: [Edit; 7] = [
    Edit::Focus(Some(0)),
    Edit::Focus(Some(1)),
    Edit::Focus(None),
    Edit::Zones(2),
    Edit::Zones(4),
    Edit::Rule { dest: SURGE_A, transpose: 12, enabled: true },
    Edit::Rule { dest: SURGE_A, transpose: 0, enabled: true },
];

/// Edits of the foot-switch scenario: both switches, a song picked in the UI
/// meanwhile, and the matrix transpose and split the zone transpose stacks on.
const SWITCH_EDITS: [Edit; 10] = [
    Edit::Switch(NEXT_CC),
    Edit::Switch(PREV_CC),
    Edit::Program(3),
    Edit::Program(SONGS.len() as u8),
    Edit::Zones(3),
    Edit::Zones(4),
    Edit::Rule { dest: SURGE_A, transpose: 12, enabled: true },
    Edit::Rule { dest: SURGE_A, transpose: 0, enabled: true },
    Edit::Split(Some(60)),
    Edit::Split(None),
];

/// Edits of the foot-switch scenario's pad run (#277): the pad key learned
/// and forgotten while keys and the pad are held, beside the switches, a
/// song picked in the UI and a matrix transpose. Its own run: with the
/// switch edits the product passes any bound a test can exhaust (rule 146).
const PAD_EDITS: [Edit; 7] = [
    Edit::LearnPad(true),
    Edit::LearnPad(false),
    Edit::Switch(NEXT_CC),
    Edit::Switch(PREV_CC),
    Edit::Zones(3),
    Edit::Rule { dest: SURGE_A, transpose: 12, enabled: true },
    Edit::Rule { dest: SURGE_A, transpose: 0, enabled: true },
];

/// Edits of the layers scenario (#276): its songs, the plain one, and the
/// routing edits a layer's note passes through (matrix transpose, cable).
const LAYER_EDITS: [Edit; 8] = [
    Edit::Layers(0),
    Edit::Layers(1),
    Edit::Layers(2),
    Edit::Layers(3),
    Edit::Layers(4),
    Edit::Rule { dest: SURGE_B, transpose: -12, enabled: true },
    Edit::Rule { dest: SURGE_B, transpose: 0, enabled: true },
    Edit::Unplug(6),
];

/// Edits of the arp scenario. Knob percents land on the stepped knobs'
/// positions: MODE 0 = up, 75 = chord.
const ARP_EDITS: [Edit; 7] = [
    Edit::Scale(Some(PENTATONIC)),
    Edit::AddArp,
    Edit::ArpParam { param: crate::arp::P_ARP_MODE, pct: 0 },
    Edit::ArpParam { param: crate::arp::P_ARP_MODE, pct: 75 },
    Edit::Remove(ARP),
    Edit::Unplug(9),
    // The UI's stale mirror re-sending the cable the arp took over.
    Edit::Wire { id: 1, from: KEYS, to: SURGE_A },
];

/// Focused arp-bypass scenario (#305): bypassing an Arp mid-note with scale
/// snap and mode switches passes notes through cleanly without stranding any.
const ARP_BYPASS_EDITS: [Edit; 6] = [
    Edit::AddArp,
    Edit::ArpParam { param: crate::arp::P_ARP_MODE, pct: 0 },
    Edit::ArpParam { param: crate::arp::P_ARP_MODE, pct: 75 },
    Edit::Bypass(ARP, true),
    Edit::Bypass(ARP, false),
    Edit::Remove(ARP),
];

/// Edits of the unit bypass scenario (#305): bypassing an instrument or a
/// transposing MIDI strip mid-note, combined with transposition and unplugging.
const BYPASS_EDITS: [Edit; 9] = [
    Edit::Bypass(SURGE_A, true),
    Edit::Bypass(SURGE_A, false),
    Edit::Bypass(FX, true),
    Edit::Bypass(FX, false),
    Edit::FxSemis(12),
    Edit::FxSemis(0),
    Edit::Unplug(8),
    Edit::Unplug(9),
    Edit::RemoveFx,
];

/// Edits of the rig demo scenario (#200): demo start/stop, time, and one
/// edit of each routing kind (split, zone octave, scale, matrix rule, cable,
/// node removal, arp take-over, source switch, template load).
const DEMO_EDITS: [Edit; 11] = [
    Edit::DemoPlay(crate::demo::PhraseKind::Lead),
    Edit::DemoStop,
    Edit::Split(Some(72)),
    Edit::ZoneOctave { zone: 0, octave: 1 },
    Edit::Scale(Some(PENTATONIC)),
    Edit::Rule { dest: SURGE_A, transpose: 12, enabled: true },
    Edit::Unplug(1),
    Edit::Plug { id: 1, port: 0, dest: SURGE_A },
    Edit::Remove(SURGE_B),
    Edit::AddArp,
    Edit::Source { keyboard: false },
];

impl Edit {
    fn kind(self) -> Kind {
        match self {
            Edit::Split(_) | Edit::ZoneOctave { .. } => Kind::Split,
            Edit::Rule { .. } => Kind::Matrix,
            Edit::Unplug(_) | Edit::Plug { .. } => Kind::Cable,
            Edit::Remove(_) => Kind::Node,
            Edit::LoadStart => Kind::Load,
            Edit::Scale(_) => Kind::Scale,
            Edit::AddArp | Edit::ArpParam { .. } => Kind::Arp,
            Edit::Wire { .. } => Kind::Cable,
            Edit::FxSemis(_) | Edit::RuleFxIn { .. } | Edit::RuleFxOut { .. } | Edit::PlugFx(_) | Edit::RemoveFx => Kind::Fx,
            Edit::Source { .. } => Kind::Source,
            Edit::DemoPlay(_) | Edit::DemoStop => Kind::Demo,
            Edit::Zones(_) | Edit::Layers(_) | Edit::Switch(_) | Edit::Program(_) | Edit::LearnPad(_) | Edit::HostedRigs(_) | Edit::Focus(_) => Kind::Zone,
            Edit::Bypass(..) => Kind::Bypass,
        }
    }

    fn command(self, scn: Scenario) -> Command {
        match self {
            Edit::Split(point) => Command::SetNodeSplit { node: KEYS, point },
            Edit::ZoneOctave { zone, octave } => Command::SetZoneOctave { node: KEYS, zone, octave },
            Edit::Rule { dest, transpose, enabled } => Command::MatrixRule {
                source: SourceId::Keys,
                dest,
                channel: None,
                transpose,
                key_lo: 0,
                key_hi: 127,
                vel_lo: 0,
                vel_hi: 127,
                enabled,
            },
            Edit::Unplug(id) => Command::Disconnect(id),
            Edit::Remove(id) => Command::RemoveNode(id),
            Edit::Plug { id, port, dest } => Command::Connect {
                id,
                from: PortRef { node: KEYS, port },
                to: PortRef { node: dest, port: 0 },
                kind: PortKind::Midi,
            },
            Edit::LoadStart => Command::LoadGraph { graph: start_graph_for(scn) },
            Edit::Scale(scale) => Command::SetKeysScale { node: KEYS, scale },
            Edit::AddArp => Command::AddNode { kind: NodeKind::Arp, name: name_bytes("ARP"), rig: 0, wire: true },
            Edit::ArpParam { param, pct } => Command::SetParam { node: ARP, param, value: pct as f64 / 100.0 },
            Edit::Wire { id, from, to } => Command::Connect {
                id,
                from: PortRef { node: from, port: 0 },
                to: PortRef { node: to, port: 0 },
                kind: PortKind::Midi,
            },
            Edit::FxSemis(semis) => Command::SetParam {
                node: FX,
                param: super::P_MIDIFX_SEMI,
                value: 0.5 + semis as f64 / (2.0 * super::MIDIFX_SEMI_MAX as f64),
            },
            Edit::RuleFxIn { enabled } => Command::MatrixRule {
                source: SourceId::Keys,
                dest: FX,
                channel: None,
                transpose: 0,
                key_lo: 0,
                key_hi: 127,
                vel_lo: 0,
                vel_hi: 127,
                enabled,
            },
            Edit::RuleFxOut { transpose, enabled } => Command::MatrixRule {
                source: SourceId::MidiFx(FX),
                dest: SURGE_A,
                channel: None,
                transpose,
                key_lo: 0,
                key_hi: 127,
                vel_lo: 0,
                vel_hi: 127,
                enabled,
            },
            Edit::PlugFx(8) => Command::Connect {
                id: 8,
                from: PortRef { node: KEYS, port: 0 },
                to: PortRef { node: FX, port: 0 },
                kind: PortKind::Midi,
            },
            Edit::PlugFx(id) => Command::Connect {
                id,
                from: PortRef { node: FX, port: 0 },
                to: PortRef { node: SURGE_A, port: 0 },
                kind: PortKind::Midi,
            },
            Edit::RemoveFx => Command::RemoveNode(FX),
            Edit::Source { keyboard } => Command::SetRigSource { node: SURGE_A, keyboard, hardware: true },
            Edit::DemoPlay(phrase) => Command::DemoPlay { rig: 0, phrase },
            Edit::DemoStop => Command::DemoStop,
            Edit::Zones(n) => {
                let mut zones = [RigZone::OPEN; crate::control::MAX_RIGS];
                zones[..2].copy_from_slice(&SONGS[n as usize]);
                Command::SetRigZones { zones }
            }
            Edit::Layers(n) => {
                let mut zones = [RigZone::OPEN; crate::control::MAX_RIGS];
                zones[..2].copy_from_slice(&LAYER_SONGS[n as usize]);
                Command::SetRigZones { zones }
            }
            Edit::Bypass(node, bypass) => Command::SetStripBypass { node, bypass },
            Edit::Switch(cc) => switch(cc, 127),
            Edit::Program(program) => Command::Program { source: SourceId::Hardware(0), channel: 0, program },
            Edit::LearnPad(pad) => Command::SetShowControls { controls: show_controls(pad) },
            Edit::HostedRigs(mask) => Command::SetHostedRigs { mask, for_next_load: false },
            Edit::Focus(rig) => Command::SetFocusRig { rig },
        }
    }
}

fn switch(cc: u8, value: u8) -> Command {
    Command::Cc { source: SourceId::Hardware(0), channel: 0, cc, value }
}

/// The foot switches `NEXT_CC` / `PREV_CC`, the device's program changes
/// selecting songs and, with `pad`, the key `PAD` stepping to the next part.
fn show_controls(pad: bool) -> crate::show::ShowControls {
    use crate::show::{ShowAction, ShowControl, ShowMsg};
    let control = |cc, action| Some(ShowControl { device: None, channel: None, msg: ShowMsg::Cc(cc), action });
    let mut controls = crate::show::NO_SHOW_CONTROLS;
    controls[0] = control(NEXT_CC, ShowAction::NextPart);
    controls[1] = control(PREV_CC, ShowAction::PrevPart);
    controls[2] = pad.then_some(ShowControl { device: Some(0), channel: None, msg: ShowMsg::Note(PAD), action: ShowAction::NextPart });
    controls[3] = Some(ShowControl { device: Some(0), channel: None, msg: ShowMsg::AnyProgram, action: ShowAction::SongOfProgram });
    controls
}

/// The foot-switch scenario's setlist in the engine: `SONGS` as parts, and
/// the show controls that step through them, the pad not learned yet.
fn show_commands() -> [Command; 2] {
    let controls = show_controls(false);
    let parts = SONGS.iter().enumerate().map(|(song, rigs)| {
        let mut zones = [RigZone::OPEN; crate::control::MAX_RIGS];
        zones[..2].copy_from_slice(rigs);
        crate::show::ShowPart { song, skip: false, zones }
    });
    [Command::SetShowControls { controls }, Command::SetShowParts { parts: crate::show::ShowParts::new(parts.collect()) }]
}

/// Keys(0) → Surge A(1) and Surge B(3) over MIDI cables 1 and 6, both into
/// Master(2). The demo patch's MIDI topology without its Delay nodes (audio
/// effects do not take part in note routing).
fn start_graph() -> Graph {
    let mut g = Graph::default();
    g.reserve(16, 16);
    let clap = || NodeKind::Clap { plugin_id: crate::control::ClapId::new("org.surge-synth-team.surge-xt") };
    let keys = g.add_node(NodeKind::Keys, name_bytes("KEYS"));
    let a = g.add_node(clap(), name_bytes("SURGE A"));
    let master = g.add_node(NodeKind::MasterOut, name_bytes("MASTER OUT"));
    let b = g.add_node(clap(), name_bytes("SURGE B"));
    assert_eq!((keys, a, master, b), (KEYS, SURGE_A, 2, SURGE_B));
    g.connect_with_id(1, PortRef { node: keys, port: 0 }, PortRef { node: a, port: 0 }, PortKind::Midi);
    g.connect_with_id(6, PortRef { node: keys, port: 0 }, PortRef { node: b, port: 0 }, PortKind::Midi);
    g.connect_with_id(3, PortRef { node: a, port: 0 }, PortRef { node: master, port: 0 }, PortKind::Audio);
    g.connect_with_id(7, PortRef { node: b, port: 0 }, PortRef { node: master, port: 0 }, PortKind::Audio);
    g
}

/// Keys(0) → MIDI-FX transposer(4) → Surge A(1), and Keys → Surge B(3) over
/// MIDI cables 8+9 and 6, both synths into Master(2): the plain rack with a
/// MIDI strip in Surge A's chain. Cable 1 (Keys → A) is absent: the unit
/// replaced it, and the alphabet can plug it back.
fn start_graph_with_strip() -> Graph {
    let mut g = Graph::default();
    g.reserve(16, 16);
    let clap = || NodeKind::Clap { plugin_id: crate::control::ClapId::new("org.surge-synth-team.surge-xt") };
    let keys = g.add_node(NodeKind::Keys, name_bytes("KEYS"));
    let a = g.add_node(clap(), name_bytes("SURGE A"));
    let master = g.add_node(NodeKind::MasterOut, name_bytes("MASTER OUT"));
    let b = g.add_node(clap(), name_bytes("SURGE B"));
    let fx = g.add_node(NodeKind::MidiFx { plugin: MidiFxPlugin::Builtin { semis: 0 } }, name_bytes("TRANSPOSE"));
    assert_eq!((keys, a, master, b, fx), (KEYS, SURGE_A, 2, SURGE_B, FX));
    g.connect_with_id(8, PortRef { node: keys, port: 0 }, PortRef { node: fx, port: 0 }, PortKind::Midi);
    g.connect_with_id(9, PortRef { node: fx, port: 0 }, PortRef { node: a, port: 0 }, PortKind::Midi);
    g.connect_with_id(6, PortRef { node: keys, port: 0 }, PortRef { node: b, port: 0 }, PortKind::Midi);
    g.connect_with_id(3, PortRef { node: a, port: 0 }, PortRef { node: master, port: 0 }, PortKind::Audio);
    g.connect_with_id(7, PortRef { node: b, port: 0 }, PortRef { node: master, port: 0 }, PortKind::Audio);
    g
}

/// The plain rack with Surge B in rig 1: one Keys node plays two rigs.
fn start_graph_two_rigs() -> Graph {
    let mut g = start_graph();
    g.set_rig(SURGE_B, 1);
    g
}

/// Keys(0) → Surge A(1) → Delay(3) → Master(2): one hosted instrument shared
/// across every song in the setlist (#275).
fn start_graph_shared() -> Graph {
    let mut g = Graph::default();
    g.reserve(8, 8);
    let clap = NodeKind::Clap { plugin_id: crate::control::ClapId::new("org.surge-synth-team.surge-xt") };
    let keys = g.add_node(NodeKind::Keys, name_bytes("KEYS"));
    let a = g.add_node(clap, name_bytes("SURGE A"));
    let master = g.add_node(NodeKind::MasterOut, name_bytes("MASTER OUT"));
    let fx = g.add_node(NodeKind::Dsp(crate::control::DspKind::Delay), name_bytes("DELAY"));
    assert_eq!((keys, a, master, fx), (KEYS, SURGE_A, 2, SHARED_FX));
    g.connect_with_id(1, PortRef { node: keys, port: 0 }, PortRef { node: a, port: 0 }, PortKind::Midi);
    g.connect_with_id(2, PortRef { node: a, port: 0 }, PortRef { node: fx, port: 0 }, PortKind::Audio);
    g.connect_with_id(3, PortRef { node: fx, port: 0 }, PortRef { node: master, port: 0 }, PortKind::Audio);
    g
}

fn start_graph_for(scn: Scenario) -> Graph {
    match scn {
        Scenario::RoutingWithStrip | Scenario::Fx | Scenario::Bypass => start_graph_with_strip(),
        Scenario::Routing | Scenario::Arp | Scenario::Demo => start_graph(),
        Scenario::Zones | Scenario::FootSwitch | Scenario::Layers | Scenario::Pedal => start_graph_two_rigs(),
        Scenario::Shared => start_graph_shared(),
    }
}

/// Five songs sharing rig 0 (`SURGE_A`, 1 hosted instance) with different key
/// splits, transposes, velocity layers, pans, levels and effect bypasses (#275).
fn shared_setlist() -> Setlist {
    let specs: [(PartRig, bool); 5] = [
        (PartRig { rig: 0, level: 0.8, pan: Some(-0.5), ..PartRig::default() }, false),
        (PartRig { rig: 0, key_lo: 60, key_hi: 127, level: 0.6, pan: Some(0.5), ..PartRig::default() }, true),
        (PartRig { rig: 0, key_lo: 0, key_hi: 59, vel_hi: 63, float: 2, level: 0.7, pan: Some(0.0), ..PartRig::default() }, false),
        (PartRig { rig: 0, transpose: 12, level: 0.8, pan: Some(-0.2), ..PartRig::default() }, true),
        (PartRig { rig: 0, transpose: -12, level: 0.9, pan: Some(0.2), ..PartRig::default() }, false),
    ];
    let mut sl = Setlist::default();
    for (i, (pr, bypass)) in specs.into_iter().enumerate() {
        let mut p = Part::new("Main", vec![pr]);
        p.set_fx(SHARED_FX, bypass);
        sl.songs.push(Song::new(format!("Shared {}", i + 1), vec![p]));
    }
    sl.next_cc = Some(crate::setlist::FootSwitch { cc: NEXT_CC, channel: None });
    sl.prev_cc = Some(crate::setlist::FootSwitch { cc: PREV_CC, channel: None });
    sl
}

fn shared_switch(n: u8) -> &'static [Command] {
    static SWITCHES: std::sync::OnceLock<Vec<Vec<Command>>> = std::sync::OnceLock::new();
    &SWITCHES.get_or_init(|| {
        let graph = start_graph_shared();
        let mut sl = shared_setlist();
        let switch = |sl: &Setlist| {
            let mut cmds = sl.gates(&graph).commands();
            cmds.push(Command::SetShowPart { part: sl.active_index() });
            for pr in sl.recalled_rigs() {
                cmds.push(Command::SetRigMix { rig: pr.rig, vol: Some(pr.level), pan: pr.pan, mute: Some(false), solo: Some(false) });
            }
            for fx in sl.recalled_fx(&graph) {
                cmds.push(Command::SetStripBypass { node: fx.node, bypass: fx.bypass });
            }
            cmds
        };
        let mut out: Vec<Vec<Command>> = (0..sl.songs.len())
            .map(|i| {
                sl.select(i, 0);
                switch(&sl)
            })
            .collect();
        sl.active = None;
        out.push(switch(&sl));
        out
    })[n as usize]
}

const SHARED_SWITCHES: u8 = 6;

/// The pedal scenario's setlist: both rigs; A; B; A below 60 and B from 60
/// up, +12; A +2. The foot switches are `NEXT_CC` and `PREV_CC`.
fn pedal_setlist() -> Setlist {
    let songs = [
        vec![PartRig::new(0), PartRig::new(1)],
        vec![PartRig::new(0)],
        vec![PartRig::new(1)],
        vec![PartRig { key_hi: 59, ..PartRig::new(0) }, PartRig { key_lo: 60, transpose: 12, ..PartRig::new(1) }],
        vec![PartRig { transpose: 2, ..PartRig::new(0) }],
    ];
    let mut sl = Setlist::default();
    sl.songs = songs.into_iter().enumerate().map(|(i, rigs)| Song::new(format!("Song {}", i + 1), vec![Part::new("Main", rigs)])).collect();
    sl.learn(crate::show::ShowAction::NextPart, None, crate::show::ShowMsg::Cc(NEXT_CC));
    sl.learn(crate::show::ShowAction::PrevPart, None, crate::show::ShowMsg::Cc(PREV_CC));
    sl
}

/// The pedal scenario's switches as the app sends them: the gates of each
/// song of `pedal_setlist`, then of no song at all, each with the part the
/// engine's foot switches step on from.
fn setlist_switch(n: u8) -> &'static [Command] {
    static SWITCHES: std::sync::OnceLock<Vec<Vec<Command>>> = std::sync::OnceLock::new();
    &SWITCHES.get_or_init(|| {
        let graph = start_graph_two_rigs();
        let mut sl = pedal_setlist();
        let switch = |sl: &Setlist| {
            let mut cmds = sl.gates(&graph).commands();
            cmds.push(Command::SetShowPart { part: sl.active_index() });
            cmds
        };
        let mut out: Vec<Vec<Command>> = (0..sl.songs.len()).map(|i| {
            sl.select(i, 0);
            switch(&sl)
        }).collect();
        sl.active = None;
        out.push(switch(&sl));
        out
    })[n as usize]
}

/// Songs `setlist_switch` knows, the "no song" one included.
const SETLIST_SWITCHES: u8 = 6;

/// The sustain pedal of the hardware keyboard the foot switches are on, so
/// it passes `Show::take` like theirs.
fn sustain(down: bool) -> Command {
    Command::Cc { source: SourceId::Hardware(0), channel: 0, cc: 64, value: if down { 127 } else { 0 } }
}

/// Engine + the observer's view of what is held and what is sounding.
struct Run {
    engine: GraphEngine,
    /// Held key → routing-edit kinds applied since its note-on.
    held: BTreeMap<u8, BTreeSet<Kind>>,
    /// (instrument, sounding pitch, key that started it).
    sounding: BTreeSet<(u32, u8, u8)>,
    /// The pedal scenario: the player's pedal, the instruments whose last
    /// CC 64 was down, and the (instrument, pitch) released under it.
    pedal: bool,
    pedal_at: BTreeSet<u32>,
    sustained: BTreeSet<(u32, u8)>,
    /// Arp scenario: chords of two held keys can share a pitch (ref-counted
    /// by the arp), so a release is judged only when the LAST key goes up.
    arp_scenario: bool,
    scn: Scenario,
    /// An arp was added since the last load: each AddArp would otherwise mint
    /// a fresh node id (an unbounded state space), so there is one per load.
    arp_added: bool,
}

/// A key whose release left notes sounding.
pub(super) struct Stuck {
    /// Routing-edit kinds between the key's note-on and note-off.
    pub(super) kinds: BTreeSet<Kind>,
    /// Shortest command sequence from the start patch, ending in the note-off.
    pub(super) trace: Vec<String>,
    /// (instrument, pitch) still sounding after the release.
    pub(super) left: Vec<(u32, u8)>,
}

pub(super) struct Report {
    pub(super) states: usize,
    /// False when `max_states` stopped the search before its fixpoint.
    pub(super) complete: bool,
    /// One shortest counterexample per distinct `kinds` set.
    pub(super) stuck: Vec<Stuck>,
}

impl Run {
    fn new(scn: Scenario) -> Self {
        let (_bus, drain) = command_bus();
        let mut engine = GraphEngine::new(Graph::default(), drain, 48000.0, vec![]);
        engine.apply(Command::LoadGraph { graph: start_graph_for(scn) });
        if scn == Scenario::FootSwitch {
            for cmd in show_commands() {
                engine.apply(cmd);
            }
        }
        if scn == Scenario::Pedal {
            let sl = pedal_setlist();
            engine.apply(Command::SetShowControls { controls: sl.show_controls() });
            engine.apply(Command::SetShowParts { parts: crate::show::ShowParts::new(sl.show_parts()) });
        }
        if scn == Scenario::Shared {
            let sl = shared_setlist();
            engine.apply(Command::SetShowControls { controls: sl.show_controls() });
            engine.apply(Command::SetShowParts { parts: crate::show::ShowParts::new(sl.show_parts()) });
        }
        engine.note_log.clear();
        Run {
            engine,
            held: BTreeMap::new(),
            sounding: BTreeSet::new(),
            pedal: false,
            pedal_at: BTreeSet::new(),
            sustained: BTreeSet::new(),
            arp_scenario: scn == Scenario::Arp,
            scn,
            arp_added: false,
        }
    }

    /// Everything still sounding, held by a key or by the pedal.
    fn all_sounding(&self) -> Vec<(u32, u8)> {
        let mut left: BTreeSet<(u32, u8)> = self.sounding.iter().map(|s| (s.0, s.1)).collect();
        left.extend(&self.sustained);
        left.into_iter().collect()
    }

    fn enabled(&self, step: Step) -> bool {
        match step {
            Step::On(k) | Step::Soft(k) => !self.held.contains_key(&k),
            Step::Off(k) => self.held.contains_key(&k),
            Step::Pad(down) => self.held.contains_key(&PAD) != down,
            Step::Edit(Edit::AddArp) => !self.arp_added,
            Step::Pedal(down) => down != self.pedal,
            Step::Edit(_) | Step::Tick | Step::Song(_) | Step::SharedSong(_) => true,
        }
    }

    /// Apply one step through the real engine. Returns the notes a released
    /// key left sounding (empty = fine).
    fn step(&mut self, step: Step) -> Vec<(u32, u8)> {
        let (cmd, key) = match step {
            Step::On(k) => (Some(Command::NoteOn { note: k, velocity: 0.8, source: SourceId::Keys, channel: 0 }), Some(k)),
            Step::Soft(k) => (Some(Command::NoteOn { note: k, velocity: 0.3, source: SourceId::Keys, channel: 0 }), Some(k)),
            Step::Off(k) => (Some(Command::NoteOff { note: k, source: SourceId::Keys, channel: 0 }), Some(k)),
            Step::Edit(e) => (Some(e.command(self.scn)), None),
            Step::Pedal(down) => (Some(sustain(down)), None),
            Step::Tick | Step::Song(_) | Step::SharedSong(_) => (None, None),
            Step::Pad(true) => (Some(Command::NoteOn { note: PAD, velocity: 0.8, source: SourceId::Hardware(0), channel: 0 }), Some(PAD)),
            Step::Pad(false) => (Some(Command::NoteOff { note: PAD, source: SourceId::Hardware(0), channel: 0 }), Some(PAD)),
        };
        self.engine.note_log.clear();
        self.engine.cc_passthrough_log.clear();
        match (cmd, step) {
            (Some(cmd), _) => {
                self.engine.apply(cmd);
                if self.engine.hosted_lv2_dirty {
                    self.engine.hosted_lv2_dirty = false;
                    self.engine.sync_hosted_lv2();
                    self.engine.bind_free_voices();
                }
            }
            (None, Step::Song(n)) => {
                for cmd in setlist_switch(n) {
                    self.engine.apply(cmd.clone());
                }
            }
            (None, Step::SharedSong(n)) => {
                for cmd in shared_switch(n) {
                    self.engine.apply(cmd.clone());
                }
            }
            (None, _) => self.engine.arp_test_step(),
        }
        if let Step::Edit(Edit::Switch(cc)) = step {
            self.engine.apply(switch(cc, 0));
        }
        // A MIDI-FX unit's queue is processed at the next block: pump it, like
        // `render` does, so what the unit emits reaches the log.
        self.engine.pump_midi_fx(64);
        for &(dest, cc, value) in &self.engine.cc_passthrough_log {
            if cc == 64 && value >= 64 {
                self.pedal_at.insert(dest);
            } else if cc == 64 && self.pedal_at.remove(&dest) {
                self.sustained.retain(|s| s.0 != dest);
            }
        }
        for &(dest, note, on) in &self.engine.note_log {
            if on {
                // A note-on from an edit or a tick is generated (chord
                // re-sound, arp step): no key owns it.
                self.sounding.insert((dest, note, key.unwrap_or(GENERATED)));
                continue;
            }
            // 255 is release_all's marker. Under the pedal a released note
            // keeps sounding.
            let released = |s: &&(u32, u8, u8)| s.0 == dest && (note == 255 || s.1 == note);
            if self.pedal_at.contains(&dest) {
                let held: Vec<(u32, u8)> = self.sounding.iter().filter(released).map(|s| (s.0, s.1)).collect();
                self.sustained.extend(held);
            }
            self.sounding.retain(|s| !released(&s));
        }
        let step = match step {
            Step::Pad(true) => Step::On(PAD),
            Step::Pad(false) => Step::Off(PAD),
            other => other,
        };
        match step {
            Step::On(k) | Step::Soft(k) => {
                self.held.insert(k, BTreeSet::new());
                Vec::new()
            }
            Step::Off(k) if self.scn == Scenario::Pedal || self.scn == Scenario::Shared => {
                self.held.remove(&k);
                if self.held.is_empty() && !self.pedal { self.all_sounding() } else { Vec::new() }
            }
            Step::Pedal(down) => {
                self.pedal = down;
                if self.held.is_empty() && !down { self.all_sounding() } else { Vec::new() }
            }
            Step::Song(_) | Step::SharedSong(_) => {
                for kinds in self.held.values_mut() {
                    kinds.insert(Kind::Zone);
                }
                Vec::new()
            }
            Step::Off(k) => {
                self.held.remove(&k);
                // The released key's own notes must be gone; when it was the
                // last key held and no demo is playing, so must everything
                // the arp or demo generated.
                let left: Vec<(u32, u8)> = self.sounding.iter()
                    .filter(|s| if self.arp_scenario {
                        self.held.is_empty()
                    } else if self.scn == Scenario::Demo {
                        (self.held.is_empty() && self.engine.demo.is_none()) || s.2 == k
                    } else {
                        s.2 == k
                    })
                    .map(|s| (s.0, s.1)).collect();
                left
            }
            Step::Edit(e) => {
                match e {
                    Edit::AddArp => self.arp_added = true,
                    Edit::LoadStart => self.arp_added = false,
                    _ => {}
                }
                // The MIDI-FX and demo searches record every edit as one kind:
                // which kinds a key saw is part of the state, and nine kinds
                // would multiply it past what a test can exhaust.
                let kind = match self.scn {
                    Scenario::Fx => Kind::Fx,
                    Scenario::Demo => Kind::Demo,
                    _ => e.kind(),
                };
                for kinds in self.held.values_mut() {
                    kinds.insert(kind);
                }
                // Invariant for the demo phrase player: once the demo is
                // stopped (by DemoStop or by any routing edit) and all keys
                // are released, nothing sounds at all.
                if self.scn == Scenario::Demo && self.held.is_empty() && self.engine.demo.is_none() {
                    return self.sounding.iter().map(|s| (s.0, s.1)).collect();
                }
                Vec::new()
            }
            Step::Tick => {
                if self.scn == Scenario::Demo && self.held.is_empty() && self.engine.demo.is_none() {
                    return self.sounding.iter().map(|s| (s.0, s.1)).collect();
                }
                Vec::new()
            }
            Step::Pad(_) => unreachable!("a pad step plays as its key"),
        }
    }

    /// Everything that decides future behaviour, as a comparable key.
    fn fingerprint(&self) -> u64 {
        let routing = serde_json::to_string(&(
            &self.engine.graph.nodes,
            &self.engine.graph.edges,
            &self.engine.matrix.rules,
        ))
        .expect("serialize state");
        let arps: Vec<String> = self.engine.arp.iter().map(|a| a.fingerprint()).collect();
        let fx: Vec<i8> = self.engine.midi_fx.iter().map(|s| s.semis).collect();
        let bypassed: Vec<u32> = self.engine.strips.iter().filter(|(_, m)| m.bypass).map(|(n, _)| *n).collect();
        let demo = self.engine.demo.as_ref().map(|d| d.fingerprint());
        // Hashed: 100k states of a kilobyte of JSON each is memory the check
        // does not need to keep. Of the show state only the part counts: the
        // switches are tapped (never left down) and the step counter only grows.
        let mut h = std::collections::hash_map::DefaultHasher::new();
        format!(
            "{routing}|{fx:?}|{bypassed:?}|{:?}|{:?}|{arps:?}|{demo:?}|{}|{:?}|{:?}|{:?}|{}",
            self.held, self.sounding, self.arp_added, self.engine.rig_zones, self.engine.show.part(), self.engine.zone_hands, self.engine.show.edges(),
        )
        .hash(&mut h);
        (self.pedal, &self.pedal_at, &self.sustained, self.engine.hosted_rigs(), self.engine.focus_rig).hash(&mut h);
        format!("{:?}", self.engine.zones_wanted).hash(&mut h);
        h.finish()
    }
}

fn describe(step: Step) -> String {
    match step {
        Step::On(k) => format!("NoteOn {k}"),
        Step::Soft(k) => format!("NoteOn {k} soft (velocity 38)"),
        Step::Off(k) => format!("NoteOff {k}"),
        Step::Edit(Edit::Split(p)) => format!("SetNodeSplit {p:?}"),
        Step::Edit(Edit::ZoneOctave { zone, octave }) => format!("SetZoneOctave zone {zone} {octave:+}"),
        Step::Edit(Edit::Rule { dest, transpose, enabled }) => {
            let name = if dest == SURGE_A { "Surge A" } else { "Surge B" };
            format!("MatrixRule Keys→{name} transpose {transpose:+} enabled {enabled}")
        }
        Step::Edit(Edit::Unplug(id)) => format!("Disconnect cable {id}"),
        Step::Edit(Edit::Plug { id, port, dest }) => {
            let name = if dest == SURGE_A { "Surge A" } else { "Surge B" };
            let port = if port == 0 { "LOW/main" } else { "HIGH" };
            format!("Connect cable {id} Keys {port} → {name}")
        }
        Step::Edit(Edit::Remove(id)) => match id {
            ARP => "RemoveNode Arp".to_string(),
            SURGE_A => "RemoveNode Surge A".to_string(),
            _ => "RemoveNode Surge B".to_string(),
        },
        Step::Edit(Edit::LoadStart) => "LoadGraph start patch".to_string(),
        Step::Edit(Edit::Scale(None)) => "SetKeysScale off".to_string(),
        Step::Edit(Edit::Scale(Some(c))) => format!("SetKeysScale {}", c.label()),
        Step::Edit(Edit::AddArp) => "AddNode Arp (wired into the rig)".to_string(),
        Step::Edit(Edit::ArpParam { param, pct }) => format!("SetParam arp {param} = {pct}%"),
        Step::Edit(Edit::Wire { id, from, to }) => format!("Connect cable {id} node {from} → node {to}"),
        Step::Edit(Edit::FxSemis(n)) => format!("SetParam MIDI-FX transpose {n:+}"),
        Step::Edit(Edit::RuleFxIn { enabled }) => format!("MatrixRule Keys→MIDI-FX enabled {enabled}"),
        Step::Edit(Edit::RuleFxOut { transpose, enabled }) => {
            format!("MatrixRule MIDI-FX→Surge A transpose {transpose:+} enabled {enabled}")
        }
        Step::Edit(Edit::PlugFx(8)) => "Connect cable 8 Keys → MIDI-FX".to_string(),
        Step::Edit(Edit::PlugFx(_)) => "Connect cable 9 MIDI-FX → Surge A".to_string(),
        Step::Edit(Edit::RemoveFx) => "RemoveNode MIDI-FX".to_string(),
        Step::Edit(Edit::Source { keyboard }) => format!("SetRigSource Surge A keyboard {keyboard}"),
        Step::Edit(Edit::DemoPlay(kind)) => format!("DemoPlay rig 0 {kind:?}"),
        Step::Edit(Edit::DemoStop) => "DemoStop".to_string(),
        Step::Edit(Edit::Zones(n)) => format!("SetRigZones (rig 0, rig 1) = {:?}", SONGS[n as usize]),
        Step::Edit(Edit::Layers(n)) => format!("SetRigZones (rig 0, rig 1) = {:?}", LAYER_SONGS[n as usize]),
        Step::Edit(Edit::Bypass(node, on)) => format!("SetStripBypass node {node} = {on}"),
        Step::Edit(Edit::Switch(cc)) => format!("Tap foot switch CC {cc}"),
        Step::Edit(Edit::Program(n)) => format!("Program change {n} from the foot switches' device"),
        Step::Edit(Edit::LearnPad(true)) => format!("Learn key {PAD} of the foot switches' device for Next part"),
        Step::Edit(Edit::LearnPad(false)) => format!("Forget key {PAD} as a show control"),
        Step::Edit(Edit::HostedRigs(m)) => format!("SetHostedRigs {m:?}"),
        Step::Edit(Edit::Focus(r)) => format!("SetFocusRig {r:?}"),
        Step::Pad(true) => format!("NoteOn {PAD} from the foot switches' device"),
        Step::Pad(false) => format!("NoteOff {PAD} from the foot switches' device"),
        Step::Tick => "Tick (time passes)".to_string(),
        Step::Pedal(down) => format!("Sustain pedal {}", if down { "down" } else { "up" }),
        Step::Song(n) => format!("Setlist switch {:?}", setlist_switch(n)),
        Step::SharedSong(n) => format!("Shared setlist switch {:?}", shared_switch(n)),
    }
}

fn replay(path: &[Step], scn: Scenario) -> Run {
    let mut run = Run::new(scn);
    for &s in path {
        run.step(s);
    }
    run
}

/// Breadth-first search to a fixpoint, or until `max_states` (then
/// `complete` is false and the caller must fail — a bound never passes).
pub(super) fn explore(max_states: usize) -> Report {
    let mut alphabet: Vec<Step> = NOTES.iter().flat_map(|&k| [Step::On(k), Step::Off(k)]).collect();
    alphabet.extend(EDITS.iter().map(|&e| Step::Edit(e)));
    alphabet.push(Step::Edit(Edit::LoadStart));
    explore_with(&alphabet, max_states, Scenario::Routing)
}

/// The arp scenario (issue #90): the plain rack plus time, the arp unit and
/// the scale snap. Smaller routing edit set than `EDITS` (the routing
/// scenario already covers those exhaustively) so the product stays finite.
pub(super) fn explore_arp(max_states: usize) -> Report {
    let mut alphabet: Vec<Step> = NOTES.iter().flat_map(|&k| [Step::On(k), Step::Off(k)]).collect();
    alphabet.push(Step::Tick);
    alphabet.extend(ARP_EDITS.iter().map(|&e| Step::Edit(e)));
    alphabet.push(Step::Edit(Edit::LoadStart));
    explore_with(&alphabet, max_states, Scenario::Arp)
}

/// The plain routing edits with a MIDI strip in the chain (issue #86).
pub(super) fn explore_routing_with_strip(max_states: usize) -> Report {
    let mut alphabet: Vec<Step> = NOTES.iter().flat_map(|&k| [Step::On(k), Step::Off(k)]).collect();
    alphabet.extend(EDITS.iter().map(|&e| Step::Edit(e)));
    alphabet.push(Step::Edit(Edit::LoadStart));
    explore_with(&alphabet, max_states, Scenario::RoutingWithStrip)
}

/// The MIDI strip's own edits (issue #86).
pub(super) fn explore_fx(max_states: usize) -> Report {
    let mut alphabet: Vec<Step> = NOTES.iter().flat_map(|&k| [Step::On(k), Step::Off(k)]).collect();
    alphabet.extend(FX_EDITS.iter().map(|&e| Step::Edit(e)));
    alphabet.push(Step::Edit(Edit::LoadStart));
    explore_with(&alphabet, max_states, Scenario::Fx)
}

/// The rig demo phrase player (issue #200): demo start/stop, time, held key,
/// and routing edits of every kind. Invariant: whenever the demo is stopped
/// and all keys are released, nothing sounds.
pub(super) fn explore_demo(max_states: usize) -> Report {
    let mut alphabet: Vec<Step> = vec![Step::On(60), Step::Off(60), Step::Tick];
    alphabet.extend(DEMO_EDITS.iter().map(|&e| Step::Edit(e)));
    alphabet.push(Step::Edit(Edit::LoadStart));
    explore_with(&alphabet, max_states, Scenario::Demo)
}

/// Song switches over two rigs (#204).
pub(super) fn explore_zones(max_states: usize) -> Report {
    let mut alphabet: Vec<Step> = NOTES.iter().flat_map(|&k| [Step::On(k), Step::Off(k)]).collect();
    alphabet.extend(ZONE_EDITS.iter().map(|&e| Step::Edit(e)));
    alphabet.push(Step::Edit(Edit::LoadStart));
    explore_with(&alphabet, max_states, Scenario::Zones)
}

/// "Only the shown rig plays" over the zones scenario's two rigs.
pub(super) fn explore_focus(max_states: usize) -> Report {
    let mut alphabet: Vec<Step> = NOTES.iter().flat_map(|&k| [Step::On(k), Step::Off(k)]).collect();
    alphabet.extend(FOCUS_EDITS.iter().map(|&e| Step::Edit(e)));
    alphabet.push(Step::Edit(Edit::LoadStart));
    explore_with(&alphabet, max_states, Scenario::Zones)
}

/// Velocity layers, curves and a floating split over two rigs (#276).
pub(super) fn explore_layers(max_states: usize) -> Report {
    let mut alphabet: Vec<Step> = NOTES.iter().flat_map(|&k| [Step::On(k), Step::Soft(k), Step::Off(k)]).collect();
    alphabet.extend(LAYER_EDITS.iter().map(|&e| Step::Edit(e)));
    alphabet.push(Step::Edit(Edit::LoadStart));
    explore_with(&alphabet, max_states, Scenario::Layers)
}

/// Setlist switches under the sustain pedal (#274).
pub(super) fn explore_pedal(max_states: usize) -> Report {
    let mut alphabet: Vec<Step> = NOTES.iter().flat_map(|&k| [Step::On(k), Step::Off(k)]).collect();
    alphabet.extend([Step::Pedal(true), Step::Pedal(false)]);
    alphabet.extend((0..SETLIST_SWITCHES).map(Step::Song));
    alphabet.extend([Step::Edit(Edit::Switch(NEXT_CC)), Step::Edit(Edit::Switch(PREV_CC))]);
    alphabet.push(Step::Edit(Edit::LoadStart));
    explore_with(&alphabet, max_states, Scenario::Pedal)
}

/// Setlist switches across songs sharing ONE hosted instrument (#275).
pub(super) fn explore_shared(max_states: usize) -> Report {
    let mut alphabet: Vec<Step> = NOTES.iter().flat_map(|&k| [Step::On(k), Step::Soft(k), Step::Off(k)]).collect();
    alphabet.extend([Step::Pedal(true), Step::Pedal(false)]);
    alphabet.extend((0..SHARED_SWITCHES).map(Step::SharedSong));
    alphabet.extend([Step::Edit(Edit::Switch(NEXT_CC)), Step::Edit(Edit::Switch(PREV_CC))]);
    alphabet.push(Step::Edit(Edit::LoadStart));
    explore_with(&alphabet, max_states, Scenario::Shared)
}

/// Unit bypass toggles on an instrument and a MIDI strip (#305).
pub(super) fn explore_bypass(max_states: usize) -> Report {
    let mut alphabet: Vec<Step> = NOTES.iter().flat_map(|&k| [Step::On(k), Step::Off(k)]).collect();
    alphabet.extend(BYPASS_EDITS.iter().map(|&e| Step::Edit(e)));
    alphabet.push(Step::Edit(Edit::LoadStart));
    explore_with(&alphabet, max_states, Scenario::Bypass)
}

/// Focused arp bypass toggles (#305).
pub(super) fn explore_arp_bypass(max_states: usize) -> Report {
    let mut alphabet: Vec<Step> = NOTES.iter().flat_map(|&k| [Step::On(k), Step::Off(k)]).collect();
    alphabet.push(Step::Tick);
    alphabet.extend(ARP_BYPASS_EDITS.iter().map(|&e| Step::Edit(e)));
    alphabet.push(Step::Edit(Edit::LoadStart));
    explore_with(&alphabet, max_states, Scenario::Arp)
}

/// Foot switches that step the setlist's parts in the engine (#261).
pub(super) fn explore_foot_switch(max_states: usize) -> Report {
    let mut alphabet: Vec<Step> = NOTES.iter().flat_map(|&k| [Step::On(k), Step::Off(k)]).collect();
    alphabet.extend(SWITCH_EDITS.iter().map(|&e| Step::Edit(e)));
    alphabet.push(Step::Edit(Edit::LoadStart));
    explore_with(&alphabet, max_states, Scenario::FootSwitch)
}

/// The foot-switch scenario with a key of the foot switches' device learned
/// as a show control while it, or another key, is held (#277).
pub(super) fn explore_pad(max_states: usize) -> Report {
    let mut alphabet: Vec<Step> = NOTES.iter().flat_map(|&k| [Step::On(k), Step::Off(k)]).collect();
    alphabet.extend([Step::Pad(true), Step::Pad(false)]);
    alphabet.extend(PAD_EDITS.iter().map(|&e| Step::Edit(e)));
    alphabet.push(Step::Edit(Edit::LoadStart));
    explore_with(&alphabet, max_states, Scenario::FootSwitch)
}

fn explore_with(alphabet: &[Step], max_states: usize, scn: Scenario) -> Report {
    let start = Run::new(scn);
    let mut seen: HashSet<u64> = HashSet::from([start.fingerprint()]);
    let mut queue: VecDeque<Vec<Step>> = VecDeque::from([Vec::new()]);
    let mut stuck: Vec<Stuck> = Vec::new();

    let mut complete = true;
    'search: while let Some(path) = queue.pop_front() {
        let here = replay(&path, scn);
        for &step in alphabet {
            if !here.enabled(step) {
                continue;
            }
            let kinds = match step {
                Step::Off(k) => here.held[&k].clone(),
                Step::Pad(false) => here.held[&PAD].clone(),
                _ => BTreeSet::new(),
            };
            let mut next = replay(&path, scn);
            let left = next.step(step);
            let mut trace = path.clone();
            trace.push(step);
            if !left.is_empty() {
                // BFS order: the first hit per kind-set is a shortest one.
                if !stuck.iter().any(|s| s.kinds == kinds) {
                    stuck.push(Stuck { kinds, trace: trace.iter().map(|&s| describe(s)).collect(), left });
                }
                continue; // don't explore past a violation
            }
            if seen.insert(next.fingerprint()) {
                if seen.len() > max_states {
                    complete = false;
                    break 'search;
                }
                queue.push_back(trace);
            }
        }
    }
    Report { states: seen.len(), complete, stuck }
}

/// Kind-sets whose stuck notes are open, reported findings (see the skill).
/// Any stuck note whose kinds contain a KNOWN set is attributed to it; every
/// other stuck note fails the check. A fix must remove its entry.
pub(super) const KNOWN: &[&[Kind]] = &[];

#[test]
fn held_notes_are_released_with_the_arp_and_the_scale_snap() {
    let report = explore_arp(20_000);
    let reach = if report.complete { "explored to fixpoint" } else { "explored, STOPPED AT BOUND" };
    eprintln!("held-notes (arp): {} reachable states {reach}", report.states);
    for s in &report.stuck {
        eprintln!("VIOLATION {:?}: still sounding (instrument, pitch) {:?}", s.kinds, s.left);
        for (i, line) in s.trace.iter().enumerate() {
            eprintln!("  {}. {line}", i + 1);
        }
    }
    assert!(report.stuck.is_empty(), "stuck notes with the arp (traces above)");
    assert!(report.complete, "state bound hit before fixpoint: the arp alphabet's state space grew");
}

#[test]
fn held_notes_are_released_across_song_switches() {
    let report = explore_zones(100_000);
    let reach = if report.complete { "explored to fixpoint" } else { "explored, STOPPED AT BOUND" };
    eprintln!("held-notes (zones): {} reachable states {reach}", report.states);
    for s in &report.stuck {
        eprintln!("VIOLATION {:?}: still sounding (instrument, pitch) {:?}", s.kinds, s.left);
        for (i, line) in s.trace.iter().enumerate() {
            eprintln!("  {}. {line}", i + 1);
        }
    }
    assert!(report.stuck.is_empty(), "stuck notes across song switches (traces above)");
    assert!(report.complete, "state bound hit before fixpoint: the zones alphabet's state space grew");
}

#[test]
fn held_notes_are_released_when_only_the_shown_rig_plays() {
    let report = explore_focus(100_000);
    let reach = if report.complete { "explored to fixpoint" } else { "explored, STOPPED AT BOUND" };
    eprintln!("held-notes (focus): {} reachable states {reach}", report.states);
    for s in &report.stuck {
        eprintln!("VIOLATION {:?}: still sounding (instrument, pitch) {:?}", s.kinds, s.left);
        for (i, line) in s.trace.iter().enumerate() {
            eprintln!("  {}. {line}", i + 1);
        }
    }
    assert!(report.stuck.is_empty(), "stuck notes across focus switches (traces above)");
    assert!(report.complete, "state bound hit before fixpoint: the focus alphabet's state space grew");
}

#[test]
fn held_notes_are_released_across_foot_switch_steps() {
    let report = explore_foot_switch(100_000);
    let reach = if report.complete { "explored to fixpoint" } else { "explored, STOPPED AT BOUND" };
    eprintln!("held-notes (foot switch): {} reachable states {reach}", report.states);
    for s in &report.stuck {
        eprintln!("VIOLATION {:?}: still sounding (instrument, pitch) {:?}", s.kinds, s.left);
        for (i, line) in s.trace.iter().enumerate() {
            eprintln!("  {}. {line}", i + 1);
        }
    }
    assert!(report.stuck.is_empty(), "stuck notes across foot-switch steps (traces above)");
    assert!(report.complete, "state bound hit before fixpoint: the foot-switch alphabet's state space grew");
}

#[test]
fn held_notes_are_released_when_a_held_key_becomes_a_show_control() {
    let report = explore_pad(100_000);
    let reach = if report.complete { "explored to fixpoint" } else { "explored, STOPPED AT BOUND" };
    eprintln!("held-notes (pad): {} reachable states {reach}", report.states);
    for s in &report.stuck {
        eprintln!("VIOLATION {:?}: still sounding (instrument, pitch) {:?}", s.kinds, s.left);
        for (i, line) in s.trace.iter().enumerate() {
            eprintln!("  {}. {line}", i + 1);
        }
    }
    assert!(report.stuck.is_empty(), "stuck notes when a held key is learned as a show control (traces above)");
    assert!(report.complete, "state bound hit before fixpoint: the pad alphabet's state space grew");
}

#[test]
fn held_notes_are_released_across_velocity_layers_and_a_floating_split() {
    let report = explore_layers(100_000);
    let reach = if report.complete { "explored to fixpoint" } else { "explored, STOPPED AT BOUND" };
    eprintln!("held-notes (layers): {} reachable states {reach}", report.states);
    for s in &report.stuck {
        eprintln!("VIOLATION {:?}: still sounding (instrument, pitch) {:?}", s.kinds, s.left);
        for (i, line) in s.trace.iter().enumerate() {
            eprintln!("  {}. {line}", i + 1);
        }
    }
    assert!(report.stuck.is_empty(), "stuck notes across velocity layers and a floating split (traces above)");
    assert!(report.complete, "state bound hit before fixpoint: the layers alphabet's state space grew");
}

#[test]
fn held_notes_are_released_across_setlist_switches_under_the_sustain_pedal() {
    let mut run = Run::new(Scenario::Pedal);
    run.step(Step::Pedal(true));
    assert_eq!(run.pedal_at, BTreeSet::from([SURGE_A, SURGE_B]), "the pedal reaches both synths, or the search proves nothing");
    let report = explore_pedal(100_000);
    let reach = if report.complete { "explored to fixpoint" } else { "explored, STOPPED AT BOUND" };
    eprintln!("held-notes (pedal): {} reachable states {reach}", report.states);
    for s in &report.stuck {
        eprintln!("VIOLATION {:?}: still sounding (instrument, pitch) {:?}", s.kinds, s.left);
        for (i, line) in s.trace.iter().enumerate() {
            eprintln!("  {}. {line}", i + 1);
        }
    }
    assert!(report.stuck.is_empty(), "notes left sounding across setlist switches under the pedal (traces above)");
    assert!(report.complete, "state bound hit before fixpoint: the pedal alphabet's state space grew");
}

#[test]
fn held_notes_are_released_under_every_edit_with_a_midi_strip() {
    for (what, report) in [("routing edits", explore_routing_with_strip(400_000)), ("strip edits", explore_fx(400_000))] {
        let reach = if report.complete { "explored to fixpoint" } else { "explored, STOPPED AT BOUND" };
        eprintln!("held-notes (MIDI strip, {what}): {} reachable states {reach}", report.states);
        for s in &report.stuck {
            eprintln!("VIOLATION {:?}: still sounding (instrument, pitch) {:?}", s.kinds, s.left);
            for (i, line) in s.trace.iter().enumerate() {
                eprintln!("  {}. {line}", i + 1);
            }
        }
        assert!(report.stuck.is_empty(), "stuck notes with a MIDI strip, {what} (traces above)");
        assert!(report.complete, "state bound hit before fixpoint: the MIDI strip's {what} state space grew");
    }
}

#[test]
fn held_notes_are_released_under_every_routing_edit() {
    let report = explore(200_000);
    let reach = if report.complete { "explored to fixpoint" } else { "explored, STOPPED AT BOUND" };
    eprintln!("held-notes: {} reachable states {reach}", report.states);
    let known: Vec<BTreeSet<Kind>> = KNOWN.iter().map(|k| k.iter().copied().collect()).collect();
    let found: Vec<&BTreeSet<Kind>> = report.stuck.iter().map(|s| &s.kinds).collect();
    let mut new = Vec::new();
    let mut attributed = 0;
    for s in &report.stuck {
        let explained = known.iter().any(|k| k.is_subset(&s.kinds));
        // Print only root causes: kind-sets with no smaller stuck kind-set.
        let minimal = !found.iter().any(|f| *f != &s.kinds && f.is_subset(&s.kinds));
        if explained && !minimal {
            attributed += 1;
            continue;
        }
        let tag = if explained { "KNOWN FINDING" } else { "VIOLATION" };
        eprintln!("{tag} {:?}: still sounding (instrument, pitch) {:?}", s.kinds, s.left);
        for (i, line) in s.trace.iter().enumerate() {
            eprintln!("  {}. {line}", i + 1);
        }
        if !explained {
            new.push(s.kinds.clone());
        }
    }
    eprintln!("held-notes: {attributed} combined kind-set(s) attributed to known findings");
    assert!(new.is_empty(), "stuck notes under routing edits {new:?} (traces above)");
    assert!(report.complete, "state bound hit before fixpoint: the alphabet's state space grew");
    let fixed: Vec<_> = known.iter().filter(|k| !found.contains(k)).collect();
    assert!(fixed.is_empty(), "known finding(s) {fixed:?} no longer reproduce: remove from KNOWN");
}

#[test]
fn held_notes_and_demo_phrases_are_released_under_routing_edits() {
    let report = explore_demo(100_000);
    let reach = if report.complete { "explored to fixpoint" } else { "explored, STOPPED AT BOUND" };
    eprintln!("held-notes (demo): {} reachable states {reach}", report.states);
    for s in &report.stuck {
        eprintln!("VIOLATION {:?}: still sounding (instrument, pitch) {:?}", s.kinds, s.left);
        for (i, line) in s.trace.iter().enumerate() {
            eprintln!("  {}. {line}", i + 1);
        }
    }
    assert!(report.stuck.is_empty(), "stuck notes with the demo phrase player (traces above)");
    assert!(report.complete, "state bound hit before fixpoint: the demo alphabet's state space grew");
}

#[test]
fn held_notes_are_released_across_unit_bypass() {
    for (what, report) in [
        ("instrument + MIDI-FX", explore_bypass(100_000)),
        ("arp", explore_arp_bypass(50_000)),
    ] {
        let reach = if report.complete { "explored to fixpoint" } else { "explored, STOPPED AT BOUND" };
        eprintln!("held-notes (bypass, {what}): {} reachable states {reach}", report.states);
        for s in &report.stuck {
            eprintln!("VIOLATION {:?}: still sounding (instrument, pitch) {:?}", s.kinds, s.left);
            for (i, line) in s.trace.iter().enumerate() {
                eprintln!("  {}. {line}", i + 1);
            }
        }
        assert!(report.stuck.is_empty(), "stuck notes across unit bypass ({what}) (traces above)");
        assert!(report.complete, "state bound hit before fixpoint: the bypass ({what}) alphabet's state space grew");
    }
}

#[test]
fn held_notes_are_released_across_shared_instrument_song_switches() {
    // Switching between two songs that share one hosted instrument (changing
    // split, pan, level and effect bypass with the same transpose) must KEEP
    // held notes sounding until released, and never leave a note stuck.
    let mut run = Run::new(Scenario::Shared);
    run.step(Step::SharedSong(0));
    run.step(Step::On(59));
    assert!(run.sounding.contains(&(SURGE_A, 59, 59)), "key 59 sounds in Song 1");
    run.step(Step::SharedSong(1));
    assert!(
        run.sounding.contains(&(SURGE_A, 59, 59)),
        "key 59 keeps sounding across the shared-instrument switch into Song 2 (even though Song 2's split is 60..=127)"
    );
    assert!(run.step(Step::Off(59)).is_empty(), "releasing key 59 in Song 2 silences it cleanly");
    assert!(run.all_sounding().is_empty());

    let report = explore_shared(100_000);
    let reach = if report.complete { "explored to fixpoint" } else { "explored, STOPPED AT BOUND" };
    eprintln!("held-notes (shared): {} reachable states {reach}", report.states);
    for s in &report.stuck {
        eprintln!("VIOLATION {:?}: still sounding (instrument, pitch) {:?}", s.kinds, s.left);
        for (i, line) in s.trace.iter().enumerate() {
            eprintln!("  {}. {line}", i + 1);
        }
    }
    assert!(report.stuck.is_empty(), "stuck notes across shared-instrument switches (traces above)");
    assert!(report.complete, "state bound hit before fixpoint: the shared alphabet's state space grew");
}

#[test]
fn held_notes_are_released_across_hosted_rig_window_changes() {
    let mut alphabet: Vec<Step> = NOTES.iter().flat_map(|&k| [Step::On(k), Step::Off(k)]).collect();
    alphabet.extend([
        Step::Edit(Edit::Zones(0)),
        Step::Edit(Edit::Zones(1)),
        Step::Edit(Edit::Zones(2)),
        Step::Edit(Edit::HostedRigs(Some(0b01))),
        Step::Edit(Edit::HostedRigs(Some(0b10))),
        Step::Edit(Edit::HostedRigs(Some(0b11))),
        Step::Edit(Edit::HostedRigs(None)),
        Step::Edit(Edit::LoadStart),
    ]);
    let report = explore_with(&alphabet, 50_000, Scenario::Zones);
    let reach = if report.complete { "explored to fixpoint" } else { "explored, STOPPED AT BOUND" };
    eprintln!("held-notes (hosted-rigs): {} reachable states {reach}", report.states);
    for s in &report.stuck {
        eprintln!("VIOLATION {:?}: still sounding (instrument, pitch) {:?}", s.kinds, s.left);
        for (i, line) in s.trace.iter().enumerate() {
            eprintln!("  {}. {line}", i + 1);
        }
    }
    assert!(report.stuck.is_empty(), "stuck notes across SetHostedRigs window changes (traces above)");
    assert!(report.complete, "state bound hit before fixpoint: the hosted-rigs alphabet's state space grew");
}
