use super::*;
use crate::control::{merge_rigs, Rig, RigMeta};
use crate::host::sandbox::{model, spawn_sandboxed_clap, SANDBOX_TEST_PLUGIN_ID};
use crate::setlist::{Part, PartRig, SoundGroup};
use crate::ui::rig_switch_tests::list_midi_ports;
use std::os::unix::net::UnixDatagram;

fn encode_model_packet(generation: u32, key: u32, lines: &[([u16; 2], [u16; 2], u8, u8, u8)]) -> Vec<u8> {
    let count = lines.len().min(512);
    let mut bytes = Vec::with_capacity(12 + count * 12);
    bytes.extend_from_slice(&generation.to_ne_bytes());
    bytes.extend_from_slice(&key.to_ne_bytes());
    bytes.extend_from_slice(&(count as u32).to_ne_bytes());
    for &(from, to, ink, alpha, width) in lines.iter().take(count) {
        bytes.extend_from_slice(&from[0].to_ne_bytes());
        bytes.extend_from_slice(&from[1].to_ne_bytes());
        bytes.extend_from_slice(&to[0].to_ne_bytes());
        bytes.extend_from_slice(&to[1].to_ne_bytes());
        bytes.push(ink);
        bytes.push(alpha);
        bytes.push(width);
        bytes.push(0);
    }
    bytes
}

fn attach_model_worker(
    app: &mut DemoApp,
    slot_idx: usize,
    node: u32,
    select_model: bool,
) -> (crate::host::ClapVoice, UnixDatagram) {
    let (voice, mut worker) = spawn_sandboxed_clap(48000.0, SANDBOX_TEST_PLUGIN_ID, None).unwrap();
    let (mut client, peer) = model::fixture();
    client.select(select_model);
    worker.model = Some(client);
    assert_eq!(app._surge_main.len(), slot_idx, "attach_model_worker expects contiguous slot indices");
    app._surge_main.push(HostedClapMain::Sandbox(worker));
    app.clap_slot_map.push(Some(slot_idx));
    app.clap_voice_ids.push(voice.voice_id());
    app.surge_controllers.push(voice.controller());
    let key = app.base_graph.node(node).unwrap().kind.voice_plugin_key().unwrap();
    app.clap_plugin_ids.push(key);
    (voice, peer)
}

fn synth_rig(name: &str, unit_name: &str, midi_device: Option<u32>) -> Rig {
    let mut g = Graph::default();
    g.reserve(8, 8);
    let k = g.add_node(NodeKind::Keys, name_bytes("KEYS"));
    let s = g.add_node(NodeKind::Clap { plugin_id: crate::control::ClapId::new(SURGE) }, name_bytes(unit_name));
    let m = g.add_node(NodeKind::MasterOut, name_bytes("MASTER"));
    g.connect_with_id(1, PortRef { node: k, port: 0 }, PortRef { node: s, port: 0 }, crate::control::PortKind::Midi);
    g.connect_with_id(2, PortRef { node: s, port: 0 }, PortRef { node: m, port: 0 }, crate::control::PortKind::Audio);
    Rig::new(name, g, midi_device)
}

fn multi_rack_app(count: usize) -> DemoApp {
    let names = ["EWI Lead", "Balladflügel", "Vibes", "Stage Organ"];
    let rigs: Vec<Rig> = (0..count)
        .map(|i| synth_rig(names[i], &format!("INST {}", i + 1), Some(i as u32)))
        .collect();
    let mut app = DemoApp::new_with_sink(None);
    app.build_rack(&merge_rigs(&rigs), &[]);
    let ports: Vec<(&str, &str)> = [("EWI 5000", "24:0"), ("Yamaha N100", "28:0"), ("Nord Electro", "32:0"), ("Pedals", "36:0")]
        .into_iter()
        .take(count)
        .collect();
    list_midi_ports(&mut app, &ports);
    app.rig_snapshot.lock().unwrap().rigs =
        rigs.iter().map(|r| RigMeta { name: r.name.clone(), midi_device: r.midi_device }).collect();
    app.adopt_rig_devices();
    let song = &mut app.setlist.songs;
    song.clear();
    let part = Part::new("Verse", (0..count as u8).map(PartRig::new).collect());
    let mut s = crate::setlist::Song::new("Night Ferry", vec![part]);
    s.bpm = Some(92.0);
    s.stage_layout = StageLayout::Rack;
    song.push(s);
    app.select_setlist(0, 0).unwrap();
    app.set_show_mode(true);
    app
}

