//! #227: the hardware MIDI device indices a session or rig preset saves
//! (matrix rules, rig devices) follow their port names into another run,
//! where the devices may come up in another scan order or not at all.

use super::rig_switch_tests::{list_midi_ports, FM1_PORT, U6_PORT};
use super::*;

const ORGAN_URI: &str = "urn:test:organ";
const PAD_PORT: &str = "nanoPAD2:nanoPAD2 MIDI 1";

fn surge() -> NodeKind {
    NodeKind::Clap { plugin_id: crate::control::ClapId::new(SURGE_ID) }
}

fn organ() -> NodeKind {
    NodeKind::Lv2 { uri: Lv2Uri::new(ORGAN_URI) }
}

/// Keys → `unit` → Master.
fn rig(name: &str, kind: NodeKind, unit: &str) -> crate::control::Rig {
    let mut g = Graph::default();
    g.reserve(4, 4);
    let keys = g.add_node(NodeKind::Keys, name_bytes("KEYS"));
    let master = g.add_node(NodeKind::MasterOut, name_bytes("MASTER"));
    let node = g.add_node(kind, name_bytes(unit));
    g.connect_with_id(1, PortRef { node: keys, port: 0 }, PortRef { node, port: 0 }, CPortKind::Midi);
    g.connect_with_id(2, PortRef { node, port: 0 }, PortRef { node: master, port: 0 }, CPortKind::Audio);
    crate::control::Rig::new(name, g, None)
}

fn session_of(rigs: &[crate::control::Rig]) -> crate::session::Session {
    let mut s = crate::session::Session::new("rigs", crate::control::merge_rigs(rigs));
    s.rig_names = rigs.iter().map(|r| r.name.clone()).collect();
    s
}

/// A new app with `ports` listed, after it opened `session`: the app and
/// the commands the engine got.
fn opened(session: &crate::session::Session, ports: &[(&str, &str)]) -> (DemoApp, Vec<Command>) {
    let mut app = DemoApp::new_with_sink(None);
    list_midi_ports(&mut app, ports);
    let (tx, mut drain) = crate::control::command_bus();
    app.bus = Some(Arc::new(Mutex::new(tx)));
    app.apply_session(session).unwrap();
    let mut sent = Vec::new();
    drain.drain(|c| sent.push(c));
    (app, sent)
}

fn saved_and_loaded(app: &mut DemoApp, name: &str) -> crate::session::Session {
    let pkg = crate::session::Session::package_path(&DemoApp::sessions_dir(), name).unwrap();
    app.capture_session(name).unwrap().save(&pkg).unwrap();
    crate::session::Session::load(&pkg).unwrap()
}

fn unit(app: &DemoApp, name: &str) -> usize {
    app.units.iter().position(|u| u.name == name).unwrap_or_else(|| panic!("no unit {name}"))
}

fn node(app: &DemoApp, name: &str) -> u32 {
    app.units[unit(app, name)].node_id
}

fn port_of(app: &DemoApp, d: u32) -> String {
    midi_port_key(&app.hw_devices[d as usize]).to_string()
}

fn index_of(app: &DemoApp, port: &str) -> u32 {
    app.hw_devices.iter().position(|n| midi_port_key(n) == port).expect("listed") as u32
}

/// The devices whose matrix cell into `name` is lit.
fn devices_into(app: &DemoApp, name: &str) -> Vec<String> {
    let u = unit(app, name);
    (0..app.hw_devices.len() as u32).filter(|&d| app.matrix_cell_on(u, MatrixRow::HwDev(d))).map(|d| port_of(app, d)).collect()
}

/// The devices a CC binding into `name` listens to.
fn cc_sources(app: &DemoApp, name: &str) -> Vec<String> {
    let dest = node(app, name);
    app.rule_edits.iter()
        .filter(|((_, d), e)| *d == dest && !e.cc_map.is_empty())
        .filter_map(|((s, _), _)| match s { SourceId::Hardware(d) => Some(port_of(app, *d)), _ => None })
        .collect()
}

fn after_load(sent: &[Command]) -> &[Command] {
    let load = sent.iter().rposition(|c| matches!(c, Command::LoadRigs { .. } | Command::LoadGraph { .. })).expect("a load");
    &sent[load + 1..]
}

/// The hardware indices the engine routes into `node`: the load routes
/// every one, and each MatrixRule after it turns one on or off.
fn engine_hw_routes(sent: &[Command], node: u32) -> Vec<u32> {
    let after = after_load(sent);
    (0..crate::engine::MAX_HW_DEVICES).filter(|&d| {
        after.iter().rev().find_map(|c| match c {
            Command::MatrixRule { source, dest, enabled, .. } if *source == SourceId::Hardware(d) && *dest == node => Some(*enabled),
            _ => None,
        }).unwrap_or(true)
    }).collect()
}

fn engine_cc_sources(sent: &[Command], node: u32) -> Vec<SourceId> {
    after_load(sent).iter().filter_map(|c| match c {
        Command::MatrixCcMap { source, dest, .. } if *dest == node => Some(*source),
        _ => None,
    }).collect()
}

