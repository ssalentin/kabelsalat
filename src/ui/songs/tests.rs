use super::*;
use crate::control::{merge_rigs, Rig};
use crate::setlist::{ChartTimingInput, SoundGroup, StageLayout};
use crate::transport::TimeSig;

mod library_groups;
mod saved_sets;

struct Folder(PathBuf);
impl Folder {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "ksalat-song-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn track(&self, name: &str, sample: f32) -> String {
        let path = self.0.join(name);
        let clip = crate::analysis::Clip { sample_rate: 48000, channels: 1, samples: vec![sample; 48_000] };
        std::fs::write(&path, clip.wav()).unwrap();
        path.to_string_lossy().into_owned()
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn concert() -> Session {
    let racks: Vec<_> = ["Unused", "Piano", "Organ", "Pad"]
        .into_iter()
        .map(|name| {
            let mut graph = Graph::default();
            let k = graph.add_node(NodeKind::Keys, name_bytes("Keys"));
            let p =
                graph.add_node(NodeKind::Clap { plugin_id: crate::control::ClapId::new(SURGE_ID) }, name_bytes(name));
            let m = graph.add_node(NodeKind::MasterOut, name_bytes("Master"));
            graph.connect_with_id(1, PortRef { node: k, port: 0 }, PortRef { node: p, port: 0 }, CPortKind::Midi);
            graph.connect_with_id(2, PortRef { node: p, port: 0 }, PortRef { node: m, port: 0 }, CPortKind::Audio);
            Rig::new(name, graph, None)
        })
        .collect();
    let mut s = Session::new("Tour", merge_rigs(&racks));
    s.rig_names = racks.iter().map(|r| r.name.clone()).collect();
    s.rig_devices = vec![None, Some(4), Some(4), Some(5)];
    s.set_hw_ports([(4, "Lower".into()), (5, "Upper".into()), (6, "Not used".into())].into_iter().collect());
    s.setlist.songs.push(Song::new("Other", vec![Part::new("Main", vec![PartRig::new(0)])]));
    let mut intro = Part::new("Intro", vec![PartRig { level: 0.6, key_hi: 64, transpose: 5, ..PartRig::new(1) }]);
    intro.set_param(4, P_LEVEL, 0.65);
    intro.set_plugin_param(4, 107, 0.32);
    let mut chorus = Part::new("Chorus", vec![PartRig::new(1), PartRig::new(3)]);
    chorus.at_seconds = Some(0.5);
    let mut song = Song::new("Midnight", vec![intro, chorus]);
    song.manual_start = true;
    song.follow_parts = true;
    song.backing_gain = Some(0.54);
    song.bpm = Some(112.);
    song.time_sig = Some(TimeSig { num: 6, den: 8 });
    song.notes = "[Dm][G]".into();
    song.chart_timing = ChartTimingInput::Tsv("seconds\tchord\n0\tDm\n0.5\tG".into()).resolve(&song.notes).unwrap();
    song.stage_layout = StageLayout::Musician;
    song.sound_variants = vec![SoundGroup { instrument: "Lower".into(), rigs: vec![1, 2], selected: 2 }];
    s.setlist.songs.push(song);
    s.setlist.select(1, 1);
    s.setlist.set_program_selects_song(6, true);
    s
}

#[test]
fn export_projects_only_needed_racks_and_import_restores_the_whole_arrangement() {
    let dir = Folder::new();
    let mut s = concert();
    for id in [1, 4, 7, 10] {
        s.set_plugin_state(id, SURGE_ID, vec![id as u8; 128]);
    }
    let track = dir.track("Backing.wav", 0.25);
    s.setlist.songs[1].backing = Some(track.clone());
    let saved = package::extract(s.clone(), 1, "Midnight").unwrap();
    assert_eq!(saved.rig_names, ["Piano", "Organ", "Pad"]);
    assert_eq!(saved.plugin_states().len(), 3);
    assert_eq!(saved.plugin_state(4).unwrap().data, vec![7; 128]);
    assert_eq!(saved.rig_devices, [Some(4), Some(4), Some(5)]);
    assert_eq!(saved.hw_ports().len(), 2);
    assert!(saved.setlist.controls.is_empty());
    assert_eq!(saved.setlist.active, Some(SetlistPos { song: 0, part: 0 }));
    let path = Session::song_path(&dir.0, "Midnight").unwrap();
    saved.save_with_backings(&path, true).unwrap();
    std::fs::remove_file(track).unwrap();
    Session::preview_song(&path, |info| {
        assert_eq!(info.plugin_states().len(), 3);
        assert!(info.plugin_states().iter().all(|p| p.data.is_empty()));
        assert_eq!(info.rig_names, saved.rig_names);
    })
    .unwrap();
    let loaded = Session::load_song(&dir.0, "Midnight").unwrap();
    let song = &loaded.setlist.songs[0];
    assert!(song.backing_file().unwrap().unwrap().is_file());
    assert!(song.manual_start && song.follow_parts);
    assert_eq!(song.parts[0].plugin_params[0].node, 1);
    assert_eq!(song.parts[0].rigs[0].transpose, 5);
    assert_eq!(song.sound_variants[0].rigs, [0, 1]);
    assert_eq!(song.sound_variants[0].selected, 1);
    assert_eq!(song.parts[1].at_seconds, Some(0.5));
    assert_eq!(song.chart_timing, s.setlist.songs[1].chart_timing);
    let mut target = package::extract(s.clone(), 0, "Opener").unwrap();
    target.setlist.set_program_selects_song(2, true);
    let added = package::merge(&target, &loaded, true).unwrap();
    assert_eq!((added.shared, added.added), (0, 3));
    let out = added.session;
    assert_eq!(out.setlist.songs[1].parts, s.setlist.songs[1].parts);
    assert_eq!(out.setlist.songs[1].sound_variants, s.setlist.songs[1].sound_variants);
    assert_eq!(out.setlist.active, target.setlist.active);
    assert_eq!(out.setlist.controls, target.setlist.controls);
    assert_eq!(out.plugin_states(), s.plugin_states());
    let again = package::merge(&out, &loaded, true).unwrap();
    assert_eq!((again.shared, again.added), (3, 0));
    let mut changed = loaded.clone();
    changed.set_plugin_state(1, SURGE_ID, vec![42]);
    let other_patch = package::merge(&out, &changed, true).unwrap();
    assert_eq!((other_patch.shared, other_patch.added), (2, 1));
    assert_eq!(other_patch.session.setlist.songs[2].parts[0].rigs[0].rig, 4);
    assert_eq!(other_patch.session.setlist.songs[2].parts[0].params[0].node, 13);
    let separate = package::merge(&out, &loaded, false).unwrap();
    assert_eq!((separate.shared, separate.added), (0, 3));
}

#[test]
fn opening_from_an_empty_session_recalls_the_first_part_and_never_redirects_autosave() {
    let dir = Folder::new();
    let mut app = DemoApp::new_with_sink(None);
    app.songs.dir = dir.0.clone();
    let mut s = concert();
    s.setlist.songs[1].backing = Some(dir.track("Backing.wav", 0.4));
    app.apply_session(&s).unwrap();
    app.save_library_song(1, "Midnight", false).unwrap();
    assert!(app.save_library_song(1, "Midnight", false).is_err());
    assert!(app.save_library_song(1, "../Outside", false).is_err());
    app.apply_session(&Session::default()).unwrap();
    app.open_session = Some("Do not touch".into());
    app.open_session_dir = Some(dir.0.clone());
    app.only_shown_rig = true;
    app.set_bpm(93.0);
    app.open_library_song("Midnight", EditBy::User).unwrap();
    assert_eq!(app.autosave_target(), AUTOSAVE_NAME);
    assert_eq!(app.rig_count(), 3);
    assert_eq!(app.rig_name(0), "Piano");
    assert_eq!(app.rig_name(1), "Organ");
    assert_eq!(app.setlist.current().unwrap().1.name, "Intro");
    assert_eq!(app.bpm, 112.);
    assert_eq!(app.time_sig.num, 6);
    assert!(app.rig_zones[1].live && !app.rig_zones[0].live && !app.rig_zones[2].live);
    assert_eq!(app.rig_zones[1].transpose, 5);
    assert_eq!(app.focus_rig(), None);
    assert!(!app.playing);
    assert!(app.active_backing().unwrap().1.ends_with("Midnight.ksalat-song/audio/Backing.flac"));
    assert!(app.open_library_song("Missing", EditBy::User).is_err());
    assert_eq!(app.setlist.songs[0].name, "Midnight");
    let result = app.add_library_song("Midnight", true, EditBy::User).unwrap();
    assert_eq!((result.shared, result.added), (3, 0));
    assert_eq!(app.setlist.songs.len(), 2);
    app.undo_agent(true).unwrap();
    assert_eq!(app.setlist.songs.len(), 1);
    app.undo_agent(true).unwrap();
    assert!(app.setlist.is_empty());
    assert_eq!(app.autosave_target(), "Do not touch");
    assert_eq!(app.open_session_dir.as_ref(), Some(&dir.0));
    assert_eq!(app.bpm, 93.0);
    assert!(app.only_shown_rig);
    app.undo_agent(false).unwrap();
    assert_eq!(app.setlist.songs[0].name, "Midnight");
    assert_eq!(app.autosave_target(), AUTOSAVE_NAME);
    assert!(app.open_session_dir.is_none() && !app.only_shown_rig);
    assert_eq!(app.bpm, 112.0);
}

#[test]
fn ordinary_session_save_keeps_distinct_recordings_from_two_library_entries() {
    let dir = Folder::new();
    let mut session = Session::default();
    for (name, sample) in [("First", 0.3), ("Second", 0.4)] {
        let mut source = concert();
        source.setlist.songs[0].backing = Some(dir.track("Song.wav", sample));
        let copy = package::extract(source, 0, name).unwrap();
        copy.save_with_backings(&Session::song_path(&dir.0, name).unwrap(), true).unwrap();
        let song = Session::load_song(&dir.0, name).unwrap();
        session =
            if session.setlist.is_empty() { song } else { package::merge(&session, &song, true).unwrap().session };
    }
    let target = Session::package_path(&dir.0, "Tour").unwrap();
    session.save(&target).unwrap();
    let saved = Session::load(&target).unwrap();
    let tracks: Vec<_> = saved.setlist.songs.iter().map(|s| s.backing_file().unwrap().unwrap()).collect();
    assert!(tracks.iter().all(|p| p.starts_with(&target)));
    assert_ne!(std::fs::read(&tracks[0]).unwrap(), std::fs::read(&tracks[1]).unwrap());
    saved.save(&target).unwrap();
    assert!(tracks.iter().all(|p| p.is_file()));
}

#[test]
fn same_surge_patch_at_different_host_tempos_is_shared_but_state_and_samples_stay_distinct() {
    fn state(bpm: &str, knob: u8, sample: u8) -> Vec<u8> {
        let xml = format!(r#"<patch><tempoOnSave v="{bpm}" /><level v="{knob}" /></patch>"#);
        let mut bytes = vec![0; 32];
        bytes[..4].copy_from_slice(b"sub3");
        bytes[4..8].copy_from_slice(&(xml.len() as u32).to_le_bytes());
        bytes.extend(xml.into_bytes());
        bytes.push(sample);
        bytes
    }
    let mut current = package::extract(concert(), 0, "One").unwrap();
    let mut incoming = current.clone();
    current.set_plugin_state(1, SURGE_ID, state("96.000001", 7, 42));
    for (blob, reused) in [
        (state("120.000000", 7, 42), true),
        (state("120.000000", 8, 42), false),
        (state("120.000000", 7, 12), false),
        (b"sub3".to_vec(), false),
        (state("oops", 7, 42), false),
    ] {
        incoming.set_plugin_state(1, SURGE_ID, blob);
        let result = package::merge(&current, &incoming, true).unwrap();
        assert_eq!(result.shared, usize::from(reused));
        assert_eq!(result.session.plugin_state(1), current.plugin_state(1));
    }
}

#[test]
fn assign_a_saved_rack_keeps_the_whole_set_and_the_saved_song_survives_preset_deletion() {
    let dir = Folder::new();
    let mut app = DemoApp::new_with_sink(None);
    app.rig_presets_dir = dir.0.clone();
    app.songs.dir = dir.0.clone();
    let mut source = concert();
    source.set_plugin_state(1, SURGE_ID, vec![61, 62, 63]);
    app.apply_session(&source).unwrap();
    app.rig_mix[0].vol = 0.55;
    let preset = app.capture_rig_preset(0, "Layer").unwrap();
    assert!(preset.session.setlist.is_empty());
    let path = crate::session::RigPreset::package_path(&dir.0, "Layer").unwrap();
    preset.save(&path).unwrap();
    let original = app.setlist.clone();
    let r = app.assign_saved_rack(1, 1, "Layer").unwrap();
    assert_eq!(r, 4);
    assert_eq!(app.setlist.songs[0], original.songs[0]);
    assert_eq!(app.setlist.songs[1].parts[0], original.songs[1].parts[0]);
    assert_eq!(app.setlist.active, original.active);
    assert_eq!(app.setlist.controls, original.controls);
    assert!(app.rig_zones[r].live);
    assert_eq!(app.setlist.current().unwrap().1.rigs.last().unwrap().level, 0.55);
    app.save_library_song(1, "Live", false).unwrap();
    std::fs::remove_dir_all(path).unwrap();
    app.open_library_song("Live", EditBy::User).unwrap();
    app.select_setlist(0, 1).unwrap();
    assert_eq!(app.rig_count(), 4);
    assert_eq!(app.rig_name(3), "Unused");
    assert_eq!(app.rig_mix[3].vol, 0.55);
    let restored = app.capture_session("Reloaded").unwrap();
    let node = restored.graph.nodes.iter().find(|n| n.rig == 3 && n.kind.is_hosted_voice()).unwrap();
    assert_eq!(
        restored.plugin_state(node.id).unwrap().data,
        [61, 62, 63],
        "even an unavailable worker must not lose the patch"
    );
}

#[test]
fn filtering_never_opens_a_hidden_file_and_builds_preserve_the_preview() {
    let dir = Folder::new();
    for name in ["Dawn", "Midnight"] {
        let song = package::extract(concert(), 0, name).unwrap();
        song.save(&Session::song_path(&dir.0, name).unwrap()).unwrap();
    }
    let mut app = DemoApp::new_with_sink(None);
    app.songs.dir = dir.0.clone();
    app.stage_view = StageView::Songs;
    let ctx = egui::Context::default();
    let draw = |app: &mut DemoApp| {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1280.0, 800.0)));
        let mut out = ctx.run_ui(raw, |ui| app.songs_stage(ui));
        out.textures_delta.clear();
    };
    draw(&mut app);
    assert_eq!(app.songs.selected, Some(Session::song_path(&dir.0, "Dawn").unwrap()));
    app.songs.query = "mid".into();
    draw(&mut app);
    let midnight = Session::song_path(&dir.0, "Midnight").unwrap();
    assert_eq!(app.songs.selected.as_ref(), Some(&midnight));
    app.songs.query.clear();
    app.songs.refresh_pending.store(true, std::sync::atomic::Ordering::Release);
    draw(&mut app);
    assert_eq!(app.songs.selected.as_ref(), Some(&midnight));
    assert!(matches!(app.songs.preview, Some(Ok(_))));
    app.songs.query = "nonexistent".into();
    draw(&mut app);
    assert!(app.songs.selected.is_none() && !app.songs.previewing());
    assert!(app.setlist.is_empty());
}

