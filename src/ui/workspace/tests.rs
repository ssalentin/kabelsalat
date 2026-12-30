use super::*;
use crate::control::{merge_rigs, rig_bases, Rig};
use crate::session::{MidiSources, Session};
use crate::setlist::{Part, PartRig, SetlistPos, Song};
use serde_json::json;

fn port(d: u32) -> String {
    format!("ESI MIDIMATE eX:ESI MIDIMATE eX MIDI {}", d + 1)
}

fn connect(g: &mut Graph, a: u32, b: u32, kind: CPortKind) {
    assert!(g.connect_with_id(
        (g.edges.len() + 1) as u32,
        PortRef { node: a, port: 0 },
        PortRef { node: b, port: 0 },
        kind
    ));
}

/// Synthetic topology only. No plugin loading, song files, chart or audio.
fn prepared() -> Session {
    let mut racks = Vec::new();
    let mut voices = Vec::new();
    let mut effects = Vec::new();
    let mut bus = 0;
    for (r, (name, fx, effect)) in [
        ("Bounce Piano", DspKind::Eq3, "Piano EQ"),
        ("Warm Strings", DspKind::Filter, "Low-pass"),
        ("Musette", DspKind::Saturation, "Soft drive"),
        ("Analog Lead", DspKind::Delay, "Echo"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut g = Graph::default();
        let k = g.add_node(NodeKind::Keys, name_bytes("Keys"));
        let v = g.add_node(NodeKind::Clap { plugin_id: crate::control::ClapId::new(SURGE_ID) }, name_bytes(name));
        let f = g.add_node(NodeKind::Dsp(fx), name_bytes(effect));
        let m = g.add_node(NodeKind::MasterOut, name_bytes("Master"));
        connect(&mut g, k, v, CPortKind::Midi);
        connect(&mut g, v, f, CPortKind::Audio);
        connect(&mut g, f, m, CPortKind::Audio);
        if r == 0 {
            bus = g.add_node(NodeKind::Dsp(DspKind::Bus), name_bytes("Hall"));
            let rev = g.add_node(NodeKind::Dsp(DspKind::Reverb), name_bytes("Reverb"));
            connect(&mut g, bus, rev, CPortKind::Audio);
            connect(&mut g, rev, m, CPortKind::Audio);
        }
        voices.push(v);
        effects.push(f);
        racks.push(Rig::new(name, g, Some((r / 2) as u32)));
    }
    let bases = rig_bases(&racks);
    let mut session = Session::new("Studio", merge_rigs(&racks));
    session.rig_names = racks.iter().map(|r| r.name.clone()).collect();
    session.rig_devices = racks.iter().map(|r| r.midi_device).collect();
    session.set_hw_ports([(0, port(0)), (1, port(1))].into_iter().collect());
    for r in 0..4 {
        voices[r] += bases[r];
        effects[r] += bases[r];
        session.set_midi_sources(MidiSources {
            node: voices[r],
            device: Some(port((r / 2) as u32)),
            keyboard: false,
            hardware: true,
        });
    }
    session.set_sends(
        [0, 2]
            .into_iter()
            .map(|r| AuxSend { from: SendSource::Node(voices[r]), bus, level: 0.18, pre: false })
            .collect(),
    );
    let part = Part::new("Verse", vec![PartRig::new(0), PartRig::new(1), PartRig::new(2)]);
    let verse = Part::new("Bridge", vec![PartRig::new(0), PartRig { key_lo: 53, transpose: 2, ..PartRig::new(2) }]);
    let mut song = Song::new("Aufräumlied", vec![part, verse]);
    song.sound_variants.push(SoundGroup { instrument: "Nord Electro".into(), rigs: vec![2, 3], selected: 2 });
    let group =
        |name: &str, r: usize| Subgroup { name: name.into(), nodes: vec![voices[r], effects[r]], folded: false };
    song.instruments = vec![
        InstrumentLayout {
            sources: voices[0..2].to_vec(),
            name: "Yamaha N100".into(),
            folded: false,
            groups: vec![group("Piano", 0), group("Streicher", 1)],
        },
        InstrumentLayout {
            sources: voices[2..].to_vec(),
            name: String::new(),
            folded: false,
            groups: vec![group("Musette", 2), group("Lead", 3)],
        },
    ];
    session.setlist.songs.push(song);
    session.setlist.active = Some(SetlistPos { song: 0, part: 0 });
    session.validate().unwrap();
    session
}

fn app_with(s: &Session) -> DemoApp {
    let mut app = DemoApp::new_with_sink(None);
    *app.hw_midi.devices.lock().unwrap() =
        vec![(format!("{} 28:0", port(0)), true), (format!("{} 28:1", port(1)), true)];
    app.apply_session(s).unwrap();
    app.stage_view = StageView::Instruments;
    app
}

#[test]
#[ignore = "Explicitly export the synthetic session for an isolated window capture"]
fn export_group_fixture() {
    let dir = std::path::PathBuf::from(std::env::var_os("KSALAT_TEST_GROUP_DIR").expect("temporary fixture dir"));
    let path = Session::package_path(&dir, "Studio").unwrap();
    assert!(!path.exists());
    prepared().save(&path).unwrap();
}

#[test]
fn the_two_inputs_keep_independent_sounds_levels_and_part_splits() {
    let mut app = app_with(&prepared());
    app.rig_levels = vec![0.64, 0.34, 0.27, 0.0];
    let rack = app.workspace();
    let [yamaha, nord] = rack.instruments.as_slice() else { panic!("expected two instruments") };
    assert_eq!((&yamaha.name[..], &nord.name[..]), ("Yamaha N100", "Nord Electro"));
    assert_eq!(yamaha.port, "ESI MIDIMATE eX · Port 1");
    assert_eq!(nord.port, "ESI MIDIMATE eX · Port 2");
    assert_eq!((yamaha.level, nord.level), (0.64, 0.27));
    assert_eq!(yamaha.active, ["Bounce Piano", "Warm Strings"]);
    assert_eq!(nord.active, ["Musette"]);
    assert_eq!(rack.shared.len(), 2, "one shared return with a single reverb");
    let inputs = app.rig_device.clone();
    let zones = app.rig_zones;
    app.workspace_action(&rack, Action::Fold(nord.source(), None)).unwrap();
    assert_eq!(app.rig_zones, zones);
    let closed = app.workspace();
    assert!(closed.instruments[1].layout.folded);
    assert_eq!(closed.instruments[1].summary(), "Musette");
    app.workspace_action(&rack, Action::Choose("Nord Electro".into(), 3)).unwrap();
    let switched = app.workspace();
    assert_eq!(switched.instruments[0].active, yamaha.active);
    assert_eq!(switched.instruments[1].summary(), "Analog Lead");
    assert_eq!(app.rig_zones[..2], zones[..2]);
    assert!(!app.rig_zones[2].live && app.rig_zones[3].live);
    app.step_setlist("next_part").unwrap();
    assert_eq!((app.rig_zones[3].key_lo, app.rig_zones[3].transpose), (53, 2));
    assert_eq!(app.workspace().instruments[0].active, ["Bounce Piano"]);
    assert_eq!(app.rig_device, inputs);
    assert!(app.choose_workspace_sound("Nord Electro", 1).is_err());
    assert_eq!(app.setlist.songs[0].sound_variants[0].selected, 3);
}

#[test]
fn grouping_follows_song_packages_id_changes_and_a_different_port_order() {
    let mut app = app_with(&prepared());
    let rack = app.workspace();
    let yamaha = &rack.instruments[0];
    let nord = &rack.instruments[1];
    let source = nord.source();
    let groups = &nord.layout.groups;
    let new = json!({"action":"set_groups", "source":source, "folded":true, "groups":[
        {"name":"Solo","nodes":groups[1].nodes, "folded":true},
        {"name":"Akkordeon","nodes":groups[0].nodes},
        {"name":"Later"}
    ]});
    let result = app.exec_tool("manage_racks", &new);
    assert!(!result.contains("error:"), "{result}");
    app.workspace_action(&app.workspace(), Action::Assign(source, groups[0].nodes[1], Some(2))).unwrap();
    app.workspace_action(&app.workspace(), Action::Move(source, 1, 0)).unwrap();
    app.workspace_action(&app.workspace(), Action::Choose("Nord Electro".into(), 3)).unwrap();
    let saved = app.capture_session("Saved").unwrap();
    let dir = app.rig_presets_dir.clone();
    let path = Session::package_path(&dir, "Saved").unwrap();
    saved.save(&path).unwrap();
    let disk = Session::load(&path).unwrap();
    assert_eq!(disk.setlist, saved.setlist);
    assert_eq!(disk.setlist.instruments()[0], yamaha.layout);
    let song = songs::package::extract(disk, 0, "Test").unwrap();
    let target = Session::new("Other", Graph::demo_patch());
    let mut imported = songs::package::merge(&target, &song, false).unwrap().session;
    imported.setlist.select(0, 0).unwrap();
    imported.set_hw_ports(song.hw_ports().clone());
    let mut other = DemoApp::new_with_sink(None);
    *other.hw_midi.devices.lock().unwrap() =
        vec![(format!("{} 49:2", port(1)), true), (format!("{} 49:1", port(0)), true)];
    other.apply_session(&imported).unwrap();
    let restored = other.workspace();
    let group = &restored.instruments[1];
    assert_eq!(group.device, Some(0));
    assert!(group.layout.folded && group.layout.groups[1].folded);
    assert_eq!(group.layout.groups.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), ["Akkordeon", "Solo", "Later"]);
    assert_eq!(group.layout.groups[2].nodes.len(), 1);
    assert_ne!(source, group.source());
    assert_eq!(group.summary(), "Analog Lead");
    assert_eq!(restored.instruments[0].layout.groups[0].name, "Piano");
    assert!(group
        .layout
        .groups
        .iter()
        .flat_map(|g| &g.nodes)
        .all(|n| group.units.iter().any(|&i| other.units[i].node_id == *n)));
    crate::session::remove_package(&path, crate::session::SESSION_FILE).unwrap();
}

