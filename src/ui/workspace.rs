//! The rack is an instrument view over the live graph. A group is presentation,
//! an exclusive sound choice is a gate, and a cable is a signal path. Editing
//! one never implicitly edits either of the others.
use super::*;
use crate::setlist::{InstrumentLayout, SoundGroup, Subgroup};
use anyhow::{bail, ensure, Result};
use std::collections::{BTreeSet, HashSet};

mod dialog;
mod history;
pub(super) use history::GroupEdit;
mod layout;
mod model;
mod presets;
mod tools;
mod view;
use model::{Instrument, Workspace};

impl DemoApp {
    /// Apply both front ends' edits through the same gate update. An inactive
    /// setlist has no pedal cursor, so free play uses SetRigZones directly.
    fn apply_workspace_sounds(&mut self, groups: Vec<SoundGroup>) -> Result<()> {
        if let Some((_, _, pos)) = self.setlist.current() {
            return self.apply_song_sounds(pos.song, groups).map_err(anyhow::Error::msg);
        }
        self.check_song_sounds(&groups, &self.setlist.free_sounds).map_err(anyhow::Error::msg)?;
        let old = std::mem::replace(&mut self.setlist.free_sounds, groups);
        let zones = self.setlist.active_zones();
        if let Some(bus) = &self.bus {
            if !bus.lock().unwrap_or_else(|e| e.into_inner()).send(Command::SetRigZones { zones }) {
                self.setlist.free_sounds = old;
                bail!("Audio command queue full. Try the sound change again.");
            }
        }
        self.rig_zones = zones;
        self.ui_zone_grace = self.ui_time + 0.6;
        Ok(())
    }

    fn choose_workspace_sound(&mut self, instrument: &str, rig: u8) -> Result<()> {
        if let Some((_, _, pos)) = self.setlist.current() {
            return self.select_song_sound(pos.song, instrument, rig).map_err(anyhow::Error::msg);
        }
        ensure!(self.focus_rig().is_none(), "Turn off 'Only the shown rack plays' to switch sounds.");
        let mut choices = self.setlist.free_sounds.clone();
        let Some(choice) = choices.iter_mut().find(|c| c.instrument == instrument && c.rigs.contains(&rig)) else {
            bail!("No such sound for {instrument} in free play.");
        };
        choice.selected = rig;
        self.apply_workspace_sounds(choices)
    }

