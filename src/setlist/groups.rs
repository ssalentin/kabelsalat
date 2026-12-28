//! Song-local rack organisation. Hardware indices are transient. Source node
//! identities survive a port rename, package import and graph compaction.
use super::{Graph, NodeId, Setlist, SoundGroup};
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstrumentLayout {
    /// Playable sources on this input at the time of the last edit.
    pub sources: Vec<NodeId>,
    /// Optional display override. With no override follow the sound group or port alias.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub folded: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<Subgroup>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Subgroup {
    pub name: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub folded: bool,
    /// Order is the display order. Moving a unit never rewires the signal.
    #[serde(default)]
    pub nodes: Vec<NodeId>,
}

impl InstrumentLayout {
    pub fn check(&self) -> Result<()> {
        ensure!(!self.sources.is_empty(), "An instrument needs a source.");
        let mut names = HashSet::new();
        let mut nodes = HashSet::new();
        for group in &self.groups {
            let name = group.name.trim();
            ensure!(!name.is_empty() && names.insert(name.to_lowercase()), "Give each group a different name.");
            ensure!(
                group.nodes.iter().all(|n| nodes.insert(n)),
                "A unit can only belong to one group on an instrument."
            );
        }
        Ok(())
    }

    /// Keep a section that has become empty. It is still a valid destination.
    pub fn assign(&mut self, node: NodeId, group: Option<usize>) {
        for g in &mut self.groups {
            g.nodes.retain(|n| *n != node);
        }
        if let Some(g) = group.and_then(|i| self.groups.get_mut(i)) {
            g.nodes.push(node);
        }
    }

    pub fn customized(&self) -> bool {
        !self.name.is_empty() || self.folded || !self.groups.is_empty()
    }
}

impl Setlist {
    pub fn instruments(&self) -> &[InstrumentLayout] {
        self.current().map_or(&self.free_instruments, |(song, _, _)| &song.instruments)
    }

    pub fn instruments_mut(&mut self) -> &mut Vec<InstrumentLayout> {
        if let Some((_, _, pos)) = self.current() {
            &mut self.songs[pos.song].instruments
        } else {
            &mut self.free_instruments
        }
    }

    pub fn current_sounds(&self) -> &[SoundGroup] {
        self.current().map_or(&self.free_sounds, |(song, _, _)| &song.sound_variants)
    }

    pub fn has_instrument_layout(&self) -> bool {
        !self.free_sounds.is_empty()
            || !self.free_instruments.is_empty()
            || self.songs.iter().any(|song| !song.instruments.is_empty())
    }
}

pub(super) fn validate(layouts: &[InstrumentLayout], graph: &Graph) -> Result<()> {
    let mut sources = HashSet::new();
    let mut assigned = HashSet::new();
    for layout in layouts {
        layout.check()?;
        for &id in &layout.sources {
            ensure!(graph.node(id).is_some() && sources.insert(id), "Missing or duplicate instrument source {id}.");
        }
        for &id in layout.groups.iter().flat_map(|g| &g.nodes) {
            ensure!(graph.node(id).is_some() && assigned.insert(id), "Missing or duplicate group unit {id}.");
        }
    }
    Ok(())
}

pub(super) fn remap(layouts: &mut Vec<InstrumentLayout>, map: impl Fn(NodeId) -> Option<NodeId>) {
    let mut sources = HashSet::new();
    let mut assigned = HashSet::new();
    layouts.retain_mut(|layout| {
        layout.sources = layout.sources.iter().copied().filter_map(&map).filter(|id| sources.insert(*id)).collect();
        if layout.sources.is_empty() {
            return false;
        }
        for g in &mut layout.groups {
            g.nodes = g.nodes.iter().copied().filter_map(&map).filter(|id| assigned.insert(*id)).collect();
        }
        true
    });
}

impl super::Part {
    /// Copy the preset's already remapped units into a part. Its carrier
    /// part contributes no timeline, notes or playback state.
    pub(crate) fn add_instrument_group(&mut self, group: &Self) {
        for &entry in &group.rigs {
            self.set_rig(entry);
        }
        self.params.extend_from_slice(&group.params);
        self.plugin_params.extend_from_slice(&group.plugin_params);
        self.fx.extend_from_slice(&group.fx);
    }
}
