use super::*;

/// A fallback here represents a real input mode. A rack id or device alias
/// alone does not establish that two sounds listen to the same keyboard.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Input {
    Hardware(u32),
    Keyboard,
    Omni(bool),
    Matrix,
    Audio(String),
}

pub(in crate::ui) struct Instrument {
    pub name: String,
    pub port: String,
    pub device: Option<u32>,
    pub offline: bool,
    pub level: f32,
    pub layout: InstrumentLayout,
    pub units: Vec<usize>,
    /// Includes only complete single-input racks that can be gated safely.
    pub candidates: Vec<u8>,
    pub choice: Option<SoundGroup>,
    pub can_switch: bool,
    pub active: Vec<String>,
}

#[derive(Default)]
pub(in crate::ui) struct Workspace {
    pub instruments: Vec<Instrument>,
    pub shared: Vec<usize>,
}

impl Workspace {
    pub fn find(&self, source: u32) -> Result<&Instrument> {
        self.instruments
            .iter()
            .find(|i| i.layout.sources.contains(&source))
            .ok_or_else(|| anyhow::anyhow!("Choose a current instrument source from inspect(instruments)."))
    }
}

impl Instrument {
    pub fn source(&self) -> u32 {
        self.layout.sources[0]
    }

    pub fn summary(&self) -> String {
        if self.active.is_empty() {
            "Off".into()
        } else {
            self.active.join("  +  ")
        }
    }

    /// A named group follows the sources it contains. If Matrix splits an
    /// instrument, only units on the respective input accompany each half.
    fn project(&mut self, saved: &[InstrumentLayout], units: &[Unit]) {
        let owns = |node| self.units.iter().any(|&i| units[i].node_id == node);
        let mut first = true;
        for layout in saved.iter().filter(|l| l.sources.iter().any(|n| self.layout.sources.contains(n))) {
            if first {
                self.layout.folded = layout.folded;
                self.layout.name.clone_from(&layout.name);
                first = false;
            }
            for section in &layout.groups {
                let mut group = section.clone();
                group.nodes.retain(|n| owns(*n));
                if !section.nodes.is_empty() && group.nodes.is_empty() && !layout.sources.iter().all(|n| owns(*n)) {
                    continue;
                }
                if let Some(g) = self.layout.groups.iter_mut().find(|g| g.name.eq_ignore_ascii_case(&group.name)) {
                    g.nodes.extend(group.nodes);
                } else {
                    self.layout.groups.push(group);
                }
            }
        }
        if !self.layout.name.is_empty() {
            self.name.clone_from(&self.layout.name);
        }
    }
}

impl DemoApp {
    fn workspace_input(&self, unit: &Unit, slots: &[(usize, u32)]) -> Input {
        if matches!(unit.node_kind, UnitKind::AudioIn) {
            return Input::Audio(unit.device.clone().unwrap_or_else(|| "Default audio input".into()));
        }
        if let Some(d) = self.unit_sound_input(unit, slots) {
            return Input::Hardware(d);
        }
        let source = slots.iter().find(|(_, n)| *n == unit.node_id).and_then(|(i, _)| self.rig_sources.get(*i));
        match source {
            Some(&(keys, true)) => Input::Omni(keys),
            Some(&(true, false)) => Input::Keyboard,
            _ => Input::Matrix,
        }
    }

    /// Prefer the performer's sound name. Unnamed rack letters are never a
    /// substitute for the patch or actual unit name in the instrument view.
    pub(super) fn sound_name(&self, i: usize) -> String {
        let unit = &self.units[i];
        let r = unit.rig as usize;
        let name = self.rig_name(r);
        if name != format!("Rack {}", crate::control::rig_letter(r))
            && self.units.iter().filter(|u| u.rig == unit.rig && self.is_instrument_unit(u)).count() <= 1
        {
            return name;
        }
        self.voice_slot_of_node(unit.node_id)
            .and_then(|s| self.patch_names.get(s))
            .and_then(|n| n.as_ref())
            .filter(|n| !n.trim().is_empty())
            .cloned()
            .unwrap_or_else(|| unit.name.clone())
    }

