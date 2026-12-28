//! Check what is actually painted on the stand, including lyric baselines,
//! instead of trusting the pagination index to verify itself.
use super::*;

const ROWS: usize = 32;

fn score() -> DemoApp {
    let mut app = timed(StageLayout::Musician);
    let song = &mut app.setlist.songs[0];
    song.notes.clear();
    song.chart_timing.clear();
    for row in 0..ROWS {
        match row {
            0 => song.notes.push_str("{c: 0:00 · Chorus}\n"),
            8 => song.notes.push_str("{c: Verse}\n"),
            20 => song.notes.push_str("{c: 0:40 · Chorus}\n"),
            28 => song.notes.push_str("{c: Coda}\n"),
            _ => {}
        }
        song.notes.push_str(&format!("[Dm]Line-{row:02} [G]over water\n"));
        for chord in ["Dm", "G"] {
            let i = song.chart_timing.len();
            song.chart_timing.push(ChartCue {
                seconds: i as f64,
                chord: chord.to_owned(),
                bar: Some(i as u32 + 1),
                beat: Some(1),
                section: None,
            });
        }
    }
    app.player.duration = 70.0;
    app.player.pos = 0.0;
    app
}

type Column = Vec<(usize, f32)>;

fn columns(app: &mut DemoApp, ctx: &egui::Context, size: Vec2, pos: f64) -> [Column; 2] {
    app.player.pos = pos;
    let mut columns = [vec![], vec![]];
    for (text, rect) in frame(app, ctx, size, vec![]) {
        if let Some((_, tail)) = text.split_once("Line-") {
            let row = tail[..2].parse::<usize>().unwrap();
            let side = usize::from(rect.left() > size.x * 0.5);
            columns[side].push((row, rect.top()));
        }
    }
    columns
}

#[test]
fn every_preview_moves_to_the_left_intact_including_inside_a_long_section() {
    let ctx = egui::Context::default();
    let mut app = score();
    let active = app.setlist.active;
    for size in [Vec2::new(1600.0, 1000.0), WIDE, TALL, Vec2::new(812.0, 540.0)] {
        settle(&mut app, &ctx, size);
        let mut previous = columns(&mut app, &ctx, size, 0.0);
        let mut rows = vec![];
        let mut turns = 0;
        for row in 0..ROWS {
            let current = columns(&mut app, &ctx, size, (2 * row) as f64);
            if current[0] != previous[0] {
                assert_eq!(current[0], previous[1], "the preview changed at {row} in {size:?}");
                turns += 1;
            } else {
                assert_eq!(current, previous, "moved under the reader at {row} in {size:?}");
            }
            assert!(current[0].iter().any(|&(r, _)| r == row), "{row} is off the left page at {size:?}: {current:?}");
            if current[0][0].0 == row {
                rows.extend(current[0].iter().map(|&(i, _)| i));
            }
            if current[0].last().unwrap().0 + 1 < ROWS {
                assert!(!current[1].is_empty(), "blank preview at {row} in {size:?}");
            }
            // Just before the last change of this row both columns stay put.
            previous = columns(&mut app, &ctx, size, (2 * row) as f64 + 0.99);
            assert_eq!(previous, current);
            let mark = highlight(&mut app, &ctx, size).expect("one playing chord");
            assert!(mark.right() < size.x * 0.5, "reading on the right at {row} in {size:?}");
        }
        assert!(turns > 3, "a long section never turned at {size:?}");
        assert_eq!(rows, (0..ROWS).collect::<Vec<_>>(), "one copy of each row at {size:?}");
        assert_eq!(columns(&mut app, &ctx, size, 70.0), previous);
        assert!(highlight(&mut app, &ctx, size).is_none());
        assert_eq!(app.setlist.active, active);
    }
}

#[test]
fn preview_tracks_the_actual_return_block_at_b_and_file_end() {
    let ctx = egui::Context::default();
    let mut app = score();
    settle(&mut app, &ctx, WIDE);
    let [first, second] = columns(&mut app, &ctx, WIDE, 0.0);
    let a = second[0].0 as f64 * 2.0 + 1.0; // the second chord in the row
    let before_b = columns(&mut app, &ctx, WIDE, 46.0);
    let b = before_b[1][0].0 as f64 * 2.0;
    app.player.loop_on = true;
    app.player.ab = Some((a, b));
    let [current, preview] = columns(&mut app, &ctx, WIDE, b - 0.01);
    assert_eq!(current, before_b[0]);
    assert_eq!(preview, second);
    let destination = format!("Bar {}", a as usize + 1);
    assert!(frame(&mut app, &ctx, WIDE, vec![])
        .iter()
        .any(|(t, _)| t.starts_with("Back to A") && t.ends_with(&destination)));
    assert_eq!(columns(&mut app, &ctx, WIDE, a)[0], preview);
    app.player.ab = Some((a, a + 0.5));
    let [left, right] = columns(&mut app, &ctx, WIDE, a);
    assert_eq!(left, second);
    assert!(right.is_empty(), "a one-block loop must not show the current line twice");
    app.player.ab = None;
    assert_eq!(columns(&mut app, &ctx, WIDE, 69.99)[1], first);
    assert_eq!(columns(&mut app, &ctx, WIDE, 70.0)[0], first);
}

