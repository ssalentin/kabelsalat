//! Main controls: the few parameters of a hosted instrument that its designer
//! marked as most important. One list per plugin instance feeds the rack face
//! (knobs), the agent (`list_params`) and knob-name resolution, so "Macro 1"
//! means the same parameter everywhere.

/// Controls kept per instrument: one CLAP remote-controls page.
pub const MAX_MAIN_CONTROLS: usize = 8;
/// Knobs a face shows from the list (beside its built-in knobs).
pub const FACE_MAIN_CONTROLS: usize = 4;
/// Longest knob label in characters (the face then fits it to a knob slot).
pub const KNOB_LABEL_CHARS: usize = 9;

/// One main control. `id` is what the host sends to move it: the CLAP param
/// id, or the LV2 control-port ordinal (the engine's `SetParam` id).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MainControl {
    pub id: u32,
    pub name: String,
    /// The remote-controls page that lists it, else the parameter's own group.
    pub page: String,
    pub min: f64,
    pub max: f64,
    pub default: f64,
    /// Whole-number values only (a switch or a list). With a range of one
    /// step it is an on/off switch, drawn as a button ([`Self::is_switch`]).
    #[serde(default)]
    pub stepped: bool,
}

impl MainControl {
    /// An on/off control: stepped, with exactly two values.
    pub fn is_switch(&self) -> bool {
        is_switch_range(self.stepped, self.min, self.max)
    }

    pub fn normalized(&self, value: f64) -> f32 {
        (((value - self.min) / (self.max - self.min).max(1e-9)) as f32).clamp(0.0, 1.0)
    }

    pub fn plain(&self, norm: f32) -> f64 {
        self.min + norm.clamp(0.0, 1.0) as f64 * (self.max - self.min)
    }
}

/// A parameter with whole-number values and exactly two of them (`min`,
/// `min + 1`) is an on/off switch: the rack draws it as a button.
pub fn is_switch_range(stepped: bool, min: f64, max: f64) -> bool {
    stepped && ((max - min) - 1.0).abs() < 1e-6
}

/// Which rule found the controls (see [`resolve`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum MainSource {
    RemoteControls,
    Designation,
    #[default]
    Fallback,
}