    pub(super) fn source_live(&self, i: usize) -> bool {
        let u = &self.units[i];
        let r = u.rig as usize;
        let mix = self.rig_mix[r];
        self.rig_zones[r].live
            && !self.rig_out_of_focus(r)
            && !mix.mute
            && (mix.solo || !self.rig_mix.iter().take(self.rig_count()).any(|m| m.solo))
            && !self.strip_row(u.node_id).mute
            && (self.strip_row(u.node_id).solo
                || !self.strips.iter().any(|row| {
                    row.solo && self.units.iter().any(|other| other.node_id == row.node && other.rig == u.rig)
                }))
    }

    fn new_instrument(&self, input: &Input, devices: &[Option<u32>]) -> Instrument {
        let (device, mut name, port) = match input {
            Input::Hardware(d) => {
                let name = self
                    .midi_input_alias(*d)
                    .map(str::to_owned)
                    .or_else(|| self.device_profile(*d).map(|p| format!("{} {}", p.manufacturer, p.device)))
                    .unwrap_or_else(|| self.hw_default_device_label(*d));
                let port = self
                    .hw_devices
                    .get(*d as usize)
                    .map(|raw| self.hw_port_display_for_key(midi_port_key(raw)))
                    .unwrap_or_else(|| self.hw_default_device_label(*d));
                (Some(*d), name, port)
            }
            Input::Audio(device) => (None, "Audio input".into(), device.clone()),
            Input::Keyboard => (None, "Keyboard".into(), "On-screen & computer keys".into()),
            Input::Omni(true) => (None, "All inputs".into(), "All MIDI ports + keyboard".into()),
            Input::Omni(false) => (None, "All hardware".into(), "All MIDI ports".into()),
            Input::Matrix => (None, "MIDI routing".into(), "Custom inputs · see Matrix".into()),
        };
        let choices = self.setlist.current_sounds();
        let choice = device
            .and_then(|d| {
                choices.iter().find(|g| g.device(choices, |r| devices.get(r as usize).copied().flatten()) == Some(d))
            })
            .cloned();
        if let Some(g) = &choice {
            name.clone_from(&g.instrument);
        }
        let can_switch = choice.as_ref().is_some_and(|g| {
            self.focus_rig().is_none() && self.setlist.current().is_none_or(|(_, p, _)| g.split_source(p).is_some())
        });
        Instrument {
            name,
            port,
            device,
            choice,
            can_switch,
            offline: device.is_some_and(|d| {
                !self.hw_live.get(d as usize).copied().unwrap_or((d as usize) < self.hw_devices.len())
            }),
            level: 0.0,
            layout: Default::default(),
            units: Vec::new(),
            active: Vec::new(),
            candidates: Vec::new(),
        }
    }

