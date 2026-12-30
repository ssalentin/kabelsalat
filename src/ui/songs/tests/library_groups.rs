use super::*;
use crate::ui::settings_and_dropdown_tests::{click_at, key, run_frame};
use serde_json::{json, Value};

fn files() -> Folder {
    files_named(&["Dawn", "Midnight", "Noon"])
}

pub(super) fn files_named(titles: &[&str]) -> Folder {
    let dir = Folder::new();
    let mut source = browser(&dir);
    for &title in titles {
        let mut s = concert();
        let recording = dir.track("Backing.wav", 0.4);
        s.setlist.songs[1].name = title.into();
        s.setlist.songs[1].backing = Some(recording.clone());
        source.apply_session(&s).unwrap();
        source.save_library_song(1, title, false).unwrap();
        std::fs::remove_file(recording).unwrap();
    }
    dir
}

pub(super) fn group(dir: &Folder, name: &str, members: &[&str]) {
    let songs = members.iter().map(|s| (*s).to_owned()).collect();
    groups::Edit::Create { name: name.into(), songs }.save(&dir.0).unwrap();
}

pub(super) fn browser(dir: &Folder) -> DemoApp {
    let mut app = DemoApp::new_with_sink(None);
    app.songs.change_dir(dir.0.clone());
    app.sessions_dir_override = Some(dir.0.clone());
    app.stage_view = StageView::Songs;
    app
}

pub(super) const SIZE: Vec2 = Vec2::new(1280.0, 800.0);
const TITLES: [&str; 8] =
    ["Copper Sky", "Paper Map", "River Signals", "Daylight", "Northbound", "Winter Garden", "Afterglow", "Still Water"];

