use super::*;
use crate::setlist::{Part, PartRig, SoundGroup};
use crate::ui::rig_switch_tests::list_midi_ports;
use serde_json::json;

pub(super) fn duo(layout: StageLayout) -> DemoApp {
    keyboards(layout, &["Dream Keys", "Pocket Rhodes", "Poly Brass"])
}

fn keyboards(layout: StageLayout, piano: &[&str]) -> DemoApp {
    let mut app = super::timed::timed(layout);
    app.set_show_mode(false);
    let (graphs, _) = crate::control::split_rigs(&app.base_graph);
    let names = ["Silk Pulse", piano[0], "Amber Lead"].into_iter().chain(piano[1..].iter().copied());
    let racks: Vec<_> = names
        .enumerate()
        .map(|(i, name)| crate::control::Rig::new(name, graphs[0].clone(), Some(if matches!(i, 0 | 2) { 0 } else { 1 })))
        .collect();
    app.build_rack(&crate::control::merge_rigs(&racks), &[]);
    list_midi_ports(&mut app, &[("Stage Organ", "24:0"), ("Stage Piano", "28:0")]);
    app.rig_snapshot.lock().unwrap().rigs =
        racks.iter().map(|rig| crate::control::RigMeta { name: rig.name.clone(), midi_device: rig.midi_device }).collect();
    app.adopt_rig_devices();
    let song = &mut app.setlist.songs[0];
    let part = |name| Part::new(name, vec![PartRig::new(0), PartRig::new(1)]);
    song.parts = vec![part("Intro"), part("Verse")];
    song.sound_variants = vec![
        SoundGroup { instrument: "Stage Organ".into(), rigs: vec![0, 2], selected: 0 },
        SoundGroup {
            instrument: "Stage Piano".into(),
            rigs: (1..racks.len() as u8).filter(|&r| r != 2).collect(),
            selected: 1,
        },
    ];
    app.select_setlist(0, 0).unwrap();
    app.set_show_mode(true);
    app
}

fn live(app: &DemoApp) -> Vec<usize> {
    app.rig_zones.iter().enumerate().filter(|(_, z)| z.live).map(|(i, _)| i).collect()
}

fn press(app: &mut DemoApp, ctx: &egui::Context, size: Vec2, label: &str) {
    let texts = frame(app, ctx, size, vec![]);
    let rect = texts.iter().find(|(t, _)| t == label).unwrap_or_else(|| panic!("missing {label}: {texts:?}")).1;
    assert!(Rect::from_min_size(Pos2::ZERO, size).contains(rect.center()), "{label} at {rect:?}, {size:?}");
    click(app, ctx, size, rect.center(), egui::PointerButton::Primary);
}

#[test]
fn sound_buttons_keep_the_chart_other_input_and_player_stable_in_every_layout() {
    for layout in [StageLayout::Musician, StageLayout::Split, StageLayout::Rack, StageLayout::Controls] {
        let mut app = duo(layout);
        let ctx = egui::Context::default();
        for size in [WIDE, TALL, Vec2::new(812.0, 540.0), Vec2::new(1600.0, 1000.0)] {
            settle(&mut app, &ctx, size);
            let player = app.player;
            let request = app.player_request.clone();
            let active = app.setlist.active;
            let before = app.capture_session("Before").unwrap();
            let shown = app.active_rig;
            let mix = app.rig_mix;
            assert_eq!(live(&app), [0, 1]);
            press(&mut app, &ctx, size, "Amber Lead");
            assert_eq!(live(&app), [1, 2], "{size:?} {layout:?}");
            press(&mut app, &ctx, size, "Pocket Rhodes");
            assert_eq!(live(&app), [2, 3]);
            press(&mut app, &ctx, size, "Poly Brass");
            assert_eq!(live(&app), [2, 4]);
            assert_eq!(app.active_rig, shown);
            assert_eq!(app.rig_mix, mix);
            assert_eq!(app.setlist.active, active);
            assert_eq!(app.player, player);
            assert_eq!(app.player_request, request);
            if matches!(layout, StageLayout::Musician | StageLayout::Split) {
                let texts = frame(&mut app, &ctx, size, vec![]);
                assert!(texts.iter().any(|(t, _)| t == "Following"));
                assert!(texts.iter().any(|(t, _)| t.starts_with("Bar 2 / 16")));
            }
            let mut changed = app.capture_session("After").unwrap();
            changed.setlist.songs[0].sound_variants.clone_from(&before.setlist.songs[0].sound_variants);
            assert!(before.same_content(&changed), "only sound selection should be saved");
            press(&mut app, &ctx, size, "Dream Keys");
            press(&mut app, &ctx, size, "Silk Pulse");
        }
    }
}