#[test]
fn drop_a_finished_song_for_review_but_only_edit_audio_in_setup() {
    use std::os::unix::fs::symlink;
    #[derive(Debug)]
    struct DropPath(PathBuf);
    impl egui::DroppedFile for DropPath {
        fn path(&self) -> &std::path::Path {
            &self.0
        }
        fn bytes(&self) -> Result<Vec<u8>, String> {
            panic!("review must not buffer a dropped file")
        }
    }

    let dir = Folder::new();
    let package = Session::song_path(&dir.0, "One").unwrap();
    package::extract(concert(), 0, "One").unwrap().save(&package).unwrap();
    let track = dir.track("Another.wav", 0.3);
    let mut app = DemoApp::new_with_sink(None);
    app.songs.dir = dir.0.clone();
    app.apply_session(&concert()).unwrap();
    let before = app.setlist.clone();
    let ctx = egui::Context::default();
    let drop_file = |app: &mut DemoApp, path: PathBuf| {
        let mut raw = egui::RawInput::default();
        raw.dropped_files.push(std::sync::Arc::new(DropPath(path)));
        let mut out = ctx.run_ui(raw, |ui| app.take_dropped_files(ui.ctx()));
        out.textures_delta.clear();
    };
    app.stage_view = StageView::Setlist;
    drop_file(&mut app, track.clone().into());
    assert_eq!(app.setlist, before);
    // The file manager may reach the same library through a symlink.
    let alias = dir.0.join("library-link");
    symlink(&dir.0, &alias).unwrap();
    let folder = dir.0.join("Groups/Winds");
    std::fs::create_dir_all(&folder).unwrap();
    let shortcut = folder.join("One.ksalat-song");
    symlink("../../One.ksalat-song", &shortcut).unwrap();
    for path in [package.clone(), shortcut, alias.join("Groups/Winds/One.ksalat-song"), alias.join("One.ksalat-song")]
        .into_iter().flat_map(|p| [p.join(crate::session::SESSION_FILE), p])
    {
        app.songs.refresh();
        drop_file(&mut app, path);
        assert!(app.stage_view == StageView::Songs);
        assert_eq!(app.songs.selected.as_ref(), Some(&package));
        assert!(matches!(app.songs.preview, Some(Ok(_))));
        drop_file(&mut app, track.clone().into());
        assert_eq!(app.setlist, before);
        assert!(app.undo_past.is_empty());
    }
    // A link with the right filename but the wrong destination is never opened.
    symlink(&package, folder.join("Other.ksalat-song")).unwrap();
    app.songs.refresh();
    drop_file(&mut app, alias.join("Groups/Winds/Other.ksalat-song"));
    assert!(app.songs.selected.is_none() && !app.songs.previewing());
    app.stage_view = StageView::Setlist;
    app.songs.setup = true;
    app.set_rack_locked(true);
    drop_file(&mut app, track.clone().into());
    assert_eq!(app.setlist, before);
    app.set_rack_locked(false);
    drop_file(&mut app, track.clone().into());
    assert_eq!(app.setlist.songs[1].backing, Some(track));
    app.undo_agent(true).unwrap();
    assert_eq!(app.setlist, before);
}

