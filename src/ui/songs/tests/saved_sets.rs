use super::library_groups::{browser, click, command, draw, files_named, group, SIZE};
use super::*;
use crate::ui::settings_and_dropdown_tests::{click_at, key, run_frame};
use std::fs;

fn save(dir: &Folder, name: &str, session: &Session) -> PathBuf {
    let path = Session::package_path(&dir.0, name).unwrap();
    session.save(&path).unwrap();
    path
}

fn has(app: &mut DemoApp, ctx: &egui::Context, label: &str) -> bool {
    draw(app, ctx).iter().any(|(t, _)| t.contains(label))
}

fn type_name(app: &mut DemoApp, ctx: &egui::Context, name: &str) {
    draw(app, ctx);
    assert!(ctx.text_edit_focused());
    run_frame(app, ctx, SIZE, command(Key::A));
    run_frame(app, ctx, SIZE, vec![egui::Event::Text(name.into())]);
}

#[test]
fn chooser_reads_only_setlists_and_rechecks_the_selection_before_open() {
    let dir = Folder::new();
    let mut rack = concert();
    rack.setlist.songs.clear();
    rack.setlist.active = None;
    assert!(!rack.setlist.is_empty(), "controls alone do not make a setlist");
    save(&dir, "Racks only", &rack);
    save(&dir, "Blank", &Session::default());
    let solo = package::extract(concert(), 1, "Midnight").unwrap();
    let package = save(&dir, "Solo", &solo);
    save(&dir, AUTOSAVE_NAME, &solo);
    let alias = dir.0.join("Shortcut.ksalat");
    std::os::unix::fs::symlink(&package, &alias).unwrap();
    fs::create_dir(dir.0.join("Broken.ksalat")).unwrap();
    let ctx = egui::Context::default();
    let mut app = browser(&dir);
    click(&mut app, &ctx, "Open setlist…");
    let menu = draw(&mut app, &ctx);
    assert!(menu.iter().any(|(t, _)| t == "Solo  ·  1 song"));
    for label in ["Racks only", "Blank", "Autosave", "Shortcut", "Broken"] {
        assert!(!menu.iter().any(|(t, _)| t.contains(label)));
    }
    click(&mut app, &ctx, "Solo  ·  1 song");
    assert!(has(&mut app, &ctx, "01    Midnight"));
    assert!(app.setlist.songs.is_empty() && app.open_session.is_none());
    save(&dir, "Solo", &rack);
    click(&mut app, &ctx, "Open setlist");
    assert!(has(&mut app, &ctx, "running order changed"));
    assert!(app.setlist.songs.is_empty() && app.open_session.is_none());
    click(&mut app, &ctx, "Cancel");
    save(&dir, "Solo", &solo);
    click(&mut app, &ctx, "Open setlist…");
    click(&mut app, &ctx, "Solo  ·  1 song");
    click(&mut app, &ctx, "Open setlist");
    assert_eq!(app.open_session.as_deref(), Some("Solo"));
    assert!(app.songs.sets.order && app.stage_view == StageView::Songs);
    assert_eq!(app.setlist.songs[0].name, "Midnight");
    assert!(!app.playing && !app.session_popover_open);
    app.set_rack_locked(true);
    app.setlist.songs[0].name = "Unsaved change".into();
    run_frame(&mut app, &ctx, SIZE, command(Key::S));
    assert_eq!(Session::load(&package).unwrap().setlist.songs[0].name, "Midnight");
}