/// The device the engine was last told `node` listens to after the load.
fn engine_inputs_device(sent: &[Command], node: u32) -> Option<u32> {
    after_load(sent).iter().rev().find_map(|c| match c {
        Command::SetRigDevice { node: n, device } if *n == node => Some(*device),
        _ => None,
    }).flatten()
}

fn loaded_rig_devices(sent: &[Command]) -> Vec<Option<u32>> {
    sent.iter().rev().find_map(|c| match c {
        Command::LoadRigs { rigs, .. } => Some(rigs.iter().map(|r| r.midi_device).collect()),
        _ => None,
    }).expect("a LoadRigs")
}

/// What the engine publishes after a `load_rigs` that binds `rig` to `dev`.
fn bind_rig(app: &mut DemoApp, rig: usize, dev: Option<u32>) {
    app.rig_snapshot.lock().unwrap().rigs[rig].midi_device = dev;
    app.adopt_rig_devices();
}

/// Keyboard, hardware and device of a synth, the device by name.
fn synth_inputs(app: &DemoApp, name: &str) -> (bool, bool, Option<String>) {
    let slot = app.voice_slot_of_node(node(app, name)).expect("a CLAP synth");
    let (keyboard, hardware) = app.rig_sources[slot];
    (keyboard, hardware, app.rig_device[slot].map(|d| port_of(app, d)))
}

/// An organ (LV2) on the U6MIDI Pro and a CC binding from the FM-1 on the
/// Surge, saved while the FM-1 was device 0, the U6MIDI Pro device 1, and
/// a pad nothing depends on device 2.
fn saved_organ_on_the_u6_and_a_cc_from_the_fm1(name: &str) -> crate::session::Session {
    let rigs = [rig("Synth", surge(), "SURGE"), rig("Organ", organ(), "ORGAN")];
    let (mut app, _) = opened(&session_of(&rigs), &[(FM1_PORT, "24:0"), (U6_PORT, "32:0"), (PAD_PORT, "40:0")]);
    app.matrix_toggle(unit(&app, "ORGAN"), MatrixRow::HwDev(1), true);
    let s = unit(&app, "SURGE");
    let level = app.units[s].knob_index("LEVEL").and_then(|k| app.units[s].knobs[k].param).expect("a LEVEL knob");
    app.set_cc_binding(SourceId::Hardware(0), node(&app, "SURGE"), 74, Some(level), crate::matrix::CcTarget::Knob);
    assert_eq!(devices_into(&app, "ORGAN"), [U6_PORT]);
    assert_eq!(cc_sources(&app, "SURGE"), [FM1_PORT]);
    saved_and_loaded(&mut app, name)
}

/// An LV2 instrument bound to one device is 15 "off" rules for the other
/// indices, and a learned CC binding is a rule of its controller's index.
/// Both stayed on the index, so another scan order moved them to the
/// other keyboard.
#[test]
fn an_lv2_device_and_a_cc_binding_follow_their_ports_into_another_scan_order() {
    let loaded = saved_organ_on_the_u6_and_a_cc_from_the_fm1("hw-ports-swapped");
    let (app, sent) = opened(&loaded, &[(U6_PORT, "28:0"), (FM1_PORT, "36:0")]);

    assert_eq!(devices_into(&app, "ORGAN"), [U6_PORT], "the organ plays from the U6MIDI Pro only");
    assert_eq!(engine_hw_routes(&sent, node(&app, "ORGAN")), [0], "device 0 in this scan");
    assert_eq!(cc_sources(&app, "SURGE"), [FM1_PORT], "CC 74 still comes from the FM-1");
    assert_eq!(engine_cc_sources(&sent, node(&app, "SURGE")), [SourceId::Hardware(1)]);
}

/// A device the session depends on but that is not plugged in keeps its
/// own, unplugged place: its rules never land on another keyboard. One the
/// session does not depend on is not listed at all.
#[test]
fn a_device_missing_at_load_keeps_its_rules_in_a_place_of_its_own() {
    let loaded = saved_organ_on_the_u6_and_a_cc_from_the_fm1("hw-ports-missing");
    assert!(!loaded.hw_ports().values().any(|p| p == PAD_PORT));
    let (app, sent) = opened(&loaded, &[(FM1_PORT, "24:0")]);
    assert_eq!(app.hw_devices.len(), 2, "the FM-1 and the U6MIDI Pro, no pad");

    let u6 = index_of(&app, U6_PORT);
    assert_ne!(u6, 0, "not the FM-1's index");
    assert_eq!(app.hw_live.get(u6 as usize), Some(&false), "listed as not plugged in");
    assert_eq!(devices_into(&app, "ORGAN"), [U6_PORT]);
    assert_eq!(engine_hw_routes(&sent, node(&app, "ORGAN")), [u6]);
    assert_eq!(cc_sources(&app, "SURGE"), [FM1_PORT]);
    assert_eq!(engine_cc_sources(&sent, node(&app, "SURGE")), [SourceId::Hardware(0)]);

    // No place left in a full device list: the organ and the binding hear
    // no device at all, never one of the 16 listed.
    let others: Vec<String> = (0..crate::engine::MAX_HW_DEVICES).map(|i| format!("Port {i}:Port {i} MIDI 1")).collect();
    let full: Vec<(&str, &str)> = others.iter().map(|n| (n.as_str(), "20:0")).collect();
    let (app, sent) = opened(&loaded, &full);
    assert_eq!(engine_hw_routes(&sent, node(&app, "ORGAN")), Vec::<u32>::new());
    assert!(devices_into(&app, "ORGAN").is_empty());
    let cc = engine_cc_sources(&sent, node(&app, "SURGE"));
    assert!(matches!(cc[..], [SourceId::Hardware(d)] if d >= crate::engine::MAX_HW_DEVICES), "{cc:?}");
}