impl MainSource {
    pub fn as_str(self) -> &'static str {
        match self {
            MainSource::RemoteControls => "remote controls",
            MainSource::Designation => "designation",
            MainSource::Fallback => "fallback",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MainControls {
    pub source: MainSource,
    pub controls: Vec<MainControl>,
}

impl MainControls {
    /// The controls a face shows as knobs.
    pub fn face(&self) -> &[MainControl] {
        &self.controls[..self.controls.len().min(FACE_MAIN_CONTROLS)]
    }

    /// A control by the name agents and CC bindings use (any case): its
    /// full name first, else its knob label. Rack faces and headless MCP
    /// both resolve here, so a name means one control everywhere.
    pub fn find(&self, name: &str) -> Option<&MainControl> {
        let q = name.trim();
        self.controls
            .iter()
            .find(|c| c.name.eq_ignore_ascii_case(q))
            .or_else(|| self.controls.iter().find(|c| knob_label(&c.name).eq_ignore_ascii_case(q)))
    }
}

/// These nodes share the engine's normalized SetParam path. Audio CLAP
/// voices use their own plugin-control messages and do not belong here.
#[derive(Clone, Copy)]
pub(crate) enum KnobPorts<'a> {
    Lv2(&'a str),
    Notes(&'a str),
}

impl crate::control::NodeKind {
    pub(crate) fn knob_ports(&self) -> Option<KnobPorts<'_>> {
        use crate::control::MidiFxPlugin;
        match self {
            Self::Lv2 { uri } | Self::MidiFx { plugin: MidiFxPlugin::Lv2 { uri } } => {
                Some(KnobPorts::Lv2(uri.as_str()))
            }
            Self::MidiFx { plugin: MidiFxPlugin::Clap { plugin_id } } => Some(KnobPorts::Notes(plugin_id.as_str())),
            _ => None,
        }
    }
}

impl KnobPorts<'_> {
    /// Headless MCP may query LV2 metadata synchronously. A CLAP strip
    /// always gets its metadata from the sandbox handshake, even headless.
    pub fn main_blocking(self) -> MainControls {
        match self {
            Self::Lv2(uri) => crate::lv2::main_controls_blocking(uri),
            Self::Notes(id) => crate::host::note_fx::cached(id).unwrap_or_default(),
        }
    }

    pub fn infos_blocking(self) -> Vec<crate::lv2::Lv2ControlInfo> {
        match self {
            Self::Lv2(uri) => crate::lv2::control_infos_blocking(uri),
            Self::Notes(_) => self.infos_cached(),
        }
    }

    /// The UI never opens a bundle. Use the same native range, text and
    /// stepping logic as every normalized plugin port. A note parameter
    /// keeps its original u32 id here, never the compact worker slot.
    pub fn infos_cached(self) -> Vec<crate::lv2::Lv2ControlInfo> {
        match self {
            Self::Lv2(uri) => crate::lv2::control_infos_cached(uri).unwrap_or_else(|| {
                crate::lv2::control_descs_cached(uri)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|c| crate::lv2::Lv2ControlInfo {
                        index: c.index,
                        port_index: c.index,
                        symbol: c.symbol,
                        name: c.name,
                        min: c.min,
                        max: c.max,
                        default: c.default,
                        unit: String::new(),
                        toggled: false,
                        integer: false,
                        logarithmic: false,
                        enumeration: false,
                        scale_points: Vec::new(),
                    })
                    .collect()
            }),
            Self::Notes(id) => crate::host::note_fx::cached(id)
                .unwrap_or_default()
                .controls
                .into_iter()
                .map(|c| {
                    let toggled = c.is_switch();
                    crate::lv2::Lv2ControlInfo {
                        index: c.id as usize,
                        port_index: c.id as usize,
                        symbol: c.id.to_string(),
                        name: c.name,
                        min: c.min as f32,
                        max: c.max as f32,
                        default: c.default as f32,
                        unit: String::new(),
                        toggled,
                        integer: c.stepped,
                        logarithmic: false,
                        enumeration: false,
                        scale_points: Vec::new(),
                    }
                })
                .collect(),
        }
    }
}

/// A parameter as its plugin describes it, reduced to what the rule reads.
#[derive(Clone, Debug)]
pub struct Candidate {
    pub id: u32,
    pub name: String,
    pub group: String,
    pub min: f64,
    pub max: f64,
    pub default: f64,
    /// Automatable, shown to users and writable.
    pub usable: bool,
    /// Switch or list rather than a continuous value.
    pub stepped: bool,
    /// Carries a parameter designation (LV2 `param:gain`, `param:cutoffFrequency`, …).
    pub designated: bool,
}

/// A CLAP remote-controls page: up to 8 slots, each a param id or empty.
#[derive(Clone, Debug)]
pub struct RemotePage {
    pub name: String,
    pub slots: [Option<u32>; 8],
}

/// The rule, first match wins, at most [`MAX_MAIN_CONTROLS`], no control twice:
/// 1. remote controls: the filled slots of the plugin's remote-controls pages
///    in page order, as far as they name a usable parameter the plugin gave
///    a name (Surge XT calls an unassigned macro "M1: -": it moves nothing);
/// 2. designation: the usable parameters that carry a designation, in declared
///    order, filled up from rule 3;
/// 3. fallback: the usable continuous parameters, those named "Macro…" first
///    (a macro is the designer's own main control), then in declared order.
///
/// A parameter with an empty range is never a main control.
pub fn resolve(pages: &[RemotePage], params: &[Candidate]) -> MainControls {
    resolve_controls(pages, params, false)
}

/// On a note effect the core controls are commonly discrete (MIDI channel,
/// octave, key, gate). Respect the plugin's published pages and designations
/// as usual, then allow its integer controls in the declared-order fallback.
pub fn resolve_notes(pages: &[RemotePage], params: &[Candidate]) -> MainControls {
    resolve_controls(pages, params, true)
}

