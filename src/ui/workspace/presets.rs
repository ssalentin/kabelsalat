//! A preset uses the same validated, atomic package and id translation as a
//! song. Its single part is only a carrier for the selected layers' splits
//! and levels. It never becomes a new song in the destination setlist.
use super::*;
use crate::session::Session;
use crate::setlist::{Part, PartRig, Setlist, Song};
use crate::ui::songs::package;

impl DemoApp {
    pub(super) fn group_session(&mut self, inst: &Instrument, section: Option<usize>, name: &str) -> Result<Session> {
        let mut layout = inst.layout.clone();
        // A single saved sound no longer has the variant selector that
        // supplied its keyboard name. Keep the musician's name in the
        // preset, but resolve the actual port again on the target machine.
        if layout.name.is_empty() && inst.device.is_some_and(|d| inst.name != self.hw_default_device_label(d)) {
            layout.name.clone_from(&inst.name);
        }
        if let Some(g) = section {
            let group = layout.groups.get(g).ok_or_else(|| anyhow::anyhow!("Choose a group first."))?;
            layout.sources.retain(|n| group.nodes.contains(n));
            ensure!(
                !layout.sources.is_empty(),
                "Include a sound in this group before saving it as an instrument preset."
            );
            layout.groups = vec![group.clone()];
        }
        let mut snapshot = self.capture_session(name)?;
        let mut keep: HashSet<_> = layout.sources.iter().copied().collect();
        keep.extend(layout.groups.iter().flat_map(|g| g.nodes.iter().copied()));
        let mut rigs = BTreeSet::new();
        for &id in &layout.sources {
            let node = snapshot.graph.node(id).ok_or_else(|| anyhow::anyhow!("An instrument was removed."))?;
            rigs.insert(node.rig);
        }
        // Follow this branch through inserts and returns. In particular a
        // second instrument feeding the same insert isn't a dependency.
        loop {
            let before = keep.len();
            for cable in &snapshot.graph.edges {
                let (from, to) = match cable.kind {
                    CPortKind::Audio => (cable.from.node, cable.to.node),
                    CPortKind::Midi => (cable.to.node, cable.from.node),
                };
                if keep.contains(&from)
                    && !snapshot.graph.node(from).is_some_and(|n| matches!(n.kind, NodeKind::MasterOut))
                {
                    keep.insert(to);
                }
            }
            for (&(source, dest), rule) in &self.rule_edits {
                if let SourceId::MidiFx(fx) = source {
                    if rule.enabled && keep.contains(&dest) {
                        keep.insert(fx);
                    }
                }
            }
            for send in snapshot.sends() {
                if match send.from {
                    SendSource::Node(n) => keep.contains(&n),
                    SendSource::Rig(r) => rigs.contains(&r),
                } {
                    keep.insert(send.bus);
                }
            }
            if before == keep.len() {
                break;
            }
        }
        let owners: HashSet<_> = snapshot.graph.nodes.iter().filter(|n| keep.contains(&n.id)).map(|n| n.rig).collect();
        for n in &snapshot.graph.nodes {
            if (owners.contains(&n.rig) && matches!(n.kind, NodeKind::MasterOut))
                || (rigs.contains(&n.rig) && matches!(n.kind, NodeKind::Keys))
            {
                keep.insert(n.id);
            }
        }
        let mut graph = snapshot.graph.clone();
        graph.nodes.retain(|n| keep.contains(&n.id));
        graph.edges.retain(|e| keep.contains(&e.from.node) && keep.contains(&e.to.node));
        // A shared return can live in another keyboard's legacy container.
        // Keep its processing but never import that keyboard's port or name.
        for &r in owners.iter().filter(|r| !rigs.contains(r)) {
            let index = r as usize;
            if let Some(device) = snapshot.rig_devices.get_mut(index) {
                *device = None;
            }
            if let Some(mark) = snapshot.rig_types.get_mut(index) {
                *mark = None;
            }
            if let Some(name) = snapshot.rig_names.get_mut(index) {
                *name = graph
                    .nodes
                    .iter()
                    .find(|n| n.rig == r && matches!(n.kind, NodeKind::Dsp(DspKind::Bus)))
                    .map_or_else(|| "Shared effects".into(), |n| name_str(&n.name).to_owned());
            }
        }
        let current = self.setlist.current().map(|(_, p, _)| p);
        let mut part = Part::new(
            "Sounds",
            rigs.iter()
                .map(|&r| {
                    let mix = self.rig_mix[r as usize];
                    let default = current.and_then(|p| {
                        p.rigs.iter().find(|pr| pr.rig == r).or_else(|| {
                            inst.choice.as_ref().filter(|c| c.rigs.contains(&r)).and_then(|c| c.split_source(p))
                        })
                    });
                    PartRig { rig: r, level: mix.vol, pan: Some(mix.pan), ..default.copied().unwrap_or_default() }
                })
                .collect(),
        );
        (part.params, part.plugin_params, part.fx) = self.capture_part_state(&part.rigs);
        part.params.retain(|p| !snapshot.graph.node(p.node).is_some_and(|n| matches!(n.kind, NodeKind::MasterOut)));
        let mut song = Song::new(name, vec![part]);
        song.instruments.push(layout);
        if let Some(mut choice) = inst.choice.clone() {
            choice.rigs.retain(|r| rigs.contains(r));
            if choice.rigs.len() > 1 {
                if !choice.rigs.contains(&choice.selected) {
                    choice.selected = choice.rigs[0];
                }
                song.sound_variants.push(choice);
            }
        }
        snapshot.setlist = Setlist { songs: vec![song], ..Default::default() };
        let filtered = remap_session(&snapshot, graph, |id| keep.contains(&id).then_some(id));
        package::extract(filtered, 0, name)
    }

