use super::*;
use crate::show::ShowMsg;
use crate::sound_switch::{eligible, empty, Binding, Mode, Plan, Slot, Target};

pub(super) struct Editor {
    song: usize,
    index: usize,
    candidate: Binding,
    released: bool,
}

impl DemoApp {
    fn learn_switch(&mut self, song: usize, index: usize) {
        self.show_learn = None;
        self.cc_learn = None;
        self.switch_editor = Some(Editor {
            song,
            index,
            candidate: Binding {
                amount: 127,
                ..Default::default()
            },
            released: false,
        });
    }

    pub(super) fn sound_switch_cc(&mut self, source: SourceId, ch: u8, cc: u8, value: u8) -> bool {
        let SourceId::Hardware(device) = source else {
            return false;
        };
        if let Some(editor) = &mut self.switch_editor {
            if self.stage_view != StageView::Settings
                || self.settings_page != SettingsPage::Show
                || self.setlist.active.map(|p| p.song) != Some(editor.song)
                || self.show_learn.is_some()
                || self.cc_learn.is_some()
            {
                self.switch_editor = None;
            } else if eligible(cc) && ch < 16 {
                if let Some(raw) = self.hw_devices.get(device as usize) {
                    let port = midi_port_key(raw);
                    let b = &mut editor.candidate;
                    if b.port.is_empty() && value == 127 {
                        b.port = port.to_owned();
                        b.channel = ch;
                        b.cc = cc;
                    }
                    if b.port == port && b.channel == ch && b.cc == cc {
                        editor.released = value == 0;
                    }
                }
            }
        }
        // The engine owns both edges of an assigned CC. Don't let a second
        // UI learn, knob mirror or Show action see those events.
        self.switches_sent
            .slots
            .iter()
            .flatten()
            .any(|s| (s.device, s.channel, s.cc) == (device, ch, cc))
    }