#[test]
fn a_pre_show_check_names_missing_audio_devices_and_plugins_without_scanning() {
    let mut app = DemoApp::new_with_sink(None);
    let mut s = concert();
    let dir = Folder::new();
    s.setlist.songs[1].backing = Some(dir.0.join("missing.wav").to_string_lossy().to_string());
    app.apply_session(&s).unwrap();
    app.plugins_loaded = true;
    let issues = app.song_checks();
    for message in ["Missing audio", "missing.wav", "MIDI disconnected", "Missing plugin", "Piano"] {
        assert!(issues.iter().any(|i| i.contains(message)), "Missing {message} in {issues:?}");
    }
    assert!(app.plugin_scan.is_none());
}

#[test]
fn song_tools_validate_before_editing_and_honor_lock_pause_and_overwrite() {
    use serde_json::json;
    let dir = Folder::new();
    let mut app = DemoApp::new_with_sink(None);
    app.songs.dir = dir.0.clone();
    let set = "manage_setlist";
    let args = json!({"action":"set_song","name":"Live","manual_start":true, "backing_gain":0.6,
        "follow_parts": true, "parts":[{"name":"Intro","rigs":[{"rig":0}]},{"name":"Solo","at_seconds":22.25}]});
    let v: serde_json::Value = serde_json::from_str(&app.exec_tool(set, &args)).unwrap();
    assert_eq!(v["songs"][0]["parts"][1]["at_seconds"], 22.25);
    assert_eq!(v["songs"][0]["manual_start"], true);
    assert_eq!(v["songs"][0]["follow_parts"], true);
    let before = app.setlist.clone();
    for edit in [
        json!({"action":"set_song","song":0,"backing_gain":1.1}),
        json!({"action":"set_song","song":0,"parts":[{"name":"A","at_seconds":1},{"name":"B","at_seconds":1}]}),
    ] {
        let _ = app.exec_tool(set, &edit);
        assert_eq!(app.setlist, before);
    }
    let save = json!({"action":"save_song","song":0});
    assert!(tool_action_changes_only_system(set, &save));
    assert!(app.exec_tool(set, &save).contains("Live.ksalat-song"));
    assert!(app.exec_tool(set, &save).starts_with("error:"));
    let open = json!({"action":"open_song","name":"Live"});
    let inspect = json!({"what":"songs"});
    assert!(crate::bridge::refused_while_paused(&json!({"op":"ui","tool":set,"args":open})));
    assert!(!crate::bridge::refused_while_paused(&json!({"op":"ui","tool":"inspect","args":inspect})));
    app.set_rack_locked(true);
    assert!(app.exec_tool("inspect", &inspect).contains("Live"));
    assert!(app.exec_tool(set, &open).contains("locked"));
    app.set_rack_locked(false);
    assert!(app.exec_tool(set, &open).contains("Live"));
    assert_eq!(app.setlist.active, Some(SetlistPos { song: 0, part: 0 }));
    assert!(app.exec_tool(set, &json!({"action":"add_song","name":"Live"})).contains("\"added\":0"));
    assert_eq!(app.setlist.songs.len(), 2);
    let _ = app.exec_tool(set, &json!({"action":"prepare_song","song":1}));
    assert_eq!(app.setlist.active.unwrap().song, 1);
    assert!(!app.playing);
}

