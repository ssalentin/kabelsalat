//! Test the actual egui geometry, including the shared reader used by Songs.
use super::*;
use crate::transport::TimeSig;

fn stand() -> DemoApp {
    let mut app = timed(StageLayout::Musician);
    let song = &mut app.setlist.songs[0];
    song.time_sig = Some(TimeSig::FOUR_FOUR);
    song.notes = "{st: Eb · 120 BPM · 4/4 · @ = beat}\n{c: Chorus}\n\
        | [Cadd9] [D/F#]@2 [E7]@3 [A]@4 | [Bm] @3 [G6] |\n\
        {c: Bridge}\n| [Dbmaj7(#11)/Ab] | [Fm7] [Ab/C] [Eb]@3 |\n\
        {c: Chorus}\n| [Cadd9] | [D/F#] |"
        .into();
    song.chart_timing = ChartTimingInput::Tsv(
        "seconds\tchord\tbar\tbeat\n\
        1\tCadd9\t1\t1\n1.5\tD/F#\t1\t2\n2\tE7\t1\t3\n2.5\tA\t1\t4\n\
        3\tBm\t2\t1\n4.2\tG6\t2\t3\n5.2\tDbmaj7(#11)/Ab\t3\t1\n\
        7.2\tFm7\t4\t1\n7.45\tAb/C\t4\t1\n8.2\tEb\t4\t3\n\
        9.2\tCadd9\t5\t1\n11.2\tD/F#\t6\t1\n"
            .into(),
    )
    .resolve(&song.notes)
    .unwrap();
    app.player.duration = 14.0;
    app.player.pos = 1.0;
    app
}

fn assert_notation(text: &[(String, Rect)]) {
    for (s, _) in text {
        assert!(!s.contains(['[', ']', '@']), "source markup leaked into {s:?}");
    }
}

#[test]
fn four_changes_keep_their_beat_spacing_and_hit_targets_at_every_size() {
    let mut app = stand();
    let ctx = egui::Context::default();
    let before = app.setlist.clone();
    for size in [Vec2::new(1600.0, 1000.0), WIDE, Vec2::new(800.0, 480.0), Vec2::new(600.0, 810.0)] {
        settle(&mut app, &ctx, size);
        let mut marks = vec![];
        for i in 0..4 {
            app.player.pos = 1.0 + i as f64 * 0.5;
            let labels = frame(&mut app, &ctx, size, vec![]);
            assert_notation(&labels);
            assert!(labels.iter().any(|(s, _)| s.contains("Cadd9D/F#E7A")));
            let hit = highlight(&mut app, &ctx, size).unwrap();
            assert!(Rect::from_min_size(Pos2::ZERO, size).contains_rect(hit));
            assert!(hit.height() > 19.0);
            app.player.pos += 0.49;
            assert_eq!(highlight(&mut app, &ctx, size).unwrap(), hit);
            marks.push(hit);
        }
        let step = (marks[3].left() - marks[0].left()) / 3.0;
        for pair in marks.windows(2) {
            assert!(pair[0].right() < pair[1].left());
            assert!((pair[0].top() - pair[1].top()).abs() < 5.0, "wrapped a measure at {size:?}: {marks:?}");
            assert!((pair[1].left() - pair[0].left() - step).abs() <= 2.0, "uneven beats at {size:?}: {marks:?}");
        }
        app.player.pos = 5.2;
        let labels = frame(&mut app, &ctx, size, vec![]);
        assert!(labels.iter().any(|(s, r)| s.contains("Dbmaj7(#11)/Ab") && r.width() > 120.0));
        assert!(highlight(&mut app, &ctx, size).unwrap().width() > 120.0);
    }
    assert_eq!(app.setlist, before);
}

#[test]
fn pulse_crosses_a_held_chord_and_a_syncopation_stays_between_beats() {
    let ctx = egui::Context::default();
    let mut app = stand();
    settle(&mut app, &ctx, WIDE);
    let at = |app: &mut DemoApp, seconds, beat| {
        app.player.pos = seconds;
        let labels = frame(app, &ctx, WIDE, vec![]);
        assert!(labels.iter().any(|(t, _)| t.contains(&format!("Beat {beat}"))));
        highlight(app, &ctx, WIDE).unwrap()
    };
    let hold = at(&mut app, 3.0, 1);
    assert_eq!(hold, at(&mut app, 3.61, 2));
    assert_ne!(hold, at(&mut app, 4.2, 3));
    let one = at(&mut app, 7.2, 1);
    let off = at(&mut app, 7.45, 1);
    let three = at(&mut app, 8.2, 3);
    let phase = (off.left() - one.left()) / (three.left() - one.left());
    assert!((phase - 0.25).abs() < 0.02, "second onset at {phase} of two beats");
    assert_eq!(off, at(&mut app, 7.9, 2));
    app.player.paused = true;
    app.player.playing = false;
    app.player.ab = Some((7.45, 8.2));
    assert_eq!(off, at(&mut app, 7.45, 1));
    let (bus, mut drain) = crate::control::command_bus();
    app.bus = Some(Arc::new(Mutex::new(bus)));
    click_player(&mut app, &ctx, WIDE, "Jumps off");
    click(&mut app, &ctx, WIDE, off.center(), egui::PointerButton::Primary);
    let mut jumps = vec![];
    drain.drain(|c| {
        if let Command::SeekPlayer { file, seconds } = c {
            jumps.push((file, seconds));
        }
    });
    assert_eq!(jumps, [(19, 7.45)]);
    assert!(app.player.paused);
}