/// The device whose program change selects the song (#208) and the device
/// a show action was learned from (#277) are saved by their ports: in
/// another scan order each is still that device, and while it is not
/// plugged in it never becomes another one.
#[test]
fn a_program_change_device_follows_its_port_into_another_scan_order() {
    use crate::show::{ShowAction, ShowMsg};
    let (mut app, _) = opened(&session_of(&[rig("Synth", surge(), "SURGE")]), &[(FM1_PORT, "24:0"), (U6_PORT, "32:0")]);
    app.setlist.set_program_selects_song(1, true);
    app.setlist.learn(ShowAction::Panic, Some(1), ShowMsg::Note(36));
    let loaded = saved_and_loaded(&mut app, "hw-ports-program");
    assert_eq!(loaded.hw_ports().get(&1).map(String::as_str), Some(U6_PORT));
    let panic_device = |app: &DemoApp| app.setlist.control_of(ShowAction::Panic).and_then(|c| c.device);

    let (app, _) = opened(&loaded, &[(U6_PORT, "28:0"), (FM1_PORT, "36:0")]);
    assert_eq!(app.setlist.program_devices().collect::<Vec<_>>(), [0], "the U6MIDI Pro, device 0 now");
    assert_eq!(panic_device(&app), Some(0), "the pad that panics is the U6MIDI Pro's too");
    let (app, _) = opened(&loaded, &[(FM1_PORT, "24:0")]);
    let u6 = index_of(&app, U6_PORT);
    assert_ne!(u6, 0);
    assert_eq!(app.setlist.program_devices().collect::<Vec<_>>(), [u6], "unplugged, never the FM-1");
    assert_eq!(panic_device(&app), Some(u6));
}

/// "Add song from session" takes a session's rigs, not its setlist: a
/// device only its program-change choice names is not listed in the gig.
#[test]
fn an_imported_song_lists_no_device_only_its_sessions_program_change_named() {
    let (mut app, _) = opened(&session_of(&[rig("Synth", surge(), "SURGE")]), &[(FM1_PORT, "24:0"), (U6_PORT, "32:0")]);
    app.setlist.set_program_selects_song(1, true);
    saved_and_loaded(&mut app, "hw-ports-program-import");

    let (mut gig, _) = opened(&session_of(&[rig("Organ", organ(), "ORGAN")]), &[(FM1_PORT, "24:0")]);
    gig.add_song_from_session_in(&DemoApp::sessions_dir(), "hw-ports-program-import", None).unwrap();
    let listed: Vec<&str> = gig.hw_devices.iter().map(|n| midi_port_key(n)).collect();
    assert_eq!(listed, [FM1_PORT], "no unplugged U6MIDI Pro row");
    assert_eq!(gig.setlist.program_devices().count(), 0);
}

/// A file from before #227 names no ports: its indices load as they are.
#[test]
fn a_session_without_port_names_loads_its_indices_as_saved() {
    let mut older = saved_organ_on_the_u6_and_a_cc_from_the_fm1("hw-ports-older");
    assert!(!older.hw_ports().is_empty());
    older.set_hw_ports(Default::default());
    let (app, sent) = opened(&older, &[(U6_PORT, "28:0"), (FM1_PORT, "36:0")]);
    assert_eq!(engine_hw_routes(&sent, node(&app, "ORGAN")), [1]);
    assert_eq!(engine_cc_sources(&sent, node(&app, "SURGE")), [SourceId::Hardware(0)]);
}

