//! Song-local choices among already routed rack sounds. Device bindings and
//! controller profiles are deliberately read-only here.
use super::*;
use crate::setlist::{check_sound_groups, Song, SoundGroup};

/// Distinguish the actual sound from the rack supplying the part's split.
pub(super) fn part_sounds(ui: &mut egui::Ui, part: &crate::setlist::Part, groups: &[SoundGroup], names: &[String]) {
    let playing: Vec<_> = groups
        .iter()
        .filter(|g| g.split_source(part).is_some())
        .filter_map(|g| names.get(g.selected as usize).map(String::as_str))
        .collect();
    if !playing.is_empty() {
        ui.add_space(8.0);
        theme::section_label(ui, "Sounds");
        ui.label(egui::RichText::new(playing.join("  ·  ")).color(theme::CABLE_CYAN));
    }
}

struct Input {
    label: String,
    racks: Vec<u8>,
}

pub(super) struct Editor {
    inputs: Vec<Input>,
    pub pending: Option<(usize, Vec<SoundGroup>)>,
}

impl DemoApp {
    /// Resolve the actual filters used by Matrix. A rack with an omni
    /// instrument, or voices on two keyboards, cannot be switched safely
    /// as the sound of one keyboard.
    pub(super) fn sound_inputs(&self) -> Vec<Option<u32>> {
        let mut inputs = vec![None; self.rig_count()];
        let mut seen = [false; Self::MAX_RIGS];
        let slots = self.clap_rigs();
        for unit in self.units.iter().filter(|u| self.is_instrument_unit(u)) {
            let r = unit.rig as usize;
            let input = self.unit_sound_input(unit, &slots);
            if !seen[r] {
                inputs[r] = input;
                seen[r] = true;
            } else if inputs[r] != input {
                inputs[r] = None;
            }
        }
        inputs
    }

    /// One source of truth for both the rack view and sound selection.
    pub(super) fn unit_sound_input(&self, unit: &Unit, slots: &[(usize, u32)]) -> Option<u32> {
        if unit.lv2_inst {
            let mut ports = (0..crate::engine::MAX_HW_DEVICES).filter(|&d| {
                self.rule_edits.get(&(SourceId::Hardware(d), unit.node_id)).is_none_or(|e| e.enabled && !e.cc_only)
            });
            ports.next().filter(|_| ports.next().is_none())
        } else {
            slots.iter().find(|(_, n)| *n == unit.node_id).and_then(|&(slot, _)| {
                self.rig_sources.get(slot).filter(|s| s.1)?;
                self.rig_device.get(slot).copied().flatten()
            })
        }
    }

    pub(super) fn sound_editor(&self) -> Editor {
        let devices = self.sound_inputs();
        let mut inputs = Vec::new();
        for (i, &id) in devices.iter().enumerate() {
            let Some(d) = id else { continue };
            if devices[..i].contains(&id) {
                continue;
            }
            let racks: Vec<_> =
                devices.iter().enumerate().filter(|(_, other)| **other == id).map(|(r, _)| r as u8).collect();
            if racks.len() < 2 {
                continue;
            }
            let mut label = self.hw_device_label(d);
            if inputs.iter().any(|other: &Input| other.label.eq_ignore_ascii_case(&label)) {
                label.push_str(&format!(" · {}", d + 1));
            }
            inputs.push(Input { label, racks });
        }
        Editor { inputs, pending: None }
    }

    pub(super) fn check_song_sounds(&self, groups: &[SoundGroup], previous: &[SoundGroup]) -> Result<(), String> {
        if groups.is_empty() {
            return Ok(());
        }
        let devices = self.sound_inputs();
        check_sound_groups(groups, previous, devices.len(), |r| devices[r as usize])
    }

    /// One block-boundary update for the live gates and every pedal target.
    /// No part recall, plugin state, mixer, controller or file-player command.
    pub(super) fn apply_song_sounds(&mut self, song: usize, groups: Vec<SoundGroup>) -> Result<(), String> {
        let current = self.setlist.songs.get(song).ok_or("No such song.")?;
        if groups == current.sound_variants {
            return Ok(());
        }
        self.check_song_sounds(&groups, &current.sound_variants)?;
        if !self.setlist.active.is_some_and(|p| p.song == song) {
            self.setlist.songs[song].sound_variants = groups;
            self.publish_show();
            return Ok(());
        }
        // A freshly loaded session may not have reached its first frame.
        // Establish the cursor before sending a table-only update.
        if self.bus.is_some() && self.show_sent.part != self.setlist.active_index() {
            self.publish_show();
            if self.show_sent.part != self.setlist.active_index() {
                return Err("Audio command queue full. Try the sound change again.".into());
            }
        }
        let old = std::mem::replace(&mut self.setlist.songs[song].sound_variants, groups);
        if let Some(bus) = &self.bus {
            let ok =
                self.show_sent.change_sounds(&self.setlist, |cmd| bus.lock().unwrap_or_else(|e| e.into_inner()).send(cmd));
            if !ok {
                self.setlist.songs[song].sound_variants = old;
                return Err("Audio command queue full. Try the sound change again.".into());
            }
        }
        for (i, slots) in self.show_pickup.chunks_exact_mut(2).enumerate() {
            if old.get(i) != self.setlist.songs[song].sound_variants.get(i) {
                slots.fill(None);
            }
        }
        self.rig_zones = self.setlist.active_zones();
        self.ui_zone_grace = self.ui_time + 0.6;
        Ok(())
    }