#[test]
fn sound_buttons_shorten_only_a_shared_prefix_and_meters_keep_the_rack_name() {
    let mut app = duo(StageLayout::Musician);
    {
        let mut snapshot = app.rig_snapshot.lock().unwrap();
        for (r, name) in
            ["Upper - Silk Pulse", "Stage - Dream Keys", "Other - Amber Lead", "Stage - Pocket Rhodes", "Stage - Poly Brass"]
                .into_iter()
                .enumerate()
        {
            snapshot.rigs[r].name = name.into();
        }
    }
    let ctx = egui::Context::default();
    let size = Vec2::new(1600.0, 1000.0);
    settle(&mut app, &ctx, size);
    press(&mut app, &ctx, size, "Pocket Rhodes");
    let texts = frame(&mut app, &ctx, size, vec![]);
    for label in
        ["Upper - Silk Pulse", "Other - Amber Lead", "Dream Keys", "Pocket Rhodes", "Poly Brass", "Stage - Pocket Rhodes"]
    {
        assert!(texts.iter().any(|(t, _)| t == label), "missing {label}");
    }
    assert_eq!(live(&app), [0, 3]);
}

#[test]
fn musician_view_fits_the_whole_playing_chord_with_sounds_and_transport() {
    let mut app = keyboards(StageLayout::Musician, &["Dream Keys", "Pocket Rhodes", "Poly Brass", "Night Bell"]);
    app.player.ab = Some((1.125, 4.125));
    for meter in [None, Some(crate::transport::TimeSig::FOUR_FOUR)] {
        app.setlist.songs[0].time_sig = meter;
        check_playing_chord_fits(&mut app);
    }
}

fn check_playing_chord_fits(app: &mut DemoApp) {
    let ctx = egui::Context::default();
    for size in [
        Vec2::new(800.0, 480.0), Vec2::new(760.0, 520.0), Vec2::new(812.0, 540.0),
        Vec2::new(1024.0, 600.0), Vec2::new(1600.0, 1000.0)
    ] {
        settle(app, &ctx, size);
        for index in [1, 26, 43, 79] {
            app.player.pos = index as f64 + 0.125;
            app.player.ab = Some((app.player.pos, app.player.pos + 3.0));
            let mut raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)), focused: true, ..Default::default()
            };
            eframe::App::raw_input_hook(app, &ctx, &mut raw);
            let mut out = ctx.run_ui(raw, |ui| app.frame_ui(ui));
            out.textures_delta.clear();
            let (mark, clip) = out.shapes.iter().find_map(|s| match &s.shape {
                Shape::Rect(r) if r.fill == theme::ACCENT && r.rect.height() > 10.0 && r.rect.width() > 10.0 =>
                    Some((r.rect, s.clip_rect)),
                _ => None,
            }).expect("active chord");
            assert!(clip.expand(0.5).contains_rect(mark.expand(4.0)),
                "clipped A/B outline at chord {index} at {size:?}: {mark:?} / {clip:?}");
            assert!(mark.height() > 22.0);
        }
    }
}