#[test]
fn invalid_membership_is_atomic_and_agent_edits_obey_the_lock() {
    let mut app = app_with(&prepared());
    let rack = app.workspace();
    let a = rack.instruments[0].source();
    let b = rack.instruments[1].source();
    let before = app.setlist.clone();
    for groups in [
        json!([{"name":" " }]),
        json!([{"name":"Solo"},{"name":"solo"}]),
        json!([{"name":"Piano","nodes":[a,a]}]),
        json!([{"name":"Keys","nodes":[b]}]),
        json!([{"name":"Bus","nodes":[app.units[rack.shared[0]].node_id]}]),
    ] {
        let msg = app.exec_tool("manage_racks", &json!({"action":"set_groups","source":a,"groups":groups}));
        assert!(msg.contains("error:"), "{msg}");
        assert_eq!(app.setlist, before);
    }
    app.rack_locked = true;
    assert!(app.exec_tool("manage_racks", &json!({"action":"set_groups","source":a,"groups":[]})).contains("locked"));
    let value = app.exec_tool("inspect", &json!({"what":"instruments"}));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&value).unwrap()["instruments"][0]["active"][0],
        "Bounce Piano"
    );
    let result = app.exec_tool("manage_racks", &json!({"action":"select_sound","source":b,"rig":3}));
    assert!(!result.contains("error:"), "{result}");
    assert_eq!(app.setlist.songs[0].sound_variants[0].selected, 3);
}