    pub(super) fn edit_song_sounds(&mut self, song: usize, groups: Vec<SoundGroup>) {
        let before = self.capture_undo();
        match self.apply_song_sounds(song, groups) {
            Ok(()) => {
                if let Some(before) = before {
                    self.record_user_undo(before);
                }
            }
            Err(message) => self.notify_patch(&message),
        }
    }

    pub(super) fn select_song_sound(&mut self, song: usize, instrument: &str, rig: u8) -> Result<(), String> {
        if self.focus_rig().is_some() {
            return Err("Turn off 'Only the shown rack plays' to switch sounds.".into());
        }
        let groups = self.setlist.sound_choice(song, instrument, rig)?;
        self.apply_song_sounds(song, groups)
    }
}

impl Editor {
    pub(super) fn draw(&mut self, ui: &mut egui::Ui, si: usize, song: &Song, names: &[String], active: Option<usize>) {
        if self.inputs.is_empty() && song.sound_variants.is_empty() {
            return;
        }
        let groups = &song.sound_variants;
        let title = match groups.len() {
            0 => "Sound choices · Set up".into(),
            1 => "Sound choices · 1 instrument".into(),
            n => format!("Sound choices · {n} instruments"),
        };
        egui::CollapsingHeader::new(egui::RichText::new(title).color(theme::CREAM)).id_salt(("sound_choices", si)).show(
            ui,
            |ui| {
                ui.label(
                    egui::RichText::new("Use a rack from the group in each part where the instrument should play.")
                        .color(theme::CREAM_META)
                        .size(12.0),
                );
                egui::ScrollArea::vertical().id_salt(("sounds", si)).max_height(158.0).show(ui, |ui| {
                    for (gi, group) in groups.iter().enumerate() {
                        let input = self.inputs.iter().find(|input| group.rigs.iter().all(|r| input.racks.contains(r)));
                        ui.horizontal_wrapped(|ui| {
                            ui.label(egui::RichText::new(&group.instrument).color(theme::CABLE_CYAN));
                            if input.is_none() {
                                ui.colored_label(theme::CABLE_AMBER, "Check input in Matrix");
                            }
                            for &r in &group.rigs {
                                let Some(name) = names.get(r as usize) else { continue };
                                if theme::wrapped_chip_button(ui, name, r == group.selected)
                                    .on_hover_text("Select this sound for the song")
                                    .clicked()
                                    && r != group.selected
                                    && input.is_some()
                                {
                                    let mut next = groups.clone();
                                    next[gi].selected = r;
                                    self.pending = Some((si, next));
                                }
                            }
                            if theme::wrapped_chip_button(ui, "Ungroup", false)
                                .on_hover_text("Keep all racks and their MIDI inputs")
                                .clicked()
                            {
                                let mut next = groups.clone();
                                next.remove(gi);
                                self.pending = Some((si, next));
                            }
                        });
                        if let Some(input) = input.filter(|input| input.racks.len() > 2) {
                            ui.horizontal_wrapped(|ui| {
                                theme::section_label(ui, "Include");
                                for &r in &input.racks {
                                    let included = group.rigs.contains(&r);
                                    // Removing a part's rack would turn it back into an
                                    // independent layer or silently disable this group.
                                    let in_part = song.parts.iter().any(|p| p.rigs.iter().any(|pr| pr.rig == r));
                                    let can_toggle = !included || (group.rigs.len() > 2 && !in_part);
                                    ui.add_enabled_ui(can_toggle, |ui| {
                                        let hint = if in_part {
                                            "Remove this rack from the parts before excluding it"
                                        } else {
                                            "Keep at least two sounds in a group"
                                        };
                                        if theme::wrapped_live_toggle_chip(ui, &names[r as usize], included)
                                            .on_disabled_hover_text(hint)
                                            .clicked()
                                        {
                                            let mut next = groups.clone();
                                            let g = &mut next[gi];
                                            if included {
                                                g.rigs.retain(|&n| n != r);
                                                if g.selected == r {
                                                    g.selected = g.rigs[0];
                                                }
                                            } else {
                                                g.rigs.push(r);
                                            }
                                            self.pending = Some((si, next));
                                        }
                                    });
                                }
                            });
                        }
                    }
                    for input in &self.inputs {
                        if groups.iter().any(|g| g.rigs.iter().any(|r| input.racks.contains(r))) {
                            continue;
                        }
                        ui.horizontal_wrapped(|ui| {
                            ui.label(egui::RichText::new(&input.label).color(theme::CABLE_CYAN));
                            if theme::wrapped_chip_button(ui, &format!("Use {} sounds", input.racks.len()), false).clicked()
                            {
                                let mut next = groups.clone();
                                let selected = active
                                    .and_then(|i| song.parts.get(i))
                                    .into_iter()
                                    .chain(&song.parts)
                                    .flat_map(|p| &p.rigs)
                                    .find(|p| input.racks.contains(&p.rig))
                                    .map_or(input.racks[0], |p| p.rig);
                                next.push(SoundGroup {
                                    instrument: input.label.clone(),
                                    rigs: input.racks.clone(),
                                    selected,
                                });
                                self.pending = Some((si, next));
                            }
                            let list =
                                input.racks.iter().map(|&r| names[r as usize].as_str()).collect::<Vec<_>>().join(" · ");
                            ui.label(egui::RichText::new(list).size(12.0).color(theme::CREAM_META));
                        });
                    }
                });
            },
        );
    }
}