fn resolve_controls(pages: &[RemotePage], params: &[Candidate], notes: bool) -> MainControls {
    let ok = |c: &&Candidate| c.usable && c.max > c.min;
    let mut controls: Vec<MainControl> = Vec::new();
    let push = |controls: &mut Vec<MainControl>, c: &Candidate, page: &str| {
        if controls.len() < MAX_MAIN_CONTROLS && !controls.iter().any(|m| m.id == c.id) {
            controls.push(MainControl {
                id: c.id,
                name: c.name.clone(),
                page: page.to_string(),
                min: c.min,
                max: c.max,
                default: c.default,
                stepped: c.stepped,
            });
        }
    };

    for page in pages {
        for id in page.slots.iter().flatten() {
            if let Some(c) = params.iter().filter(ok).find(|c| c.id == *id && !is_placeholder(&c.name)) {
                push(&mut controls, c, &page.name);
            }
        }
    }
    if !controls.is_empty() {
        return MainControls { source: MainSource::RemoteControls, controls };
    }

    for c in params.iter().filter(ok).filter(|c| c.designated) {
        push(&mut controls, c, &c.group);
    }
    let source = if controls.is_empty() { MainSource::Fallback } else { MainSource::Designation };

    let fallback = || params.iter().filter(ok).filter(|c| notes || !c.stepped);
    let is_macro = |c: &&Candidate| c.name.trim_start().to_ascii_lowercase().starts_with("macro");
    for c in fallback().filter(is_macro).chain(fallback().filter(|c| !is_macro(c))) {
        push(&mut controls, c, &c.group);
    }
    MainControls { source, controls }
}

/// What a name says after its index tag: the text after the last colon
/// ("M1: Cutoff" → "Cutoff").
fn untagged(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name).trim()
}

/// A name that names nothing: no letter or digit after its tag ("M1: -", "-", "").
fn is_placeholder(name: &str) -> bool {
    !untagged(name).chars().any(char::is_alphanumeric)
}

/// Long words a knob label shortens, as hardware panels print them.
const ABBREVIATIONS: &[(&str, &str)] = &[
    ("VOLUME", "VOL"),
    ("RESONANCE", "RESO"),
    ("FREQUENCY", "FREQ"),
    ("OSCILLATOR", "OSC"),
    ("MODULATION", "MOD"),
    ("FEEDBACK", "FDBK"),
    ("BALANCE", "BAL"),
    ("WAVESHAPER", "SHAPER"),
];