#[test]
fn free_play_can_switch_independently_and_round_trips_without_a_song() {
    let mut app = app_with(&prepared());
    let original = app.setlist.songs[0].clone();
    app.step_setlist("clear").unwrap();
    let rack = app.workspace();
    let inst = &rack.instruments[1];
    let id = inst.source();
    assert_eq!(inst.active, ["Musette", "Analog Lead"]);
    app.set_alternatives(inst, vec![2, 3], Some(3)).unwrap();
    assert_eq!(app.workspace().instruments[1].active, ["Analog Lead"]);
    app.workspace_action(&app.workspace(), Action::Fold(id, None)).unwrap();
    assert_eq!(app.setlist.songs[0], original);
    app.setlist.songs.clear();
    assert!(!app.setlist.is_empty());
    let dir = app.rig_presets_dir.clone();
    let path = Session::package_path(&dir, "Free").unwrap();
    app.capture_session("Free").unwrap().save(&path).unwrap();
    let mut other = app_with(&Session::load(&path).unwrap());
    assert_eq!(other.workspace().instruments[1].summary(), "Analog Lead");
    assert!(other.workspace().instruments[1].layout.folded);
    other.choose_workspace_sound(&inst.name, 2).unwrap();
    assert!(other.rig_zones[2].live && !other.rig_zones[3].live);
    other.set_alternatives(&other.workspace().instruments[1], vec![], None).unwrap();
    assert!(other.rig_zones.iter().all(|z| z.live));
    crate::session::remove_package(&path, crate::session::SESSION_FILE).unwrap();
}