/// A rig bound to one device (`load_rigs`) was saved nowhere: a reopened
/// session gave its LV2 instruments and MIDI effects every device again.
#[test]
fn a_rigs_device_is_saved_and_follows_its_port() {
    let rigs = [rig("Synth", surge(), "SURGE"), rig("Organ", organ(), "ORGAN")];
    let (mut app, _) = opened(&session_of(&rigs), &[(FM1_PORT, "24:0"), (U6_PORT, "32:0")]);
    bind_rig(&mut app, 1, Some(1));
    let loaded = saved_and_loaded(&mut app, "hw-ports-rig-device");

    let (app, sent) = opened(&loaded, &[(U6_PORT, "28:0"), (FM1_PORT, "36:0")]);
    assert_eq!(loaded_rig_devices(&sent), [None, Some(0)], "the organ's rack on the U6MIDI Pro, device 0 now");
    let shown: Vec<Option<u32>> = app.rig_snapshot.lock().unwrap().rigs.iter().map(|m| m.midi_device).collect();
    assert_eq!(shown, [None, Some(0)]);

    let (app, sent) = opened(&loaded, &[(FM1_PORT, "24:0")]);
    let u6 = index_of(&app, U6_PORT);
    assert_ne!(u6, 0);
    assert_eq!(loaded_rig_devices(&sent), [None, Some(u6)], "unplugged, never the FM-1");

    // One rig bound to a device loads as a rig list: LoadGraph has no place
    // for it. Its synth, which the session gives no row of its own, shows
    // what the engine plays: the rig's device only.
    let mut single = session_of(&[rig("Synth", surge(), "SURGE")]);
    single.rig_names.clear();
    single.rig_devices = vec![Some(3)];
    single.set_hw_ports([(3, U6_PORT.to_string())].into());
    let (app, sent) = opened(&single, &[(U6_PORT, "28:0")]);
    assert_eq!(loaded_rig_devices(&sent), [Some(0)]);
    assert_eq!(synth_inputs(&app, "SURGE"), (false, true, Some(U6_PORT.into())));
}

/// A rig preset names its rig's device, and loading it leaves every other
/// rig's synths on their own devices: `apply_rig_preset` put back only the
/// keyboard and hardware switches, so a synth bound to one keyboard
/// listened to all hardware after a `load_rig`.
#[test]
fn a_rig_preset_keeps_its_device_and_the_other_rigs_synths_keep_theirs() {
    let rigs = [rig("Lead", surge(), "LEAD"), rig("Bass", surge(), "BASS")];
    let (mut app, _) = opened(&session_of(&rigs), &[(FM1_PORT, "24:0"), (U6_PORT, "32:0")]);
    bind_rig(&mut app, 1, Some(1));
    let dir = app.rig_presets_dir.clone();
    app.save_rig_preset_to_dir(&dir, 1, "Bass on the U6").unwrap();
    let lead = app.capture_rig_preset(0, "Lead").unwrap();
    assert!(lead.session.hw_ports().is_empty(), "a rack that uses no device names none");

    let (mut app, _) = opened(&session_of(&rigs), &[(U6_PORT, "28:0"), (FM1_PORT, "36:0")]);
    app.matrix_toggle(unit(&app, "LEAD"), MatrixRow::HwDev(1), true);
    assert_eq!(synth_inputs(&app, "LEAD"), (true, true, Some(FM1_PORT.into())));
    let (tx, mut drain) = crate::control::command_bus();
    app.bus = Some(Arc::new(Mutex::new(tx)));
    for (target, rig) in [(Some(1), 1), (None, 2)] {
        assert_eq!(app.load_rig_preset_from_dir(&dir, "Bass on the U6", target).unwrap(), rig);
        let mut sent = Vec::new();
        drain.drain(|c| sent.push(c));
        assert_eq!(synth_inputs(&app, "LEAD"), (true, true, Some(FM1_PORT.into())), "rack A's synth keeps the FM-1, load into {target:?}");
        assert_eq!(engine_inputs_device(&sent, node(&app, "LEAD")), Some(index_of(&app, FM1_PORT)));
        assert_eq!(loaded_rig_devices(&sent)[rig], Some(0), "the preset's rack on the U6MIDI Pro, device 0 now");
    }
    let bass = app.units.iter().filter(|u| u.name == "BASS").map(|u| u.node_id).last().unwrap();
    let slot = app.voice_slot_of_node(bass).unwrap();
    assert_eq!(app.rig_device[slot].map(|d| port_of(&app, d)), Some(U6_PORT.into()), "the preset's synth follows its rack");
}

fn engine_inputs_sources(sent: &[Command], node: u32) -> Option<(bool, bool)> {
    after_load(sent).iter().rev().find_map(|c| match c {
        Command::SetRigSource { node: n, keyboard, hardware } if *n == node => Some((*keyboard, *hardware)),
        _ => None,
    })
}