fn sections() -> [(&'static str, &'static [&'static str]); 3] {
    [("Acoustic", &TITLES[..3]), ("Piano", &TITLES[3..6]), ("Studio", &TITLES[6..])]
}

pub(super) fn command(k: Key) -> Vec<egui::Event> {
    let mut events = key(k);
    for event in &mut events {
        if let egui::Event::Key { modifiers, .. } = event {
            *modifiers = Modifiers::COMMAND;
        }
    }
    events
}

pub(super) fn draw(app: &mut DemoApp, ctx: &egui::Context) -> Vec<(String, Rect)> {
    // Let the first-frame scale override and popup sizing pass settle.
    run_frame(app, ctx, SIZE, vec![]);
    run_frame(app, ctx, SIZE, vec![]);
    run_frame(app, ctx, SIZE, vec![]).0
}

pub(super) fn click(app: &mut DemoApp, ctx: &egui::Context, text: &str) {
    let labels = draw(app, ctx);
    let at = labels
        .iter()
        .rev()
        .find(|(t, _)| t == text)
        .unwrap_or_else(|| panic!("Missing {text} in {:?}", labels.iter().map(|(s, _)| s).collect::<Vec<_>>()));
    click_at(app, ctx, SIZE, at.1.center());
}

fn visible(app: &DemoApp) -> Vec<&str> {
    app.songs
        .catalog
        .as_ref()
        .unwrap()
        .visible(app.songs.group.as_deref(), &app.songs.query)
        .map(String::as_str)
        .collect()
}

/// Match only the library column, excluding the duplicate title in the preview.
fn library_labels(app: &mut DemoApp, ctx: &egui::Context) -> Vec<(String, Rect)> {
    let mut labels = draw(app, ctx);
    let divider = labels.iter().find(|(t, _)| t == "New group" || t == "Edit group").unwrap().1.right();
    labels.retain(|(_, r)| r.left() <= divider);
    labels
}

#[test]
fn all_songs_shows_counted_sections_after_grouping_an_alphabetical_library() {
    let dir = files_named(&TITLES);
    let ctx = egui::Context::default();
    let mut app = browser(&dir);
    let flat = library_labels(&mut app, &ctx);
    assert!(!flat.iter().any(|(t, _)| t == "Unassigned"));
    assert_eq!(app.songs.selected, Some(dir.0.join("Afterglow.ksalat-song")));

    for (name, members) in sections() {
        group(&dir, name, members);
    }
    click(&mut app, &ctx, "Refresh");
    let labels = library_labels(&mut app, &ctx);
    let find = |name| labels.iter().find(|(t, _)| t == name).unwrap_or_else(|| panic!("Missing {name}")).1;
    let mut bottom = find("Search songs").bottom();
    for (name, members) in sections() {
        let header = find(name);
        assert!(header.top() > bottom);
        assert!(labels.iter().any(|(t, r)| t == &members.len().to_string()
            && r.left() > header.right()
            && (r.center().y - header.center().y).abs() < 2.0));
        bottom = header.bottom();
        for &title in members {
            assert_eq!(labels.iter().filter(|(t, _)| t == title).count(), 1);
            let song = find(title);
            assert!(song.left() > header.left() && song.top() > bottom);
            bottom = song.bottom();
        }
    }
    assert!(find("Open").top() > bottom && find("+ Setlist").top() > bottom);
    assert_eq!(app.songs.selected, Some(dir.0.join("Copper Sky.ksalat-song")));
    assert!(app.setlist.is_empty());
}

#[test]
fn nested_long_titles_have_room_on_wide_stages_and_never_cover_the_count_or_actions() {
    let title = "The road along the river on a winter afternoon — alternate rehearsal version";
    let heading = "Friday afternoon rehearsals with the full rhythm section";
    let dir = files_named(&[title]);
    group(&dir, heading, &[title]);
    let mut app = browser(&dir);
    let ctx = egui::Context::default();
    for (w, h) in [(1280., 800.), (1896., 1030.), (800., 520.), (760., 520.)] {
        let size = Vec2::new(w, h);
        for _ in 0..3 {
            run_frame(&mut app, &ctx, size, vec![]);
        }
        let labels = run_frame(&mut app, &ctx, size, vec![]).0;
        let find =
            |name| labels.iter().find(|(t, _)| t == name).unwrap_or_else(|| panic!("Missing {name} at {size:?}")).1;
        let header = find(heading);
        let row = find(title);
        let count = labels.iter().find(|(t, r)| t == "1" && (r.center().y - header.center().y).abs() < 2.).unwrap().1;
        assert!(header.right() < count.left() && count.right() < w);
        assert!(row.left() > header.left() && row.top() > header.bottom() && row.right() <= count.right());
        assert!(row.bottom() < find("Open").top() && find("+ Setlist").bottom() <= h);
        if w >= 1280. {
            assert!(row.width() >= 242., "lost title space to the indent at {size:?} · {row:?}");
        }
    }
}

#[test]
fn shared_and_unassigned_rows_stay_unique_and_search_temporarily_opens_folds() {
    let dir = files();
    group(&dir, "Acoustic", &["Midnight"]);
    group(&dir, "Piano", &["Noon", "Midnight"]);
    group(&dir, "Studio", &["Midnight"]);
    let before = std::fs::read(dir.0.join(".kabelsalat-song-groups.json")).unwrap();
    let ctx = egui::Context::default();
    let mut app = browser(&dir);
    let labels = library_labels(&mut app, &ctx);
    let names = labels.iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>();
    for name in ["Dawn", "Noon", "Midnight", "Also in Piano · Studio", "Unassigned"] {
        assert_eq!(names.iter().filter(|&&t| t == name).count(), 1, "{names:?}");
    }
    assert_eq!(names.iter().filter(|&&t| t == "1 listed above · View group").count(), 2);
    assert_eq!(app.songs.selected, Some(dir.0.join("Midnight.ksalat-song")));
    click(&mut app, &ctx, "Acoustic");
    click(&mut app, &ctx, "Unassigned");
    let folded = library_labels(&mut app, &ctx);
    assert!(!folded.iter().any(|(t, _)| t == "Midnight" || t == "Dawn"));
    assert!(app.songs.previewing() && app.songs.selected == Some(dir.0.join("Midnight.ksalat-song")));
    app.songs.query = " mid ".into();
    let matches = library_labels(&mut app, &ctx);
    assert_eq!(matches.iter().filter(|(t, _)| t == "Midnight").count(), 1);
    assert!(!matches.iter().any(|(t, _)| t == "Unassigned" || t == "Piano"));
    app.songs.query = "DAW".into();
    let matches = library_labels(&mut app, &ctx);
    assert!(matches.iter().any(|(t, _)| t == "Dawn"));
    assert_eq!(app.songs.selected, Some(dir.0.join("Dawn.ksalat-song")));
    app.songs.query.clear();
    click(&mut app, &ctx, "Refresh");
    let labels = library_labels(&mut app, &ctx);
    assert!(!labels.iter().any(|(t, _)| t == "Midnight" || t == "Dawn"));
    assert_eq!(app.songs.selected, Some(dir.0.join("Noon.ksalat-song")));
    click(&mut app, &ctx, "1 listed above · View group");
    let named = library_labels(&mut app, &ctx);
    assert_eq!(app.songs.group.as_deref(), Some("Studio"));
    assert!(named.iter().any(|(t, _)| t == "Midnight"));
    assert!(named.iter().any(|(t, _)| t == "Also in Acoustic · Piano"));
    assert!(!named.iter().any(|(t, _)| t == "Unassigned" || t == "Acoustic"));
    assert_eq!(std::fs::read(dir.0.join(".kabelsalat-song-groups.json")).unwrap(), before);
    let other = Folder::new();
    app.songs.change_dir(other.0.clone());
    assert!(app.songs.folded.is_empty());
}

#[test]
fn keyboard_folds_and_reaches_the_last_row_on_a_compact_screen() {
    let dir = files_named(&TITLES);
    for (name, members) in sections() {
        group(&dir, name, members);
    }
    let mut app = browser(&dir);
    let ctx = egui::Context::default();
    let size = Vec2::new(760.0, 520.0);
    let frame = |app: &mut DemoApp, events| {
        run_frame(app, &ctx, size, events);
        run_frame(app, &ctx, size, vec![]);
        run_frame(app, &ctx, size, vec![]).0
    };
    let initial = frame(&mut app, vec![]);
    assert!(!initial.iter().any(|(t, _)| t == "Still Water"));
    frame(&mut app, command(Key::F));
    assert!(ctx.text_edit_focused());
    frame(&mut app, key(Key::ArrowDown));
    frame(&mut app, key(Key::Enter));
    assert!(app.songs.folded.contains("Acoustic"));
    // Two more headings and five songs, including rows below the fold.
    for _ in 0..7 {
        frame(&mut app, key(Key::ArrowDown));
    }
    assert_eq!(app.songs.selected, Some(dir.0.join("Copper Sky.ksalat-song")));
    let scrolled = frame(&mut app, vec![]);
    assert!(scrolled.iter().any(|(t, _)| t == "Still Water"));
    frame(&mut app, key(Key::Enter));
    assert_eq!(app.songs.selected, Some(dir.0.join("Still Water.ksalat-song")));
    frame(&mut app, key(Key::ArrowUp));
    frame(&mut app, key(Key::Enter));
    assert_eq!(app.songs.selected, Some(dir.0.join("Afterglow.ksalat-song")));
    assert!(app.stage_view == StageView::Songs && !app.playing && app.setlist.is_empty());
}

#[test]
fn keyboard_edit_and_search_stay_in_songs_and_leave_transport_alone() {
    let dir = files();
    let mut app = browser(&dir);
    let ctx = egui::Context::default();
    let shortcut = |app: &mut DemoApp, k| {
        run_frame(app, &ctx, SIZE, command(k));
        draw(app, &ctx);
    };
    draw(&mut app, &ctx);
    shortcut(&mut app, Key::E);
    assert!(app.songs.editor.is_some());
    run_frame(&mut app, &ctx, SIZE, vec![egui::Event::Text("Trio".into())]);
    run_frame(&mut app, &ctx, SIZE, key(Key::Tab));
    run_frame(&mut app, &ctx, SIZE, vec![egui::Event::Text("noo".into())]);
    let labels = draw(&mut app, &ctx);
    assert!(labels.iter().any(|(s, _)| s == "noo"));
    run_frame(&mut app, &ctx, SIZE, key(Key::Tab));
    run_frame(&mut app, &ctx, SIZE, key(Key::Space));
    assert!(!app.playing && app.stage_view == StageView::Songs);
    click(&mut app, &ctx, "Create group");
    draw(&mut app, &ctx);
    assert_eq!(visible(&app), ["Noon"]);
    shortcut(&mut app, Key::E);
    run_frame(&mut app, &ctx, SIZE, vec![egui::Event::Text("Solo".into())]);
    run_frame(&mut app, &ctx, SIZE, key(Key::Enter));
    draw(&mut app, &ctx);
    assert_eq!(app.songs.group.as_deref(), Some("Solo"));
    shortcut(&mut app, Key::G);
    assert!(app.songs.group.is_none());
    shortcut(&mut app, Key::G);
    assert_eq!(app.songs.group.as_deref(), Some("Solo"));
    shortcut(&mut app, Key::F);
    run_frame(&mut app, &ctx, SIZE, vec![egui::Event::Text("daw".into())]);
    assert_eq!(app.songs.query, "daw");
    assert!(visible(&app).is_empty());
}

#[test]
fn edit_membership_refresh_restart_and_remove_from_the_song_browser() {
    let dir = files();
    let mut app = browser(&dir);
    let ctx = egui::Context::default();
    click(&mut app, &ctx, "New group");
    draw(&mut app, &ctx);
    assert!(app.songs.editor.is_some());
    run_frame(&mut app, &ctx, SIZE, key(Key::Escape));
    assert!(app.songs.editor.is_none() && app.stage_view == StageView::Songs);
    click(&mut app, &ctx, "New group");
    draw(&mut app, &ctx);
    run_frame(&mut app, &ctx, SIZE, vec![egui::Event::Text("Winds".into())]);
    click(&mut app, &ctx, "Dawn");
    click(&mut app, &ctx, "Midnight");
    click(&mut app, &ctx, "Create group");
    click(&mut app, &ctx, "Refresh");
    draw(&mut app, &ctx);
    assert_eq!(app.songs.group.as_deref(), Some("Winds"));
    assert_eq!(visible(&app), ["Dawn", "Midnight"]);
    assert!(app.setlist.is_empty());

    let mut app = browser(&dir);
    let ctx = egui::Context::default();
    draw(&mut app, &ctx);
    assert_eq!(visible(&app), ["Dawn", "Midnight", "Noon"]);
    click(&mut app, &ctx, "All songs  ·  3");
    click(&mut app, &ctx, "Winds  ·  2");
    assert_eq!(visible(&app), ["Dawn", "Midnight"]);
    app.songs.query = " mid ".into();
    draw(&mut app, &ctx);
    assert_eq!(visible(&app), ["Midnight"]);
    assert_eq!(app.songs.selected, Some(dir.0.join("Midnight.ksalat-song")));
    app.songs.query = "NOO".into();
    let labels = draw(&mut app, &ctx);
    assert!(visible(&app).is_empty() && app.songs.selected.is_none());
    assert!(!labels.iter().any(|(s, _)| s == "Open" || s == "+ Setlist"));
    click(&mut app, &ctx, "Winds  ·  2");
    click(&mut app, &ctx, "All songs  ·  3");
    assert_eq!(visible(&app), ["Noon"]);
    app.songs.query.clear();
    click(&mut app, &ctx, "All songs  ·  3");
    click(&mut app, &ctx, "Winds  ·  2");
    click(&mut app, &ctx, "Edit group");
    click(&mut app, &ctx, "Dawn");
    click(&mut app, &ctx, "Noon");
    click(&mut app, &ctx, "Save changes");
    assert_eq!(visible(&app), ["Midnight", "Noon"]);
    click(&mut app, &ctx, "Edit group");
    click(&mut app, &ctx, "Remove group…");
    click(&mut app, &ctx, "Back");
    click(&mut app, &ctx, "Cancel");
    assert!(app.songs.editor.is_none());
    assert_eq!(visible(&app), ["Midnight", "Noon"]);
    click(&mut app, &ctx, "Edit group");
    click(&mut app, &ctx, "Remove group…");
    click(&mut app, &ctx, "Remove group");
    assert_eq!(visible(&app), ["Dawn", "Midnight", "Noon"]);
    assert!(Catalog::read(&dir.0).groups.is_empty());
    assert!(app.setlist.is_empty() && app.undo_past.is_empty());
}

#[test]
fn the_editor_preserves_other_assignments_and_refresh_recovers_from_a_missing_group() {
    let dir = files();
    let mut app = browser(&dir);
    let ctx = egui::Context::default();
    let write = |v| serde_json::from_value::<groups::Edit>(v).unwrap().save(&dir.0).unwrap();
    write(json!({"op":"create","name":"Set","songs":["Dawn"]}));
    click(&mut app, &ctx, "All songs  ·  3");
    click(&mut app, &ctx, "Set  ·  1");
    click(&mut app, &ctx, "Edit group");
    click(&mut app, &ctx, "Noon");
    // A separate, headless editor can save while the dialog is open.
    write(json!({"op":"update","name":"Set","add":["Midnight"]}));
    click(&mut app, &ctx, "Save changes");
    assert_eq!(visible(&app), ["Dawn", "Midnight", "Noon"]);
    write(json!({"op":"remove","name":"Set"}));
    click(&mut app, &ctx, "Refresh");
    assert!(app.songs.group.is_none());
    assert_eq!(visible(&app), ["Dawn", "Midnight", "Noon"]);
}

#[test]
fn filtering_and_review_keep_the_rendering_player_running_and_preserve_every_rack() {
    let dir = files();
    let mut app = browser(&dir);
    let mut live = concert();
    let track = dir.track("Live.wav", 0.4);
    live.setlist.songs[1].backing = Some(track.clone());
    app.apply_session(&live).unwrap();
    app.set_active_rig(3);
    let before = app.setlist.clone();
    let zones = app.rig_zones;
    let mut rig = crate::player::selftest::Rig::new();
    let mut data = crate::player::load_file(std::path::Path::new(&track)).unwrap();
    data.id = 19;
    rig.load(data);
    rig.run(2400, 127, |_, _, _| {});
    app.bus = Some(Arc::new(Mutex::new(std::mem::replace(&mut rig.bus, crate::control::command_bus().0))));
    app.player_request = Some((19, track.clone()));
    app.player = rig.engine.player_pub();
    let start = app.song_player().unwrap();
    assert!(start.playing);
    let ctx = egui::Context::default();
    concert().save(&dir.0.join("Evening.ksalat")).unwrap();
    click(&mut app, &ctx, "Open setlist…");
    click(&mut app, &ctx, "Evening  ·  2 songs");
    click(&mut app, &ctx, "Cancel");
    click(&mut app, &ctx, "Setlist · 2");
    click(&mut app, &ctx, "01    Other");
    assert_eq!(app.setlist_edit_song, Some(0));
    assert_eq!(app.setlist, before);
    click(&mut app, &ctx, "Library");
    let edit = json!({"action":"edit_song_group","group":{"op":"create","name":"Duo","songs":["Dawn","Noon"]}});
    assert!(tool_action_changes_only_system("manage_setlist", &edit));
    assert!(!tool_action_is_read_only("manage_setlist", &edit));
    assert!(crate::bridge::refused_while_paused(&json!({"op":"ui","tool":"manage_setlist","args":edit})));
    app.set_rack_locked(true);
    let reply: Value = serde_json::from_str(&app.exec_tool("manage_setlist", &edit)).unwrap();
    assert_eq!(reply["songs"], json!(["Dawn", "Noon"]));
    assert!(app.songs.group.is_none());
    click(&mut app, &ctx, "Duo");
    assert!(!app.songs.previewing() && app.songs.folded.contains("Duo"));
    app.songs.query = "daw".into();
    click(&mut app, &ctx, "Dawn");
    click(&mut app, &ctx, "Chart");
    app.songs.query.clear();
    let folded = library_labels(&mut app, &ctx);
    assert!(!folded.iter().any(|(t, _)| t == "Dawn"));
    assert!(app.songs.previewing());
    click(&mut app, &ctx, "Back to current set");
    click(&mut app, &ctx, "All songs  ·  3");
    click(&mut app, &ctx, "Duo  ·  2");
    assert!(!app.songs.previewing(), "a live set must wait for an explicit review");
    click(&mut app, &ctx, "Dawn");
    click(&mut app, &ctx, "Chart");
    assert!(app.songs.previewing());
    let rename = json!({"action":"edit_song_group","group":{"op":"update","name":"Duo","rename_to":"Pair"}});
    assert!(app.exec_tool("manage_setlist", &rename).contains("Pair"));
    assert_eq!(app.songs.group.as_deref(), Some("Pair"));
    let query = json!({"what":"songs","group":"Pair","filter":"NO"});
    let reply: Value = serde_json::from_str(&app.exec_tool("inspect", &query)).unwrap();
    assert_eq!(reply["songs"], json!(["Noon"]));
    assert!(!crate::bridge::refused_while_paused(&json!({"op":"ui","tool":"inspect","args":query})));
    assert!(app.songs.previewing());
    app.songs.query = "no".into();
    draw(&mut app, &ctx);
    assert!(!app.songs.previewing() && app.songs.selected.is_none());
    click(&mut app, &ctx, "Noon");
    click(&mut app, &ctx, "Chart");
    click(&mut app, &ctx, "Refresh");
    rig.run(4800, 113, |samples, _, _| assert!(samples.iter().all(|v| *v > 0.3)));
    let end = rig.engine.player_pub();
    assert!(end.playing && end.file == start.file);
    assert!((end.pos - start.pos - 0.1).abs() < 0.0001, "{} → {}", start.pos, end.pos);
    assert_eq!(app.player_request, Some((19, track)));
    assert_eq!(app.setlist, before);
    assert_eq!((app.active_rig, app.rig_zones), (3, zones));
    assert!(app.undo_past.is_empty());
}

#[test]
fn grouped_open_and_append_use_the_original_chart_recording_and_rack_choices() {
    let dir = files();
    let mut app = browser(&dir);
    let ctx = egui::Context::default();
    let name = "Midnight";
    let original = Session::song_path(&dir.0, name).unwrap();
    let file = Session::load_song_file(&original).unwrap();
    let song = &file.setlist.songs[0];
    let track = song.backing_file().unwrap().unwrap();
    let bytes = std::fs::read(&track).unwrap();
    let metadata = std::fs::metadata(&track).unwrap();
    let folder = dir.0.join("Groups/Winds");
    std::fs::create_dir_all(&folder).unwrap();
    std::os::unix::fs::symlink("../../Midnight.ksalat-song", folder.join("Midnight.ksalat-song")).unwrap();
    click(&mut app, &ctx, "All songs  ·  3");
    click(&mut app, &ctx, "Winds  ·  1");
    assert_eq!(app.songs.selected.as_ref(), Some(&original));
    click(&mut app, &ctx, "Winds  ·  1");
    click(&mut app, &ctx, "All songs  ·  3");
    click(&mut app, &ctx, "Winds");
    assert!(app.songs.folded.contains("Winds"));
    assert_eq!(app.songs.selected.as_ref(), Some(&original));
    click(&mut app, &ctx, "Open");
    assert_eq!(app.rig_count(), 3);
    assert_eq!(app.rig_name(1), "Organ");
    assert!(app.rig_zones[1].live && !app.rig_zones[0].live);
    click(&mut app, &ctx, "Winds");
    assert!(!app.songs.folded.contains("Winds"));
    assert_eq!(app.songs.selected.as_ref(), Some(&original));
    click(&mut app, &ctx, "+ Setlist");
    assert_eq!(app.setlist.songs.len(), 2);
    assert_eq!(app.rig_count(), 3);
    assert_eq!(app.setlist.active, Some(SetlistPos { song: 0, part: 0 }));
    let remove = groups::Edit::Remove { name: "Winds".into() };
    app.songs.save_group(&remove, EditBy::User).unwrap();
    for copy in &app.setlist.songs {
        assert_eq!(copy.notes, song.notes);
        assert_eq!(copy.chart_timing, song.chart_timing);
        assert_eq!(copy.parts, song.parts);
        assert_eq!(copy.sound_variants, song.sound_variants);
        assert_eq!(copy.backing_file().unwrap().as_ref(), Some(&track));
    }
    use std::os::unix::fs::MetadataExt;
    assert_eq!(std::fs::metadata(&track).unwrap().ino(), metadata.ino());
    assert_eq!(std::fs::read(track).unwrap(), bytes);
    assert_eq!(visible(&app), ["Dawn", "Midnight", "Noon"]);
    let other = Folder::new();
    app.songs.query = "Dawn".into();
    app.songs.change_dir(other.0.clone());
    draw(&mut app, &ctx);
    assert!(visible(&app).is_empty() && app.songs.group.is_none() && app.songs.query.is_empty());
}
