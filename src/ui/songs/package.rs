//! Project the selected song onto a compact rack graph. On import, rebase
//! the snapshot onto the destination rack and node ids before changing any
//! live state. The live show owns its pedals, audio outputs and clock.
use super::*;
use crate::control::{merge_rigs, rig_bases, split_rigs, Rig};
use anyhow::{ensure, Result};
use std::collections::BTreeSet;

fn rules(s: &Session) -> Result<Vec<SavedRule>> {
    Ok(s.matrix().cloned().map(serde_json::from_value).transpose()?.unwrap_or_default())
}

fn rack(s: &Session, i: usize, graph: Graph) -> Rig {
    let name = s
        .rig_names
        .get(i)
        .filter(|n| !n.is_empty())
        .cloned()
        .unwrap_or_else(|| format!("Rack {}", crate::control::rig_letter(i)));
    Rig::new(name, graph, s.rig_devices.get(i).copied().flatten())
}

/// A rack may send to a bus on another rack, take MIDI from another rack,
/// or drive a macro there. Keep those dependencies too, including chains.
pub(super) fn rack_links(
    graph: &Graph,
    sends: &[AuxSend],
    macros: &[crate::macros::Macro],
    routes: impl Iterator<Item = (SourceId, u32)>,
) -> Vec<(u8, u8)> {
    let owner = |id| graph.node(id).map(|n| n.rig);
    let mut links = Vec::new();
    for send in sends {
        let from = match send.from {
            SendSource::Rig(r) => Some(r),
            SendSource::Node(n) => owner(n),
        };
        links.extend(from.zip(owner(send.bus)));
    }
    for (source, dest) in routes {
        if let SourceId::MidiFx(fx) = source {
            links.extend(owner(dest).zip(owner(fx)));
        }
    }
    for m in macros {
        for target in &m.targets {
            links.extend(owner(m.home).zip(owner(target.node)));
        }
    }
    links.retain(|(a, b)| a != b);
    links
}

fn links(s: &Session) -> Result<Vec<(u8, u8)>> {
    Ok(rack_links(&s.graph, s.sends(), &s.macros, rules(s)?.into_iter().map(|rule| (rule.source, rule.dest))))
}

pub(super) fn include_dependencies(used: &mut BTreeSet<u8>, links: &[(u8, u8)]) {
    loop {
        let before = used.len();
        for &(from, to) in links {
            if used.contains(&from) {
                used.insert(to);
            }
        }
        if used.len() == before {
            break;
        }
    }
}

fn project(s: &Session, ids: &[usize]) -> Session {
    let (graphs, old) = split_rigs(&s.graph);
    let racks: Vec<_> = ids.iter().map(|&i| rack(s, i, graphs[i].clone())).collect();
    let bases = rig_bases(&racks);
    let mut out = remap_session(s, merge_rigs(&racks), |node| {
        let r = s.graph.node(node)?.rig as usize;
        let dest = ids.iter().position(|&i| i == r)?;
        Some(bases[dest] + (node - old[r]))
    });
    out.rig_names = racks.iter().map(|r| r.name.clone()).collect();
    out.rig_devices = racks.iter().map(|r| r.midi_device).collect();
    out.rig_types = trimmed_marks(ids.iter().map(|&i| s.rig_types.get(i).copied().flatten()).collect());
    out
}

pub(in crate::ui) fn extract(mut s: Session, index: usize, name: &str) -> Result<Session> {
    ensure!(index < s.setlist.songs.len(), "Choose a song first.");
    let mut song = s.setlist.songs.remove(index);
    song.name = name.trim().to_owned();
    let mut selected: BTreeSet<_> = s.graph.nodes.iter().map(|n| n.rig).filter(|&r| song.uses_rig(r)).collect();
    ensure!(
        song.parts.iter().flat_map(|p| &p.rigs).all(|p| selected.contains(&p.rig)),
        "The song refers to a missing rack."
    );
    include_dependencies(&mut selected, &links(&s)?);
    s.setlist = Setlist { songs: vec![song], active: Some(SetlistPos { song: 0, part: 0 }), ..Default::default() };
    let ids: Vec<_> = selected.into_iter().map(usize::from).collect();
    let mut out = project(&s, &ids);
    if ids.is_empty() {
        // A backing-only song needs no instruments, but keep a usable empty
        // rack for the musician to add a first sound to later.
        out.graph.add_node(NodeKind::Keys, name_bytes("KEYS"));
        out.graph.add_node(NodeKind::MasterOut, name_bytes("MASTER"));
    }
    out.name = name.trim().to_owned();
    out.master_mute = false;
    out.rack_locked = false;
    for node in &mut out.graph.nodes {
        if node.kind.supports_transport() {
            node.playing = false;
        }
    }
    let devices = hw_indices_in_use(&rules(&out)?, &out.rig_devices);
    out.set_hw_ports(s.hw_ports().iter().filter(|(d, _)| devices.contains(d)).map(|(&d, p)| (d, p.clone())).collect());
    out.validate()?;
    Ok(out)
}

