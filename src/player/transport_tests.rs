use super::{selftest::*, PlayerData};
use crate::control::{Command, PlayerAction::*};

fn action(r: &mut Rig, action: crate::control::PlayerAction) {
    r.send(Command::PlayerTransport { file: 7, action });
}

fn fresh(sync: bool) -> Rig {
    let mut r = Rig::new();
    let mut data = sine_loop();
    data.id = 7;
    r.send(Command::SetPlayerCfg {
        loop_on: Some(true),
        sync: Some(sync),
        beats: None,
        offset: None,
        bpm: Some(120.0),
    });
    r.load(data);
    r.send(Command::SetBpm { bpm: 120.0 });
    r.run(512, 127, |_, _, _| {});
    r.send(Command::TransportPlay);
    r.run(4800, 127, |_, _, _| {});
    r
}

fn silence(samples: &[f32], _: f64, _: f64) {
    assert!(samples.iter().all(|s| *s == 0.0));
}

#[test]
fn pause_seek_resume_stop_and_restart_do_not_move_the_master() {
    for sync in [false, true] {
        let mut r = fresh(sync);
        let before = r.engine.player_pub().pos;
        let master = r.engine.transport().beats;
        action(&mut r, Pause);
        r.run(48_000, 113, silence);
        assert!(r.state().paused && !r.state().playing);
        assert_eq!(r.engine.player_pub().pos, before);
        assert!((r.engine.transport().beats - master - 2.0).abs() < 1e-8);
        action(&mut r, Play);
        r.run(4800, 71, |_, _, _| {});
        assert!((r.engine.player_pub().pos - before - 0.1).abs() < 1e-8);
        action(&mut r, Pause);
        r.send(Command::SeekPlayer {
            file: 7,
            seconds: 0.625,
        });
        r.run(1200, 113, silence);
        assert!(r.state().paused);
        assert_eq!(r.state().pos, 0.625);
        action(&mut r, Play);
        r.run(4800, 71, |_, _, _| {});
        assert!((r.engine.player_pub().pos - 0.725).abs() < 1e-8);
        action(&mut r, Restart);
        r.run(4800, 211, |_, _, _| {});
        assert!((r.engine.player_pub().pos - 0.1).abs() < 1e-8);
        action(&mut r, Stop);
        r.run(48_000, 257, silence);
        assert!(!r.state().paused && !r.state().playing && !r.state().pending);
        assert_eq!(r.state().pos, 0.0);
        assert!(r.engine.transport().playing);
    }
}

#[test]
fn ab_loop_paused_selection_rollover_and_seek_outside_restore_the_file_loop() {
    for sync in [false, true] {
        let mut r = fresh(sync);
        action(&mut r, Pause);
        action(
            &mut r,
            SetLoop {
                start: 0.25,
                end: 0.5,
            },
        );
        r.run(1200, 113, silence);
        assert_eq!(r.state().ab, Some((0.25, 0.5)));
        assert!(r.state().loop_on && r.state().paused);
        assert_eq!(r.state().pos, 0.25);
        action(&mut r, Play);
        r.run(4 * 12_000 + 4800, 257, |_, _, _| {});
        assert!((r.engine.player_pub().pos - 0.35).abs() < 1e-8);
        r.send(Command::SeekPlayer {
            file: 7,
            seconds: 0.45,
        });
        r.run(4800, 127, |_, _, _| {});
        assert!((r.engine.player_pub().pos - 0.3).abs() < 1e-8);
        action(&mut r, ClearLoop);
        r.run(48_000, 257, |_, _, _| {});
        assert!(r.state().ab.is_none() && r.state().loop_on);
        assert!((r.engine.player_pub().pos - 0.3).abs() < 1e-8);
        action(
            &mut r,
            SetLoop {
                start: 0.25,
                end: 0.5,
            },
        );
        r.send(Command::SeekPlayer {
            file: 7,
            seconds: 0.5,
        });
        r.run(4800, 137, |_, _, _| {});
        assert!(r.state().ab.is_none() && r.state().loop_on);
        assert!((r.engine.player_pub().pos - 0.6).abs() < 1e-8);
    }
}