#[test]
fn sound_strip_leaves_the_countdown_and_location_readable_on_short_displays() {
    let mut app = keyboards(
        StageLayout::Split,
        &["Piano - Dream Keys", "Piano - Pocket Rhodes", "Piano - Poly Brass", "Piano - Night Bell"],
    );
    app.select_song_sound(0, "Stage Piano", 3).unwrap();
    let ctx = egui::Context::default();
    for size in [Vec2::new(812.0, 540.0), Vec2::new(1600.0, 1000.0)] {
        settle(&mut app, &ctx, size);
        let mut raw =
            egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)), focused: true, ..Default::default() };
        eframe::App::raw_input_hook(&mut app, &ctx, &mut raw);
        let mut out = ctx.run_ui(raw, |ui| app.frame_ui(ui));
        out.textures_delta.clear();
        let visible = |prefix: &str| {
            out.shapes.iter().any(|s| {
                matches!(&s.shape, Shape::Text(t) if t.galley.text().starts_with(prefix) && !t.galley.elided
                && s.clip_rect.contains_rect(t.visual_bounding_rect()))
            })
        };
        for prefix in ["Next chord", "Bar 2 / 16", "Next section", "Pocket Rhodes", "Night Bell"] {
            assert!(visible(prefix), "missing or truncated {prefix} at {size:?}");
        }
        if size.x > 1000.0 {
            assert!(visible("Piano - Pocket Rhodes"), "full name in the meter");
        } else {
            assert!(visible("Bar 2 · Beat 1"), "bar and beat must both fit in the compact header");
        }
    }
}

#[test]
fn all_eight_sound_pairs_work_while_reading_ahead_without_moving_the_chart() {
    let mut app = keyboards(StageLayout::Musician, &["Dream Keys", "Pocket Rhodes", "Poly Brass", "Night Bell"]);
    let (bus, mut drain) = crate::control::command_bus();
    app.bus = Some(Arc::new(Mutex::new(bus)));
    app.player.ab = Some((1.125, 4.125));
    app.player.loop_on = true;
    let ctx = egui::Context::default();
    let size = Vec2::new(812.0, 540.0);
    settle(&mut app, &ctx, size);
    press(&mut app, &ctx, size, "Jumps off");
    drain.drain(|_| {});
    press(&mut app, &ctx, size, "Following");
    let before = app.player;
    for (organ, a) in [("Silk Pulse", 0), ("Amber Lead", 2)] {
        press(&mut app, &ctx, size, organ);
        for (piano, b) in [("Dream Keys", 1), ("Pocket Rhodes", 3), ("Poly Brass", 4), ("Night Bell", 5)] {
            press(&mut app, &ctx, size, piano);
            let mut expected = [a, b];
            expected.sort();
            assert_eq!(live(&app), expected, "{organ} + {piano}");
            assert_eq!(app.player, before);
            assert!(app.show_mode.as_ref().unwrap().jumps_enabled);
            drain.drain(|cmd| assert!(!matches!(cmd, Command::PlayerTransport { .. } | Command::SeekPlayer { .. }
                | Command::SetPlayerEnable { .. } | Command::SetPlayerCfg { .. })));
            assert!(frame(&mut app, &ctx, size, vec![]).iter().any(|(t, _)| t == "Follow"));
        }
    }
    press(&mut app, &ctx, size, "Follow");
    assert!(frame(&mut app, &ctx, size, vec![]).iter().any(|(t, _)| t == "Following"));
    assert_eq!(live(&app), [2, 5]);
}