/// #322: a CLAP synth bound to one keyboard in the MIDI matrix (not through
/// rig-level `midi_device`) keeps that binding across a rig preset save/load,
/// in a different port scan order, when unplugged, and when the device list is full.
#[test]
fn a_rig_preset_keeps_each_clap_synths_own_midi_device() {
    let rigs = [rig("Lead", surge(), "LEAD"), rig("Bass", surge(), "BASS")];
    let (mut app, _) = opened(&session_of(&rigs), &[(FM1_PORT, "24:0"), (U6_PORT, "32:0")]);
    app.matrix_toggle(unit(&app, "BASS"), MatrixRow::Keys, false);
    app.matrix_toggle(unit(&app, "BASS"), MatrixRow::HwDev(1), true);
    assert_eq!(synth_inputs(&app, "BASS"), (false, true, Some(U6_PORT.into())));

    let dir = app.rig_presets_dir.clone();
    let pkg = app.save_rig_preset_to_dir(&dir, 1, "Bass matrix U6").unwrap();
    let raw = std::fs::read_to_string(pkg.join(crate::session::RIG_PRESET_FILE)).unwrap();
    assert!(raw.contains("midi_sources"));
    assert!(!raw.contains("midi_device"));

    // Load into another scan order (both replacing rig 1 and adding as new rig 2).
    let (mut app, _) = opened(&session_of(&rigs), &[(U6_PORT, "28:0"), (FM1_PORT, "36:0")]);
    app.matrix_toggle(unit(&app, "LEAD"), MatrixRow::HwDev(1), true);
    assert_eq!(synth_inputs(&app, "LEAD"), (true, true, Some(FM1_PORT.into())));
    let (tx, mut drain) = crate::control::command_bus();
    app.bus = Some(Arc::new(Mutex::new(tx)));
    for (target, rig) in [(Some(1), 1), (None, 2)] {
        assert_eq!(app.load_rig_preset_from_dir(&dir, "Bass matrix U6", target).unwrap(), rig);
        let mut sent = Vec::new();
        drain.drain(|c| sent.push(c));
        let bass = app.units.iter().find(|u| u.rig as usize == rig && u.name == "BASS").unwrap().node_id;
        let slot = app.voice_slot_of_node(bass).unwrap();
        assert_eq!(app.rig_sources[slot], (false, true), "target {target:?}");
        assert_eq!(app.rig_device[slot].map(|d| port_of(&app, d)), Some(U6_PORT.into()), "target {target:?}");
        assert_eq!(engine_inputs_sources(&sent, bass), Some((false, true)), "target {target:?}");
        assert_eq!(engine_inputs_device(&sent, bass), Some(0), "U6MIDI Pro is device 0 now, target {target:?}");
        assert_eq!(synth_inputs(&app, "LEAD"), (true, true, Some(FM1_PORT.into())));
    }

    // Load when the U6MIDI Pro is unplugged: it keeps an unplugged slot of its own.
    let (mut app, _) = opened(&session_of(&rigs), &[(FM1_PORT, "24:0")]);
    let (tx, mut drain) = crate::control::command_bus();
    app.bus = Some(Arc::new(Mutex::new(tx)));
    let rig = app.load_rig_preset_from_dir(&dir, "Bass matrix U6", Some(1)).unwrap();
    let mut sent = Vec::new();
    drain.drain(|c| sent.push(c));
    let u6 = index_of(&app, U6_PORT);
    assert_ne!(u6, 0);
    assert_eq!(app.hw_live.get(u6 as usize), Some(&false));
    let bass = app.units.iter().find(|u| u.rig as usize == rig && u.name == "BASS").unwrap().node_id;
    let slot = app.voice_slot_of_node(bass).unwrap();
    assert_eq!(app.rig_sources[slot], (false, true));
    assert_eq!(app.rig_device[slot].map(|d| port_of(&app, d)), Some(U6_PORT.into()));
    assert_eq!(engine_inputs_device(&sent, bass), Some(u6));

    // Full device list: the synth hears no hardware, never all of it (and clap_meta
    // must not re-enable hardware).
    let others: Vec<String> = (0..crate::engine::MAX_HW_DEVICES).map(|i| format!("Port {i}:Port {i} MIDI 1")).collect();
    let full: Vec<(&str, &str)> = others.iter().map(|n| (n.as_str(), "20:0")).collect();
    let (mut app, _) = opened(&session_of(&rigs), &full);
    let (tx, mut drain) = crate::control::command_bus();
    app.bus = Some(Arc::new(Mutex::new(tx)));
    let rig = app.load_rig_preset_from_dir(&dir, "Bass matrix U6", Some(1)).unwrap();
    let mut sent = Vec::new();
    drain.drain(|c| sent.push(c));
    let bass = app.units.iter().find(|u| u.rig as usize == rig && u.name == "BASS").unwrap().node_id;
    let slot = app.voice_slot_of_node(bass).unwrap();
    assert_eq!(app.rig_sources[slot], (false, false));
    assert_eq!(app.rig_device[slot], None);
    assert_eq!(engine_inputs_sources(&sent, bass), Some((false, false)));
    assert_eq!(engine_inputs_device(&sent, bass), None);
}