    /// Reconcile with current routing on a real edit only. In particular,
    /// looking at a legacy song must never dirty it or manufacture MIDI rules.
    fn store_layout(&mut self, source: u32, mut layout: InstrumentLayout) -> Result<()> {
        let rack = self.workspace();
        let instrument = rack.find(source)?;
        ensure!(layout.sources == instrument.layout.sources, "The inputs changed. Open the group again.");
        layout.name = layout.name.trim().to_owned();
        for group in &mut layout.groups {
            group.name = group.name.trim().to_owned();
            ensure!(
                group.nodes.iter().all(|n| instrument.units.iter().any(|&i| self.units[i].node_id == *n)),
                "Choose units on this instrument. Check the MIDI input or shared returns."
            );
        }
        layout.check()?;
        // A Matrix edit may have separated two voices or brought them onto
        // the same port. Persist the projected memberships, never stale IDs.
        let mut layouts: Vec<_> = rack
            .instruments
            .into_iter()
            .map(|i| i.layout)
            .filter(|l| !l.sources.contains(&source) && l.customized())
            .collect();
        if layout.customized() {
            layouts.push(layout);
        }
        *self.setlist.instruments_mut() = layouts;
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct State {
    pub(super) dialog: Option<dialog::Dialog>,
    pub(super) reset_pan: bool,
    inputs: bool,
    layout: layout::Placement,
    rack: Workspace,
}

#[derive(Clone, Copy)]
enum Edit {
    Instrument,
    Section(Option<usize>),
    Sounds,
    Preset(Option<usize>),
}

enum Action {
    Open(u32, Edit),
    Fold(u32, Option<usize>),
    Move(u32, usize, usize),
    Remove(u32, usize),
    Assign(u32, u32, Option<usize>),
    Choose(String, u8),
    Patch(usize, Side),
    Flip,
    MasterMute,
    ToggleInputs,
    QuickAdd,
    FreePlay,
    AllInputs,
    LoadGroup(String),
    AddSound(Option<String>),
    View(StageView),
}

impl DemoApp {
    /// Both New sound and Shift+Enter in the unit picker add a playable
    /// patch. It belongs to this part only, just like a loaded group.
    pub(super) fn join_current_part(&mut self, index: usize) {
        if let Some(pos) = self.setlist.active {
            let mix = self.rig_mix[index];
            let pr = crate::setlist::PartRig {
                level: mix.vol,
                pan: Some(mix.pan),
                ..crate::setlist::PartRig::new(index as u8)
            };
            let (params, plugin_params, fx) = self.capture_part_state(&[pr]);
            let part = &mut self.setlist.songs[pos.song].parts[pos.part];
            part.set_rig(pr);
            part.params.extend(params);
            part.plugin_params.extend(plugin_params);
            part.fx.extend(fx);
            self.send_rig_zones();
            self.publish_show();
        }
        self.songs.checks = None;
    }

    fn workspace_action(&mut self, rack: &Workspace, action: Action) -> Result<()> {
        match action {
            Action::Open(source, edit) => {
                self.workspace_ui.dialog = Some(dialog::Dialog::new(self, rack.find(source)?, edit));
            }
            Action::Choose(name, rig) => self.choose_workspace_sound(&name, rig)?,
            Action::Patch(i, side) => {
                let (r, node) = (self.units[i].rig as usize, self.units[i].node_id);
                self.set_active_rig(r);
                self.toggle_stage(StageView::Rack);
                self.side = side;
                self.flipping = false;
                self.selected_unit = Some(node);
                self.nav_pan_target = Some(node);
            }
            Action::View(stage) => self.toggle_stage(stage),
            Action::Flip => self.start_flip(),
            Action::MasterMute => self.set_master_mute(!self.master_mute),
            Action::ToggleInputs => {
                self.workspace_ui.inputs = !self.workspace_ui.inputs;
                self.workspace_ui.reset_pan = true;
            }
            Action::QuickAdd => self.open_quick_add(None),
            Action::FreePlay => {
                self.step_setlist("clear").map_err(anyhow::Error::msg)?;
            }
            Action::AllInputs => self.enable_song_racks(),
            Action::LoadGroup(name) => {
                self.load_group(&name, true)?;
                self.notify_patch(&format!("Added {name}"));
            }
            Action::AddSound(preset) => {
                let before =
                    self.capture_undo().ok_or_else(|| anyhow::anyhow!("Could not capture the current rack."))?;
                let count = self.rig_count();
                ensure!(count < Self::MAX_RIGS, "All sound slots are in use.");
                if let Some(name) = preset {
                    let path = crate::session::RigPreset::package_path(&self.rig_presets_dir, &name)?;
                    self.apply_rig_preset(&crate::session::RigPreset::load(&path)?, None)?;
                } else {
                    self.edit_rigs(None);
                }
                ensure!(self.rig_count() > count, "Could not add this sound.");
                self.join_current_part(count);
                self.record_user_undo(before);
            }
            Action::Fold(source, index) => {
                let mut layout = rack.find(source)?.layout.clone();
                let flag = match index {
                    Some(i) => &mut layout.groups[i].folded,
                    None => &mut layout.folded,
                };
                *flag = !*flag;
                self.store_layout(source, layout)?;
            }
            Action::Assign(source, ..) | Action::Move(source, ..) | Action::Remove(source, ..) => {
                let mut layout = rack.find(source)?.layout.clone();
                match action {
                    Action::Assign(_, node, index) => layout.assign(node, index),
                    Action::Move(_, from, to) => layout.groups.swap(from, to),
                    Action::Remove(_, index) => {
                        layout.groups.remove(index);
                    }
                    _ => unreachable!(),
                }
                if layout == rack.find(source)?.layout {
                    return Ok(());
                }
                let before = GroupEdit::capture(self, false);
                self.store_layout(source, layout)?;
                self.record_user_undo(UndoStep::Groups(before));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