fn push_lines(lines: &mut Vec<([u16; 2], [u16; 2], u8, u8, u8)>, a: (f32, f32), b: (f32, f32), ink: u8, alpha: u8, width: u8) {
    let q = |v: f32| (v.clamp(0.0, 1.0) * 65535.0) as u16;
    lines.push(([q(a.0), q(a.1)], [q(b.0), q(b.1)], ink, alpha, width));
}

fn wind_wireframe() -> Vec<([u16; 2], [u16; 2], u8, u8, u8)> {
    let mut lines = Vec::new();
    // Stylized bore + tone holes + breath wave for wind/physical modeling.
    push_lines(&mut lines, (0.06, 0.42), (0.82, 0.34), 1, 210, 2);
    push_lines(&mut lines, (0.06, 0.58), (0.82, 0.66), 1, 210, 2);
    push_lines(&mut lines, (0.82, 0.34), (0.94, 0.16), 1, 230, 2);
    push_lines(&mut lines, (0.82, 0.66), (0.94, 0.84), 1, 230, 2);
    push_lines(&mut lines, (0.94, 0.16), (0.94, 0.84), 0, 160, 1);
    for i in 0..8 {
        let x = 0.14 + i as f32 * 0.08;
        push_lines(&mut lines, (x, 0.41), (x, 0.59), 0, 120, 1);
    }
    let steps = 40;
    for i in 0..steps {
        let t0 = i as f32 / steps as f32;
        let t1 = (i + 1) as f32 / steps as f32;
        let y = |t: f32| 0.50 + (t * std::f32::consts::TAU * 3.0).sin() * (0.06 + 0.14 * t);
        push_lines(&mut lines, (0.08 + t0 * 0.82, y(t0)), (0.08 + t1 * 0.82, y(t1)), 2, 235, 2);
    }
    push_lines(&mut lines, (0.06, 0.50), (0.14, 0.50), 4, 240, 3);
    lines
}

fn piano_wireframe() -> Vec<([u16; 2], [u16; 2], u8, u8, u8)> {
    let mut lines = Vec::new();
    // Soundboard frame + bridge + moving strings + hammer strike.
    push_lines(&mut lines, (0.04, 0.16), (0.96, 0.16), 1, 200, 2);
    push_lines(&mut lines, (0.04, 0.84), (0.96, 0.84), 1, 200, 2);
    push_lines(&mut lines, (0.04, 0.16), (0.04, 0.84), 0, 180, 1);
    push_lines(&mut lines, (0.96, 0.16), (0.96, 0.84), 0, 180, 1);
    push_lines(&mut lines, (0.28, 0.18), (0.76, 0.80), 5, 220, 2);
    let steps = 36;
    for s in 0..3 {
        let base = 0.34 + s as f32 * 0.16;
        let amp = 0.09 - s as f32 * 0.018;
        for i in 0..steps {
            let t0 = i as f32 / steps as f32;
            let t1 = (i + 1) as f32 / steps as f32;
            let y = |t: f32| base + (t * std::f32::consts::PI).sin() * (t * std::f32::consts::TAU * (1.5 + s as f32 * 0.5)).sin() * amp;
            push_lines(&mut lines, (0.06 + t0 * 0.88, y(t0)), (0.06 + t1 * 0.88, y(t1)), if s == 0 { 3 } else { 6 }, 220, 2);
        }
    }
    push_lines(&mut lines, (0.18, 0.78), (0.22, 0.44), 4, 240, 3);
    push_lines(&mut lines, (0.16, 0.44), (0.28, 0.44), 4, 240, 3);
    lines
}