#[test]
fn sound_configuration_is_validated_before_the_song_or_live_gates_change() {
    let mut app = duo(StageLayout::Musician);
    let groups = app.setlist.songs[0].sound_variants.clone();
    let configure = |app: &mut DemoApp, sounds: &[SoundGroup]| {
        app.exec_tool(
            "manage_setlist",
            &json!({
                "action":"set_song", "song":0, "sound_variants":sounds
            }),
        )
    };
    let mut crossed = groups.clone();
    crossed[0].rigs[1] = 4;
    crossed[1].rigs[2] = 2;
    assert!(configure(&mut app, &crossed).starts_with("error"));
    assert_eq!(app.setlist.songs[0].sound_variants, groups);
    let mut valid = groups.clone();
    valid[0].selected = 2;
    valid[1].selected = 4;
    let reply = configure(&mut app, &valid);
    assert!(!reply.starts_with("error"), "{reply}");
    assert_eq!(live(&app), [2, 4]);
    app.select_setlist(0, 1).unwrap();
    assert!(live(&app).contains(&app.active_rig));
    assert!(!configure(&mut app, &[]).starts_with("error"));
    assert_eq!(live(&app), [0, 1]);
    assert!(app.setlist.songs[0].sound_variants.is_empty());
}

#[test]
fn sound_actions_send_only_a_gate_update_and_roll_back_on_a_full_queue() {
    let mut app = duo(StageLayout::Musician);
    app.rack_locked = true;
    let blocked = app.exec_tool("manage_setlist", &json!({"action":"set_song", "song":0, "sound_variants":[]}));
    assert!(blocked.contains("locked"), "only selecting preconfigured sounds is a live action");
    let (bus, mut drain) = crate::control::command_bus();
    app.bus = Some(Arc::new(Mutex::new(bus)));
    app.publish_show();
    drain.drain(|_| {});
    let select = |app: &mut DemoApp, rig| {
        app.exec_tool(
            "manage_setlist",
            &json!({
                "action":"select_sound", "song":0, "instrument":"Stage Piano", "rig":rig
            }),
        )
    };
    assert!(select(&mut app, 2).starts_with("error"));
    assert!(drain.pop().is_none());
    let chosen = select(&mut app, 3);
    assert_eq!(serde_json::from_str::<serde_json::Value>(&chosen).unwrap()["songs"][0]["sound_variants"][1]["selected"], 3);
    assert!(matches!(drain.pop(), Some(Command::SetShowSounds { .. })));
    assert!(drain.pop().is_none(), "must not send any part, MIDI, mix, load or transport commands");
    while app.bus.as_ref().unwrap().lock().unwrap().send(Command::SetPlayer { gain: 0.1 }) {}
    assert!(select(&mut app, 4).starts_with("error"));
    assert_eq!(app.setlist.songs[0].sound_variants[1].selected, 3);
    assert_eq!(live(&app), [0, 3]);
    let ctx = egui::Context::default();
    settle(&mut app, &ctx, WIDE);
    press(&mut app, &ctx, WIDE, "Poly Brass");
    let texts = frame(&mut app, &ctx, WIDE, vec![]);
    assert!(texts.iter().any(|(t, _)| t.contains("queue full")));
    assert_eq!(live(&app), [0, 3]);
    drain.drain(|_| {});
    app.select_setlist(0, 1).unwrap();
    assert_eq!(live(&app), [0, 3]);
    app.select_setlist(1, 0).unwrap();
    assert_eq!(live(&app), [1], "the other song has no sound choices");
    app.select_setlist(0, 0).unwrap();
    assert_eq!(live(&app), [0, 3]);
    app.rig_device[4] = Some(0);
    assert!(select(&mut app, 4).starts_with("error"));
    assert_eq!(live(&app), [0, 3]);
    app.rig_device[4] = None;
    assert!(select(&mut app, 4).starts_with("error"));
    app.select_song_sound(0, "Stage Organ", 2).unwrap();
    assert_eq!(live(&app), [2, 3], "a broken input must not block an independent keyboard");
}