#[test]
fn instrument_and_section_presets_carry_the_right_branches_and_leave_the_destination_intact() {
    let mut app = app_with(&prepared());
    let rack = app.workspace();
    let nord = &rack.instruments[1];
    let dir = app.rig_presets_dir.clone();
    app.save_group(nord, None, "Accordion", false).unwrap();
    assert!(app.save_group(nord, None, "Accordion", false).is_err());
    assert!(app.save_group(nord, None, "../outside", false).is_err());
    app.save_group(nord, Some(1), "Solo", false).unwrap();
    assert_eq!(crate::session::list_groups(&dir), ["Accordion", "Solo"]);
    assert!(crate::session::list_songs(&dir).is_empty() && crate::session::list_rig_presets(&dir).is_empty());
    let path = Session::group_path(&dir, "Accordion").unwrap();
    let full = Session::load(&path).unwrap();
    assert_eq!(full.rig_devices.iter().flatten().copied().collect::<Vec<_>>(), [1, 1]);
    assert!(!full.rig_names.contains(&"Bounce Piano".into()));
    assert_eq!(full.hw_ports().values().collect::<Vec<_>>(), [&port(1)]);
    assert_eq!(full.sends().len(), 1);
    assert_eq!(full.graph.nodes.iter().filter(|n| n.kind.is_hosted_voice()).count(), 2);
    assert!(full.setlist.songs[0].backing.is_none());
    let solo_path = Session::group_path(&dir, "Solo").unwrap();
    let solo = Session::load(&solo_path).unwrap();
    assert_eq!(solo.rig_names, ["Analog Lead"]);
    assert!(solo.setlist.songs[0].sound_variants.is_empty());
    assert_eq!(solo.setlist.songs[0].instruments[0].groups[0].name, "Lead");
    assert!(solo.sends().is_empty());

    let mut target = prepared();
    // Import into a different song on an existing tour. Only the current
    // part receives the new instrument and other songs stay on their sounds.
    target.setlist.songs.push(Song::new(
        "Second",
        vec![Part::new("Open", vec![PartRig::new(0)]), Part::new("End", vec![PartRig::new(1)])],
    ));
    target.setlist.select(1, 0).unwrap();
    app.apply_session(&target).unwrap();
    app.rig_mix[0].vol = 0.58;
    let old = app.setlist.songs[0].clone();
    app.load_group("Accordion", true).unwrap();
    assert_eq!(app.setlist.songs.len(), 2);
    assert_eq!(app.setlist.songs[0], old);
    assert_eq!(app.setlist.songs[1].parts[1], target.setlist.songs[1].parts[1]);
    assert_eq!(app.setlist.active, target.setlist.active);
    assert_eq!(app.rig_mix[0].vol, 0.58);
    let restored = app.workspace();
    let imported = &restored.instruments[1];
    assert_eq!(restored.instruments[0].active, ["Bounce Piano"]);
    assert_eq!(imported.summary(), "Musette");
    assert_eq!(imported.layout.groups.len(), 2);
    assert_eq!(imported.device, Some(1));
    let choice = imported.choice.as_ref().unwrap();
    assert!(choice.rigs.iter().all(|&r| r >= 4));
    app.choose_workspace_sound("Nord Electro", choice.rigs[1]).unwrap();
    assert_eq!(app.workspace().instruments[1].summary(), "Analog Lead");

    let mut empty = Session::new("Play", Graph::default());
    empty.graph.add_node(NodeKind::Keys, name_bytes("Keys"));
    empty.graph.add_node(NodeKind::MasterOut, name_bytes("Master"));
    app.apply_session(&empty).unwrap();
    app.load_group("Solo", true).unwrap();
    assert!(app.setlist.songs.is_empty());
    assert_eq!(app.workspace().instruments[0].name, "Nord Electro");
    assert_eq!(app.workspace().instruments[0].port, "ESI MIDIMATE eX · Port 2");
    assert_eq!(app.workspace().instruments[0].active, ["Analog Lead"]);
    assert_eq!(app.workspace().instruments[0].layout.groups[0].name, "Lead");
    crate::session::remove_package(&solo_path, crate::session::SESSION_FILE).unwrap();
    crate::session::remove_package(&path, crate::session::SESSION_FILE).unwrap();
}

#[test]
fn mixed_legacy_rack_uses_individual_filters_and_shared_fx_are_never_claimed_twice() {
    let mut graph = Graph::default();
    let k = graph.add_node(NodeKind::Keys, name_bytes("Keys"));
    let p = graph.add_node(NodeKind::Clap { plugin_id: crate::control::ClapId::new(SURGE_ID) }, name_bytes("Piano"));
    let l = graph.add_node(NodeKind::Clap { plugin_id: crate::control::ClapId::new(SURGE_ID) }, name_bytes("Lead"));
    let eq = graph.add_node(NodeKind::Dsp(DspKind::Eq3), name_bytes("Shared EQ"));
    let m = graph.add_node(NodeKind::MasterOut, name_bytes("Master"));
    for i in [p, l] {
        connect(&mut graph, k, i, CPortKind::Midi);
        connect(&mut graph, i, eq, CPortKind::Audio);
    }
    connect(&mut graph, eq, m, CPortKind::Audio);
    let mut s = Session::new("Layer", graph);
    for (device, node) in [(0, p), (1, l)] {
        s.set_midi_sources(MidiSources { node, keyboard: false, hardware: true, device: Some(port(device)) });
    }
    let mut app = app_with(&s);
    app.rig_levels = vec![0.9];
    for u in &mut app.units {
        u.led = if u.node_id == p { 0.6 } else { 0.0 };
    }
    let rack = app.workspace();
    assert_eq!(rack.instruments.len(), 2);
    assert_eq!(rack.instruments[0].layout.sources, [p]);
    assert_eq!(rack.instruments[1].layout.sources, [l]);
    assert!(rack.instruments[0].level > 0.0);
    assert_eq!(rack.instruments[1].level, 0.0);
    assert_eq!(rack.shared.len(), 1);
    assert_eq!(app.units[rack.shared[0]].node_id, eq);
    assert!(rack.instruments.iter().all(|x| x.candidates.is_empty()));
    let preset = app.group_session(&rack.instruments[1], None, "Lead only").unwrap();
    assert_eq!(preset.graph.nodes.iter().filter(|n| n.kind.is_hosted_voice()).count(), 1);
    assert_eq!(preset.graph.edges.len(), 3);
    assert_eq!(preset.midi_sources().len(), 1);
    assert_eq!(preset.midi_sources()[0].device, Some(port(1)));
}