#[test]
fn rendering_only_changes_do_not_stale_when_timing_or_meter_is_edited() {
    let mut app = stand();
    let ctx = egui::Context::default();
    app.player.pos = 4.3;
    settle(&mut app, &ctx, WIDE);
    let mark = |app: &mut DemoApp| highlight(app, &ctx, WIDE).unwrap();
    let middle = mark(&mut app);
    app.setlist.songs[0].chart_timing[5].beat = Some(4);
    let late = mark(&mut app);
    assert!(middle.left() < late.left());
    app.setlist.songs[0].time_sig = Some(TimeSig { num: 6, den: 8 });
    let sixths = mark(&mut app);
    assert!(sixths.left() < late.left());
    app.setlist.songs[0].chart_timing[5].chord = "bad tag".into();
    let labels = frame(&mut app, &ctx, WIDE, vec![]);
    assert_notation(&labels);
    assert!(highlight(&mut app, &ctx, WIDE).is_none());
}

#[test]
fn reader_and_untimed_show_hide_instructions_and_preserve_lyrics_and_real_add9() {
    let mut app = stand();
    let song = &mut app.setlist.songs[0];
    song.notes = "{st: A · 4/4 · @3 = beat 3 · @4 = beat 4}\n\
        {c: Verse}\n| [Aadd9] [D/F#]@3 | [E]    @4 [G] |\n\
        [Fadd9]Über dem [D/F#]@3Wasser\nMail me@home\nMeet @5"
        .into();
    song.chart_timing.clear();
    let original = app.setlist.clone();
    let ctx = egui::Context::default();
    for layout in [StageLayout::Musician, StageLayout::Split] {
        app.setlist.songs[0].stage_layout = layout;
        settle(&mut app, &ctx, WIDE);
        let labels = frame(&mut app, &ctx, WIDE, vec![]);
        let text = labels.iter().map(|(s, _)| s.as_str()).collect::<String>();
        for want in ["Aadd9", "D/F#", "Fadd9", "Über dem ", "Wasser", "me@home", "Meet @5"] {
            assert!(text.contains(want), "missing {want:?}");
        }
        for raw in ["[", "]", "@3", "@4", "= beat"] {
            assert!(!text.contains(raw));
        }
    }
    app.set_show_mode(false);
    app.stage_view = StageView::Setlist;
    settle(&mut app, &ctx, WIDE);
    click_player(&mut app, &ctx, WIDE, "Chart");
    let labels = frame(&mut app, &ctx, WIDE, vec![]);
    let text = labels.iter().map(|(s, _)| s.as_str()).collect::<String>();
    assert!(text.contains("Aadd9") && text.contains("Über dem ") && text.contains("me@home"));
    assert!(!text.contains("@3") && !text.contains("= beat") && !text.contains("[D/F#]"));
    assert_eq!(app.setlist.songs[0].notes, original.songs[0].notes);
}

#[test]
fn a_moving_pulse_does_not_move_the_words_or_the_preview() {
    let mut app = stand();
    let song = &mut app.setlist.songs[0];
    song.notes = "{c: Chorus}\n[Cadd9]Keep the [D/F#]lights on\n{c: Chorus}\n| [E7] | [A] |".into();
    song.chart_timing = ChartTimingInput::Tsv(
        "seconds\tchord\tbar\tbeat\n0\tCadd9\t1\t1\n1\tD/F#\t1\t3\n2\tE7\t2\t1\n4\tA\t3\t1".into(),
    )
    .resolve(&song.notes)
    .unwrap();
    let ctx = egui::Context::default();
    settle(&mut app, &ctx, WIDE);
    let at = |app: &mut DemoApp, seconds, beat| {
        app.player.pos = seconds;
        let labels = frame(app, &ctx, WIDE, vec![]);
        assert!(labels.iter().any(|(s, _)| s.contains(&format!("Beat {beat}"))));
        let words = labels.iter().find(|(t, _)| t.contains("lights on")).unwrap();
        let preview = labels.iter().find(|(t, r)| t == "E7A" && r.left() > WIDE.x * 0.5).unwrap();
        (words.1, preview.1)
    };
    let steady = at(&mut app, 0.0, 1);
    assert_eq!(at(&mut app, 0.52, 2), steady);
    assert_eq!(at(&mut app, 1.0, 3), steady);
    assert_eq!(at(&mut app, 1.9, 4), steady);
    app.player.pos = 2.0;
    let labels = frame(&mut app, &ctx, WIDE, vec![]);
    let moved = labels.iter().find(|(t, r)| t == "E7A" && r.left() < WIDE.x * 0.5).unwrap();
    assert_eq!(moved.1.top(), steady.1.top());
    assert!(labels.iter().any(|(t, _)| t == "Chorus 2"));
}