/// Compare rack-local state only. The same synth on a different input, a
/// different patch, or an FX chain with different settings must stay separate.
/// Racks with shared buses or cross-rack controllers are kept together.
fn comparable(s: &Session, i: usize, recall: bool) -> Session {
    let mut one = project(s, &[i]);
    // The working copy already reflects the active part's f32 knob values.
    // Compare the same effective state for a freshly opened library copy.
    if recall {
        for p in one.setlist.recalled_params(&one.graph) {
            one.set_param(p.node, p.param, (p.value as f32) as f64);
        }
    }
    one.setlist = Setlist::default();
    one.rig_names.clear();
    one.master_mute = false;
    one.rack_locked = false;
    one.time_sig = None;
    one.set_out_routes(one.out_routes().iter().copied().filter(|r| matches!(r.source, OutSource::Bus(_))).collect());
    one
}

fn same_rack(current: &Session, saved: &Session) -> bool {
    let a = current.plugin_states();
    let b = saved.plugin_states();
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            x == y
                || (x.node == y.node
                    && x.plugin_id == crate::control::SURGE_PLUGIN_ID
                    && x.plugin_id == y.plugin_id
                    && crate::host::same_surge_patch(&x.data, &y.data))
        })
        && current.same_content_except_plugin_state(saved)
}

pub(in crate::ui) struct Import {
    pub session: Session,
    pub shared: usize,
    pub added: usize,
}

pub(in crate::ui) fn merge(cur: &Session, source: &Session, share: bool) -> Result<Import> {
    // A standalone backing-only song gets an empty workspace on Open.
    // In a setlist it uses no rack slots, even with sharing disabled.
    if !source.graph.nodes.iter().any(|n| source.setlist.songs.iter().any(|song| song.uses_rig(n.rig))) {
        let mut session = cur.clone();
        session.setlist.songs.extend(source.setlist.remap(|_| None, |_| None).songs);
        session.validate()?;
        return Ok(Import { session, added: 0, shared: 0 });
    }
    let (graphs, old) = split_rigs(&cur.graph);
    let mut racks: Vec<_> = graphs.into_iter().enumerate().map(|(i, g)| rack(cur, i, g)).collect();
    // Building from group presets can start with no regular racks at all.
    if cur.graph.nodes.is_empty() { racks.clear(); }
    let (incoming, src) = split_rigs(&source.graph);
    let count = racks.len();
    let mut dest = Vec::new();
    let linked = |s: &Session| -> Result<BTreeSet<usize>> {
        Ok(links(s)?.into_iter().flat_map(|(a, b)| [a as usize, b as usize]).collect())
    };
    let reserved = linked(cur)?;
    let own = linked(source)?;
    let mut existing = HashMap::new();
    for (i, graph) in incoming.into_iter().enumerate() {
        let found = if share && !own.contains(&i) {
            let sound = comparable(source, i, false);
            let mut recalled = None;
            (0..count).find(|j| {
                !dest.contains(j) && !reserved.contains(j) && {
                    let other = existing.entry(*j).or_insert_with(|| comparable(cur, *j, false));
                    same_rack(other, &sound)
                        || same_rack(other, recalled.get_or_insert_with(|| comparable(source, i, true)))
                }
            })
        } else {
            None
        };
        dest.push(found.unwrap_or_else(|| {
            let slot = racks.len();
            racks.push(rack(source, i, graph));
            slot
        }));
    }
    let added = racks.len() - count;
    ensure!(
        racks.len() <= crate::control::MAX_RIGS,
        "This song needs {added} more racks. The setlist already has {count} of {}.",
        crate::control::MAX_RIGS
    );
    let bases = rig_bases(&racks);
    let to_node = |id| {
        let r = source.graph.node(id)?.rig as usize;
        Some(bases[dest[r]] + (id - src[r]))
    };
    let imported = source.setlist.remap(|r| dest.get(r as usize).map(|i| *i as u8), to_node);
    let mut out = if added == 0 {
        cur.clone()
    } else {
        let mut out = remap_session(cur, merge_rigs(&racks), |id| {
            let r = cur.graph.node(id)?.rig as usize;
            Some(bases[r] + (id - old[r]))
        });
        let new = remap_session(source, out.graph.clone(), |id| {
            let r = source.graph.node(id)?.rig as usize;
            (dest[r] >= count).then(|| to_node(id)).flatten()
        });
        out.rig_names = racks.iter().map(|r| r.name.clone()).collect();
        out.rig_devices = racks.iter().map(|r| r.midi_device).collect();
        out.rig_types.resize(count, None);
        out.rig_types.extend(
            dest.iter()
                .enumerate()
                .filter(|(_, r)| **r >= count)
                .map(|(i, _)| source.rig_types.get(i).copied().flatten()),
        );
        out.rig_types = trimmed_marks(out.rig_types);
        append_state(&mut out, &new)?;
        out
    };
    out.setlist.songs.extend(imported.songs);
    out.validate()?;
    Ok(Import { session: out, added, shared: dest.len() - added })
}