/// #322: a legacy `.ksalat-rig` without `midi_sources` still restores `clap_meta`
/// keyboard/hardware switches and patch name cleanly.
#[test]
fn a_legacy_rig_preset_without_midi_sources_loads_clap_meta_switches() {
    let rigs = [rig("Lead", surge(), "LEAD"), rig("Bass", surge(), "BASS")];
    let (mut app, _) = opened(&session_of(&rigs), &[(FM1_PORT, "24:0"), (U6_PORT, "32:0")]);
    app.matrix_toggle(unit(&app, "BASS"), MatrixRow::Keys, false);
    let bass_slot = app.voice_slot_of_node(node(&app, "BASS")).unwrap();
    app.patch_names[bass_slot] = Some("Wurli".into());

    let dir = app.rig_presets_dir.clone();
    let pkg = app.save_rig_preset_to_dir(&dir, 1, "Legacy Bass").unwrap();
    let manifest = pkg.join(crate::session::RIG_PRESET_FILE);
    let mut json: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&manifest).unwrap()).unwrap();
    json.as_object_mut().unwrap().remove("midi_sources");
    std::fs::write(&manifest, serde_json::to_vec_pretty(&json).unwrap()).unwrap();

    let (mut app, _) = opened(&session_of(&[rig("Lead", surge(), "LEAD")]), &[(FM1_PORT, "24:0"), (U6_PORT, "32:0")]);
    let (tx, mut drain) = crate::control::command_bus();
    app.bus = Some(Arc::new(Mutex::new(tx)));
    let rig = app.load_rig_preset_from_dir(&dir, "Legacy Bass", None).unwrap();
    let mut sent = Vec::new();
    drain.drain(|c| sent.push(c));
    let bass = app.units.iter().find(|u| u.rig as usize == rig && u.name == "BASS").unwrap().node_id;
    let slot = app.voice_slot_of_node(bass).unwrap();
    assert_eq!(app.rig_sources[slot], (false, true));
    assert_eq!(app.rig_device[slot], None);
    assert_eq!(app.patch_names[slot].as_deref(), Some("Wurli"));
    assert_eq!(engine_inputs_sources(&sent, bass), Some((false, true)));
}

/// #322: "Add song from session" carries each imported CLAP synth's own
/// `midi_sources` (bound MIDI device + switches) into the gig, across scan
/// orders, when unplugged, and without being clobbered by rig-level `adopt_rig_devices`.
#[test]
fn an_imported_song_keeps_each_clap_synths_own_midi_device() {
    let (mut app, _) = opened(&session_of(&[rig("Lead", surge(), "LEAD")]), &[(FM1_PORT, "24:0"), (U6_PORT, "32:0")]);
    app.matrix_toggle(unit(&app, "LEAD"), MatrixRow::Keys, false);
    app.matrix_toggle(unit(&app, "LEAD"), MatrixRow::HwDev(1), true);
    assert_eq!(synth_inputs(&app, "LEAD"), (false, true, Some(U6_PORT.into())));
    saved_and_loaded(&mut app, "hw-ports-322-synth-import");

    // 1. Different scan order: LEAD follows U6MIDI Pro to device 0.
    let (mut gig, _) = opened(&session_of(&[rig("Organ", organ(), "ORGAN")]), &[(U6_PORT, "28:0"), (FM1_PORT, "36:0")]);
    let (tx, mut drain) = crate::control::command_bus();
    gig.bus = Some(Arc::new(Mutex::new(tx)));
    gig.add_song_from_session_in(&DemoApp::sessions_dir(), "hw-ports-322-synth-import", None).unwrap();
    let mut sent = Vec::new();
    drain.drain(|c| sent.push(c));
    assert_eq!(synth_inputs(&gig, "LEAD"), (false, true, Some(U6_PORT.into())));
    assert_eq!(engine_inputs_sources(&sent, node(&gig, "LEAD")), Some((false, true)));
    assert_eq!(engine_inputs_device(&sent, node(&gig, "LEAD")), Some(0));

    // 2. Unplugged device: LEAD keeps an unplugged slot for U6MIDI Pro.
    let (mut gig, _) = opened(&session_of(&[rig("Organ", organ(), "ORGAN")]), &[(FM1_PORT, "24:0")]);
    let (tx, mut drain) = crate::control::command_bus();
    gig.bus = Some(Arc::new(Mutex::new(tx)));
    gig.add_song_from_session_in(&DemoApp::sessions_dir(), "hw-ports-322-synth-import", None).unwrap();
    let mut sent = Vec::new();
    drain.drain(|c| sent.push(c));
    let u6 = index_of(&gig, U6_PORT);
    assert_ne!(u6, 0);
    assert_eq!(gig.hw_live.get(u6 as usize), Some(&false));
    assert_eq!(synth_inputs(&gig, "LEAD"), (false, true, Some(U6_PORT.into())));
    assert_eq!(engine_inputs_device(&sent, node(&gig, "LEAD")), Some(u6));

    // 3. Rig-level device + per-synth keyboard=true override: post-apply_session
    // must not clobber keyboard=true with adopt_rig_devices().
    let (mut app, _) = opened(&session_of(&[rig("Lead", surge(), "LEAD")]), &[(FM1_PORT, "24:0"), (U6_PORT, "32:0")]);
    bind_rig(&mut app, 0, Some(1));
    app.matrix_toggle(unit(&app, "LEAD"), MatrixRow::Keys, true);
    assert_eq!(synth_inputs(&app, "LEAD"), (true, true, Some(U6_PORT.into())));
    saved_and_loaded(&mut app, "hw-ports-322-synth-override-import");

    let (mut gig, _) = opened(&session_of(&[rig("Organ", organ(), "ORGAN")]), &[(U6_PORT, "28:0"), (FM1_PORT, "36:0")]);
    let (tx, mut drain) = crate::control::command_bus();
    gig.bus = Some(Arc::new(Mutex::new(tx)));
    gig.add_song_from_session_in(&DemoApp::sessions_dir(), "hw-ports-322-synth-override-import", None).unwrap();
    let mut sent = Vec::new();
    drain.drain(|c| sent.push(c));
    assert_eq!(synth_inputs(&gig, "LEAD"), (true, true, Some(U6_PORT.into())));
    assert_eq!(engine_inputs_sources(&sent, node(&gig, "LEAD")), Some((true, true)));
    assert_eq!(engine_inputs_device(&sent, node(&gig, "LEAD")), Some(0));
}