#[test]
fn deleting_a_sound_rebases_groups_and_falls_back_to_the_remaining_choice() {
    let mut app = app_with(&prepared());
    let before = app.workspace();
    let prior = before.instruments[1].source();
    app.edit_rigs(Some(2));
    let after = app.workspace();
    assert_eq!(after.instruments.len(), 2);
    assert_eq!(after.instruments[1].active, ["Analog Lead"]);
    assert!(after.instruments[1].choice.is_none());
    assert_eq!(after.instruments[1].source(), prior);
    assert!(after.instruments[1].layout.groups[0].nodes.is_empty());
    assert_eq!(after.instruments[1].layout.groups[1].nodes.len(), 2);
    let session = app.capture_session("Pruned").unwrap();
    session.validate().unwrap();
    assert_eq!(session.setlist.instruments()[0], before.instruments[0].layout);
}

fn frame(app: &mut DemoApp, ctx: &egui::Context, size: Vec2, events: Vec<egui::Event>) {
    let raw = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)), events, ..Default::default() };
    let mut out = ctx.run_ui(raw, |ui| app.frame_ui(ui));
    out.textures_delta.clear();
}

#[test]
fn the_common_front_has_real_faces_displays_and_working_knobs_on_both_keyboards() {
    let mut app = app_with(&prepared());
    let ctx = egui::Context::default();
    for size in [Vec2::new(1200., 675.), Vec2::new(1280., 800.), Vec2::new(1600., 1000.)] {
        for _ in 0..3 {
            frame(&mut app, &ctx, size, vec![]);
        }
        let placement = &app.workspace_ui.layout;
        assert_eq!(placement.instruments.len(), 2);
        assert!(placement.shared.is_some() && placement.master.is_some());
        assert_eq!(placement.stacks.len(), 4);
        for &(_, r) in &placement.instruments {
            assert!(app.rack_view.contains_rect(app.xf.screen_rect(r)));
            assert!(app.workspace_control_at(app.xf.screen_rect(r).center()));
        }
        let visible: Vec<_> = (0..app.units.len()).filter(|&i| app.visible(i)).collect();
        assert_eq!(visible.len(), 11, "four sounds with inserts, two shared units, one master");
        for (n, &i) in visible.iter().enumerate() {
            let r = app.unit_rects[i];
            assert!(r.is_positive());
            assert!(visible[..n].iter().all(|&j| !app.unit_rects[j].intersects(r)), "overlap on {}", app.units[i].name);
            assert!(app.panel_rect(i).is_some(), "missing original signal display on {} {r:?}", app.units[i].name);
            for (k, knob) in app.units[i].knobs.iter().enumerate().filter(|(_, k)| !k.hidden) {
                let p = app.xf.screen(app.knob_center(i, k));
                assert!(
                    matches!(app.hit_test(p), Hit::Knob{unit, idx} if unit==i && idx==k),
                    "knob {:?} on {} at {p:?}",
                    knob.param,
                    app.units[i].name
                );
            }
        }
    }
    let size = Vec2::new(1600., 1000.);
    let fx = app.workspace_ui.rack.instruments[1]
        .units
        .iter()
        .copied()
        .find(|&i| matches!(app.units[i].node_kind, UnitKind::Dsp(DspKind::Saturation)))
        .unwrap();
    let from = app.xf.screen(app.knob_center(fx, 0));
    let before = app.units[fx].knobs[0].value;
    let to = from + Vec2::new(0.0, if before > 0.5 { 23.0 } else { -23.0 });
    let click = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    for event in [egui::Event::PointerMoved(from), click(from, true), egui::Event::PointerMoved(to), click(to, false)] {
        frame(&mut app, &ctx, size, vec![event]);
    }
    assert_ne!(before, app.units[fx].knobs[0].value);
    assert_eq!(app.active_rig, app.units[fx].rig as usize);
    assert_eq!(app.workspace().instruments[0].active, ["Bounce Piano", "Warm Strings"]);
    assert_eq!(app.stage_view, StageView::Instruments);
}

#[test]
fn both_sides_of_the_song_rack_share_a_bounded_font_atlas_across_zoom_levels() {
    let mut app = app_with(&prepared());
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);
    let size = Vec2::new(1200., 675.);
    for _ in 0..3 {
        frame(&mut app, &ctx, size, vec![]);
    }
    let mut snapshots = Vec::new();
    for _ in 0..2 {
        for side in [Side::Front, Side::Back] {
            app.side = side;
            app.flip_to = side;
            for z in RACK_ZOOM_STEPS {
                app.zoom_rack_at(z, app.xf.pivot);
                frame(&mut app, &ctx, size, vec![]);
                let rack = &app.workspace_ui.layout;
                assert_eq!(rack.instruments.len(), 2);
                assert_eq!(rack.stacks.len(), 4);
            }
        }
        snapshots.push(ctx.fonts(|f| (f.font_atlas_fill_ratio(), f.font_image_size())));
    }
    assert_eq!(snapshots[0], snapshots[1]);
    assert!(snapshots[1].0 < 0.5, "{snapshots:?}");
}

