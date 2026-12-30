//! Exercise the real Show frame, including pointer hit testing, paging,
//! and a round trip through the audio command bus. No files or devices
//! are loaded by the UI.
use super::*;
use crate::engine::PlayerPub;
use crate::player::selftest::{sine_loop, Rig};
use crate::setlist::{ChartCue, ChartTimingInput};

mod rolling;
mod rhythm;

#[test]
fn space_plays_and_rewinds_the_song_without_a_click_even_on_rapid_presses() {
    for show in [false, true] {
        let ctx = egui::Context::default();
        let mut app = timed(StageLayout::Musician);
        app.set_show_mode(show);
        let mut r = Rig::new();
        let mut data = sine_loop();
        data.autoplay = false;
        data.id = 19;
        r.load(data);
        r.run(512, 127, |_, _, _| {});
        app.player = r.engine.player_pub();
        app.bus = Some(Arc::new(Mutex::new(std::mem::replace(&mut r.bus, crate::control::command_bus().0))));
        settle(&mut app, &ctx, WIDE);
        assert!(app.song_player().is_some(), "{:?} {:?}", app.player, app.player_request);
        let press = key(Key::Space, true, Modifiers::NONE);
        frame(&mut app, &ctx, WIDE, vec![press.clone()]);
        // A held keyboard key must not stop the song on OS autorepeat.
        let mut repeated = press;
        if let egui::Event::Key { repeat, .. } = &mut repeated { *repeat = true; }
        frame(&mut app, &ctx, WIDE, vec![repeated]);
        frame(&mut app, &ctx, WIDE, vec![key(Key::Space, false, Modifiers::NONE)]);
        let mut peak = 0.0f32;
        r.run(2400, 127, |p, _, _| {
            for sample in p { peak = peak.max(sample.abs()); }
        });
        assert!(peak > 0.1 && r.engine.player_pub().playing, "show={show}, peak={peak}, {:?}", r.engine.player_pub());
        assert!(!app.playing && !r.engine.transport().playing);
        // The last UI snapshot still says stopped. The engine owns the toggle.
        tap(&mut app, &ctx, Key::Space, Modifiers::NONE);
        r.run(128, 128, |p, _, _| assert!(p.iter().all(|v| *v == 0.0)));
        assert!(!r.engine.player_pub().playing && !r.engine.transport().playing);
        assert_eq!(r.engine.player_pub().pos, 0.0);
        app.player_request.as_mut().unwrap().0 += 1;
        tap(&mut app, &ctx, Key::Space, Modifiers::NONE);
        r.run(128, 128, |p, _, _| assert!(p.iter().all(|v| *v == 0.0)));
        assert!(!r.engine.player_pub().playing && !app.playing && !r.engine.transport().playing);
    }
}