#[test]
fn rack_input_and_wind_macros_follow_the_port_and_survive_preset_collisions() {
    use crate::macros::{Macro, MacroTarget};
    use crate::matrix::CcTarget::{Macro as Binding, PluginParam};
    use serde_json::json;
    const M2: &str = "MOTU M2:M2 MIDI 1";
    let ports = [(FM1_PORT, "12:0"), (U6_PORT, "16:0"), (M2, "20:0")];
    let mut session = session_of(&[rig("Nord", surge(), "NORD"), rig("Wind", surge(), "WIND")]);
    session.rig_devices = vec![Some(0), Some(1)];
    let (mut app, _) = opened(&session, &ports);
    let (tx, drain) = crate::control::command_bus();
    app.bus = Some(Arc::new(Mutex::new(tx)));
    let mut engine = crate::engine::GraphEngine::new(Graph::default(), drain, 48000.0, vec![]);
    let block = |e: &mut crate::engine::GraphEngine| e.render(&mut [0.0; 128], 2);
    let send = |app: &DemoApp, cmd| assert!(app.bus.as_ref().unwrap().lock().unwrap().send(cmd));
    app.apply_session(&session).unwrap();
    let wind = node(&app, "WIND");
    let nord = node(&app, "NORD");
    for (id, name, home, dev, cc, params) in [
        (1, "Breath", wind, 1, 11, vec![10, 11]),
        (2, "Bite", wind, 1, 1, vec![12]),
        (3, "Nord", nord, 0, 11, vec![50]),
    ] {
        app.macros.push(Macro { id, name: name.into(), home, value: 0.3, morph: false,
            targets: params.iter().map(|&p| MacroTarget::new(home, p, PluginParam)).collect() });
        app.set_cc_binding(SourceId::Hardware(dev), home, cc, Some(id), Binding);
    }
    app.publish_macros();
    let note = |d| Command::NoteOn { note: 60, velocity: 0.8, source: SourceId::Hardware(d), channel: 0 };
    send(&app, Command::TransportPlay);
    send(&app, note(1));
    block(&mut engine);
    assert!(engine.note_log.contains(&(wind, 60, true)));
    engine.note_log.clear();
    let result = app.exec_tool("route_midi", &json!({"action":"set_rack_input", "rig":1, "device":M2}));
    assert!(!result.starts_with("error"), "{result}");
    assert!(app.exec_tool("inspect", &json!({"what":"rigs"})).contains("M2"));
    assert_eq!(devices_into(&app, "WIND"), [M2]);
    send(&app, note(1));
    block(&mut engine);
    assert_eq!(engine.note_log, [(wind, 255, false)]);
    assert!(engine.transport_pub().playing);
    let check = |app: &DemoApp, e: &mut crate::engine::GraphEngine, d, other| {
        let w = node(app, "WIND");
        let n = node(app, "NORD");
        e.note_log.clear();
        e.cc_log.clear();
        e.cc_passthrough_log.clear();
        send(app, note(d));
        let source = SourceId::Hardware(d);
        for cc in [11, 1, 2, 34] { send(app, Command::Cc { source, channel: 0, cc, value: 127 }); }
        send(app, Command::PitchBend { source, channel: 0, value: 4095 });
        send(app, Command::Cc { source: SourceId::Hardware(other), channel: 0, cc: 11, value: 127 });
        block(e);
        assert!(e.note_log.contains(&(w, 60, true)), "{:?}", e.note_log);
        assert_eq!(e.cc_log, [(w, 10, 1.0), (w, 11, 1.0), (w, 12, 1.0), (n, 50, 1.0)]);
        assert_eq!(e.cc_passthrough_log, [(w, 2, 127), (w, 34, 127), (w, 127, 95)]);
    };
    check(&app, &mut engine, 2, 0);
    app.apply_cc_to_knobs(SourceId::Hardware(2), 0, 11, 127, false);
    app.apply_cc_to_knobs(SourceId::Hardware(2), 0, 1, 0, false);
    assert_eq!(app.macros.iter().map(|m| m.value).collect::<Vec<_>>(), [1.0, 0.0, 0.3]);
    let saved = saved_and_loaded(&mut app, "wind-rack-input");
    assert_eq!(saved.rig_devices, [Some(0), Some(2)]);
    let path = crate::session::RigPreset::package_path(&app.rig_presets_dir, "Wind macros").unwrap();
    app.macros.push(Macro { id: 4, name: "Shared".into(), home: wind, value: 0.5, morph: false,
        targets: vec![MacroTarget::new(wind, 10, PluginParam), MacroTarget::new(nord, 50, PluginParam)] });
    app.set_cc_binding(SourceId::Hardware(2), wind, 90, Some(4), Binding);
    app.capture_rig_preset(1, "Wind macros").unwrap().save(&path).unwrap();
    let preset = crate::session::RigPreset::load(&path).unwrap();
    assert_eq!(preset.session.macros.len(), 2);
    assert_eq!(preset.session.macros[0].value, 1.0);
    assert_eq!(preset.session.macros[1].value, 0.0);
    let mut invalid = preset.clone();
    invalid.session.macros[0].targets[0].node = u32::MAX;
    assert!(invalid.validate().is_err());
    let mut duplicate = preset.clone();
    duplicate.session.macros[1].id = duplicate.session.macros[0].id;
    assert!(duplicate.validate().is_err());
    assert_eq!(preset.midi_device, Some(2));
    list_midi_ports(&mut app, &[(M2, "32:0"), (FM1_PORT, "36:0"), (U6_PORT, "40:0")]);
    app.apply_session(&saved).unwrap();
    check(&app, &mut engine, 0, 1);
    let mut other = session_of(&[rig("Nord", surge(), "NORD")]);
    other.rig_devices = vec![Some(1)];
    app.apply_session(&other).unwrap();
    let n = node(&app, "NORD");
    app.macros.push(Macro { id: 1, home: n, name: "Nord".into(), morph: false, value: 0.0,
        targets: vec![MacroTarget::new(n, 50, PluginParam)] });
    app.set_cc_binding(SourceId::Hardware(1), n, 11, Some(1), Binding);
    for target in [None, Some(1)] {
        app.apply_rig_preset(&preset, target).unwrap();
        assert_eq!(app.macros.len(), 3);
        assert_eq!(devices_into(&app, "WIND"), [M2]);
        check(&app, &mut engine, 0, 1);
    }
    let mut legacy = preset;
    legacy.session.macros.clear();
    app.apply_rig_preset(&legacy, Some(1)).unwrap();
    assert_eq!(app.macros.len(), 1);
    assert!(cc_sources(&app, "WIND").is_empty());
}