#[test]
fn clicking_the_preview_seeks_that_occurrence_and_preserves_a_paused_player() {
    let ctx = egui::Context::default();
    let mut app = score();
    app.player.paused = true;
    app.player.playing = false;
    let (bus, mut drain) = crate::control::command_bus();
    app.bus = Some(Arc::new(Mutex::new(bus)));
    settle(&mut app, &ctx, WIDE);
    click_player(&mut app, &ctx, WIDE, "Jumps off");
    let [_, preview] = columns(&mut app, &ctx, WIDE, 0.5);
    let first = highlight(&mut app, &ctx, WIDE).unwrap();
    let labels = frame(&mut app, &ctx, WIDE, vec![]);
    let row_x = |n: usize| labels.iter().find(|(t, _)| t.contains(&format!("Line-{n:02}"))).unwrap().1.left();
    let hit = first.center() + Vec2::new(row_x(preview[0].0) - row_x(0), 0.0);
    click(&mut app, &ctx, WIDE, hit, egui::PointerButton::Primary);
    let mut jumps = vec![];
    drain.drain(|c| {
        if let Command::SeekPlayer { file, seconds } = c {
            jumps.push((file, seconds));
        }
    });
    let target = (2 * preview[0].0) as f64;
    assert_eq!(jumps, vec![(19, target)]);
    assert_eq!(columns(&mut app, &ctx, WIDE, target)[0], preview);
    assert!(app.player.paused);
    let resized = Vec2::new(1040.0, 720.0);
    settle(&mut app, &ctx, resized);
    let mark = highlight(&mut app, &ctx, resized).unwrap();
    assert!(mark.right() < resized.x * 0.5);
    let frozen = columns(&mut app, &ctx, resized, target);
    assert_eq!(columns(&mut app, &ctx, resized, target), frozen);
    assert_eq!(columns(&mut app, &ctx, resized, 0.0)[0][0].0, 0);
}

#[test]
fn the_numbered_strip_uses_file_seconds_even_when_the_reader_is_detached() {
    let ctx = egui::Context::default();
    let mut app = score();
    for size in [WIDE, Vec2::new(812.0, 540.0)] {
        settle(&mut app, &ctx, size);
        app.show_mode.as_mut().unwrap().chart.manual_scroll();
        app.player.playing = false;
        app.player.paused = true;
        for (pos, start, end, label) in [
            (45.0, 40.0, 56.0, "Chorus 2"),
            (3.0, 0.0, 16.0, "Chorus 1"),
            (16.0, 16.0, 40.0, "Verse"),
            (70.0, 56.0, 70.0, "Coda"),
        ] {
            app.player.pos = pos;
            let mut raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                focused: true,
                ..Default::default()
            };
            eframe::App::raw_input_hook(&mut app, &ctx, &mut raw);
            let mut out = ctx.run_ui(raw, |ui| app.frame_ui(ui));
            out.textures_delta.clear();
            let (cell, strip) = out
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Rect(r) if r.fill == theme::CABLE_CYAN && r.rect.height() > 10.0 => {
                        Some((r.rect, s.clip_rect))
                    }
                    _ => None,
                })
                .expect("active section");
            let x = |t: f64| strip.left() + strip.width() * (t / 70.0) as f32;
            assert!((cell.left() - x(start)).abs() < 0.5 && (cell.right() - x(end)).abs() < 0.5);
            assert!(out.shapes.iter().any(|s| matches!(&s.shape, Shape::Circle(c)
                if c.fill == theme::ACCENT && (c.center.x - x(pos)).abs() < 0.5 && strip.contains(c.center))));
            assert!(
                texts_of(&out.shapes).iter().any(|(t, r)| t == label && cell.contains(r.center())),
                "missing {label} in the strip at {size:?}"
            );
        }
    }
}