#[test]
fn ab_loop_uses_only_selected_samples_and_rejects_invalid_or_late_commands() {
    let mut r = Rig::new();
    let mut stereo = vec![0.9; 2 * FILE_SR as usize];
    stereo[(2 * FILE_SR / 4) as usize..FILE_SR as usize].fill(0.0);
    let mut data = PlayerData::from_samples(stereo, FILE_SR);
    data.id = 7;
    data.autoplay = false;
    r.load(data);
    r.run(4800, 173, silence);
    assert!(r.state().loaded && !r.state().playing);
    for (start, end) in [
        (0.0, 1.01),
        (0.25, 0.25),
        (0.5, 0.25),
        (-0.1, 0.3),
        (0.1, f64::NAN),
        (0.0, 1e-14),
    ] {
        action(&mut r, SetLoop { start, end });
    }
    r.send(Command::PlayerTransport {
        file: 8,
        action: Play,
    });
    r.run(1200, 73, silence);
    assert_eq!(r.state().ab, None);
    action(
        &mut r,
        SetLoop {
            start: 0.25,
            end: 0.5,
        },
    );
    action(&mut r, Play);
    r.send(Command::PlayerTransport {
        file: 0,
        action: ClearLoop,
    });
    r.send(Command::PlayerTransport {
        file: 6,
        action: Stop,
    });
    r.run(120_000, 127, silence);
    assert!(r.state().playing && !r.state().loop_on);
    assert_eq!(r.state().ab, Some((0.25, 0.5)));
    action(&mut r, Stop);
    r.run(512, 128, silence);
    assert_eq!(r.state().pos, 0.25);
    action(&mut r, ClearLoop);
    action(&mut r, Restart);
    r.run(2048, 128, |p, _, _| assert!(p[0] > 0.8));
    assert!(r.state().ab.is_none());
}

#[test]
fn ab_loop_follows_varispeed_in_source_seconds_with_local_tempo_changes() {
    let mut r = fresh(true);
    action(
        &mut r,
        SetLoop {
            start: 0.2,
            end: 0.6,
        },
    );
    r.send(Command::SetBpm { bpm: 90.0 });
    r.run(48_000, 109, |_, _, _| {});
    assert!((r.engine.player_pub().pos - 0.55).abs() < 1e-8);
    r.send(Command::SetBpm { bpm: 180.0 });
    r.run(4800, 109, |_, _, _| {});
    assert!((r.engine.player_pub().pos - 0.3).abs() < 1e-8);
    r.send(Command::TransportStop);
    r.run(4800, 109, |_, _, _| {});
    assert!((r.engine.player_pub().pos - 0.45).abs() < 1e-8);
}

#[test]
fn fractional_cues_preserve_the_period_and_never_read_the_next_chord() {
    // Neither anchor falls on a 44.1 kHz source sample. The 128 ms
    // interval is exactly 6144 output frames, but 5644.8 input frames.
    let (a, b) = (0.125_f64, 0.253_f64);
    for sync in [false, true] {
        let mut r = Rig::new();
        let mut stereo = vec![0.9; 2 * 44_100];
        stereo[2 * (a * 44_100.0).ceil() as usize..2 * (b * 44_100.0).ceil() as usize].fill(0.0);
        let mut data = PlayerData::from_samples(stereo, 44_100);
        data.id = 7;
        r.send(Command::SetBpm { bpm: 120.0 });
        r.send(Command::SetPlayerCfg {
            loop_on: None,
            sync: Some(sync),
            beats: None,
            offset: None,
            bpm: Some(120.0),
        });
        r.load(data);
        r.run(512, 127, |p, _, _| assert!(p[0] > 0.8));
        r.send(Command::TransportPlay);
        // The synchronized player first starts on the master downbeat.
        r.run(512, 127, |p, _, _| assert!(p[0] > 0.8));
        action(&mut r, SetLoop { start: a, end: b });
        // The outgoing ramp starts with the actual prior signal.
        r.run(1, 1, |p, _, _| assert!(p[0] > 0.8));
        r.run(6143, 137, |_, _, _| {});
        r.send(Command::SeekPlayer {
            file: 7,
            seconds: a,
        });
        r.run(6144 * 100 + 2400, 113, silence);
        let at = r.engine.player_pub();
        assert_eq!(at.ab, Some((a, b)));
        assert!(
            (at.pos - (a + 0.05)).abs() < 1e-7,
            "sync {sync}: {}",
            at.pos
        );
    }
}