    pub(super) fn save_group(
        &mut self,
        inst: &Instrument,
        section: Option<usize>,
        name: &str,
        replace: bool,
    ) -> Result<()> {
        let path = Session::group_path(&self.rig_presets_dir, name)?;
        ensure!(
            replace || !path.exists(),
            "A group preset with this name exists. Choose another name or confirm replacement."
        );
        self.group_session(inst, section, name)?.save(&path)
    }

    pub(super) fn load_group(&mut self, name: &str, user: bool) -> Result<()> {
        let mut source = Session::load_group(&self.rig_presets_dir, name)?;
        let map = self.hw_index_map(source.hw_ports());
        map_session_hw(&mut source, &map);
        let input = source.setlist.songs[0].sound_variants.first().and_then(|choice| {
            source.rig_devices.get(choice.selected as usize).copied().flatten().or_else(|| {
                let row = source
                    .midi_sources()
                    .iter()
                    .find(|m| source.graph.node(m.node).is_some_and(|n| n.rig == choice.selected))?;
                let key = row.device.as_deref()?;
                self.hw_devices.iter().position(|raw| midi_port_key(raw) == key).map(|d| d as u32)
            })
        });
        let snap = self.capture_undo().ok_or_else(|| anyhow::anyhow!("Could not capture the current rack."))?;
        // Loading a keyboard cannot take over the venue's output settings.
        if let Some(master) = self.units.iter().rev().find(|u| matches!(u.node_kind, UnitKind::Master)) {
            let ids: Vec<_> =
                source.graph.nodes.iter().filter(|n| matches!(n.kind, NodeKind::MasterOut)).map(|n| n.id).collect();
            for id in ids {
                for knob in &master.knobs {
                    if let Some(param @ (P_VOL | P_WARM)) = knob.param {
                        source.set_param(id, param, knob.value as f64);
                    }
                }
            }
        }
        // A preset is editable independently. Don't repurpose a voice used
        // by another song, even if it happens to have the same patch now.
        let mut merged = package::merge(&snap.session, &source, false)?;
        let list = &mut merged.session.setlist;
        let mut payload = list.songs.pop().ok_or_else(|| anyhow::anyhow!("The group has no sounds."))?;
        let part = payload.parts.remove(0);
        list.instruments_mut().append(&mut payload.instruments);
        let sounds = if let Some(pos) = list.active {
            let song = &mut list.songs[pos.song];
            song.parts[pos.part].add_instrument_group(&part);
            &mut song.sound_variants
        } else {
            &mut list.free_sounds
        };
        if let Some(mut choice) = payload.sound_variants.pop() {
            let devices = self.sound_inputs();
            let existing = input.and_then(|d| {
                sounds.iter().position(|g| g.device(sounds, |r| devices.get(r as usize).copied().flatten()) == Some(d))
            });
            if let Some(index) = existing {
                sounds[index].rigs.extend(choice.rigs);
            } else {
                let base = choice.instrument.clone();
                let mut suffix = 2;
                while sounds.iter().any(|g| g.instrument.eq_ignore_ascii_case(&choice.instrument)) {
                    choice.instrument = format!("{base} {suffix}");
                    suffix += 1;
                }
                sounds.push(choice);
            }
        }
        merged.session.validate()?;
        self.apply_import(&snap, &merged.session, merged.added)?;
        for pr in part.rigs {
            let r = pr.rig as usize;
            self.rig_mix[r].vol = pr.level;
            self.rig_mix[r].pan = pr.pan.unwrap_or_default();
            self.ui_mix_grace[r] = self.ui_time + 0.6;
            self.send_rig_mix(r);
        }
        if user {
            self.record_user_undo(snap);
        }
        self.songs.checks = None;
        self.publish_show();
        Ok(())
    }
}