#[test]
fn startup_opens_songs_unless_an_explicit_rack_or_show_has_priority() {
    let dir = Folder::new();
    let mut app = DemoApp::new_with_sink(None);
    app.songs.dir = dir.0.clone();
    app.apply_startup_preferences_with(&dir.0, None, &dir.0, None);
    assert!(app.stage_view != StageView::Songs);
    let mut song = package::extract(concert(), 1, "Overture").unwrap();
    song.setlist.songs[0].backing = Some(dir.track("file.wav", 0.1));
    song.save_with_backings(&Session::song_path(&dir.0, "Overture").unwrap(), true).unwrap();
    app.apply_startup_preferences_with(&dir.0, None, &dir.0, Some("Removed preset"));
    assert!(app.stage_view == StageView::Songs);
    assert!(app.setlist.is_empty());
    assert!(!app.playing);
    song.setlist.songs[0].parts[0].rigs[0].pan = Some(0.34);
    song.save_with_backings(&Session::package_path(&dir.0, "Gig").unwrap(), true).unwrap();
    let mut reopened = DemoApp::new_with_sink(None);
    reopened.only_shown_rig = true;
    reopened.reopen_last_session = true;
    reopened.apply_startup_preferences_with(&dir.0, Some("Gig"), &dir.0, None);
    assert!(reopened.stage_view == StageView::Songs);
    assert!(!reopened.playing);
    assert_eq!(reopened.focus_rig(), None);
    assert_eq!(reopened.rig_mix[0].vol, 0.6);
    assert_eq!(reopened.rig_mix[0].pan, 0.34);
    let mut show = DemoApp::new_with_sink(None);
    show.show_mode_cfg.start_in_show_mode = true;
    show.songs.dir = dir.0.clone();
    show.apply_startup_preferences_with(&dir.0, None, &dir.0, None);
    assert!(show.show_mode.is_some());
}