#[test]
fn folding_an_input_keeps_the_other_faces_in_view_and_releases_hidden_hit_targets() {
    let mut app = app_with(&prepared());
    let ctx = egui::Context::default();
    let size = Vec2::new(1200., 675.);
    for _ in 0..3 {
        frame(&mut app, &ctx, size, vec![]);
    }
    let rack = app.workspace();
    let [yamaha, nord] = rack.instruments.as_slice() else { panic!("expected two instruments") };
    let key = nord.units[0];
    let width = app.unit_rects[yamaha.units[0]].width();
    app.selected_unit = Some(app.units[key].node_id);
    app.selected = app.cables.iter().find(|c| c.src == key).map(|c| c.id);
    assert!(app.selected.is_some());
    app.start_pending(key, 0, Vec2::ZERO);
    app.workspace_action(&rack, Action::Fold(nord.source(), None)).unwrap();
    frame(&mut app, &ctx, size, vec![]);
    assert!(app.selected.is_none() && app.selected_unit.is_none() && app.pending.is_none());
    assert_eq!(app.workspace_ui.layout.instruments.len(), 2);
    assert!(nord.units.iter().all(|&i| !app.visible(i)));
    assert!(app.unit_rects[yamaha.units[0]].width() > width);
    for &i in &yamaha.units {
        let face = app.xf.screen_rect(app.unit_rects[i]);
        assert!(app.rack_view.contains_rect(face), "clipped {} at {face:?}", app.units[i].name);
        assert!(app.panel_rect(i).is_some());
    }
}

#[test]
fn every_back_panel_cable_tracks_its_own_jacks_across_layout_changes() {
    let mut app = app_with(&prepared());
    let step = |app: &mut DemoApp, width: f32| {
        app.layout(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 750.)));
        app.update(0.04);
        app.tessellate();
    };
    step(&mut app, 1200.);
    app.on_tab();
    for _ in 0..18 {
        step(&mut app, 1200.);
    }
    assert_eq!(app.side, Side::Back);
    let nord = app.workspace().instruments[1].source();
    for (width, folded) in [(1200., false), (970., false), (1300., true), (1610., false)] {
        if app.workspace().instruments[1].layout.folded != folded {
            app.workspace_action(&app.workspace(), Action::Fold(nord, None)).unwrap();
        }
        step(&mut app, width);
        let mut count = 0;
        for c in app.cables.iter().filter(|c| app.visible(c.src) && app.visible(c.dst)) {
            count += 1;
            assert!(c.n >= 2);
            assert!(c.pts[0].distance(app.endpoint(c, Dir::Out).to_pos2()) < 0.01, "cable {} source", c.id);
            assert!(c.pts[c.n - 1].distance(app.endpoint(c, Dir::In).to_pos2()) < 0.01, "cable {} sink", c.id);
        }
        assert_eq!(count, if folded { 8 } else { 14 });
    }
}

#[test]
fn assigning_an_effect_by_drag_only_moves_the_label_not_the_signal_path() {
    let mut app = app_with(&prepared());
    let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1320., 810.));
    app.layout(rect);
    let rack = app.workspace();
    let yamaha = &rack.instruments[0].layout;
    let node = yamaha.groups[0].nodes[1];
    let unit = app.units.iter().position(|u| u.node_id == node).unwrap();
    let cables = |a: &DemoApp| a.cables.iter().map(|c| (c.id, c.src, c.dst)).collect::<Vec<_>>();
    let before = cables(&app);
    let target = |a: &DemoApp, i| {
        a.workspace_ui
            .layout
            .stacks
            .iter()
            .find(|s| s.instrument == i && s.section == Some(1))
            .unwrap()
            .header()
            .center()
            .to_vec2()
    };
    app.drop_in_workspace(unit, target(&app, 1));
    assert_eq!(app.workspace().instruments[0].layout, *yamaha);
    app.drop_in_workspace(unit, target(&app, 0));
    assert!(app.workspace().instruments[0].layout.groups[1].nodes.contains(&node));
    assert_eq!(cables(&app), before);
    assert_eq!(app.workspace().instruments[1].layout, rack.instruments[1].layout);
}

#[test]
fn an_aux_return_in_the_piano_container_cannot_light_the_piano_meter() {
    let mut app = app_with(&prepared());
    let peaks = Arc::new(EdgeLevels::new());
    app.edge_levels = Some(peaks.clone());
    let rack = app.workspace();
    let nord = &rack.instruments[1];
    let musette = nord.units[0];
    for c in &app.cables {
        if c.kind == PortKind::Audio && (rack.shared.contains(&c.src) || c.src == musette) {
            peaks.store(c.id, 0.5);
        }
    }
    app.workspace_action(&rack, Action::Fold(nord.source(), None)).unwrap();
    app.update(0.03);
    let next = app.workspace();
    assert_eq!(next.instruments[0].level, 0.0);
    assert!(next.instruments[1].level > 0.0);
    app.rig_mix[2].mute = true;
    assert_eq!(app.workspace().instruments[1].level, 0.0);
}