#[test]
fn rack_input_preserves_layer_overrides_and_rejects_conflicts_atomically() {
    use crate::matrix::CcTarget;
    let mut lead = rig("Lead", surge(), "LEAD");
    let layer = lead.graph.add_node(surge(), name_bytes("LAYER"));
    assert!(lead.graph.connect_with_id(3, PortRef { node: 0, port: 0 }, PortRef { node: layer, port: 0 }, CPortKind::Midi));
    let mut s = session_of(&[lead]);
    s.rig_devices = vec![Some(0)];
    let (mut app, _) = opened(&s, &[(FM1_PORT, "12:0"), (U6_PORT, "16:0"), (PAD_PORT, "20:0")]);
    let lead = node(&app, "LEAD");
    app.set_voice_inputs(layer, (false, true), Some(2));
    let old = SourceId::Hardware(0);
    let new = SourceId::Hardware(1);
    app.rule_edits.insert((old, lead), RuleEdit { key_lo: 55, transpose: 7, ..Default::default() });
    app.set_cc_binding(old, lead, 11, Some(1), CcTarget::Knob);
    app.set_cc_binding(new, lead, 11, Some(2), CcTarget::Knob);
    let before = app.rule_edits.clone();
    assert!(app.set_rack_input(0, 1).is_err());
    assert!(app.rule_edits == before);
    assert_eq!(app.effective_rig_midi_device(0), Some(0));
    app.set_cc_binding(new, lead, 11, None, CcTarget::Knob);
    app.set_rack_input(0, 1).unwrap();
    assert_eq!(synth_inputs(&app, "LAYER"), (false, true, Some(PAD_PORT.into())));
    assert_eq!(synth_inputs(&app, "LEAD"), (false, true, Some(U6_PORT.into())));
    assert!(app.rule_edits[&(new, lead)] == before[&(old, lead)]);
    assert!(!app.rule_edits.contains_key(&(old, lead)));
    let (tx, _drain) = crate::control::command_bus();
    app.bus = Some(Arc::new(Mutex::new(tx)));
    while app.bus.as_ref().unwrap().lock().unwrap().send(Command::TransportStop) {}
    assert!(app.set_rack_input(0, 0).is_err());
    assert_eq!(app.effective_rig_midi_device(0), Some(1));
    assert_eq!(devices_into(&app, "LEAD"), [U6_PORT]);
}