fn vibes_wireframe() -> Vec<([u16; 2], [u16; 2], u8, u8, u8)> {
    let mut lines = Vec::new();
    // Bar + resonator tubes + bending mode wave.
    for i in 0..6 {
        let x0 = 0.08 + i as f32 * 0.14;
        let len = 0.72 - i as f32 * 0.06;
        push_lines(&mut lines, (x0, 0.16), (x0 + 0.10, 0.16), 1, 220, 2);
        push_lines(&mut lines, (x0, 0.22), (x0 + 0.10, 0.22), 1, 180, 1);
        push_lines(&mut lines, (x0 + 0.02, 0.24), (x0 + 0.02, 0.24 + len * 0.72), 0, 150, 1);
        push_lines(&mut lines, (x0 + 0.08, 0.24), (x0 + 0.08, 0.24 + len * 0.72), 0, 150, 1);
    }
    let steps = 32;
    for i in 0..steps {
        let t0 = i as f32 / steps as f32;
        let t1 = (i + 1) as f32 / steps as f32;
        let y = |t: f32| 0.56 + ((t - 0.5) * std::f32::consts::PI).cos() * 0.16 * (t * std::f32::consts::TAU * 2.0).sin();
        push_lines(&mut lines, (0.08 + t0 * 0.84, y(t0)), (0.08 + t1 * 0.84, y(t1)), 2, 230, 2);
    }
    push_lines(&mut lines, (0.48, 0.84), (0.50, 0.28), 4, 240, 2);
    push_lines(&mut lines, (0.47, 0.26), (0.53, 0.26), 4, 240, 3);
    lines
}

fn spawn_wireframe_peer(peer: UnixDatagram, key: u32, lines: Vec<([u16; 2], [u16; 2], u8, u8, u8)>) {
    let _ = peer.set_nonblocking(false);
    std::thread::Builder::new()
        .name("ks-rack-shot-model".into())
        .spawn(move || {
            let mut buf = [0u8; 8];
            while let Ok(n) = peer.recv(&mut buf) {
                if n != 4 {
                    continue;
                }
                let generation = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]);
                if generation == 0 {
                    continue;
                }
                let pkt = encode_model_packet(generation, key, &lines);
                if peer.send(&pkt).is_err() {
                    break;
                }
            }
        })
        .ok();
}

/// Self-contained Wayland screenshot fixture (`KS_RACK_SHOT=1`): 3 live
/// instruments (EWI 5000, Balladflügel / Yamaha N100, and Vibes & mallets) plus
/// an unselected EWI sound choice that stays hidden from the Rack view.
pub(super) fn shot_fixture() -> DemoApp {
    let rigs = vec![
        synth_rig("Velvet Subtone", "Breath soloists", Some(0)),
        synth_rig("Balladflügel", "Stage piano", Some(1)),
        synth_rig("Still Aluminium", "Vibes & mallets", Some(2)),
        synth_rig("Amber Lead", "Fusion lead", Some(0)),
    ];
    let mut app = DemoApp::new_with_sink(None);
    app.build_rack(&merge_rigs(&rigs), &[]);
    list_midi_ports(&mut app, &[("EWI 5000", "24:0"), ("Yamaha N100", "28:0"), ("Nord Electro", "32:0")]);
    app.rig_snapshot.lock().unwrap().rigs =
        rigs.iter().map(|r| RigMeta { name: r.name.clone(), midi_device: r.midi_device }).collect();
    app.adopt_rig_devices();

    app.setlist.songs.clear();
    let part_a = Part::new("Verse", vec![PartRig::new(0), PartRig::new(1), PartRig::new(2)]);
    let part_b = Part::new("Chorus", vec![PartRig::new(1), PartRig::new(2)]);
    let mut song = crate::setlist::Song::new("Night Ferry", vec![part_a, part_b]);
    song.bpm = Some(92.0);
    song.stage_layout = StageLayout::Rack;
    song.sound_variants = vec![SoundGroup { instrument: "EWI 5000".into(), rigs: vec![0, 3], selected: 0 }];
    app.setlist.songs.push(song);
    app.setlist.songs.push(crate::setlist::Song::new("The Long Way Home", vec![Part::new("Intro", vec![PartRig::new(1)])]));
    app.select_setlist(0, 0).unwrap();

    // Populate live plugin subtitles and realistic wireframe model workers.
    app._surge_main.clear();
    app.clap_slot_map.clear();
    app.clap_voice_ids.clear();
    app.surge_controllers.clear();
    app.clap_plugin_ids.clear();
    let node_ids: Vec<u32> = app.units.iter().filter(|u| matches!(u.node_kind, UnitKind::Clap)).map(|u| u.node_id).collect();
    let specs = [
        (0usize, true, 64u32, wind_wireframe()),
        (1usize, true, 60u32, piano_wireframe()),
        (2usize, true, 67u32, vibes_wireframe()),
        (3usize, false, 69u32, wind_wireframe()),
    ];
    for (slot, select, key, lines) in specs {
        let (voice, peer) = attach_model_worker(&mut app, slot, node_ids[slot], select);
        std::mem::forget(voice);
        spawn_wireframe_peer(peer, key, lines);
    }
    app.patch_names = vec![
        Some("Velvet Subtone".into()),
        Some("Balladflügel".into()),
        Some("Still Aluminium".into()),
        Some("Amber Lead".into()),
    ];

    app.rig_levels = vec![0.78, 0.64, 0.52, 0.0];
    app.out_level = Some(Arc::new(std::sync::atomic::AtomicU32::new(0.45f32.to_bits())));
    app.set_show_mode(true);
    app
}