#[test]
fn moving_or_undoing_a_group_never_reloads_a_plugin_or_changes_live_sound() {
    let mut app = app_with(&prepared());
    let rack = app.workspace();
    let nord = &rack.instruments[1];
    app.choose_workspace_sound("Nord Electro", 3).unwrap();
    let (tx, mut drain) = crate::control::command_bus();
    app.bus = Some(Arc::new(Mutex::new(tx)));
    app.workspace_action(&rack, Action::Move(nord.source(), 1, 0)).unwrap();
    assert_eq!(app.workspace().instruments[1].layout.groups[0].name, "Lead");
    assert!(matches!(app.undo_past.last(), Some(UndoStep::Groups(_))));
    app.undo_agent(true).unwrap();
    assert_eq!(app.workspace().instruments[1].layout.groups[0].name, "Musette");
    app.undo_agent(false).unwrap();
    assert_eq!(app.workspace().instruments[1].layout.groups[0].name, "Lead");
    assert_eq!(app.workspace().instruments[1].summary(), "Analog Lead");
    let edit = json!({"action":"set_groups", "source":nord.source(), "name":"Solo"});
    assert!(!app.exec_tool("manage_racks", &edit).starts_with("error"));
    assert_eq!(app.workspace().instruments[1].name, "Solo");
    app.undo_agent(true).unwrap();
    assert_eq!(app.workspace().instruments[1].name, "Nord Electro");
    drain.drain(|_| panic!("Layout-only actions must not send engine commands"));
}

#[test]
fn an_agent_burst_can_combine_a_group_edit_with_a_sound_switch_and_a_patch_change() {
    let mut app = app_with(&prepared());
    let source = app.workspace().instruments[1].source();
    for edit in [
        json!({"action":"set_groups","source":source,"name":"New Nord"}),
        json!({"action":"select_sound","source":source,"rig":3}),
    ] {
        let response = app.exec_tool("manage_racks", &edit);
        assert!(!response.starts_with("error"), "{response}");
    }
    assert_eq!(app.undo_past.len(), 1);
    assert!(matches!(app.undo_past[0], UndoStep::Groups(_)));
    app.note_agent_change(AgentOrigin::Remote);
    app.master_mute = true;
    assert_eq!(app.undo_past.len(), 1);
    assert!(matches!(app.undo_past[0], UndoStep::Rack(_)));
    app.undo_agent(true).unwrap();
    let rack = app.workspace();
    assert_eq!(rack.instruments[1].name, "Nord Electro");
    assert_eq!(rack.instruments[1].summary(), "Musette");
    assert!(!app.master_mute);
    app.undo_agent(false).unwrap();
    let rack = app.workspace();
    assert_eq!(rack.instruments[1].name, "New Nord");
    assert_eq!(rack.instruments[1].summary(), "Analog Lead");
    assert!(app.master_mute);
}

#[test]
fn the_master_keeps_its_gain_across_group_import_and_session_reload() {
    let mut app = app_with(&prepared());
    let dir = app.rig_presets_dir.clone();
    app.save_group(&app.workspace().instruments[1], Some(1), "Lead patch", false).unwrap();
    let master = app.units.iter().position(|u| matches!(u.node_kind, UnitKind::Master)).unwrap();
    let level = app.units[master].knob_index("VOLUME").unwrap();
    app.set_unit_knob(master, level, 0.31);
    app.load_group("Lead patch", true).unwrap();
    let saved = app.capture_session("Saved").unwrap();
    let other = app_with(&saved);
    for u in other.units.iter().filter(|u| matches!(u.node_kind, UnitKind::Master)) {
        assert!((u.knobs[u.knob_index("VOLUME").unwrap()].value - 0.31).abs() < 0.0001);
    }
    crate::session::remove_package(&Session::group_path(&dir, "Lead patch").unwrap(), crate::session::SESSION_FILE)
        .unwrap();
}

#[test]
fn offline_song_authoring_reuses_each_group_once_and_switches_only_the_requested_part() {
    let mut app = app_with(&prepared());
    let rack = app.workspace();
    app.save_group(&rack.instruments[0], None, "Yamaha layers", false).unwrap();
    app.save_group(&rack.instruments[1], None, "Nord patches", false).unwrap();
    let dir = &app.rig_presets_dir;
    let build = |parts: serde_json::Value, check: bool| {
        let spec: crate::song_file::SongSpec =
            serde_json::from_value(json!({"name":"Two keyboards","parts":parts})).unwrap();
        spec.build(None, dir, dir, false, check, &[])
    };
    assert!(build(json!([{"name":"Verse","group_presets":["Nord patches","Nord patches"]}]), true).is_err());
    assert!(build(json!([{"name":"Verse","group_presets":["missing"]}]), true).is_err());
    let parts = json!([
        {"name":"Verse","group_presets":["Yamaha layers","Nord patches"]},
        {"name":"Bridge","group_presets":["Nord patches"]},
        {"name":"Outro","rigs":[]}
    ]);
    build(parts.clone(), true).unwrap();
    assert!(!Session::song_path(dir, "Two keyboards").unwrap().exists());
    build(parts, false).unwrap();
    let saved = Session::load_song(dir, "Two keyboards").unwrap();
    let [song] = saved.setlist.songs.as_slice() else { panic!("preset parts are not additional songs") };
    assert_eq!(song.instruments.len(), 2);
    assert_eq!(song.sound_variants.len(), 1);
    assert_eq!(song.parts[0].rigs.len(), 4);
    assert_eq!(song.parts[1].rigs.len(), 2);
    assert_eq!(song.parts[2].rigs.len(), 0);
    assert_eq!(song.parts[1].rigs[0].rig, song.parts[0].rigs[2].rig);
    let mut other = app_with(&saved);
    let rack = other.workspace();
    assert_eq!(rack.instruments[0].active, ["Bounce Piano", "Warm Strings"]);
    assert_eq!(rack.instruments[1].active, ["Musette"]);
    assert_eq!(rack.instruments[1].port, "ESI MIDIMATE eX · Port 2");
    other.step_setlist("next_part").unwrap();
    assert!(other.workspace().instruments[0].active.is_empty());
    assert_eq!(other.workspace().instruments[1].summary(), "Musette");
    for name in ["Yamaha layers", "Nord patches"] {
        crate::session::remove_package(&Session::group_path(dir, name).unwrap(), crate::session::SESSION_FILE).unwrap();
    }
    crate::session::remove_package(&Session::song_path(dir, "Two keyboards").unwrap(), crate::session::SESSION_FILE)
        .unwrap();
}