#[test]
fn adding_a_backing_only_song_does_not_consume_a_rack_slot() {
    let mut s = concert();
    let mut song = Song::new("Break", vec![Part::new("Wait", vec![])]);
    song.backing = Some("/show/break.wav".into());
    assert_eq!(song.playback_gain(0.9), 0.9);
    song.manual_start = true;
    assert_eq!(song.playback_gain(0.1), 0.8);
    song.backing_gain = Some(0.0);
    assert_eq!(song.playback_gain(0.1), 0.0);
    s.setlist.songs.push(song.clone());
    let saved = package::extract(s.clone(), 2, "Break").unwrap();
    assert_eq!(saved.graph.nodes.len(), 2);
    for share in [true, false] {
        let added = package::merge(&s, &saved, share).unwrap();
        assert_eq!((added.added, added.shared), (0, 0));
        assert_eq!(added.session.rig_names, s.rig_names);
        assert_eq!(added.session.setlist.songs.last(), Some(&song));
    }
}

#[test]
fn export_carries_cross_rack_routes_and_import_renumbers_macro_bindings() {
    use crate::{
        control::{DspKind, MidiFxPlugin},
        macros::{Macro, MacroTarget},
        matrix::{CcMapping, CcScale},
    };
    let mut s = concert();
    let mut target = package::extract(s.clone(), 0, "First").unwrap();
    // Rack 1 takes notes from a MIDI effect on 3, which also feeds a bus
    // on 2. None of those racks may be detached from the other two.
    s.graph.nodes.iter_mut().find(|n| n.id == 7).unwrap().kind = NodeKind::Dsp(DspKind::Bus);
    s.graph.nodes.iter_mut().find(|n| n.id == 10).unwrap().kind =
        NodeKind::MidiFx { plugin: MidiFxPlugin::Builtin { semis: 2 } };
    s.setlist.songs[0].parts[0].rigs = vec![PartRig::new(1)];
    s.set_sends(vec![AuxSend { from: SendSource::Rig(3), bus: 7, level: 0.4, pre: true }]);
    let knob = Macro {
        id: 1,
        name: "Wet".to_owned(),
        home: 4,
        value: 0.6,
        morph: false,
        targets: vec![MacroTarget::new(7, P_LEVEL, CcTarget::Knob)],
    };
    target.macros.push(Macro { home: 1, targets: vec![], ..knob.clone() });
    s.macros.push(knob);
    let mapping = CcMapping { cc: 15, param: 1, target: CcTarget::Macro, scale: CcScale::IDENTITY };
    s.set_matrix(Some(
        serde_json::to_value(vec![
            SavedRule { source: SourceId::MidiFx(10), dest: 4, edit: RuleEdit::default() },
            SavedRule {
                source: SourceId::Hardware(4),
                dest: 4,
                edit: RuleEdit { cc_map: vec![mapping], ..Default::default() },
            },
        ])
        .unwrap(),
    ));
    let saved = package::extract(s, 0, "Wet piano").unwrap();
    assert_eq!(saved.rig_names, ["Piano", "Organ", "Pad"]);
    assert_eq!(saved.sends()[0].from, SendSource::Rig(2));
    assert_eq!(saved.sends()[0].bus, 4);
    let rules = |s: &Session| serde_json::from_value::<Vec<SavedRule>>(s.matrix().unwrap().clone()).unwrap();
    assert_eq!(rules(&saved)[0].source, SourceId::MidiFx(7));
    assert_eq!(rules(&saved)[0].dest, 1);
    let imported = package::merge(&target, &saved, true).unwrap().session;
    assert_eq!(imported.macros[1].id, 2);
    assert_eq!(imported.macros[1].home, 4);
    assert_eq!(imported.macros[1].targets[0].node, 7);
    assert_eq!(rules(&imported)[0].source, SourceId::MidiFx(10));
    assert_eq!(rules(&imported)[1].edit.cc_map[0].param, 2);
    assert_eq!(imported.sends()[0].from, SendSource::Rig(3));
    assert_eq!(imported.sends()[0].bus, 7);
    assert_eq!(package::merge(&imported, &saved, true).unwrap().shared, 0);
}