#[test]
fn show_rack_shows_only_selected_instruments_and_follows_sound_and_part_switches() {
    let mut app = super::sounds::duo(StageLayout::Rack);
    let ctx = egui::Context::default();
    settle(&mut app, &ctx, WIDE);

    // Part 0 initially selects rig 0 ("Silk Pulse") and rig 1 ("Dream Keys").
    let texts = frame(&mut app, &ctx, WIDE, vec![]);
    let has = |want: &str| texts.iter().any(|(t, _)| t.contains(want));
    assert!(has("Stage Organ"), "{texts:?}");
    assert!(has("Stage Piano"), "{texts:?}");
    assert!(has("Silk Pulse"), "{texts:?}");
    assert!(has("Dream Keys"), "{texts:?}");
    assert!(!has("Amber Lead") || {
        // "Amber Lead" appears on the sound-selector button, never as a Rack card ribbon.
        texts.iter().filter(|(t, _)| t.contains("Stage Organ  ·  Amber Lead")).count() == 0
    });
    assert_eq!(app.show_rack_cards_for_test().len(), 2);

    // Clicking "Amber Lead" swaps the organ card to rig 2.
    let btn = texts.iter().find(|(t, _)| t == "Amber Lead").unwrap().1;
    click(&mut app, &ctx, WIDE, btn.center(), egui::PointerButton::Primary);
    let live_rigs: Vec<u8> = app.show_rack_cards_for_test().iter().map(|&u| app.units[u].rig).collect();
    assert_eq!(live_rigs.len(), 2);
    assert!(live_rigs.contains(&1) && live_rigs.contains(&2), "{live_rigs:?}");

    // Empty-rigs part renders the clean empty-state card.
    app.setlist.songs[0].parts.push(Part::new("Break", vec![]));
    app.select_setlist(0, 2).unwrap();
    let texts = frame(&mut app, &ctx, WIDE, vec![]);
    assert!(texts.iter().any(|(t, _)| t == "No active instruments in this part"), "{texts:?}");
}