#[test]
fn ab_loop_does_not_drift_over_a_hundred_passes() {
    for sync in [true, false] {
        let error = section_drift(sync, 100);
        assert!(error < 0.01, "sync {sync}, {error} source frames");
    }
}

#[test]
fn timed_parts_follow_the_file_on_the_audio_thread_across_pedal_seek_stop_and_loop() {
    use crate::setlist::{Part, PartRig, Setlist, Song};
    use crate::show::{ShowAction, ShowMsg, ShowSent};
    let mut r = Rig::new();
    let mut data = sine_loop();
    data.id = 7;
    data.autoplay = false;
    r.load(data);
    let mut main = Song::new("Live", vec![
        Part::new("Intro", vec![PartRig::new(0)]),
        Part::new("Solo", vec![PartRig::new(1)]),
        Part::new("Verse", vec![PartRig::new(2)]),
    ]);
    main.parts[1].at_seconds = Some(0.65);
    main.parts[2].at_seconds = Some(0.25);
    main.follow_parts = true;
    let mut sl = Setlist::default();
    sl.songs.push(Song::new("First", vec![Part::new("Start", vec![])]));
    sl.songs.push(main);
    sl.select(1,0);
    sl.learn(ShowAction::NextPart, None, ShowMsg::Cc(80));
    let mut sent = ShowSent::default();
    sent.publish(&sl, |cmd| r.bus.send(cmd));
    sent.publish_track(Some((1,7)), |cmd| r.bus.send(cmd));
    r.send(Command::SetRigZones { zones: sl.active_zones() });
    r.run(512, 127, silence);
    action(&mut r, Play);
    let check = |r: &mut Rig, frames, part: usize| {
        r.run(frames, 127, |_,_,_| {});
        let state = r.published.lock().unwrap();
        assert_eq!(state.show_part,Some(1+part), "at {}s", state.player.pos);
        assert!(state.zones[part].live);
        assert!(!state.transport.playing);
    };
    check(&mut r, 1000, 0);
    r.send(Command::Cc { source: crate::matrix::SourceId::Hardware(0), channel: 0, cc: 80, value: 127 });
    check(&mut r, 1200, 1); // manual override is not undone on the next block
    check(&mut r, 10500, 2);
    action(&mut r, Pause);
    r.send(Command::SeekPlayer { file: 7, seconds: 0.8 });
    check(&mut r, 256, 1);
    assert!(r.engine.player_pub().paused);
    action(&mut r, Stop);
    check(&mut r, 256, 0);
    action(&mut r, SetLoop { start: 0.20, end: 0.30 });
    action(&mut r, Play);
    check(&mut r, 3200, 2);
    check(&mut r, 2000, 0);
    // An obsolete file or a pedal jump into another song cannot move it.
    sent.publish_track(Some((1,8)), |cmd| r.bus.send(cmd));
    r.send(Command::SeekPlayer { file: 7, seconds: 0.8 });
    check(&mut r, 512, 0);
    sl.select(0,0);
    sent.publish(&sl, |cmd| r.bus.send(cmd));
    sent.publish_track(Some((1,7)), |cmd| r.bus.send(cmd));
    r.run(512, 127, |_,_,_| {});
    assert_eq!(r.published.lock().unwrap().show_part,Some(0));
}