#[test]
fn full_setlist_accepts_matching_racks_but_rejects_an_extra_copy() {
    let source = package::extract(concert(), 0, "Intro").unwrap();
    let mut dest = source.clone();
    for _ in 1..crate::control::MAX_RIGS {
        dest = package::merge(&dest, &source, false).unwrap().session;
    }
    assert!(package::merge(&dest, &source, false).is_err());
    let last = package::merge(&dest, &source, true).unwrap();
    assert_eq!((last.added, last.shared), (0, 1));
    assert_eq!(last.session.setlist.songs.len(), crate::control::MAX_RIGS + 1);
}

#[test]
fn agent_builds_a_finished_song_without_touching_live_state_or_the_source_material() {
    use serde_json::json;
    let dir = Folder::new();
    let mut app = DemoApp::new_with_sink(None);
    app.rig_presets_dir = dir.0.clone();
    app.songs.dir = dir.0.clone();
    app.apply_session(&concert()).unwrap();
    // Two presets were saved on different scans where each input was 0.
    for (i, name, input) in [(1, "Grand", "Lower"), (3, "Choir", "Upper")] {
        let mut preset = app.capture_rig_preset(i, name).unwrap();
        preset.session.set_hw_ports([(0, input.into())].into_iter().collect());
        preset.midi_device = Some(0);
        preset.mix.vol = 0.62;
        preset.session.set_plugin_state(1, SURGE_ID, vec![i as u8; 32]);
        preset.save(&crate::session::RigPreset::package_path(&dir.0, name).unwrap()).unwrap();
    }
    app.set_rack_locked(true);
    let initial = app.setlist.clone();
    let track = dir.track("Original.wav", 0.25);
    let chart = dir.0.join("Song.cho");
    let timing = dir.0.join("Song.json");
    std::fs::write(&chart, "[Am]First [G]last").unwrap();
    std::fs::write(
        &timing,
        r#"{"version":1,"events":[{"ms":0,"chord":1},{"ms":100,"rest":true},{"ms":500,"chord":2}]}"#,
    )
    .unwrap();
    let spec = json!({
        "name":"Ready", "backing":track,"chart_file":chart,"timing_file":timing,
        "bpm":120,"time_signature":{"numerator":3,"denominator":4},
        "parts":[{"name":"Intro","rigs":[{"preset":"Grand","key_lo":48}]},
                 {"name":"Chorus","at_chord":2,"rigs":[{"preset":"Choir","transpose":12,"level":0.44},
                    {"preset":"Grand","key_hi":60,"pan":-0.4}]}]
    });
    let args = json!({"action":"build_song","spec":spec});
    assert!(tool_action_changes_only_system("manage_setlist", &args));
    assert!(crate::bridge::refused_while_paused(&json!({"op":"ui","tool":"manage_setlist","args":args})));
    let check = app.exec_tool("manage_setlist", &json!({"action":"build_song","spec":spec,"check_only":true}));
    let preview: serde_json::Value = serde_json::from_str(&check).unwrap_or_else(|_| panic!("{check}"));
    assert_eq!(preview["written"], false);
    assert_eq!(preview["duration"], 1.0);
    assert!(crate::session::list_songs(&dir.0).is_empty());
    let (tx, rx) = std::sync::mpsc::channel();
    app.serve_ui_requests(vec![("manage_setlist".into(), args.clone(), tx)]);
    let result = rx.recv_timeout(std::time::Duration::from_secs(8)).unwrap();
    assert!(result.contains("Ready.ksalat-song"), "{result}");
    assert!(app.exec_tool("manage_setlist", &args).starts_with("error:"));
    let inspected = app.exec_tool("inspect", &json!({"what":"songs", "query":"Ready"}));
    let file: serde_json::Value = serde_json::from_str(&inspected).unwrap();
    assert_eq!(file["rigs"].as_array().unwrap().len(), 2);
    assert_eq!(file["rigs"][0]["device"], "Lower");
    assert_eq!(file["rigs"][1]["device"], "Upper");
    assert_eq!(file["song"]["parts"][1]["at_seconds"], 0.5);
    assert_eq!(file["song"]["parts"][1]["rigs"][0]["key_hi"], 60);
    assert_eq!(file["song"]["parts"][1]["rigs"][1]["transpose"], 12);
    assert!(app.rack_locked);
    assert_eq!(app.setlist, initial);
    assert!(app.undo_past.is_empty());
    let path = Session::song_path(&dir.0, "Ready").unwrap();
    let manifest = path.join(crate::session::SESSION_FILE);
    let bytes = std::fs::read(&manifest).unwrap();
    for field in [
        json!({"parts":[]}),
        json!({"parts":[{"name":"Chorus","at_chord":3,"rigs":[]}]}),
        json!({"parts":[{"name":"Chorus","at_seconds":1.0,"rigs":[]}]}),
        json!({"parts":[{"name":"Bad","rigs":[{"preset":"Unknown"}]}]}),
        json!({"parts":[{"name":"Bad","rigs":[{"preset":"Grand","key_lo":63,"key_hi":42}]}]}),
        json!({"parts":[{"name":"Bad","rigs":[{"preset":"Grand"},{"preset":"Grand"}]}]}),
        json!({"parts":[{"name":"Bad","at_chord":1,"at_seconds":0.2,"rigs":[]}]}),
        json!({"backing_gain":-0.4}),
        json!({"chart_file":"relative.cho"}),
        json!({"chart_timing":[]}),
        json!({"bpm":600}),
        json!({"notes":"[G]"}),
        json!({"typo":1}),
    ] {
        let mut bad = spec.clone();
        bad.as_object_mut().unwrap().extend(field.as_object().unwrap().clone());
        let reply = app.exec_tool("manage_setlist", &json!({"action":"build_song","spec":bad,"replace":true}));
        assert!(reply.starts_with("error:"), "{bad} => {reply}");
        assert_eq!(std::fs::read(&manifest).unwrap(), bytes);
    }
    for source in [PathBuf::from(track), chart, timing] {
        std::fs::remove_file(source).unwrap();
    }
    let package = Session::load_song(&dir.0, "Ready").unwrap();
    assert_eq!(package.plugin_state(1).unwrap().data, vec![1; 32]);
    assert_eq!(package.plugin_state(4).unwrap().data, vec![3; 32]);
    let song = &package.setlist.songs[0];
    assert!(song.manual_start && song.follow_parts);
    assert_eq!(song.stage_layout, StageLayout::Musician);
    assert_eq!(song.parts[0].rigs[0].level, 0.62);
    assert_eq!(song.parts[1].rigs[0].pan, Some(-0.4));
    assert!(song.backing_file().unwrap().unwrap().is_file());
    app.songs.review_file(path);
    assert!(matches!(app.songs.preview, Some(Ok(_))));
    assert_eq!(app.setlist, initial, "review must leave the live song untouched");
}