#[test]
fn sound_editor_groups_only_matching_racks_and_round_trips_the_song_and_port_names() {
    let mut app = duo(StageLayout::Split);
    app.set_show_mode(false);
    app.stage_view = StageView::Setlist;
    app.setlist_edit_song = Some(0);
    app.setlist.songs[0].sound_variants.clear();
    let ctx = egui::Context::default();
    let size = Vec2::new(1600.0, 1000.0);
    settle(&mut app, &ctx, size);
    press(&mut app, &ctx, size, "Setup…");
    settle(&mut app, &ctx, size);
    press(&mut app, &ctx, size, "Sound choices · Set up");
    for _ in 0..15 {
        frame(&mut app, &ctx, size, vec![]);
    }
    press(&mut app, &ctx, size, "Use 2 sounds");
    press(&mut app, &ctx, size, "Use 3 sounds");
    assert_eq!(app.setlist.songs[0].sound_variants.len(), 2);
    press(&mut app, &ctx, size, "Amber Lead");
    assert_eq!(live(&app), [1, 2]);
    assert_eq!(app.setlist.songs[0].parts[0].rigs[0].rig, 0);
    let expected = app.setlist.songs[0].sound_variants.clone();
    let dir = std::env::temp_dir().join(format!("ks-sounds-{}", std::process::id()));
    let s = app.capture_session("Duo").unwrap();
    let pkg = crate::session::Session::package_path(&dir, "Duo").unwrap();
    s.save(&pkg).unwrap();
    let saved = crate::session::Session::load(&pkg).unwrap();
    assert_eq!(saved.setlist.songs[0].sound_variants, expected);
    assert_eq!(saved.rig_devices, [Some(0), Some(1), Some(0), Some(1), Some(1)]);
    assert!(serde_json::to_value(&saved.setlist.songs[1]).unwrap().get("sound_variants").is_none());
    let mut restored = DemoApp::new_with_sink(None);
    list_midi_ports(&mut restored, &[("Stage Piano", "33:0"), ("Stage Organ", "47:0")]);
    restored.apply_session(&saved).unwrap();
    assert_eq!(restored.sound_inputs(), [Some(1), Some(0), Some(1), Some(0), Some(0)]);
    assert_eq!(live(&restored), [1, 2]);
    restored.select_song_sound(0, "Stage Organ", 0).unwrap();
    assert_eq!(live(&restored), [0, 1]);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn show_pad_cycles_only_one_keyboard_and_absolute_cc_picks_up_the_active_macro() {
    use crate::show::{ShowAction, ShowMsg};
    let mut app = duo(StageLayout::Musician);
    let player = app.player_request.clone();
    let mut snapshot = crate::engine::GraphPub::default();
    snapshot.show_presses[ShowAction::Sound1 as usize] = 1;
    app.graph_pub = Some(Arc::new(Mutex::new(snapshot)));
    app.follow_show_presses();
    app.follow_show_presses();
    assert_eq!(live(&app), [1, 2]);
    assert_eq!(app.player_request, player);
    let home = app.units.iter().find(|u| u.rig == 2).unwrap().node_id;
    app.macros.push(crate::macros::Macro {
        id: 501, name: "Level".into(), home, value: 0.5, morph: false, targets: vec![],
    });
    app.setlist.learn(ShowAction::Group1A, Some(0), ShowMsg::Cc(22));
    let src = SourceId::Hardware(0);
    app.show_macro_cc(src, 0, 22, 6);
    assert_eq!(app.macros.last().unwrap().value, 0.5);
    app.show_macro_cc(src, 0, 22, 63);
    app.show_macro_cc(src, 0, 22, 112);
    assert_eq!(app.macros.last().unwrap().value, 112.0 / 127.0);
    let (tx, rx) = std::sync::mpsc::sync_channel(2);
    app.send_show_feedback();
    assert_eq!(app.show_feedback, [None; 4], "no frame consumed while output is disabled");
    assert!(rx.try_recv().is_err());
    app.show_output = Some(tx);
    app.send_show_feedback();
    app.send_show_feedback();
    assert_eq!(rx.try_recv().unwrap()[0].unwrap().bytes, [0xb0, 22, 112]);
    assert!(rx.try_recv().is_err());
    app.set_macro_value(501, 0.25);
    app.show_macro_cc(src, 0, 22, 113);
    assert_eq!(app.macros.last().unwrap().value, 0.25);
}

#[test]
#[ignore = "renders the isolated stage fixture for visual review"]
fn show_controller_shot() {
    let dir = std::path::PathBuf::from(std::env::var("KABELSALAT_SHOTS").unwrap());
    let mut app = duo(StageLayout::Musician);
    for (rig, name, value) in [(0, "Level", 0.72), (0, "Drive", 0.34), (1, "Level", 0.65), (1, "Tone", 0.48)] {
        let home = app.units.iter().find(|u| u.rig == rig).unwrap().node_id;
        app.macros.push(crate::macros::Macro {
            id: 501 + app.macros.len() as u32, name: name.into(), home, value, morph: false, targets: vec![],
        });
    }
    crate::ui::offline_shots::shot(&mut app, Vec2::new(1440.0, 900.0), &dir.join("show-controller.png"));
}

#[test]
fn show_navigation_opens_stage_and_the_macro_bar_changes_the_selected_rack() {
    let mut app = duo(StageLayout::Musician);
    app.set_show_mode(false);
    let ctx = egui::Context::default();
    let size = Vec2::new(1440.0, 900.0);
    settle(&mut app, &ctx, size);
    press(&mut app, &ctx, size, "Show");
    assert!(app.show_mode.is_some());
    let home = app.units.iter().find(|u| u.rig == 0).unwrap().node_id;
    app.macros.push(crate::macros::Macro {
        id: 501, name: "Level".into(), home, value: 0.25, morph: false, targets: vec![],
    });
    settle(&mut app, &ctx, size);
    press(&mut app, &ctx, size, "Level 25");
    assert!((app.macros.last().unwrap().value - 0.5).abs() < 0.02);
}

#[test]
fn auto_balance_protects_the_selected_lead_across_sound_changes() {
    let mut app = duo(StageLayout::Musician);
    let roles = |app: &DemoApp| match app.balance_plan().command() {
        Command::SetAutoBalance { enabled: true, groups, leads } => {
            assert_eq!(groups[0], groups[2]);
            assert_ne!(groups[0], groups[1]);
            leads
        }
        _ => panic!("expected active Auto Balance"),
    };
    assert_eq!(roles(&app), 0, "Amber Lead is inactive");
    app.select_song_sound(0, "Stage Organ", 2).unwrap();
    assert_eq!(roles(&app), 1 << 2);
    app.setlist.songs[0].sound_variants[0].instrument = "Organ · SOLO".into();
    app.select_song_sound(0, "Organ · SOLO", 0).unwrap();
    assert_eq!(roles(&app), 1, "the role follows the keyboard");
    app.setlist.songs[0].sound_variants[0].instrument = "Soloist".into();
    assert_eq!(roles(&app), 0, "only whole words mark a lead");
    let node = app.units.iter().find(|u| u.rig == 1 && app.is_instrument_unit(u)).unwrap().node_id;
    app.setlist.instruments_mut().push(crate::setlist::InstrumentLayout {
        sources: vec![node],
        name: "Lead keys".into(),
        ..Default::default()
    });
    assert_eq!(roles(&app), 1 << 1, "an instrument renamed in Rack");
}

#[test]
fn auto_balance_defaults_on_and_remembers_click_and_midi_by_song() {
    let mut app = duo(StageLayout::Musician);
    let ctx = egui::Context::default();
    let size = Vec2::new(1440.0, 900.0);
    settle(&mut app, &ctx, size);
    let mix = app.rig_mix;
    assert!(app.balance_on());
    press(&mut app, &ctx, size, "Auto Balance");
    assert!(!app.balance_on());
    let saved = serde_json::to_string(&app.setlist.songs[0]).unwrap();
    let loaded: crate::setlist::Song = serde_json::from_str(&saved).unwrap();
    assert!(loaded.manual_balance);
    app.select_setlist(1, 0).unwrap();
    assert!(app.balance_on());
    app.select_setlist(0, 0).unwrap();
    assert!(!app.balance_on());
    let mut g = crate::engine::GraphPub::default();
    g.show_presses[crate::show::ShowAction::AutoBalance as usize] = 1;
    app.graph_pub = Some(Arc::new(Mutex::new(g)));
    app.follow_show_presses();
    app.follow_show_presses();
    assert!(app.balance_on());
    assert_eq!(app.rig_mix, mix);
}

#[test]
#[ignore = "isolated Wayland fixture for scripts/shot.sh"]
fn auto_balance_stage_window() {
    use winit::platform::wayland::EventLoopBuilderExtWayland;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id("kabelsalat")
            .with_title("Kabelsalat stage fixture")
            .with_inner_size([1440.0, 900.0]),
        event_loop_builder: Some(Box::new(|builder| {
            builder.with_any_thread(true);
        })),
        ..Default::default()
    };
    eframe::run_native(
        "kabelsalat",
        options,
        Box::new(|cc| {
            cc.egui_ctx.set_visuals(theme::visuals());
            theme::install_spacing(&cc.egui_ctx);
            theme::install_fonts(&cc.egui_ctx);
            if std::env::var_os("KS_RACK_SHOT").is_some() {
                return Ok(Box::new(super::rack::shot_fixture()));
            }
            if std::env::var_os("KS_PRACTICE_SHOT").is_some() {
                let mut app = super::timed::timed(StageLayout::Musician);
                app.setlist.songs[0].backing = Some("Soundcheck.flac".into());
                app.player_request = Some((19, "Soundcheck.flac".into()));
                app.player.gain = 0.8;
                app.open_practice();
                return Ok(Box::new(app));
            }
            let mut app = duo(StageLayout::Musician);
            app.player.gain = 0.8;
            let levels = Arc::new(crate::engine::EdgeLevels::new());
            if std::env::var_os("KS_SWITCH_SHOT").is_some() {
                app=switch_fixture();
                app.setlist.songs[0].sound_switches=[(87,"Layer"),(85,"Echo")].map(|(cc,name)|Some(crate::sound_switch::Binding{port:"Stage Organ".into(),cc,channel:2,name:name.into(),amount:127,..Default::default()}));
                app.switches_sent=app.sound_switch_plan();
                levels.switches.store(13,std::sync::atomic::Ordering::Relaxed);
                app.set_show_mode(true);
            } else {
                app.select_song_sound(0, "Stage Organ", 2).unwrap();
                levels.set_test_trim(1, -1.2);
                levels.set_test_trim(crate::control::MAX_RIGS, -0.8);
            }
            app.edge_levels = Some(levels);
            Ok(Box::new(app))
        }),
    )
    .unwrap();
}