    fn switch_device(&self, b: &Binding, index: usize) -> Result<u32, &'static str> {
        if !eligible(b.cc) || b.channel > 15 || b.port.is_empty() {
            return Err("Reserved controller");
        }
        let mut matches = self.hw_devices.iter().enumerate().filter(|(i, raw)| {
            self.hw_live.get(*i).copied().unwrap_or(true) && midi_port_key(raw) == b.port
        });
        let (device, _) = matches.next().ok_or("Input offline")?;
        if matches.next().is_some() {
            return Err("Ambiguous input name");
        }
        let d = device as u32;
        let src = SourceId::Hardware(d);
        if self.is_cc_ignored(src, b.cc) {
            return Err("Ignored in MIDI settings");
        }
        if self
            .effective_show_controls()
            .iter()
            .flatten()
            .any(|c| c.takes(d, b.channel, ShowMsg::Cc(b.cc)))
        {
            return Err("Already assigned in Show controls");
        }
        if self.rule_edits.iter().any(|((source, _), rule)| {
            *source == src
                && rule.enabled
                && rule.channel.is_none_or(|ch| ch == b.channel)
                && rule.cc_map.iter().any(|m| m.cc == b.cc)
        }) {
            return Err("Already mapped in Matrix");
        }
        if let Some((song, _, _)) = self.setlist.current() {
            if let Some(other) = &song.sound_switches[1 - index] {
                if b.port == other.port && b.channel == other.channel && b.cc == other.cc {
                    return Err("Same CC as the other switch");
                }
            }
        }
        Ok(d)
    }

    fn switch_targets(&self, device: u32) -> Vec<(String, Target)> {
        let inputs = self.sound_inputs();
        self.macros
            .iter()
            .filter_map(|m| {
                let rig = self.macro_home_rig(m.home)?;
                if inputs.get(rig as usize).copied().flatten() != Some(device)
                    || !m.targets.iter().any(|t| t.moves())
                {
                    return None;
                }
                Some((
                    m.name.clone(),
                    Target {
                        id: m.id,
                        rig,
                        base: m.value,
                    },
                ))
            })
            .collect()
    }

    fn resolve_switch(&self, b: &Binding, index: usize) -> Result<Slot, &'static str> {
        let device = self.switch_device(b, index)?;
        let mut slot = Slot {
            device,
            channel: b.channel,
            cc: b.cc,
            mode: b.mode,
            amount: b.amount,
            targets: [None; 8],
        };
        let targets = self.switch_targets(device);
        for (i, (_, target)) in targets
            .into_iter()
            .filter(|(name, _)| *name == b.name)
            .enumerate()
        {
            *slot
                .targets
                .get_mut(i)
                .ok_or("More than eight matching macros")? = Some(target);
        }
        if slot.targets[0].is_none() {
            return Err("No matching macro on this input");
        }
        let other = self
            .setlist
            .current()
            .and_then(|(song, _, _)| song.sound_switches[1 - index].as_ref());
        if let Some(other) = other.filter(|other| other.port == b.port) {
            let inputs = self.sound_inputs();
            let selected = |id| slot.targets.iter().flatten().any(|t| t.id == id);
            for m in self.macros.iter().filter(|m| m.name == other.name) {
                if self
                    .macro_home_rig(m.home)
                    .is_none_or(|r| inputs.get(r as usize).copied().flatten() != Some(device))
                {
                    continue;
                }
                for x in self.macros.iter().filter(|x| selected(x.id)) {
                    if x.targets.iter().any(|a| {
                        m.targets
                            .iter()
                            .any(|z| (a.node, a.param, a.target) == (z.node, z.param, z.target))
                    }) {
                        return Err("Shared parameter with the other switch");
                    }
                }
            }
        }
        Ok(slot)
    }

    pub(super) fn sound_switch_plan(&self) -> Plan {
        let Some((song, _, pos)) = self.setlist.current() else {
            return Plan::default();
        };
        if empty(&song.sound_switches) {
            return Plan::default();
        }
        Plan {
            song: pos.song,
            slots: std::array::from_fn(|i| {
                song.sound_switches[i]
                    .as_ref()
                    .and_then(|b| self.resolve_switch(b, i).ok())
            }),
        }
    }

    pub(super) fn switch_settings(&mut self, ui: &mut egui::Ui) {
        theme::section_label(ui, "Sound switches");
        let Some((song, _, pos)) = self.setlist.current() else {
            ui.label("Start a song to assign two controller buttons.");
            Self::settings_gap(ui);
            return;
        };
        let idx = pos.song;
        let bindings = song.sound_switches.clone();
        ui.label(
            egui::RichText::new(format!("{} · saved with the song", song.name))
                .size(12.0)
                .color(theme::INK_2),
        );
        for (i, binding) in bindings.iter().enumerate() {
            ui.push_id(("sound-switch", i), |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!("Button {}", i + 1));
                    if theme::chip_button(ui, "Learn", false).clicked() {
                        self.learn_switch(idx, i)
                    }
                    if let Some(b) = binding {
                        if theme::chip_button(ui, "Edit", false).clicked() {
                            self.switch_editor = Some(Editor {
                                song: idx,
                                index: i,
                                candidate: b.clone(),
                                released: true,
                            });
                        }
                        if theme::chip_button(ui, "Clear", false).clicked() {
                            self.setlist.songs[idx].sound_switches[i] = None;
                            self.switch_editor = None;
                        }
                        ui.label(format!(
                            "{} · Ch {} · CC{} · {}",
                            b.port,
                            b.channel + 1,
                            b.cc,
                            b.name
                        ));
                        if let Err(e) = self.resolve_switch(b, i) {
                            ui.colored_label(theme::CABLE_AMBER, e);
                        }
                    }
                });
            });
        }
        if let Some(mut editor) = self.switch_editor.take().filter(|e| e.song == idx) {
            let b = &mut editor.candidate;
            let mut close = false;
            ui.horizontal_wrapped(|ui| {
                ui.strong(format!("Button {}", editor.index + 1));
                if theme::chip_button(ui, "Cancel", false).clicked() {
                    close = true
                }
            });
            if b.port.is_empty() {
                ui.label("Switch on, then off. Waiting for CC 127 → 0.");
            } else {
                ui.label(format!("{} · Ch {} · CC{}", b.port, b.channel + 1, b.cc));
                if (65..=69).contains(&b.cc) {
                    ui.colored_label(
                        theme::CABLE_AMBER,
                        "Pedal CC: assigning replaces the instrument’s original MIDI function.",
                    );
                }
                match self.switch_device(b, editor.index) {
                    Err(msg) => {
                        ui.colored_label(theme::CABLE_AMBER, msg);
                    }
                    Ok(device) => {
                        let mut names: Vec<_> = self
                            .switch_targets(device)
                            .into_iter()
                            .map(|(name, _)| name)
                            .collect();
                        names.sort();
                        names.dedup();
                        if names.is_empty() {
                            ui.label("Create a rack macro on this MIDI input first.");
                        }
                        ui.horizontal_wrapped(|ui| {
                            for name in names {
                                if theme::chip_button(ui, &name, b.name == name).clicked() {
                                    b.name = name
                                }
                            }
                        });
                        ui.horizontal_wrapped(|ui| {
                            for (mode, label) in [
                                (Mode::Absolute, "Latching"),
                                (Mode::Momentary, "Hold"),
                                (Mode::Toggle, "Toggle"),
                            ] {
                                if theme::chip_button(ui, label, b.mode == mode).clicked() {
                                    b.mode = mode
                                }
                            }
                        });
                        ui.add(egui::Slider::new(&mut b.amount, 0..=127).text("On value"));
                        ui.label("Off restores the macro’s original value. Matching layers move together.");
                        if !editor.released {
                            ui.label("Return the button to off (CC 0) to confirm.");
                        } else if !b.name.is_empty() {
                            match self.resolve_switch(b, editor.index) {
                                Ok(slot) => {
                                    if theme::primary_button(
                                        ui,
                                        &format!(
                                            "Assign to {} macro(s)",
                                            slot.targets.iter().flatten().count()
                                        ),
                                    )
                                    .clicked()
                                    {
                                        self.setlist.songs[idx].sound_switches[editor.index] =
                                            Some(b.clone());
                                        close = true;
                                    }
                                }
                                Err(msg) => {
                                    ui.colored_label(theme::CABLE_AMBER, msg);
                                }
                            }
                        }
                    }
                }
            }
            if !close {
                self.switch_editor = Some(editor);
            }
        }
        Self::settings_gap(ui);
    }

    pub(super) fn switch_status(&self, ui: &egui::Ui, screen: &mut Rect) {
        let Some((song, _, _)) = self.setlist.current() else {
            return;
        };
        if empty(&song.sound_switches) {
            return;
        }
        let flags = self
            .edge_levels
            .as_ref()
            .map_or(0, |m| m.switches.load(std::sync::atomic::Ordering::Relaxed));
        let width = (screen.width() - 48.0) * 0.5;
        for (i, b) in song.sound_switches.iter().enumerate() {
            let Some(b) = b else { continue };
            let on = flags & (1 << i) != 0;
            let status = if self.switches_sent.slots[i].is_none() {
                "Check MIDI"
            } else if flags & (4 << i) == 0 {
                "Inactive"
            } else if on {
                "On"
            } else {
                "Off"
            };
            let rect = Rect::from_min_size(
                screen.min + Vec2::new(16.0 + i as f32 * (width + 16.0), 5.0),
                Vec2::new(width, 28.0),
            );
            let (bg, ink) = if on {
                (theme::CHIP_ON, theme::DARK_PANEL)
            } else {
                (theme::DARK_PANEL, theme::CREAM)
            };
            let p = ui.painter();
            p.rect_filled(rect, 4.0, bg);
            let name: String = b.name.chars().take(24).collect();
            let text = format!("{}  ·  {status}  ·  {name}", i + 1);
            let galley = Self::ellipsized(p, &text, theme::medium_font(15.0), ink, width - 12.0);
            p.galley(rect.center() - galley.size() * 0.5, galley, ink);
        }
        screen.min.y += 36.0;
    }
}
