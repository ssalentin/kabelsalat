//! Exercise the real Show frame, including pointer hit testing, paging,
//! and a round trip through the audio command bus. No files or devices
//! are loaded by the UI.
use super::*;
use crate::engine::PlayerPub;
use crate::player::selftest::{sine_loop, Rig};
use crate::setlist::{ChartCue, ChartTimingInput};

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
    assert!(app.player_request.as_ref().unwrap().1.ends_with("Tour.ksalat/audio/backing.wav"));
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
    song.backing = Some("stage.wav".into());
    app.player_request = Some((19, "stage.wav".into()));
    app.player = PlayerPub {
        loaded: true, file: 19, playing: true, enabled: true, duration: 232.0, pos: 1.5, ..Default::default()
    };
    app.set_show_mode(true);
    app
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
    assert!(app.seek_chord(1, 19, 0).is_err());
    assert!(app.seek_chord(0, 20, 0).is_err());
    assert!(app.seek_chord(0, 19, usize::MAX).is_err());
    for state in 0..5 {
        match state {
            0 => app.player.loaded = false,
            1 => { app.player.loaded = true; app.player_request = Some((20, "stage.wav".into())); }
            2 => app.player_request = Some((19, "other.wav".into())),
            3 => { app.player_request = Some((19, "stage.wav".into())); app.player.duration = 10.0; }
            _ => { app.player.duration = 232.0; app.setlist.songs[0].notes.push_str("\n[F]"); }
        }
        let texts = frame(&mut app, &ctx, WIDE, vec![]);
        assert!(texts.iter().any(|(t, _)| t.contains("[Am]")), "plain chart remains available");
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