#[test]
fn rack_double_click_targets_the_plugin_even_when_events_share_a_frame() {
    // No real plugin workers in this fixture. A successful dispatch asks for
    // the host parameter editor of the clicked voice, never the first voice.
    for batches in [vec![1, 1, 1, 1], vec![2, 2], vec![1, 2, 1], vec![4]] {
        let mut app = app_with(&prepared());
        let ctx = egui::Context::default();
        let size = Vec2::new(1600.0, 1000.0);
        for _ in 0..3 {
            frame(&mut app, &ctx, size, vec![]);
        }
        let unit = app.units.iter().enumerate()
            .filter(|(_, u)| matches!(u.node_kind, UnitKind::Clap))
            .nth(1).unwrap().0;
        let pos = app.xf.screen_rect(app.panel_rect(unit).unwrap()).center();
        assert!(matches!(app.hit_test(pos), Hit::Unit(u) if u == unit));
        let button = |pressed| egui::Event::PointerButton {
            pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE,
        };
        let mut events = [button(true), button(false), button(true), button(false)].into_iter();
        for &count in &batches {
            assert!(app.editor_request.is_none(), "a single click must not open the editor");
            let mut raw = egui::RawInput::default();
            raw.events.push(egui::Event::PointerMoved(pos));
            raw.events.extend(events.by_ref().take(count));
            let mut out = ctx.run_ui(raw, |ui| app.handle_input(ui.ctx(), Rect::from_min_size(Pos2::ZERO, size)));
            out.textures_delta.clear();
        }
        assert_eq!(app.editor_request, Some(1), "pointer event batches {batches:?}");
        assert_eq!(app.selected_unit, Some(app.units[unit].node_id));
    }
}

#[test]
fn narrow_stacks_share_one_wide_live_model_per_keyboard() {
    use crate::host::sandbox::{model, spawn_sandboxed_clap, SANDBOX_TEST_PLUGIN_ID};
    let mut app = app_with(&prepared());
    let voices: Vec<_> = app.units.iter().enumerate()
        .filter_map(|(i, u)| matches!(u.node_kind, UnitKind::Clap).then_some(i)).collect();
    assert_eq!(voices.len(), 4);
    // All four synthetic units use the same test plug-in. Only its display
    // capability is used here, so one worker suffices to lay out all four.
    let (_voice, mut worker) = spawn_sandboxed_clap(48000.0, SANDBOX_TEST_PLUGIN_ID, None).unwrap();
    let (client, _peer) = model::fixture();
    worker.model = Some(client);
    app._surge_main = vec![HostedClapMain::Sandbox(worker)];
    app.clap_slot_map = vec![Some(0); 4];
    app.clap_plugin_ids = vec![SURGE_ID.to_owned()];
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 1000.0));
    app.layout(screen);
    let views = &app.workspace_ui.layout.overviews;
    assert_eq!(views.len(), 2);
    assert_eq!((views[0].0, views[1].0), (voices[0], voices[2]));
    for &(unit, r) in views {
        assert!(r.width() > app.unit_rects[unit].width() * 1.95);
        assert!(r.bottom() < app.unit_rects[unit].top());
        let target = app.xf.screen_rect(r).center();
        assert!(!app.workspace_control_at(target));
        assert!(matches!(app.hit_test(target), Hit::Unit(u) if u == unit));
    }
    app.selected_unit = Some(app.units[voices[1]].node_id);
    app.layout(screen);
    assert_eq!(app.workspace_ui.layout.overviews[0].0, voices[1]);
    app.choose_workspace_sound("Nord Electro", 3).unwrap();
    app.layout(screen);
    assert_eq!(app.workspace_ui.layout.overviews[1].0, voices[3]);
    app.side = Side::Back;
    app.layout(screen);
    assert!(app.workspace_ui.layout.overviews.is_empty());
}