#[test]
fn show_rack_switches_between_frequency_and_model_wireframe_while_staying_locked() {
    let mut app = gig();
    let ctx = egui::Context::default();
    app.setlist.songs[0].stage_layout = StageLayout::Rack;
    app.set_show_mode(true);
    settle(&mut app, &ctx, WIDE);

    let clap_units: Vec<(usize, u32)> = app
        .units
        .iter()
        .enumerate()
        .filter(|(_, u)| matches!(u.node_kind, UnitKind::Clap))
        .map(|(i, u)| (i, u.node_id))
        .collect();
    app._surge_main.clear();
    app.clap_slot_map.clear();
    app.clap_voice_ids.clear();
    app.surge_controllers.clear();
    app.clap_plugin_ids.clear();
    let (_voice, peer) = attach_model_worker(&mut app, 0, clap_units[0].1, false);
    let (_voice2, _peer2) = attach_model_worker(&mut app, 1, clap_units[1].1, false);

    // Feed audio activity so `sample_instruments` updates the Frequency history.
    app.cables[1].level = 0.65;
    app.cables[1].peak_lin = 0.65;
    app.sample_instruments(0.05);
    assert!(app.units[clap_units[0].0].signal.level > 0.5, "signal sampling runs in Show Rack");

    let before = protected(&mut app);
    settle(&mut app, &ctx, WIDE);
    let texts = frame(&mut app, &ctx, WIDE, vec![]);
    let model_tab = texts.iter().find(|(t, _)| t == "Model").expect("Model tab visible in Show Rack").1;
    click(&mut app, &ctx, WIDE, model_tab.center(), egui::PointerButton::Primary);
    assert!(app.model_tabs(clap_units[0].0).unwrap().1, "clicked Model tab selects wireframe mode");

    // One frame paints the newly selected Model view and sends a pull request.
    frame(&mut app, &ctx, WIDE, vec![]);
    let mut req = [0u8; 4];
    let n = peer.recv(&mut req).expect("expected pull request from Model display");
    assert_eq!(n, 4);
    let gen = u32::from_ne_bytes(req);
    assert!(gen >= 1);
    let pkt = encode_model_packet(gen, 60, &piano_wireframe());
    peer.send(&pkt).unwrap();

    // First frame drains the reply in `frame_end`; second frame paints it.
    frame(&mut app, &ctx, WIDE, vec![]);
    let mut raw = egui::RawInput::default();
    raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, WIDE));
    raw.focused = true;
    eframe::App::raw_input_hook(&mut app, &ctx, &mut raw);
    let mut out = ctx.run_ui(raw, |ui| app.frame_ui(ui));
    out.textures_delta.clear();
    fn count_model_lines(shape: &Shape, n: &mut usize) {
        match shape {
            Shape::LineSegment { stroke, .. } => {
                let [r, g, b, a] = stroke.color.to_srgba_unmultiplied();
                if a > 0 && theme::MODEL_INK.iter().any(|c| {
                    c.r().abs_diff(r) <= 3 && c.g().abs_diff(g) <= 3 && c.b().abs_diff(b) <= 3
                }) {
                    *n += 1;
                }
            }
            Shape::Vec(v) => v.iter().for_each(|s| count_model_lines(s, n)),
            _ => {}
        }
    }
    let mut model_lines = 0;
    out.shapes.iter().for_each(|cs| count_model_lines(&cs.shape, &mut model_lines));
    assert!(model_lines > 20, "expected wireframe model segments to paint, got {model_lines}");
    // On a narrower, taller card with room beneath the wireframe, the note label paints too.
    let portrait = Vec2::new(560.0, 950.0);
    settle(&mut app, &ctx, portrait);
    if let Ok(n) = peer.recv(&mut req) {
        if n == 4 {
            let gen = u32::from_ne_bytes(req).max(1);
            let _ = peer.send(&encode_model_packet(gen, 60, &piano_wireframe()));
        }
    }
    frame(&mut app, &ctx, portrait, vec![]);
    let tall_texts = frame(&mut app, &ctx, portrait, vec![]);
    assert!(tall_texts.iter().any(|(t, _)| t == "C4"), "model note label paints on tall card: {tall_texts:?}");
    settle(&mut app, &ctx, WIDE);

    // Clicking across the unit face/knobs leaves the session untouched.
    let face = app.unit_rects[clap_units[0].0];
    click(&mut app, &ctx, WIDE, face.center_bottom() - Vec2::new(40.0, 28.0), egui::PointerButton::Primary);
    assert_eq!(protected(&mut app), before);

    // Exiting Show mode clears unit_rects so the normal rack re-lays out.
    app.set_show_mode(false);
    assert!(!app.unit_rects[clap_units[0].0].is_positive());
    frame(&mut app, &ctx, WIDE, vec![]);
    assert!(app.unit_rects.iter().any(|r| r.is_positive()));
}