fn switch_fixture() -> DemoApp {
    use crate::macros::{Macro, MacroTarget};
    let mut app = duo(StageLayout::Musician);
    app.set_show_mode(false);
    app.stage_view = StageView::Settings;
    app.settings_page = SettingsPage::Show;
    for (rig, name) in [(0, "Layer"), (2, "Layer"), (0, "Echo")] {
        let home = app
            .units
            .iter()
            .find(|u| u.rig == rig && matches!(u.node_kind, UnitKind::Clap))
            .unwrap()
            .node_id;
        app.macros.push(Macro {
            id: 801 + app.macros.len() as u32,
            home,
            name: name.into(),
            morph: false,
            value: 0.15,
            targets: vec![MacroTarget::new(
                home,
                if name == "Echo" { 1 } else { 0 },
                crate::matrix::CcTarget::Knob,
            )],
        });
    }
    app
}

#[test]
fn sound_switch_learn_waits_for_a_clean_cycle_and_explicit_confirmation() {
    let mut app = switch_fixture();
    let ctx = egui::Context::default();
    let size = Vec2::new(1600.0, 1600.0);
    settle(&mut app, &ctx, size);
    let send =
        |app: &mut DemoApp, bytes: &[u8]| hw_midi_in(0, bytes, &app.hw_queues(), &app.hw_direct);
    for (i, (cc, name)) in [(87, "Layer"), (85, "Echo")].into_iter().enumerate() {
        let labels = frame(&mut app, &ctx, size, vec![]);
        let rect = labels
            .iter()
            .filter(|(t, _)| t == "Learn")
            .nth(i)
            .unwrap()
            .1;
        click(
            &mut app,
            &ctx,
            size,
            rect.center(),
            egui::PointerButton::Primary,
        );
        for msg in [
            [0xb2, 2, 127],
            [0xb2, 34, 127],
            [0xb2, 1, 127],
            [0x92, 64, 96],
            [0xe2, 0, 127],
            [0x82, 64, 0],
            [0xb2, cc, 127],
        ] {
            send(&mut app, &msg);
        }
        let labels = frame(&mut app, &ctx, size, vec![]);
        assert!(
            labels
                .iter()
                .any(|(t, _)| t.contains(&format!("Ch 3 · CC{cc}"))),
            "{labels:?}"
        );
        assert!(app.setlist.songs[0].sound_switches[i].is_none());
        send(&mut app, &[0xb2, cc, 0]);
        settle(&mut app, &ctx, size);
        press(&mut app, &ctx, size, name);
        assert!(app.setlist.songs[0].sound_switches[i].is_none());
        let count = if i == 0 { 2 } else { 1 };
        press(&mut app, &ctx, size, &format!("Assign to {count} macro(s)"));
        let saved = app.setlist.songs[0].sound_switches[i].as_ref().unwrap();
        assert_eq!(
            (saved.cc, saved.channel, saved.port.as_str()),
            (cc, 2, "Stage Organ")
        );
    }
    app.setlist.songs[0].sound_switches[1]
        .as_mut()
        .unwrap()
        .name = "Layer".into();
    assert!(app.sound_switch_plan().slots.iter().all(Option::is_none));
    app.setlist.songs[0].sound_switches[1]
        .as_mut()
        .unwrap()
        .name = "Echo".into();
    app.hw_direct.set_ignored_ccs(0, &[87]);
    assert!(app.sound_switch_plan().slots[0].is_none());
    app.hw_direct.set_ignored_ccs(0, &[]);
    let key = (SourceId::Hardware(0), 9999);
    let mut rule = RuleEdit::default();
    rule.set_cc(crate::matrix::CcMapping {
        cc: 85,
        param: 1,
        target: crate::matrix::CcTarget::Knob,
        scale: Default::default(),
    });
    app.rule_edits.insert(key, rule);
    assert!(app.sound_switch_plan().slots[1].is_none());
    app.rule_edits.get_mut(&key).unwrap().channel = Some(1);
    assert!(app.sound_switch_plan().slots[1].is_some());
    app.rule_edits.remove(&key);
    let encoded = serde_json::to_string(&app.setlist.songs[0]).unwrap();
    let saved: crate::setlist::Song = serde_json::from_str(&encoded).unwrap();
    assert_eq!(saved.sound_switches, app.setlist.songs[0].sound_switches);
    let plan = app.sound_switch_plan();
    assert_eq!(plan.slots[0].unwrap().targets.iter().flatten().count(), 2);
    app.setlist.learn(
        crate::show::ShowAction::NextSong,
        Some(0),
        crate::show::ShowMsg::Cc(87),
    );
    assert!(app.sound_switch_plan().slots[0].is_none());
    assert!(app.sound_switch_plan().slots[1].is_some());
    app.select_setlist(1, 0).unwrap();
    assert_eq!(app.sound_switch_plan(), Default::default());
}