/// Both sides have already been remapped into the merged graph. Only local
/// macro ids need a second translation, including the CCs that turn them.
pub(in crate::ui) fn append_state(out: &mut Session, new: &Session) -> Result<()> {
    for p in new.params() {
        out.set_param(p.node, p.param, p.value);
    }
    for s in new.plugin_states() {
        out.set_plugin_state(s.node, s.plugin_id.clone(), s.data.clone());
    }
    for row in new.midi_sources() {
        out.set_midi_sources(row.clone());
    }
    for row in new.strips() {
        out.set_strip(*row);
    }
    for (&node, name) in new.strip_knobs() {
        out.set_strip_knob(node, name.clone());
    }
    out.set_strip_order([out.strip_order(), new.strip_order()].concat());
    out.set_places([out.places(), new.places()].concat());
    out.set_sends([out.sends(), new.sends()].concat());
    let mut routes = out.out_routes().to_vec();
    routes.extend(new.out_routes().iter().copied().filter(|r| matches!(r.source, OutSource::Bus(_))));
    out.set_out_routes(routes);
    if out.macros.len() + new.macros.len() > crate::macros::MAX_MACROS {
        anyhow::bail!("Loading this rack would exceed the session macro limit.");
    }
    let mut matrix = rules(out)?;
    DemoApp::filter_rack_rules(&mut matrix, &out.macros, &HashMap::new());
    let mut ids = HashMap::new();
    for mut m in new.macros.clone() {
        if m.id == 0 || out.macros.iter().any(|other| other.id == m.id) {
            let id = crate::macros::free_id(&out.macros);
            ids.insert(m.id, id);
            m.id = id;
        }
        out.macros.push(m);
    }
    let mut added = rules(new)?;
    DemoApp::filter_rack_rules(&mut added, &new.macros, &ids);
    matrix.extend(added);
    out.set_matrix((!matrix.is_empty()).then(|| serde_json::to_value(&matrix)).transpose()?);
    Ok(())
}

/// Two machines can have assigned the same MIDI index to different ports.
fn align_preset_ports(session: &mut Session, ports: &mut Vec<String>) -> Result<crate::session::HwIndexMap> {
    let mut extra = Vec::new();
    let listed: Vec<_> = ports.iter().map(String::as_str).collect();
    let map = crate::session::HwIndexMap::new(session.hw_ports(), &listed, |port| {
        let idx = ports.len() + extra.len();
        extra.push(port.to_owned());
        Some(idx as u32)
    });
    ports.extend(extra);
    ensure!(ports.len() <= crate::engine::MAX_HW_DEVICES as usize, "Too many MIDI inputs in this song.");
    // Validate before rewriting so a malformed matrix is never dropped.
    rules(session)?;
    map_session_hw(session, &map);
    Ok(map)
}

/// Assemble a song off the UI thread, using only the supplied preset files.
pub(crate) fn assemble_song(
    song: Song,
    mut presets: Vec<crate::session::RigPreset>,
    groups: Vec<(String, Session, Vec<usize>)>,
) -> Result<Session> {
    use crate::session::MidiSources;
    let mut ports = Vec::<String>::new();
    let mut racks = Vec::new();
    for p in &mut presets {
        for voice in &p.clap_meta {
            if !p.session.midi_sources().iter().any(|m| m.node == voice.node) {
                p.session.set_midi_sources(MidiSources {
                    node: voice.node,
                    keyboard: voice.keyboard,
                    hardware: voice.hardware,
                    device: None,
                });
            }
        }
        let map = align_preset_ports(&mut p.session, &mut ports)?;
        let device = p.midi_device.map(|d| map.get(d));
        let name = if p.rig_name.trim().is_empty() { &p.name } else { &p.rig_name };
        racks.push(Rig::new(name, p.session.graph.clone(), device));
    }
    let bases = rig_bases(&racks);
    let mut out = Session::new(&song.name, merge_rigs(&racks));
    out.rig_names = racks.iter().map(|r| r.name.clone()).collect();
    out.rig_devices = racks.iter().map(|r| r.midi_device).collect();
    out.rig_types = trimmed_marks(presets.iter().map(|p| p.session.rig_types.first().copied().flatten()).collect());
    for (i, p) in presets.into_iter().enumerate() {
        let new = remap_session(&p.session, out.graph.clone(), |node| {
            p.session.graph.node(node)?;
            node.checked_add(bases[i])
        });
        append_state(&mut out, &new)?;
    }
    let name = song.name.clone();
    out.setlist.songs.push(song);
    for (_, mut group, parts) in groups {
        align_preset_ports(&mut group, &mut ports)?;
        out = merge(&out, &group, false)?.session;
        let mut payload = out.setlist.songs.pop().expect("group validated on load");
        let song = &mut out.setlist.songs[0];
        song.instruments.append(&mut payload.instruments);
        song.sound_variants.append(&mut payload.sound_variants);
        for i in parts { song.parts[i].add_instrument_group(&payload.parts[0]); }
    }
    out.set_hw_ports(ports.into_iter().enumerate().map(|(i, name)| (i as u32, name)).collect());
    extract(out, 0, &name)
}