#[test]
fn show_rack_fits_multiple_instruments_across_sizes_without_clipping_or_overlap() {
    let ctx = egui::Context::default();
    let sizes = [
        Vec2::new(1600.0, 1000.0),
        WIDE,
        TALL,
        Vec2::new(812.0, 540.0),
        Vec2::new(760.0, 520.0),
    ];
    for count in 1..=4 {
        let mut app = multi_rack_app(count);
        for size in sizes {
            settle(&mut app, &ctx, size);
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, size));
            raw.focused = true;
            eframe::App::raw_input_hook(&mut app, &ctx, &mut raw);
            let mut out = ctx.run_ui(raw, |ui| app.frame_ui(ui));
            out.textures_delta.clear();
            fn walk_visible(shape: &Shape, clip: Rect, out: &mut Vec<(String, Rect)>) {
                match shape {
                    Shape::Text(t) => {
                        let vis = clip.intersect(t.visual_bounding_rect());
                        if vis.width() > 0.5 && vis.height() > 0.5 && !t.galley.text().trim().is_empty() {
                            out.push((t.galley.text().to_owned(), vis));
                        }
                    }
                    Shape::Vec(v) => v.iter().for_each(|s| walk_visible(s, clip, out)),
                    _ => {}
                }
            }
            let mut inked = Vec::new();
            for cs in &out.shapes {
                walk_visible(&cs.shape, cs.clip_rect, &mut inked);
            }
            let window = Rect::from_min_size(Pos2::ZERO, size);
            for (i, (a, ra)) in inked.iter().enumerate() {
                assert!(window.expand(1.0).contains_rect(*ra), "count={count} size={size:?}: '{a}' {ra:?} clipped");
                for (b, rb) in &inked[i + 1..] {
                    let letters = a.chars().count() == 1 && b.chars().count() == 1;
                    assert!(
                        letters || !ra.shrink(1.5).intersects(rb.shrink(1.5)),
                        "count={count} size={size:?}: '{a}' {ra:?} overlaps '{b}' {rb:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn r_toggles_rack_with_notes_without_notes_and_in_free_play() {
    let ctx = egui::Context::default();

    // 1. With notes.
    let mut app = gig();
    app.setlist.songs[0].notes = "[Am]Chord".into();
    app.set_show_mode(true);
    settle(&mut app, &ctx, WIDE);
    assert_eq!(app.stage_layout(), StageLayout::Split);
    tap(&mut app, &ctx, Key::R, Modifiers::NONE);
    assert_eq!(app.stage_layout(), StageLayout::Rack);
    let texts = frame(&mut app, &ctx, WIDE, vec![]);
    assert!(texts.iter().any(|(t, _)| t == "SURGE XT"), "{texts:?}");
    tap(&mut app, &ctx, Key::R, Modifiers::NONE);
    assert_eq!(app.stage_layout(), StageLayout::Split);

    // 2. Without notes.
    app.setlist.songs[0].notes.clear();
    tap(&mut app, &ctx, Key::R, Modifiers::NONE);
    assert_eq!(app.stage_layout(), StageLayout::Rack);
    tap(&mut app, &ctx, Key::R, Modifiers::NONE);
    assert_eq!(app.stage_layout(), StageLayout::Split);

    // 3. Free play (empty setlist).
    let mut free = gig();
    free.setlist.songs.clear();
    free.setlist.active = None;
    free.set_show_mode(true);
    settle(&mut free, &ctx, WIDE);
    tap(&mut free, &ctx, Key::R, Modifiers::NONE);
    assert_eq!(free.stage_layout(), StageLayout::Rack);
    let texts = frame(&mut free, &ctx, WIDE, vec![]);
    assert!(texts.iter().any(|(t, _)| t == "SURGE XT"), "{texts:?}");
    tap(&mut free, &ctx, Key::R, Modifiers::NONE);
    assert_eq!(free.stage_layout(), StageLayout::Split);
}