#[test]
fn section_timeline_helpers_strip_timestamps_and_compute_spans_and_bars() {
    assert_eq!(review::strip_leading_timestamp("00:03 · Intro"), "Intro");
    assert_eq!(review::strip_leading_timestamp("1:25 - A1 · Turnaround"), "A1 · Turnaround");
    assert_eq!(review::strip_leading_timestamp("01:02:03 · Finale"), "Finale");
    assert_eq!(review::strip_leading_timestamp("Verse 1"), "Verse 1");
    assert_eq!(review::strip_leading_timestamp("00:03 · "), "00:03 · ");

    let mut song = Song::new(
        "Demo",
        vec![
            Part { at_seconds: Some(3.0), ..Part::new("00:03 · Intro", vec![PartRig::new(0)]) },
            Part { at_seconds: Some(15.0), ..Part::new("00:15 · Verse", vec![PartRig::new(0), PartRig::new(1)]) },
        ],
    );
    song.chart_timing = vec![
        crate::setlist::ChartCue { seconds: 0.0, chord: "".into(), bar: Some(0), beat: Some(1), section: Some("Count-in".into()) },
        crate::setlist::ChartCue { seconds: 3.0, chord: "Am".into(), bar: Some(1), beat: Some(1), section: Some("Intro".into()) },
        crate::setlist::ChartCue { seconds: 9.0, chord: "F".into(), bar: Some(4), beat: Some(1), section: Some("Intro".into()) },
        crate::setlist::ChartCue { seconds: 15.0, chord: "C".into(), bar: Some(9), beat: Some(1), section: Some("Verse".into()) },
        crate::setlist::ChartCue { seconds: 21.0, chord: "G".into(), bar: Some(12), beat: Some(1), section: Some("Verse".into()) },
    ];
    let racks = vec![
        review::Column { rig: 0, name: "Keys".into(), device: "Lower".into(), instruments: "Piano".into(), fx: String::new(), nodes: vec![] },
        review::Column { rig: 1, name: "Pad".into(), device: "Upper".into(), instruments: "Pad".into(), fx: "Reverb".into(), nodes: vec![] },
    ];
    let entries = review::build_rack_entries(&song, &racks);
    let (spans, timed, end) = review::build_section_spans(&song, Some(30.0), &entries);
    assert!(timed);
    assert_eq!(end, 30.0);
    assert_eq!(spans.len(), 2);
    assert_eq!(spans[0].short_label, "Intro");
    assert_eq!(spans[0].duration, Some(12.0));
    assert_eq!(spans[0].bars, Some((1, 4)));
    assert_eq!(spans[0].chord_count, 2);
    assert_eq!(spans[0].active_entries, vec![true, false]);
    assert_eq!(spans[1].duration, Some(15.0));
    assert_eq!(spans[1].bars, Some((9, 12)));
    assert_eq!(spans[1].active_entries, vec![true, true]);

    let widths = review::layout_span_widths(&[1.0, 1.0, 20.0], 220.0, 24.0);
    assert_eq!(widths.len(), 3);
    assert!((widths.iter().sum::<f32>() - 220.0).abs() < 0.01);
    assert!(widths[0] >= 24.0 && widths[1] >= 24.0);

    let untimed = Song::new("Free", vec![Part::new("A", vec![]), Part::new("B", vec![])]);
    let (u_spans, is_timed, _) = review::build_section_spans(&untimed, None, &[]);
    assert!(!is_timed);
    assert_eq!(u_spans.len(), 2);
    assert!(u_spans.iter().all(|s| s.duration.is_none()));
}

