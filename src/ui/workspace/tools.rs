use super::*;
use serde_json::{json, Value};

impl DemoApp {
    pub(in crate::ui) fn instruments_json(&self) -> Value {
        let rack = self.workspace();
        let unit = |i: &usize| {
            let u = &self.units[*i];
            json!({
                "node": u.node_id, "rig": u.rig, "name": u.name,
                "outputs": self.cables.iter().filter(|c| c.src == *i && c.dying < 0.0)
                    .map(|c| self.units[c.dst].node_id).collect::<Vec<_>>(),
                "bypass": self.strip_row(u.node_id).bypass
            })
        };
        let groups: Vec<_> = rack
            .instruments
            .iter()
            .map(|inst| {
                json!({
                    "source": inst.source(), "sources": inst.layout.sources, "name": inst.name,
                    "port": inst.port, "device": inst.device, "offline": inst.offline, "level": inst.level,
                    "active": inst.active, "choices": inst.choice, "can_switch": inst.can_switch,
                    "candidates": inst.candidates, "folded": inst.layout.folded, "groups": inst.layout.groups,
                    "units": inst.units.iter().map(unit).collect::<Vec<_>>()
                })
            })
            .collect();
        json!({
            "position": self.setlist.active, "instruments": groups,
            "shared": rack.shared.iter().map(unit).collect::<Vec<_>>(),
            "presets": crate::session::list_groups(&self.rig_presets_dir),
            "master": { "mute": self.master_mute, "level": self.meter }
        })
    }

    pub(super) fn set_alternatives(&mut self, inst: &Instrument, rigs: Vec<u8>, selected: Option<u8>) -> Result<()> {
        ensure!(
            inst.device.is_some() && rigs.iter().all(|r| inst.candidates.contains(r)),
            "Use complete sounds on this MIDI input only."
        );
        let mut choices = self.setlist.current_sounds().to_vec();
        let position = choices.iter().position(|g| Some(g) == inst.choice.as_ref());
        if let Some(index) = position {
            choices.remove(index);
        }
        if !rigs.is_empty() {
            let selected = selected
                .or_else(|| inst.choice.as_ref().map(|g| g.selected).filter(|r| rigs.contains(r)))
                .unwrap_or(rigs[0]);
            let instrument = inst.choice.as_ref().map_or_else(|| inst.name.clone(), |g| g.instrument.clone());
            let group = SoundGroup { instrument, rigs, selected };
            choices.insert(position.unwrap_or(choices.len()), group);
        }
        self.apply_workspace_sounds(choices)
    }

    pub(in crate::ui) fn workspace_tool(&mut self, a: &Value) -> Result<Value> {
        let action = a["action"].as_str().unwrap_or_default();
        let name = || a["name"].as_str().ok_or_else(|| anyhow::anyhow!("Provide a group preset name."));
        if action == "load_group" {
            self.load_group(name()?, false)?;
            return Ok(self.instruments_json());
        }
        let source: u32 = serde_json::from_value(a["source"].clone())
            .map_err(|_| anyhow::anyhow!("Provide a source node from inspect(what='instruments')."))?;
        let rack = self.workspace();
        let inst = rack.find(source)?;
        match action {
            "set_groups" => {
                let mut layout = inst.layout.clone();
                if let Some(name) = a["name"].as_str() {
                    layout.name = name.to_owned();
                }
                if let Some(folded) = a["folded"].as_bool() {
                    layout.folded = folded;
                }
                if !a["groups"].is_null() {
                    layout.groups = serde_json::from_value(a["groups"].clone())?;
                }
                self.store_layout(source, layout)?;
            }
            "set_variants" => self.set_alternatives(
                inst,
                serde_json::from_value(a["alternatives"].clone())?,
                serde_json::from_value(a["rig"].clone())?,
            )?,
            "select_sound" => {
                let choice = inst.choice.as_ref().ok_or_else(|| anyhow::anyhow!("No choices on this input."))?;
                self.choose_workspace_sound(&choice.instrument, serde_json::from_value(a["rig"].clone())?)?;
            }
            "save_group" => self.save_group(
                inst,
                serde_json::from_value(a["subgroup"].clone())?,
                name()?,
                a["confirm"].as_bool().unwrap_or(false),
            )?,
            _ => bail!("Unknown instrument action."),
        }
        Ok(self.instruments_json())
    }
}