#[test]
fn session_load_recalls_song_clock_over_session_defaults_without_starting_playback() {
    use crate::transport::TimeSig;
    let dir = std::env::temp_dir().join(format!("ksalat-song-clock-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut app = DemoApp::new_with_sink(None);
    app.sessions_dir_override = Some(dir.clone());
    let mut song = crate::setlist::Song::new("Live", vec![crate::setlist::Part::new("Intro", vec![])]);
    song.bpm = Some(138.0);
    let meter = TimeSig { num: 6, den: 8 };
    song.time_sig = Some(meter);
    app.setlist.songs.push(song);
    app.setlist.select(0, 0).unwrap();
    app.time_sig = TimeSig::FOUR_FOUR;
    app.save_session_as(&dir, "Live").unwrap();
    app.setlist.songs[0].bpm = None;
    app.setlist.songs[0].time_sig = None;
    app.save_session_as(&dir, "Free").unwrap();
    let mut r = Rig::new();
    let bus = std::mem::replace(&mut r.bus, crate::control::command_bus().0);
    app.bus = Some(Arc::new(Mutex::new(bus)));
    for (name, bpm, sig) in [("Live", 138.0, meter), ("Free", 96.0, TimeSig::FOUR_FOUR)] {
        app.set_bpm(96.0);
        let result = app.exec_tool("manage_session", &serde_json::json!({"action":"load","name":name}));
        assert!(result.starts_with("loaded"), "{result}");
        assert_eq!((app.bpm, app.time_sig), (bpm, sig));
        r.run(512, 127, |p, _, _| assert!(p.iter().all(|&x| x == 0.0)));
        let t = r.engine.transport();
        assert_eq!((t.bpm, t.sig), (f64::from(bpm), sig));
        assert!(!t.playing && !r.state().playing);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn session_load_prepares_portable_audio_silently_until_play_and_save_as_keeps_the_clock() {
    let dir = std::env::temp_dir().join(format!("ksalat-preload-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let wav = dir.join("backing.wav");
    let clip = crate::analysis::Clip { sample_rate: 48000, channels: 1, samples: vec![0.4; 48_000] };
    std::fs::write(&wav, clip.wav()).unwrap();
    let mut app = DemoApp::new_with_sink(None);
    app.sessions_dir_override = Some(dir.clone());
    let mut song = crate::setlist::Song::new("Live", vec![crate::setlist::Part::new("Intro", vec![])]);
    song.backing = Some(wav.display().to_string());
    song.notes = "[D][G]".into();
    song.chart_timing = ChartTimingInput::Tsv("seconds\tchord\n0\tD\n0.5\tG".into()).resolve(&song.notes).unwrap();
    app.setlist.songs.push(song);
    app.select_setlist(0, 0).unwrap();
    app.save_session_backings(&dir, "Live", true).unwrap();
    std::fs::remove_file(wav).unwrap();
    let mut r = Rig::new();
    let ctrl = crate::player::start(std::mem::replace(&mut r.load, rtrb::RingBuffer::new(1).0));
    r.engine.set_player_requests(ctrl.requests());
    app.player_ctrl = Some(ctrl);
    let loaded = app.exec_tool("manage_session", &serde_json::json!({"action":"load","name":"Live"}));
    assert!(loaded.starts_with("loaded"), "{loaded}");
    for _ in 0..500 {
        r.run(512, 127, |p, _, _| assert!(p.iter().all(|&x| x == 0.0)));
        app.player = r.state();
        if app.song_player().is_some() { break; }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let prepared = app.song_player().expect("prepared backing");
    assert!(!prepared.playing && !prepared.pending);
    assert_eq!(prepared.pos, 0.0);
    r.send(Command::PlayerTransport { file: prepared.file, action: crate::control::PlayerAction::Play });
    r.run(4800, 113, |p, _, _| assert!(p[0] > 0.3));
    app.player = r.state();
    app.save_session_as(&dir, "Tour").unwrap();
    assert_eq!(app.song_player().unwrap().file, prepared.file);
    assert!(app.player_request.as_ref().unwrap().1.ends_with("Tour.ksalat/audio/backing.flac"));
    app.follow_song_backing();
    r.run(4800, 113, |p, _, _| assert!(p[0] > 0.3));
    assert!((r.engine.player_pub().pos - 0.2).abs() < 0.0001);
    std::fs::remove_dir_all(dir).unwrap();
}

pub(super) fn timed(layout: StageLayout) -> DemoApp {
    let mut app = gig();
    let song = &mut app.setlist.songs[0];
    song.notes.clear();
    for i in 0..14 {
        let name = if i == 0 { "Intro".to_owned() } else { format!("B{i} · Reply") };
        song.notes.push_str(&format!("{{c: {name}}}\n"));
        for bar in 1..=4 {
            song.notes.push_str("| [Am] | [Am] | [G7] | [E] |\n");
            for (j, label) in ["Am", "Am", "G7", "E"].into_iter().enumerate() {
                let index = song.chart_timing.len();
                song.chart_timing.push(ChartCue {
                    seconds: index as f64 + 0.125, chord: label.into(),
                    bar: Some(16 * i + (bar - 1) * 4 + j as u32 + 1),
                    beat: Some(1), section: Some(name.clone()),
                });
            }
        }
    }
    song.stage_layout = layout;
    song.backing = Some("/synthetic/stage.wav".into());
    app.player_request = Some((19, "/synthetic/stage.wav".into()));
    app.player = PlayerPub {
        loaded: true, file: 19, playing: true, enabled: true, duration: 232.0, source_sample_rate: 44100,
        pos: 1.5, ..Default::default()
    };
    app.set_show_mode(true);
    app
}

fn click_player(app: &mut DemoApp, ctx: &egui::Context, size: Vec2, label: &str) {
    let labels = frame(app, ctx, size, vec![]);
    let rect = labels.iter().find(|(t, _)| t == label).unwrap_or_else(|| panic!("missing {label} at {size:?}: {labels:?}")).1;
    click(app, ctx, size, rect.center(), egui::PointerButton::Primary);
}

#[test]
fn backing_row_is_available_with_or_without_timing_in_every_stage_layout() {
    for layout in [StageLayout::Musician, StageLayout::Split, StageLayout::Performance, StageLayout::Controls] {
        let mut app = timed(layout);
        let ctx = egui::Context::default();
        for size in [WIDE, TALL, Vec2::new(810.0, 600.0), Vec2::new(600.0, 800.0)] {
            settle(&mut app, &ctx, size);
            let labels = frame(&mut app, &ctx, size, vec![]);
            let mut cells = Vec::new();
            for label in ["Pause", "Stop", "Restart", "Practice", "File loop", "0:01 / 3:52"] {
                let r = labels.iter().find(|(t, _)| t == label)
                    .unwrap_or_else(|| panic!("{size:?}/{layout:?} missing {label}: {labels:?}")).1;
                assert!(r.left() >= 0.0 && r.right() <= size.x, "{label} {r:?}");
                cells.push(r);
            }
            assert!(labels.iter().any(|(t, _)| t.contains("Vol ")));
            for (i, a) in cells.iter().enumerate() {
                assert!(cells[i+1..].iter().all(|b| !a.intersects(*b)), "{size:?}/{layout:?} {cells:?}");
            }
        }
        app.setlist.songs[0].chart_timing.clear();
        let labels = frame(&mut app, &ctx, WIDE, vec![]);
        assert!(labels.iter().any(|(t, _)| t == "Pause"));
        assert!(!labels.iter().any(|(t, _)| t.starts_with("Jumps") || t.starts_with("A/B")));
    }
}

#[test]
fn jump_permission_survives_part_changes_only_and_esc_cancels_loop_selection() {
    let mut app = timed(StageLayout::Musician);
    let ctx = egui::Context::default();
    let (bus, mut drain) = crate::control::command_bus();
    app.bus = Some(Arc::new(Mutex::new(bus)));
    settle(&mut app, &ctx, WIDE);
    click_player(&mut app, &ctx, WIDE, "Jumps off");
    app.select_setlist(0, 1).unwrap();
    settle(&mut app, &ctx, WIDE);
    assert!(app.show_mode.as_ref().unwrap().jumps_enabled);
    click_player(&mut app, &ctx, WIDE, "A/B loop");
    assert_eq!(app.show_mode.as_ref().unwrap().pick, Pick::A);
    tap(&mut app, &ctx, Key::Escape, Modifiers::NONE);
    assert_eq!(app.show_mode.as_ref().unwrap().pick, Pick::Idle);
    assert!(!app.show_mode.as_ref().unwrap().chart.detached);
    app.select_setlist(1, 0).unwrap();
    settle(&mut app, &ctx, WIDE);
    assert!(!app.show_mode.as_ref().unwrap().jumps_enabled);
    app.select_setlist(0, 0).unwrap();
    settle(&mut app, &ctx, WIDE);
    assert!(app.seek_chord(0, 19, 0).is_err());
    app.set_show_jumps(0, 19, true).unwrap();
    app.set_show_mode(false);
    app.set_show_mode(true);
    assert!(!app.show_mode.as_ref().unwrap().jumps_enabled);
    assert!(app.seek_chord(0, 19, 0).is_err());
    drain.drain(|c| assert!(!matches!(c, Command::SeekPlayer{..})));
}

#[test]
fn last_chord_can_repeat_through_the_final_rest_without_unlocking_jumps() {
    let mut app = timed(StageLayout::Musician);
    let song = &mut app.setlist.songs[0];
    song.notes = "[D] [Bm]".into();
    song.chart_timing = ChartTimingInput::Tsv(
        "seconds\tchord\trest\n0\tD\t\n1.125\tBm\t\n1.95\t\ttrue".into()
    ).resolve(&song.notes).unwrap();
    app.player.duration = 2.45;
    app.player.pos = 1.125;
    let ctx = egui::Context::default();
    let (bus, mut drain) = crate::control::command_bus();
    app.bus = Some(Arc::new(Mutex::new(bus)));
    settle(&mut app, &ctx, WIDE);
    let last = highlight(&mut app, &ctx, WIDE).unwrap().center();
    click_player(&mut app, &ctx, WIDE, "A/B loop");
    click(&mut app, &ctx, WIDE, last, egui::PointerButton::Primary);
    click_player(&mut app, &ctx, WIDE, "B at end");
    assert_eq!(app.show_mode.as_ref().unwrap().pick, Pick::Idle);
    assert!(!app.show_mode.as_ref().unwrap().jumps_enabled);
    let mut events = Vec::new();
    drain.drain(|c| if let Command::PlayerTransport { file, action: crate::control::PlayerAction::SetLoop { start, end } } = c {
        events.push((file, start, end));
    });
    assert_eq!(events, vec![(19, 1.125, 2.45)]);
}

#[test]
fn two_click_loop_takes_a_whole_bar_and_an_inside_chord_without_unlocking_jumps() {
    for layout in [StageLayout::Split, StageLayout::Musician] {
        let mut app = timed(layout);
        let song = &mut app.setlist.songs[0];
        song.notes = "{c: Verse}\n| [Am] | [G] @3 [F] |".into();
        song.chart_timing = ChartTimingInput::Tsv("seconds\tchord\tbar\tbeat\trest\n0.1\tAm\t1\t1\t\n0.3\t\t1\t4\ttrue\n0.5\tG\t2\t1\t\n0.75\tF\t2\t3\t".into()).resolve(&song.notes).unwrap();
        let mut engine = Rig::new();
        let mut data = sine_loop();
        data.id = 19;
        engine.load(data);
        engine.run(512, 127, |_,_,_|{});
        let bus = std::mem::replace(&mut engine.bus, crate::control::command_bus().0);
        app.bus = Some(Arc::new(Mutex::new(bus)));
        let ctx = egui::Context::default();
        app.player = engine.state();
        settle(&mut app, &ctx, WIDE);
        let before = protected(&mut app);
        app.player.pos = 0.1;
        let first = highlight(&mut app,&ctx,WIDE).unwrap();
        app.player.pos = 0.3;
        assert!(highlight(&mut app,&ctx,WIDE).is_none(), "an unprinted rest clears the highlight");
        app.player.pos = 0.75;
        let inside = highlight(&mut app,&ctx,WIDE).unwrap();
        let render = |app: &mut DemoApp, engine: &mut Rig| {
            engine.run(512, 127, |_,_,_|{});
            app.player = engine.state();
        };
        click_player(&mut app, &ctx, WIDE, "Pause");
        render(&mut app, &mut engine);
        assert!(app.player.paused);
        click_player(&mut app, &ctx, WIDE, "File loop");
        render(&mut app, &mut engine);
        assert!(app.player.loop_on);
        click_player(&mut app, &ctx, WIDE, "A/B loop");
        let blank = first.left_center() - Vec2::new(14.0,0.0);
        click(&mut app, &ctx, WIDE, blank, egui::PointerButton::Primary);
        assert_eq!(app.show_mode.as_ref().unwrap().pick, Pick::B { first:0 });
        click(&mut app, &ctx, WIDE, first.center(), egui::PointerButton::Primary);
        assert_eq!(app.show_mode.as_ref().unwrap().pick, Pick::B { first:0 }, "B must be later");
        let labels = frame(&mut app, &ctx, WIDE, vec![]);
        assert!(labels.iter().any(|(t, _)| t.contains("Choose A before B")));
        click(&mut app, &ctx, WIDE, inside.center(), egui::PointerButton::Primary);
        render(&mut app, &mut engine);
        assert_eq!(app.player.ab, Some((0.1, 0.75)), "{layout:?}");
        let labels = frame(&mut app, &ctx, WIDE, vec![]);
        assert!(labels.iter().any(|(t, _)| t.contains("0:00.100") && t.contains("0:00.750")));
        assert!(app.player.paused && (app.player.pos - 0.1).abs() < 1e-8);
        assert!(!app.show_mode.as_ref().unwrap().jumps_enabled);
        click_player(&mut app, &ctx, WIDE, "Resume");
        engine.run(31_200 + 4800, 137, |_,_,_|{});
        app.player = engine.engine.player_pub();
        assert!((app.player.pos - 0.2).abs() < 1e-8);
        click_player(&mut app, &ctx, WIDE, "A/B on");
        render(&mut app, &mut engine);
        assert!(app.player.ab.is_none() && app.player.loop_on);
        click_player(&mut app, &ctx, WIDE, "Stop");
        render(&mut app, &mut engine);
        assert!(!app.player.paused && !app.player.playing && app.player.pos == 0.0);
        click_player(&mut app, &ctx, WIDE, "Restart");
        render(&mut app, &mut engine);
        assert!(app.player.playing);
        assert_eq!(before, protected(&mut app));
    }
}

#[test]
fn attached_controls_require_current_identity_and_honor_the_show_lock() {
    use serde_json::json;
    let mut app = timed(StageLayout::Musician);
    let (bus, mut drain) = crate::control::command_bus();
    app.bus = Some(Arc::new(Mutex::new(bus)));
    app.set_rack_locked(true);
    let seek = json!({"action":"seek_chord","song":0,"file_id":19,"chord_index":1});
    let jumps = json!({"action":"set_jumps","song":0,"file_id":19,"on":true});
    assert!(app.exec_tool("manage_setlist", &seek).starts_with("error"));
    assert!(tool_action_changes_only_system("manage_setlist", &jumps));
    assert!(!tool_action_is_read_only("manage_setlist", &jumps));
    assert!(!app.exec_tool("manage_setlist", &jumps).starts_with("error"));
    let status: serde_json::Value = serde_json::from_str(&app.exec_tool("inspect", &json!({"what":"status"}))).unwrap();
    assert_eq!(status["player"]["jumps_enabled"], true);
    assert!(!app.exec_tool("manage_setlist", &seek).starts_with("error"));
    for action in ["pause_file","resume_file","restart_file","set_ab_loop","clear_ab_loop","stop_file"] {
        let mut args = json!({"action":action,"file_id":18,"start_seconds":1.125,"end_seconds":3.125});
        assert!(tool_action_changes_only_system("transport", &args));
        assert!(!tool_action_is_read_only("transport", &args));
        assert!(crate::bridge::refused_while_paused(&json!({"op":"ui","tool":"transport","args":args})));
        assert!(app.exec_tool("transport",&args).starts_with("error"));
        args["file_id"] = json!(19);
        let reply = app.exec_tool("transport", &args);
        assert!(!reply.starts_with("error"), "{reply}");
    }
    let bad = json!({"action":"set_ab_loop","file_id":19,"start_seconds":3.125,"end_seconds":1.125});
    assert!(app.exec_tool("transport",&bad).starts_with("error"));
    let tiny = json!({"action":"set_ab_loop","file_id":19,"start_seconds":1.125,"end_seconds":1.125001});
    assert!(app.exec_tool("transport",&tiny).starts_with("error"));
    assert_eq!(status["player"]["source_sample_rate"], 44100);
    let mut actions = vec![];
    drain.drain(|c| if let Command::PlayerTransport { file, action } = c {
        assert_eq!(file,19);
        actions.push(action);
    });
    assert_eq!(actions.len(),7);
}

/// Find the coloured chord *in the chart* from the actual paint output,
/// ignoring the thin progress and section marks.
fn highlight(app: &mut DemoApp, ctx: &egui::Context, size: Vec2) -> Option<Rect> {
    let mut raw = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
        focused: true, ..Default::default()
    };
    eframe::App::raw_input_hook(app, ctx, &mut raw);
    let mut out = ctx.run_ui(raw, |ui| app.frame_ui(ui));
    out.textures_delta.clear();
    let mut marks = out.shapes.iter().filter_map(|s| match &s.shape {
        Shape::Rect(r) if r.fill == theme::ACCENT && r.rect.height() > 10.0 && r.rect.width() > 10.0 => {
            let rect = r.rect.intersect(s.clip_rect);
            (rect.height() > 10.0 && rect.width() > 10.0).then_some(rect)
        }
        _ => None,
    });
    let mark = marks.next();
    assert!(marks.next().is_none(), "multiple playing chords");
    mark
}

#[test]
fn timed_chart_pins_the_current_and_next_section_and_follows_the_file_in_both_layouts() {
    for layout in [StageLayout::Split, StageLayout::Musician] {
        let mut app = timed(layout);
        let ctx = egui::Context::default();
        let initial = protected(&mut app);
        let active = app.setlist.active;
        for size in [WIDE, TALL, Vec2::new(1600.0, 1000.0), Vec2::new(810.0, 600.0)] {
            settle(&mut app, &ctx, size);
            let mut first = None;
            for (i, section, next, bar) in [
                (0, "Intro", "B1 · Reply", 1), (1, "Intro", "B1 · Reply", 2),
                (54, "B3 · Reply", "B4 · Reply", 7), (159, "B9 · Reply", "B10 · Reply", 16),
                (223, "B13 · Reply", "End of track", 16), (16, "B1 · Reply", "B2 · Reply", 1),
            ] {
                app.player.pos = i as f64 + 0.125;
                let texts = frame(&mut app, &ctx, size, vec![]);
                let has = |s: &str| texts.iter().any(|(t, _)| t == s);
                assert!(has(section) && has(next) && has("Following") && has("Now"),
                    "{layout:?} {size:?} {section} → {next}: {texts:?}");
                assert!(texts.iter().any(|(t, _)| t.starts_with(&format!("Bar {bar} / 16 "))));
                let mark = highlight(&mut app, &ctx, size).unwrap_or_else(|| panic!("missing {i} in {layout:?} {size:?}"));
                if i == 0 { first = Some(mark); }
                if i == 1 { assert!(first.unwrap().right() < mark.left(), "second Am must advance"); }
                assert_eq!(app.setlist.active, active);
            }
        }
        assert_eq!(protected(&mut app), initial);
    }
}

#[test]
fn rest_at_the_end_keeps_the_final_page_on_resize_and_rewinds_to_the_pickup() {
    let mut app = timed(StageLayout::Musician);
    app.setlist.songs[0].chart_timing.push(ChartCue {
        seconds: 225.0, chord: String::new(), bar: None, beat: None, section: None,
    });
    let ctx = egui::Context::default();
    app.player.pos = 230.0;
    for size in [WIDE, Vec2::new(812.0, 540.0)] {
        settle(&mut app, &ctx, size);
        let labels = frame(&mut app, &ctx, size, vec![]);
        assert!(labels.iter().any(|(t, _)| t == "Rest"));
        assert!(labels.iter().any(|(t, _)| t == "Following"));
        assert!(app.show_mode.as_ref().unwrap().notes_scroll_y > 500.0);
        assert!(highlight(&mut app, &ctx, size).is_none());
    }
    app.player.pos = 0.0;
    settle(&mut app, &ctx, WIDE);
    let offset = app.show_mode.as_ref().unwrap().notes_scroll_y;
    assert!(offset < 1.0, "still on a later page at {offset}");
    assert!(highlight(&mut app, &ctx, WIDE).is_none());
}

#[test]
fn manual_scroll_keeps_the_readout_pinned_until_follow_or_seek() {
    let mut app = timed(StageLayout::Musician);
    let ctx = egui::Context::default();
    settle(&mut app, &ctx, WIDE);
    tap(&mut app, &ctx, Key::ArrowDown, Modifiers::NONE);
    let offset = app.show_mode.as_ref().unwrap().notes_scroll_y;
    assert!(offset > 0.0);
    app.player.pos = 164.5;
    let texts = frame(&mut app, &ctx, WIDE, vec![]);
    assert!(texts.iter().any(|(t, _)| t == "B10 · Reply"));
    assert!(texts.iter().any(|(t, _)| t == "B11 · Reply"));
    assert_eq!(app.show_mode.as_ref().unwrap().notes_scroll_y, offset);
    assert!(highlight(&mut app, &ctx, WIDE).is_none());
    let button = texts.iter().find(|(t, _)| t == "Follow").unwrap().1;
    click(&mut app, &ctx, WIDE, button.center(), egui::PointerButton::Primary);
    assert!(highlight(&mut app, &ctx, WIDE).is_some());
    assert!(app.show_mode.as_ref().unwrap().notes_scroll_y > offset);
}

#[test]
fn redundant_part_names_disappear_but_different_sound_setups_stay_labelled() {
    let mut app = timed(StageLayout::Musician);
    app.player.pos = 18.0;
    let ctx = egui::Context::default();
    settle(&mut app, &ctx, WIDE);
    let labels = |app: &mut DemoApp| frame(app, &ctx, WIDE, vec![]).into_iter().map(|(t, _)| t).collect::<Vec<_>>();
    assert!(labels(&mut app).iter().any(|t| t == "Sound setup   Verse"));
    let parts = &mut app.setlist.songs[0].parts;
    parts[1] = parts[0].clone();
    parts[1].name = "Chorus".into();
    assert!(!labels(&mut app).iter().any(|t| t.contains("Verse") || t.contains("Chorus") || t.contains("Sound setup")));
    app.setlist.songs[0].parts[1].rigs[0].level = 0.2;
    assert!(labels(&mut app).iter().any(|t| t == "Sound setup   Verse"));
}

#[test]
fn clicking_the_second_repeat_seeks_the_actual_player_and_restores_follow() {
    for layout in [StageLayout::Split, StageLayout::Musician] {
        let mut app = timed(layout);
        let song = &mut app.setlist.songs[0];
        song.notes = "{c: Chorus}\n| [Am] | [Am] @4 [G] |".into();
        song.chart_timing = ChartTimingInput::Tsv("seconds\tchord\n0\tAm\n0.612\tAm\n0.812\tG".into()).resolve(&song.notes).unwrap();
        let mut engine = Rig::new();
        let mut file = sine_loop();
        file.id = 19;
        engine.load(file);
        // The block after adoption publishes the new file to the UI.
        engine.run(512, 256, |_, _, _| {});
        let bus = std::mem::replace(&mut engine.bus, crate::control::command_bus().0);
        app.bus = Some(Arc::new(Mutex::new(bus)));
        let ctx = egui::Context::default();
        app.player = engine.state();
        app.player.pos = 0.7;
        settle(&mut app, &ctx, WIDE);
        let target = highlight(&mut app, &ctx, WIDE).unwrap();
        app.player = engine.state();
        let first = highlight(&mut app, &ctx, WIDE).unwrap();
        assert!(first.right() < target.left());
        let before = protected(&mut app);
        click(&mut app, &ctx, WIDE, target.center(), egui::PointerButton::Primary);
        engine.run(128, 128, |_, _, _| {});
        assert!(engine.state().pos < 0.1, "a locked click moved the file");
        let labels = frame(&mut app, &ctx, WIDE, vec![]);
        let button = labels.iter().find(|(t, _)| t == "Jumps off").unwrap().1;
        click(&mut app, &ctx, WIDE, button.center(), egui::PointerButton::Primary);
        assert!(app.show_mode.as_ref().unwrap().jumps_enabled);
        app.show_mode.as_mut().unwrap().chart.manual_scroll();
        click(&mut app, &ctx, WIDE, target.center(), egui::PointerButton::Primary);
        engine.run(128, 128, |_, _, _| {});
        app.player = engine.state();
        assert!((0.612..0.616).contains(&app.player.pos), "{layout:?} {:?}", app.player);
        assert!(frame(&mut app, &ctx, WIDE, vec![]).iter().any(|(t, _)| t == "Following"));
        assert_eq!(highlight(&mut app, &ctx, WIDE), Some(target));
        assert_eq!(protected(&mut app), before);
        let result = app.exec_tool("manage_setlist", &serde_json::json!({"action":"seek_chord","song":0,"file_id":19,"chord_index":2}));
        assert_eq!(serde_json::from_str::<serde_json::Value>(&result).unwrap()["position_seconds"], 0.812);
        engine.run(128, 128, |_, _, _| {});
        assert!((0.812..0.816).contains(&engine.state().pos));
    }
}

#[test]
fn no_mark_or_seek_for_a_wrong_pending_decode_stale_song_or_invalid_chart() {
    let mut app = timed(StageLayout::Split);
    let (bus, mut drain) = crate::control::command_bus();
    app.bus = Some(Arc::new(Mutex::new(bus)));
    let ctx = egui::Context::default();
    settle(&mut app, &ctx, WIDE);
    app.set_show_jumps(0, 19, true).unwrap();
    assert!(app.seek_chord(1, 19, 0).is_err());
    assert!(app.seek_chord(0, 20, 0).is_err());
    assert!(app.seek_chord(0, 19, usize::MAX).is_err());
    for state in 0..5 {
        match state {
            0 => app.player.loaded = false,
            1 => { app.player.loaded = true; app.player_request = Some((20, "/synthetic/stage.wav".into())); }
            2 => app.player_request = Some((19, "other.wav".into())),
            3 => { app.player_request = Some((19, "/synthetic/stage.wav".into())); app.player.duration = 10.0; }
            _ => { app.player.duration = 232.0; app.setlist.songs[0].notes.push_str("\n[F]"); }
        }
        let texts = frame(&mut app, &ctx, WIDE, vec![]);
        assert!(texts.iter().any(|(t, _)| t.contains("Am")), "plain chart remains available");
        assert!(!texts.iter().any(|(t, _)| t.contains("[Am]")));
        assert!(highlight(&mut app, &ctx, WIDE).is_none());
        assert!(app.seek_chord(0, 19, 1).is_err());
    }
    drain.drain(|c| assert!(!matches!(c, Command::SeekPlayer { .. })));
}

#[test]
fn chart_timing_file_import_is_atomic_and_can_be_cleared() {
    let mut app = gig();
    app.setlist.songs[0].notes = "[A][B]".into();
    let path = std::env::temp_dir().join(format!("timing-{}.tsv", std::process::id()));
    std::fs::write(&path, "seconds\tchord\n0\tA\n3.125\tB\n").unwrap();
    app.set_chart_timing(0, Some(&path));
    let before = app.setlist.songs[0].chart_timing.clone();
    assert_eq!(before[1].seconds, 3.125);
    std::fs::write(&path, "seconds\tchord\n0\tB\n3.125\tA\n").unwrap();
    app.set_chart_timing(0, Some(&path));
    std::fs::remove_file(path).unwrap();
    assert_eq!(app.setlist.songs[0].chart_timing, before);
    app.set_chart_timing(0, None);
    assert!(app.setlist.songs[0].chart_timing.is_empty());
}

#[test]
fn songs_shortcut_shows_the_track_and_rack_map_in_separate_rows_and_text_has_priority() {
    let ctx = egui::Context::default();
    let mut app = timed(StageLayout::Musician);
    app.set_show_mode(false);
    settle(&mut app, &ctx, WIDE);
    tap(&mut app, &ctx, Key::F12, Modifiers::COMMAND);
    assert_eq!(app.stage_view, StageView::Songs);
    for size in [WIDE, Vec2::new(1024.0,720.0), Vec2::new(640.0,850.0)] {
        settle(&mut app, &ctx, size);
        let labels = frame(&mut app, &ctx, size, vec![]);
        let locate = |needle: &str| labels.iter().find(|(t,_)| t == needle)
            .unwrap_or_else(|| panic!("Missing {needle} at {size:?} · {labels:?}")).1;
        let title = locate("Show   F2");
        let file = locate("stage.wav");
        let action = locate("Stop");
        let parts = locate("Overview");
        for old in ["Edit song", "Save song", "+ Part", "+ Saved rack", "Capture knobs", "+ New song"] {
            assert!(!labels.iter().any(|(t,_)| t == old));
        }
        assert!(title.bottom() < file.top() && file.bottom() < action.top() && action.bottom() < parts.top(),
            "song, playback and mapping must stack at {size:?}");
        for r in [title, file, action, parts] {
            assert!(r.left() >= 0.0 && r.right() <= size.x, "{size:?} · {r:?}");
        }
    }
    settle(&mut app, &ctx, WIDE);
    let labels = frame(&mut app, &ctx, WIDE, vec![]);
    let search = labels.iter().find(|(t,_)| t == "Search songs").unwrap().1;
    click(&mut app, &ctx, WIDE, search.center(), egui::PointerButton::Primary);
    let (tx, mut rx) = crate::control::command_bus();
    app.bus = Some(Arc::new(Mutex::new(tx)));
    tap(&mut app, &ctx, Key::Space, Modifiers::NONE);
    while let Some(cmd) = rx.pop() {
        assert!(!matches!(cmd, Command::PlayerTransport { .. } | Command::TransportPlay | Command::TransportStop));
    }
}

#[test]
fn running_order_and_chart_are_safe_to_read_while_the_song_plays() {
    let mut app = timed(StageLayout::Musician);
    app.set_show_mode(false);
    let ctx = egui::Context::default();
    let before = app.setlist.clone();
    let request = app.player_request.clone();
    app.stage_view = StageView::Setlist;
    settle(&mut app, &ctx, WIDE);
    let labels = frame(&mut app, &ctx, WIDE, vec![]);
    assert!(labels.iter().any(|(t,_)| t.eq_ignore_ascii_case("Running order")));
    for old in ["Add", "New song name…", "Pick audio…", "Clear timing", "Save knobs", "+ Part"] {
        assert!(!labels.iter().any(|(t,_)| t == old));
    }
    let press = |app: &mut DemoApp, text: &str| {
        let labels = frame(app,&ctx,WIDE,vec![]);
        let rect = labels.iter().find(|(t,_)| t.trim() == text).unwrap_or_else(||
            panic!("missing {text}: {:?}",labels.iter().map(|(t,_)| t).collect::<Vec<_>>())).1;
        click(app,&ctx,WIDE,rect.center(),egui::PointerButton::Primary);
    };
    press(&mut app,"Chorus");
    let labels = frame(&mut app,&ctx,WIDE, vec![]);
    assert!(labels.iter().any(|(t,_)| t == "Recall part"));
    assert_eq!(before,app.setlist);
    press(&mut app,"Chart");
    let labels = frame(&mut app,&ctx,WIDE,vec![]);
    assert!(labels.iter().any(|(t,_)| t.contains("F2 for jumps")));
    assert!(!labels.iter().any(|(t,_)| t.contains("Enable Jumps")));
    press(&mut app, "02    Riders on the Storm");
    assert_eq!(app.setlist_edit_song,Some(1));
    assert_eq!(app.setlist,before);
    assert_eq!(app.player_request,request);
    assert!(app.player.playing);
    let stepped = crate::engine::GraphPub { show_part: Some(1), show_steps: app.show_steps_seen + 1, ..Default::default() };
    app.graph_pub = Some(Arc::new(Mutex::new(stepped)));
    app.follow_show();
    app.graph_pub = None;
    assert_eq!(app.setlist.active, Some(crate::setlist::SetlistPos { song: 0, part: 1 }));
    assert_eq!(app.setlist_edit_song, Some(1), "a cue must not turn the page");
    assert_eq!(app.player_request, request);
    press(&mut app,"Prepare");
    assert_eq!(app.setlist.active.unwrap().song,1);
    assert_eq!(app.setlist.active.unwrap().part,0);
}

#[test]
fn reviewing_a_file_never_falls_through_to_the_master_click() {
    let ctx = egui::Context::default();
    let mut app = DemoApp::new_with_sink(None);
    app.stage_view = StageView::Songs;
    app.songs.review_file(std::env::temp_dir().join("ksalat-no-such-file.ksalat-song"));
    let (tx, mut rx) = crate::control::command_bus();
    app.bus = Some(Arc::new(Mutex::new(tx)));
    settle(&mut app, &ctx, WIDE);
    tap(&mut app, &ctx, Key::Space, Modifiers::NONE);
    assert!(!app.playing);
    while let Some(cmd) = rx.pop() {
        assert!(!matches!(cmd, Command::PlayerTransport { .. } | Command::TransportPlay | Command::TransportStop));
    }
}

#[test]
fn rehearsal_keys_do_not_change_part_and_chart_follows_the_original_occurrence() {
    let mut app = timed(StageLayout::Musician);
    let ctx = egui::Context::default();
    let saved = app.setlist.clone();
    settle(&mut app, &ctx, WIDE);
    tap(&mut app, &ctx, Key::R, Modifiers::NONE);
    // A held arrow can deliver several repeats in a single frame.
    let mut presses = Vec::new();
    for k in [Key::ArrowLeft, Key::ArrowLeft, Key::ArrowLeft, Key::ArrowLeft, Key::ArrowUp, Key::ArrowUp] {
        presses.extend([key(k, true, Modifiers::NONE), key(k, false, Modifiers::NONE)]);
    }
    frame(&mut app, &ctx, WIDE, presses);
    let settings = crate::player::Practice { speed_percent: 80, semitones: 2 };
    assert_eq!(app.show_mode.as_ref().unwrap().practice, Some((19, settings)));
    tap(&mut app, &ctx, Key::Escape, Modifiers::NONE);
    assert!(app.show_mode.as_ref().unwrap().practice.is_none());
    app.player.practice = settings;
    let labels = frame(&mut app, &ctx, WIDE, vec![]);
    let show = app.show_mode.as_ref().unwrap();
    let position = show.timeline.position(Some(app.player), &app.setlist.songs[0], app.bpm).unwrap();
    assert_eq!(position.index, Some(1));
    assert!(labels.iter().any(|(s, _)| s == "Bm"));
    assert!(labels.iter().any(|(s, _)| s == "A7"));
    assert_eq!(app.setlist, saved);
}

#[test]
fn rehearsal_requires_current_file_and_is_never_an_undoable_rack_edit() {
    use serde_json::json;
    let mut app = timed(StageLayout::Musician);
    let (tx, mut decoded) = rtrb::RingBuffer::new(4);
    let ctrl = crate::player::start(tx);
    let file = ctrl.prepare("assets/factory/piano/a4.flac");
    app.player.file = file;
    app.player_request.as_mut().unwrap().0 = file;
    app.player_ctrl = Some(ctrl);
    app.rack_locked = true;
    let previous_edits = app.undo_past.len();
    let request = json!({"action":"set_practice","file_id":file,"speed_percent":80,"semitones":2});
    assert!(tool_action_changes_only_system("transport", &request));
    assert!(!tool_action_is_read_only("transport", &request));
    assert!(crate::bridge::refused_while_paused(&json!({"op":"ui","tool":"transport","args":request})));
    for args in [json!({"action":"set_practice","file_id":file+1,"semitones":1}),
                 json!({"action":"set_practice","file_id":file,"speed_percent":49}),
                 json!({"action":"set_practice","file_id":file,"semitones":-13})] {
        assert!(app.exec_tool("transport", &args).starts_with("error"));
    }
    let got = app.exec_tool("transport", &request);
    assert!(got.contains("requested_revision"), "{got}");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        if let Ok(data) = decoded.pop() {
            if data.revision > 0 {
                assert_eq!((data.id, data.practice.speed_percent, data.practice.semitones), (file, 80, 2));
                break;
            }
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert_eq!(app.undo_past.len(), previous_edits);
}