#[test]
fn one_oversize_utf8_line_can_turn_at_wrapped_chords() {
    let ctx = egui::Context::default();
    let mut app = score();
    let song = &mut app.setlist.songs[0];
    song.notes = format!("{{c: Étude}}\n{}", "[Dm]Dämmerung [G]überm See ".repeat(ROWS));
    let size = Vec2::new(1024.0, 640.0);
    settle(&mut app, &ctx, size);
    for tag in (0..ROWS * 2).rev() {
        app.player.pos = tag as f64;
        let mark = highlight(&mut app, &ctx, size).unwrap_or_else(|| panic!("wrapped chord {tag}"));
        assert!(mark.right() < size.x * 0.5, "wrapped chord {tag} not on the left");
    }
}

#[test]
fn the_strip_stays_on_screen_with_just_song_markers_and_never_switches_a_part() {
    let mut app = score();
    let song = &mut app.setlist.songs[0];
    song.notes = "[Dm]Only a paper score".into();
    song.chart_timing.clear();
    let mut part = song.parts[0].clone();
    song.parts.clear();
    for (name, time) in [("Chorus", None), ("Break", Some(12.5)), ("Chorus", Some(23.0))] {
        part.name = name.into();
        part.at_seconds = time;
        song.parts.push(part.clone());
    }
    app.player.pos = 24.0;
    let active = app.setlist.active;
    let ctx = egui::Context::default();
    for layout in [StageLayout::Split, StageLayout::Musician, StageLayout::Performance, StageLayout::Controls] {
        app.setlist.songs[0].stage_layout = layout;
        settle(&mut app, &ctx, WIDE);
        let labels = frame(&mut app, &ctx, WIDE, vec![]);
        assert!(labels.iter().any(|(t, _)| t == "Chorus 2"), "missing marker in {layout:?}");
        assert_eq!(app.setlist.active, active);
        assert!(highlight(&mut app, &ctx, WIDE).is_none());
    }
    app.setlist.songs[0].parts[2].name = "Finale".into();
    assert!(frame(&mut app, &ctx, WIDE, vec![]).iter().any(|(t, _)| t == "Finale"));
    app.player.file += 1;
    assert!(!frame(&mut app, &ctx, WIDE, vec![]).iter().any(|(t, _)| t == "Finale"));
}

#[test]
fn both_columns_fit_beside_the_fixed_controls_on_short_music_stands() {
    let mut app = score();
    app.setlist.songs[0].sound_variants.push(crate::setlist::SoundGroup {
        instrument: "Keys".into(),
        rigs: vec![0, 1],
        selected: 0,
    });
    let ctx = egui::Context::default();
    for size in [Vec2::new(800.0, 480.0), Vec2::new(812.0, 540.0), Vec2::new(1280.0, 720.0)] {
        settle(&mut app, &ctx, size);
        let [left, right] = columns(&mut app, &ctx, size, 1.0);
        assert!(!left.is_empty() && !right.is_empty(), "missing preview at {size:?}");
        assert_eq!(left.last().unwrap().0 + 1, right[0].0);
        let moved = columns(&mut app, &ctx, size, 2.0 * right[0].0 as f64);
        assert_eq!(right, moved[0]);
    }
}

#[test]
fn laptop_split_keeps_a_preview_and_restores_it_after_manual_reading() {
    let mut app = score();
    app.setlist.songs[0].stage_layout = StageLayout::Split;
    let ctx = egui::Context::default();
    settle(&mut app, &ctx, WIDE);
    let read = |app: &mut DemoApp| frame(app, &ctx, WIDE, vec![]);
    let labels = read(&mut app);
    let preview = labels.iter().find(|(t, _)| t.starts_with("Next block")).expect("preview heading").1;
    let right = labels.iter().find(|(t, r)| t.contains("Line-") && r.left() >= preview.left() - 3.0).unwrap();
    let first = right.0.split_once("Line-").unwrap().1[..2].parse::<usize>().unwrap();
    tap(&mut app, &ctx, Key::ArrowDown, Modifiers::NONE);
    app.player.pos = (first * 2) as f64;
    let follow = read(&mut app).into_iter().find(|(t, _)| t == "Follow").unwrap().1;
    click(&mut app, &ctx, WIDE, follow.center(), egui::PointerButton::Primary);
    let after = read(&mut app);
    let moved = after.iter().find(|(t, _)| t == &right.0).unwrap().1;
    assert!(moved.left() < right.1.left());
    assert_eq!(moved.top(), right.1.top());
    assert!(after.iter().any(|(t, _)| t.starts_with("Next block")));
}