/// A knob label for a control name: upper case, without its index tag, at
/// most [`KNOB_LABEL_CHARS`]. Long names keep their LAST words ("A Filter 1
/// Cutoff" → "1 CUTOFF"), which say what the control does; a single long
/// word is cut.
pub fn knob_label(name: &str) -> String {
    let max_chars = KNOB_LABEL_CHARS;
    let upper = untagged(name).to_uppercase();
    // MIDI channel names would both reduce to CHANNEL on the same face.
    match upper.as_str() {
        "INPUT CHANNEL" => return "IN CH".into(),
        "OUTPUT CHANNEL" => return "OUT CH".into(),
        "OCTAVE TRANSPOSE" => return "OCTAVE".into(),
        _ => {}
    }
    let words: Vec<String> = upper
        .split_whitespace()
        .map(|w| ABBREVIATIONS.iter().find(|(long, _)| *long == w).map_or(w.to_string(), |(_, short)| short.to_string()))
        .collect();
    let mut label = String::new();
    for word in words.iter().rev() {
        let joined = if label.is_empty() { word.clone() } else { format!("{word} {label}") };
        if joined.chars().count() > max_chars {
            break;
        }
        label = joined;
    }
    if label.is_empty() {
        words.last().map(|w| w.chars().take(max_chars).collect()).unwrap_or_default()
    } else {
        label
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn param(id: u32, name: &str) -> Candidate {
        Candidate {
            id,
            name: name.into(),
            group: "Osc".into(),
            min: 0.0,
            max: 1.0,
            default: 0.5,
            usable: true,
            stepped: false,
            designated: false,
        }
    }

    fn page(name: &str, ids: &[Option<u32>]) -> RemotePage {
        let mut slots = [None; 8];
        slots[..ids.len()].copy_from_slice(ids);
        RemotePage { name: name.into(), slots }
    }

    fn names(m: &MainControls) -> Vec<&str> {
        m.controls.iter().map(|c| c.name.as_str()).collect()
    }

    #[test]
    fn a_two_value_stepped_control_on_a_page_is_a_switch_and_a_list_is_not() {
        let mut on_off = param(1, "Unison");
        on_off.stepped = true;
        let mut list = param(2, "Mode");
        list.stepped = true;
        list.max = 3.0;
        let m = resolve(&[page("Main", &[Some(1), Some(2), Some(3)])], &[on_off, list, param(3, "Cutoff")]);
        assert_eq!(names(&m), ["Unison", "Mode", "Cutoff"]);
        assert!(m.controls[0].is_switch(), "0..1 stepped = on/off");
        assert!(!m.controls[1].is_switch(), "0..3 stepped = a list");
        assert!(!m.controls[2].is_switch(), "continuous");
        assert!(is_switch_range(true, 1.0, 2.0), "any two neighbouring whole numbers");
    }

    #[test]
    fn remote_pages_win_and_keep_slot_order_without_empty_slots() {
        let params = vec![param(10, "Pitch"), param(20, "Cutoff"), param(30, "Resonance"), param(40, "Drive")];
        let pages = vec![
            page("Main", &[Some(30), None, Some(20)]),
            page("More", &[Some(40), Some(20)]),
        ];
        let m = resolve(&pages, &params);
        assert_eq!(m.source, MainSource::RemoteControls);
        assert_eq!(names(&m), ["Resonance", "Cutoff", "Drive"], "slot order, empty slot skipped, no repeat");
        assert_eq!(m.controls[0].page, "Main");
        assert_eq!(m.controls[2].page, "More", "a short first page continues on the next");
    }

    #[test]
    fn a_slot_naming_an_unknown_hidden_or_rangeless_param_is_skipped() {
        let mut hidden = param(2, "Hidden");
        hidden.usable = false;
        let mut flat = param(3, "Flat");
        flat.max = flat.min;
        let params = vec![param(1, "Level"), hidden, flat];
        let m = resolve(&[page("Main", &[Some(99), Some(2), Some(3), Some(1)])], &params);
        assert_eq!(names(&m), ["Level"]);
    }

    #[test]
    fn a_slot_the_plugin_left_unnamed_gives_way_to_the_next_page() {
        let params = vec![param(1, "M1: -"), param(2, "M2: Cutoff"), param(3, "-"), param(4, "A Osc 1 Volume")];
        let pages = vec![page("Macros", &[Some(1), Some(2), Some(3)]), page("Scene A Mixer", &[Some(4)])];
        let m = resolve(&pages, &params);
        assert_eq!(m.source, MainSource::RemoteControls);
        assert_eq!(names(&m), ["M2: Cutoff", "A Osc 1 Volume"]);
    }

    #[test]
    fn pages_naming_nothing_usable_fall_through_to_the_next_rule() {
        let params = vec![param(1, "Level")];
        let m = resolve(&[page("Empty", &[None, Some(99)])], &params);
        assert_eq!(m.source, MainSource::Fallback);
        assert_eq!(names(&m), ["Level"]);
    }

    #[test]
    fn designated_params_come_first_then_the_declared_order_fills_up() {
        let mut gain = param(3, "Gain");
        gain.designated = true;
        let mut cutoff = param(5, "Cutoff");
        cutoff.designated = true;
        let params = vec![param(1, "Attack"), param(2, "Decay"), gain, param(4, "Sustain"), cutoff];
        let m = resolve(&[], &params);
        assert_eq!(m.source, MainSource::Designation);
        assert_eq!(names(&m), ["Gain", "Cutoff", "Attack", "Decay", "Sustain"]);
    }

    #[test]
    fn a_note_strip_exposes_stepped_octaves_and_keeps_sparse_ids_and_page_priority() {
        let mut octave = param(0x7ffeabcd, "Octave");
        octave.stepped = true;
        octave.min = -1.;
        octave.max = 4.;
        let params = [octave, param(6, "Rate")];
        assert_eq!(names(&resolve(&[], &params)), ["Rate"]);
        let controls = resolve_notes(&[], &params);
        assert_eq!(names(&controls), ["Octave", "Rate"]);
        assert_eq!(controls.face()[0].id, 0x7ffeabcd);
        assert!(controls.face()[0].stepped);
        assert_eq!(names(&resolve_notes(&[page("Time", &[Some(6)])], &params)), ["Rate"]);
    }

    #[test]
    fn fallback_takes_macros_first_then_the_first_usable_continuous_params() {
        let mut bypass = param(1, "Bypass");
        bypass.stepped = true;
        let mut internal = param(2, "Internal");
        internal.usable = false;
        let mut params = vec![bypass, internal, param(3, "Attack"), param(4, "Macro 2"), param(5, "Macro 1")];
        params.extend((6..20).map(|i| param(i, &format!("P{i}"))));
        let m = resolve(&[], &params);
        assert_eq!(m.source, MainSource::Fallback);
        assert_eq!(m.controls.len(), MAX_MAIN_CONTROLS);
        assert_eq!(&names(&m)[..4], ["Macro 2", "Macro 1", "Attack", "P6"], "macros in declared order, switch and hidden skipped");
        assert_eq!(m.face().len(), FACE_MAIN_CONTROLS);
    }

    #[test]
    fn a_plugin_without_parameters_has_no_main_controls() {
        let m = resolve(&[], &[]);
        assert!(m.controls.is_empty() && m.face().is_empty());
    }

    #[test]
    fn controls_map_between_plain_and_normalized_and_resolve_by_name() {
        let mut cutoff = param(7, "Filter Cutoff");
        cutoff.min = 20.0;
        cutoff.max = 20020.0;
        let m = resolve(&[], &[cutoff]);
        let c = m.find(" filter cutoff ").expect("any case, trimmed");
        assert_eq!(c.id, 7);
        assert!((c.normalized(10020.0) - 0.5).abs() < 1e-6);
        assert!((c.plain(0.5) - 10020.0).abs() < 1e-6);
        assert_eq!(c.normalized(1e9), 1.0, "clamped");
        assert!(m.find("Resonance").is_none());

        let m = resolve(&[], &[param(1, "A Osc 1 Volume"), param(2, "B Osc 1 Volume")]);
        assert_eq!(m.find("osc 1 vol").map(|c| c.id), Some(1), "a shared knob label names the first control");
        assert_eq!(m.find("B Osc 1 Volume").map(|c| c.id), Some(2), "the full name tells them apart");
    }

    #[test]
    fn knob_labels_keep_the_words_that_say_what_the_control_does() {
        assert_eq!(knob_label("Cutoff"), "CUTOFF");
        assert_eq!(knob_label("A Filter 1 Cutoff"), "1 CUTOFF");
        assert_eq!(knob_label("A Osc 1 Volume"), "OSC 1 VOL");
        assert_eq!(knob_label("M1: Cutoff"), "CUTOFF", "the macro index is not the name");
        assert_eq!(knob_label("M2: Resonance"), "RESO");
        assert_eq!(knob_label("M5: Vibrato Rate"), "RATE");
        assert_eq!(knob_label("Macro 1"), "MACRO 1");
        assert_eq!(knob_label("Input Channel"), "IN CH");
        assert_eq!(knob_label("Output Channel"), "OUT CH");
        assert_eq!(knob_label("Octave Transpose"), "OCTAVE");
        assert_eq!(knob_label("Resonance"), "RESO");
        assert_eq!(knob_label("Polyphony Limit Mode"), "MODE");
        assert_eq!(knob_label("Supercalifragilistic"), "SUPERCALI");
        assert_eq!(knob_label("  "), "");
    }
}