#[test]
fn only_a_successful_open_stops_the_master_and_cues_even_an_autoplay_backing_silently() {
    let dir = Folder::new();
    let ctx = egui::Context::default();
    let mut app = browser(&dir);
    let mut song = Song::new("First", vec![Part::new("Start", vec![])]);
    song.backing = Some(dir.track("First.wav", 0.4));
    app.setlist.songs.push(song.clone());
    app.setlist.select(0, 0).unwrap();
    song.name = "Next".into();
    song.manual_start = false;
    song.backing = Some(dir.track("Next.wav", 0.7));
    let mut next = Session::default();
    next.setlist.songs.push(song);
    next.setlist.select(0, 0).unwrap();
    save(&dir, "Evening", &next);
    let bad = save(&dir, "Unavailable", &next);
    let mut rig = crate::player::selftest::Rig::new();
    let ctrl = crate::player::start(std::mem::replace(&mut rig.load, rtrb::RingBuffer::new(1).0));
    rig.engine.set_player_requests(ctrl.requests());
    app.player_ctrl = Some(ctrl);
    app.bus = Some(Arc::new(Mutex::new(std::mem::replace(&mut rig.bus, crate::control::command_bus().0))));
    app.toggle_master();
    app.load_song_backing(SongStart::Play);
    let wait = |app: &mut DemoApp, rig: &mut crate::player::selftest::Rig, silent: bool| {
        for _ in 0..500 {
            rig.run(512, 127, |samples, _, _| {
                if silent {
                    assert!(samples.iter().all(|&x| x == 0.));
                }
            });
            app.player = rig.state();
            if let Some(player) = app.song_player() {
                return player;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        panic!("no prepared file");
    };
    let first = wait(&mut app, &mut rig, false);
    assert!(app.playing && rig.engine.transport().playing && first.playing);
    click(&mut app, &ctx, "Open setlist…");
    click(&mut app, &ctx, "Evening  ·  1 song");
    click(&mut app, &ctx, "Cancel");
    click(&mut app, &ctx, "Save…");
    type_name(&mut app, &ctx, "Current");
    click(&mut app, &ctx, "Save with audio");
    click(&mut app, &ctx, "Setlist · Current");
    click(&mut app, &ctx, "Unavailable  ·  1 song");
    fs::write(bad.join(crate::session::SESSION_FILE), b"{").unwrap();
    click(&mut app, &ctx, "Open setlist");
    assert!(has(&mut app, &ctx, "Cannot open this setlist"));
    click(&mut app, &ctx, "Cancel");
    rig.run(4800, 113, |samples, _, _| assert!(samples.iter().all(|&v| v > 0.3)));
    app.player = rig.state();
    let still = app.song_player().unwrap();
    assert!(app.playing && rig.engine.transport().playing && still.playing);
    assert_eq!(first.file, still.file);
    assert!(still.pos > first.pos);
    assert_eq!(app.open_session.as_deref(), Some("Current"));
    click(&mut app, &ctx, "Setlist · Current");
    click(&mut app, &ctx, "Evening  ·  1 song");
    click(&mut app, &ctx, "Open setlist");
    let prepared = wait(&mut app, &mut rig, true);
    assert!(!app.playing && !app.counting_in && !rig.engine.transport().playing);
    assert_eq!(app.open_session.as_deref(), Some("Evening"));
    assert_ne!(prepared.file, first.file);
    assert!(!prepared.playing && !prepared.pending);
    assert_eq!(prepared.pos, 0.0);
}

#[test]
fn review_prepare_append_save_with_audio_and_reopen_stay_in_songs() {
    let dir = files_named(&["First Light", "Last Light"]);
    group(&dir, "Piano", &["First Light"]);
    let original = save(&dir, "Friday", &concert()).join(crate::session::SESSION_FILE);
    let before = fs::read(&original).unwrap();
    let mut app = browser(&dir);
    let ctx = egui::Context::default();
    click(&mut app, &ctx, "Piano");
    app.songs.query = "light".into();
    click(&mut app, &ctx, "Last Light");
    assert!(app.songs.previewing());
    click(&mut app, &ctx, "Open setlist…");
    click(&mut app, &ctx, "Friday  ·  2 songs");
    assert!(app.songs.previewing() && app.setlist.songs.is_empty());
    click(&mut app, &ctx, "Open setlist");
    assert!(app.songs.sets.order && !app.songs.previewing());
    assert!(app.stage_view == StageView::Songs && !app.session_popover_open);
    let active = app.setlist.clone();
    let request = app.player_request.clone();
    click(&mut app, &ctx, "01    Other");
    assert_eq!(app.setlist_edit_song, Some(0));
    assert_eq!(app.setlist, active);
    assert_eq!(app.player_request, request);
    click(&mut app, &ctx, "Prepare");
    assert_eq!(app.setlist.active, Some(SetlistPos { song: 0, part: 0 }));
    assert!(!app.playing);
    click(&mut app, &ctx, "Library");
    assert!(app.songs.folded.contains("Piano") && app.songs.query == "light");
    click(&mut app, &ctx, "Last Light");
    click(&mut app, &ctx, "+ Setlist");
    assert_eq!(app.setlist.songs.len(), 3);
    assert_eq!(app.setlist.active, Some(SetlistPos { song: 0, part: 0 }));
    click(&mut app, &ctx, "First Light");
    click(&mut app, &ctx, "Save…");
    type_name(&mut app, &ctx, "Saturday");
    click(&mut app, &ctx, "Save with audio");
    assert_eq!(app.open_session.as_deref(), Some("Saturday"));
    assert!(app.stage_view == StageView::Songs && app.songs.previewing());
    assert_eq!(fs::read(original).unwrap(), before);
    let target = Session::package_path(&dir.0, "Saturday").unwrap();
    let copy = Session::load(&target).unwrap();
    assert_eq!(
        copy.setlist.songs.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
        ["Other", "Midnight", "Last Light"]
    );
    assert!(copy.setlist.songs[2].backing_file().unwrap().unwrap().starts_with(&target));
    let mut reopened = browser(&dir);
    let ctx = egui::Context::default();
    click(&mut reopened, &ctx, "Open setlist…");
    click(&mut reopened, &ctx, "Saturday  ·  3 songs");
    click(&mut reopened, &ctx, "Open setlist");
    assert_eq!(reopened.setlist.songs[2].notes, copy.setlist.songs[2].notes);
    assert_eq!(reopened.setlist.songs[2].parts, copy.setlist.songs[2].parts);
    assert_eq!(reopened.autosave_target(), "Saturday");
    assert_eq!(reopened.stage_view, StageView::Songs);
    click(&mut reopened, &ctx, "Library");
    click(&mut reopened, &ctx, "Setlist · 3");
    assert!(has(&mut reopened, &ctx, "03    Last Light"));
    run_frame(&mut reopened, &ctx, SIZE, key(Key::F12));
    assert_eq!(reopened.stage_view, StageView::Setlist);
    click(&mut reopened, &ctx, "Song library");
    assert!(reopened.stage_view == StageView::Songs && !reopened.songs.sets.order);
}

#[test]
fn cancel_and_lock_protect_an_unsaved_set_and_its_preview() {
    let dir = files_named(&["First Light", "Last Light"]);
    save(&dir, "Friday", &concert());
    let mut app = browser(&dir);
    let ctx = egui::Context::default();
    click(&mut app, &ctx, "Save…");
    assert!(!app.songs.dialog_open(), "a file preview is not a set");
    click(&mut app, &ctx, "Open");
    click(&mut app, &ctx, "Last Light");
    let working = app.setlist.clone();
    let preview = app.songs.selected.clone();
    click(&mut app, &ctx, "Open");
    assert!(has(&mut app, &ctx, "Unsaved changes"));
    click(&mut app, &ctx, "Cancel");
    click(&mut app, &ctx, "Open setlist…");
    click(&mut app, &ctx, "Friday  ·  2 songs");
    assert!(has(&mut app, &ctx, "Unsaved changes"));
    run_frame(&mut app, &ctx, SIZE, key(Key::Escape));
    assert!(!app.songs.dialog_open());
    run_frame(&mut app, &ctx, SIZE, command(Key::S));
    type_name(&mut app, &ctx, "Uncommitted");
    run_frame(&mut app, &ctx, SIZE, key(Key::F12));
    assert_eq!(app.stage_view, StageView::Songs);
    click(&mut app, &ctx, "Cancel");
    assert!(app.open_session.is_none() && app.session_name.is_empty());
    assert!(!dir.0.join("Uncommitted.ksalat").exists());
    app.set_rack_locked(true);
    click(&mut app, &ctx, "Save…");
    assert!(!app.songs.dialog_open());
    click(&mut app, &ctx, "Open setlist…");
    click(&mut app, &ctx, "Friday  ·  2 songs");
    assert!(has(&mut app, &ctx, "Rack locked"));
    click(&mut app, &ctx, "Open setlist");
    click(&mut app, &ctx, "Cancel");
    assert_eq!(app.setlist, working);
    assert_eq!(app.songs.selected, preview);
    assert!(app.songs.previewing() && app.open_session.is_none() && !app.playing);
    app.set_rack_locked(false);
    click(&mut app, &ctx, "Open");
    click(&mut app, &ctx, "Open song");
    assert_eq!(app.setlist.songs[0].name, "Last Light");
}

#[test]
fn saving_rejects_recovery_invalid_and_rack_names_and_confirms_before_replacing() {
    let dir = files_named(&["Daylight"]);
    let ctx = egui::Context::default();
    let mut app = browser(&dir);
    save(&dir, "Patches", &Session::default());
    let saved = save(&dir, "Friday", &concert());
    let file = saved.join(crate::session::SESSION_FILE);
    let original = fs::read(&file).unwrap();
    click(&mut app, &ctx, "Open");
    for (name, reason) in [
        ("", "Enter a setlist name"),
        ("Autosave", "reserved for recovery"),
        ("../outside", "not a usable"),
        ("Patches", "session without songs"),
    ] {
        click(&mut app, &ctx, "Save…");
        type_name(&mut app, &ctx, name);
        click(&mut app, &ctx, "Save");
        assert!(has(&mut app, &ctx, reason));
        click(&mut app, &ctx, "Cancel");
    }
    let mut permissions = fs::metadata(&file).unwrap().permissions();
    let original_permissions = permissions.clone();
    permissions.set_readonly(true);
    fs::set_permissions(&file, permissions).unwrap();
    click(&mut app, &ctx, "Save…");
    type_name(&mut app, &ctx, "Friday");
    click(&mut app, &ctx, "Save");
    assert!(has(&mut app, &ctx, "read-only"));
    fs::set_permissions(&file, original_permissions).unwrap();
    click(&mut app, &ctx, "Save");
    click(&mut app, &ctx, "Back");
    click(&mut app, &ctx, "Save with audio");
    assert!(has(&mut app, &ctx, "Replace with audio"));
    click(&mut app, &ctx, "Cancel");
    assert_eq!(fs::read(&file).unwrap(), original);
    assert!(app.open_session.is_none());
    click(&mut app, &ctx, "Save…");
    type_name(&mut app, &ctx, "Friday");
    click(&mut app, &ctx, "Save");
    click(&mut app, &ctx, "Replace setlist");
    assert_eq!(app.open_session.as_deref(), Some("Friday"));
    assert_eq!(Session::load(&saved).unwrap().setlist.songs[0].name, "Daylight");
    assert!(app.stage_view == StageView::Songs && !app.songs.dialog_open());
}

fn labels_at(app: &mut DemoApp, ctx: &egui::Context, size: Vec2) -> Vec<(String, Rect)> {
    run_frame(app, ctx, size, vec![]);
    run_frame(app, ctx, size, vec![]);
    run_frame(app, ctx, size, vec![]).0
}

fn locate_at(app: &mut DemoApp, ctx: &egui::Context, size: Vec2, text: &str) -> Rect {
    let rect = labels_at(app, ctx, size)
        .into_iter()
        .rev()
        .find(|(t, _)| t == text)
        .unwrap_or_else(|| panic!("Missing {text} at {size:?}"))
        .1;
    assert!(Rect::from_min_size(Pos2::ZERO, size).contains_rect(rect), "{text} at {size:?}");
    rect
}

#[test]
fn long_orders_reveal_the_reviewed_song_once_on_open_and_after_an_append() {
    let dir = files_named(&["Encore"]);
    let mut set = concert();
    set.setlist.songs = (1..=36)
        .map(|n| Song::new(format!("Song {n}"), vec![Part::new("Main", vec![PartRig::new(0)])]))
        .collect();
    set.setlist.select(27, 0).unwrap();
    save(&dir, "Tour", &set);
    for size in [Vec2::new(800., 520.), SIZE] {
        let ctx = egui::Context::default();
        let mut app = browser(&dir);
        let find = |app: &mut DemoApp, text: &str| locate_at(app, &ctx, size, text);
        let press = |app: &mut DemoApp, text: &str| {
            let rect = find(app, text);
            click_at(app, &ctx, size, rect.center());
        };
        press(&mut app, "Open setlist…");
        press(&mut app, "Tour  ·  36 songs");
        press(&mut app, "Open setlist");
        let selected = find(&mut app, "28    Song 28");
        assert_eq!(app.setlist_edit_song, Some(27));
        let wheel = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: Vec2::new(0., 1600.),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: Modifiers::NONE,
        };
        run_frame(&mut app, &ctx, size, vec![egui::Event::PointerMoved(selected.center()), wheel]);
        find(&mut app, "01    Song 1");
        assert!(!labels_at(&mut app, &ctx, size).iter().any(|(t, _)| t == "28    Song 28"));
        press(&mut app, "Library");
        press(&mut app, "Encore");
        press(&mut app, "+ Setlist");
        // The global Setlist button opens F12. Use the tab beside Library.
        let library = find(&mut app, "Library");
        let tab = labels_at(&mut app, &ctx, size)
            .into_iter()
            .find(|(t, r)| {
                library.y_range().contains(r.center().y)
                    && matches!(t.as_str(), "Setlist · 37" | "Setlist 37" | "Setlist")
            })
            .unwrap()
            .1;
        assert!(library.right() < tab.left() && tab.right() < find(&mut app, "Refresh").left());
        click_at(&mut app, &ctx, size, tab.center());
        assert_eq!(app.stage_view, StageView::Songs);
        find(&mut app, "37    Encore");
        assert_eq!(app.setlist_edit_song, Some(36));
        assert_eq!(app.setlist.active, set.setlist.active);
        assert!(!app.playing);
    }
}

#[test]
fn compact_windows_keep_the_selector_save_and_both_panes_reachable() {
    let dir = files_named(&["Daylight"]);
    for size in [Vec2::new(760., 520.), Vec2::new(800., 520.), SIZE] {
        let ctx = egui::Context::default();
        let mut app = browser(&dir);
        let locate = |app: &mut DemoApp, text: &str| locate_at(app, &ctx, size, text);
        let choose = locate(&mut app, "Open setlist…");
        assert!(choose.right() < locate(&mut app, "Save…").left());
        let tab = locate(&mut app, "Setlist");
        assert!(locate(&mut app, "Library").right() < tab.left());
        assert!(tab.right() < locate(&mut app, "Refresh").left());
        click_at(&mut app, &ctx, size, tab.center());
        locate(&mut app, "No songs in this set yet.");
        let library = locate(&mut app, "Library");
        click_at(&mut app, &ctx, size, library.center());
        locate(&mut app, "+ Setlist");
        assert!(app.stage_view == StageView::Songs && app.songs.previewing());
    }
}