    pub(in crate::ui) fn workspace(&self) -> Workspace {
        let mut inputs = Vec::new();
        let mut instruments = Vec::new();
        let mut shared = Vec::new();
        let mut starts = Vec::new();
        let devices = self.sound_inputs();
        let slots = self.clap_rigs();
        let active = self.setlist.current().map(|(song, _, _)| song);
        let included = |r| active.is_none_or(|song| song.uses_rig(r));
        for (i, unit) in self.units.iter().enumerate() {
            if !included(unit.rig) || !(self.is_instrument_unit(unit) || matches!(unit.node_kind, UnitKind::AudioIn)) {
                continue;
            }
            let input = self.workspace_input(unit, &slots);
            let owner = inputs.iter().position(|v| v == &input).unwrap_or_else(|| {
                instruments.push(self.new_instrument(&input, &devices));
                inputs.push(input);
                inputs.len() - 1
            });
            let inst = &mut instruments[owner];
            inst.layout.sources.push(unit.node_id);
            inst.units.push(i);
            starts.push((i, Some(owner)));
            if inst.device.is_some()
                && devices[unit.rig as usize] == inst.device
                && !inst.candidates.contains(&unit.rig)
            {
                inst.candidates.push(unit.rig);
            }
            if self.source_live(i) {
                inst.active.push(self.sound_name(i));
            }
        }

        // Trace audio forward from a sound and MIDI backwards from its
        // destination. A shared insert, MIDI processor or send return occurs
        // just once. Never infer ownership from a neighbouring rack number.
        let mut paths = vec![Vec::new(); self.units.len()];
        for c in self.cables.iter().filter(|c| c.dying < 0.0) {
            let (from, to) = if c.kind == PortKind::Audio { (c.src, c.dst) } else { (c.dst, c.src) };
            paths[from].push(to);
        }
        let index = |id| self.units.iter().position(|u| u.node_id == id);
        for (&(source, dest), rule) in &self.rule_edits {
            if let SourceId::MidiFx(fx) = source {
                if let (true, Some(from), Some(to)) = (rule.enabled, index(dest), index(fx)) {
                    paths[from].push(to);
                }
            }
        }
        let used_bus = |id| {
            self.sends.iter().any(|send| {
                send.bus == id
                    && match send.from {
                        SendSource::Rig(r) => included(r),
                        SendSource::Node(n) => index(n).is_some_and(|i| included(self.units[i].rig)),
                    }
            })
        };
        for (i, u) in self.units.iter().enumerate() {
            if matches!(u.node_kind, UnitKind::Dsp(DspKind::Bus)) && (included(u.rig) || used_bus(u.node_id)) {
                starts.push((i, None));
            }
        }
        let mut owners = vec![None; self.units.len()];
        for &(start, origin) in &starts {
            let mut work = vec![start];
            let mut seen = HashSet::new();
            while let Some(i) = work.pop() {
                if !seen.insert(i) || matches!(self.units[i].node_kind, UnitKind::Master | UnitKind::Keys) {
                    continue;
                }
                owners[i] = Some(match owners[i] {
                    Some(previous) if previous != origin => None,
                    _ => origin,
                });
                work.extend(&paths[i]);
            }
        }
        for (i, u) in self.units.iter().enumerate() {
            if matches!(u.node_kind, UnitKind::Master | UnitKind::Keys)
                || self.is_instrument_unit(u)
                || matches!(u.node_kind, UnitKind::AudioIn)
            {
                continue;
            }
            match owners[i] {
                Some(Some(owner)) => instruments[owner].units.push(i),
                Some(None) => shared.push(i),
                None if included(u.rig) => shared.push(i),
                _ => {}
            }
        }
        for inst in &mut instruments {
            inst.project(self.setlist.instruments(), &self.units);
            for &i in &inst.units {
                let r = self.units[i].rig as usize;
                // A legacy rack may contain multiple keyboards or a return
                // fed by another input. Only read this instrument's audio
                // edges, even when its faces are folded or off screen.
                let level = if let Some(levels) = &self.edge_levels {
                    if !self.source_live(i) {
                        continue;
                    }
                    let peak = self
                        .cables
                        .iter()
                        .filter(|c| c.kind == PortKind::Audio && c.dying < 0.0 && c.src == i)
                        .map(|c| levels.load(c.id).max(c.peak_lin))
                        .fold(0.0f32, f32::max);
                    edge_display_level(peak * self.rig_mix[r].vol)
                } else if self.units.iter().enumerate().any(|(j, u)| {
                    u.rig as usize == r
                        && (self.is_instrument_unit(u) || matches!(u.node_kind, UnitKind::AudioIn))
                        && !inst.units.contains(&j)
                }) {
                    if self.source_live(i) {
                        self.strip_audio_peak(i) * self.rig_mix[r].vol
                    } else {
                        0.0
                    }
                } else {
                    self.rig_levels.get(r).copied().unwrap_or_default()
                };
                inst.level = inst.level.max(level);
            }
        }
        Workspace { instruments, shared }
    }
}