#[test]
fn song_overview_renders_dense_variants_and_untimed_songs_and_clicks_only_inspect() {
    let mut app = DemoApp::new_with_sink(None);
    let mut s = concert();
    let mut dense_parts = Vec::new();
    for i in 0..17 {
        let mut p = Part::new(format!("{:02}:{:02} · Part {i}", (i * 30) / 60, (i * 30) % 60), vec![PartRig::new(1), PartRig::new(3)]);
        p.at_seconds = Some((i * 30) as f64 + 1.0);
        dense_parts.push(p);
    }
    s.setlist.songs[1].parts = dense_parts;
    app.apply_session(&s).unwrap();
    app.stage_view = StageView::Setlist;
    let before = app.setlist.clone();
    let ctx = egui::Context::default();
    let render = |app: &mut DemoApp, w: f32, h: f32, events: Vec<egui::Event>| -> Vec<(String, Rect)> {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(w, h)));
        raw.events = events;
        let mut out = ctx.run_ui(raw, |ui| app.songs_stage(ui));
        out.textures_delta.clear();
        let mut texts = Vec::new();
        for shape in &out.shapes {
            if let egui::epaint::Shape::Text(t) = &shape.shape {
                texts.push((t.galley.job.text.clone(), Rect::from_min_size(t.pos, t.galley.size())));
            }
        }
        texts
    };
    let wide_texts = render(&mut app, 1280.0, 800.0, vec![]);
    assert!(wide_texts.iter().any(|(t, _)| t == "STRUCTURE"));
    assert!(wide_texts.iter().any(|(t, _)| t == "RACKS"));
    assert!(wide_texts.iter().any(|(t, _)| t.contains("Variants:")));
    assert!(!wide_texts.iter().any(|(t, _)| t == "100%"), "no unlabeled 100% cells in overview: {wide_texts:?}");
    let narrow_texts = render(&mut app, 640.0, 800.0, vec![]);
    assert!(narrow_texts.iter().any(|(t, _)| t == "STRUCTURE"));
    assert!(narrow_texts.iter().any(|(t, _)| t == "RACKS"));
    // Clicking Next inspection button moves only Reader::part, never live setlist.
    let next = wide_texts.iter().find(|(t, _)| t == "›").unwrap().1.center();
    let _ = render(
        &mut app,
        1280.0,
        800.0,
        vec![
            egui::Event::PointerMoved(next),
            egui::Event::PointerButton { pos: next, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() },
            egui::Event::PointerButton { pos: next, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() },
        ],
    );
    assert_eq!(app.setlist, before, "inspecting sections must never switch live sound");

    // Untimed song renders cleanly too.
    app.setlist_edit_song = Some(0);
    let untimed_texts = render(&mut app, 1280.0, 800.0, vec![]);
    assert!(untimed_texts.iter().any(|(t, _)| t == "STRUCTURE"));
    assert!(untimed_texts.iter().any(|(t, _)| t == "Full range"));
}
