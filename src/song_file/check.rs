//! Offline verification of the files that will travel to the stage machine.
//! No audio device, plugin loading, library scan or live session required.
use super::check_recording_bounds;
use crate::control::{clap_plugin_key, MidiFxPlugin, NodeKind};
use crate::session::{Session, PACKAGE_EXT, SONG_EXT};
use crate::setlist::{parse_chart, validate_chart_timing, Song};
use anyhow::{bail, ensure, Result};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub(crate) fn run(args: &[OsString]) -> Result<()> {
    let (path, portable) = match args {
        [path] => (path, false),
        [path, flag] if flag == "--portable" => (path, true),
        _ => bail!("usage: kabelsalat setlist-check <package.ksalat|package.ksalat-song> [--portable]"),
    };
    let report = report(Path::new(path), portable);
    println!("{}", serde_json::to_string_pretty(&report)?);
    ensure!(report["ok"] == true, "Setlist check failed. See the JSON report for details.");
    Ok(())
}

fn load(path: &Path) -> Result<Session> {
    let session = match path.extension().and_then(|s| s.to_str()) {
        Some(SONG_EXT) => Session::load_song_file(path)?,
        Some(PACKAGE_EXT) => Session::load(path)?,
        _ => bail!("Choose a .ksalat or .ksalat-song folder."),
    };
    ensure!(!session.setlist.songs.is_empty(), "The setlist is empty.");
    Ok(session)
}

fn report(path: &Path, portable: bool) -> Value {
    let session = match load(path) {
        Ok(session) => session,
        Err(e) => return json!({"ok":false, "error":format!("{e:#}")}),
    };
    // Several songs may point to a single collected file. Retain only its
    // duration or failure, never an entire set's worth of decoded samples.
    let mut durations = HashMap::new();
    let mut ok = session.load_warnings.is_empty();
    let mut songs = Vec::new();
    for song in &session.setlist.songs {
        let mut issues = Vec::new();
        let external = song.backing.is_some() && !song.is_embedded();
        if portable && external {
            issues.push("External backing. Use Save with audio before copying the set.".to_owned());
        }
        let duration = check_audio(song, &mut durations, &mut issues);
        if !song.chart_timing.is_empty() {
            if let Err(message) = validate_chart_timing(&song.chart_timing, &parse_chart(&song.notes)) {
                issues.push(message);
            }
        }
        for part in &song.parts {
            for rack in &part.rigs {
                if !session.graph.nodes.iter().any(|node| node.rig == rack.rig) {
                    issues.push(format!("'{}' uses missing rack {}.", part.name, usize::from(rack.rig) + 1));
                }
            }
        }
        ok &= issues.is_empty();
        songs.push(json!({
            "name":song.name, "backing":song.backing, "external":external,
            "duration_seconds":duration, "issues":issues,
        }));
    }
    json!({"ok":ok, "name":session.name, "issues":session.load_warnings, "required_plugins":requirements(&session), "songs":songs})
}

fn check_audio(
    song: &Song,
    durations: &mut HashMap<PathBuf, Result<f64, String>>,
    issues: &mut Vec<String>,
) -> Option<f64> {
    let markers = song.parts.iter().any(|p| p.at_seconds.is_some());
    if song.follow_parts && !markers {
        issues.push("Follow playback needs a part cue.".into());
    }
    let file = match song.backing_file() {
        Ok(Some(file)) => file,
        Ok(None) => {
            if markers || song.follow_parts || !song.chart_timing.is_empty() {
                issues.push("Timed changes need a backing track.".into());
            }
            return None;
        }
        Err(e) => {
            issues.push(format!("{e:#}"));
            return None;
        }
    };
    let duration = durations.entry(file).or_insert_with_key(|path| {
        if !path.is_file() {
            return Err(format!("Missing audio file '{}'.", path.display()));
        }
        crate::player::load_file(path)
            .map(|data| data.duration())
            .map_err(|e| format!("Cannot decode '{}': {e:#}", path.display()))
    });
    match duration {
        Ok(seconds) => {
            if let Err(e) = check_recording_bounds(song, *seconds) {
                issues.push(e.to_string());
            }
            Some(*seconds)
        }
        Err(message) => {
            issues.push(message.clone());
            None
        }
    }
}

fn requirements(session: &Session) -> Vec<Value> {
    let mut plugins = BTreeSet::new();
    for node in &session.graph.nodes {
        let entry = match &node.kind {
            NodeKind::Clap { plugin_id } => {
                let id = clap_plugin_key(plugin_id.as_str());
                if crate::factory::kind_of(id).is_some() {
                    continue;
                }
                ("CLAP", id)
            }
            NodeKind::MidiFx { plugin: MidiFxPlugin::Clap { plugin_id } } => ("CLAP", plugin_id.as_str()),
            NodeKind::Vst3 { plugin_id } => ("VST3", plugin_id.as_str()),
            NodeKind::Lv2 { uri } | NodeKind::MidiFx { plugin: MidiFxPlugin::Lv2 { uri } } => ("LV2", uri.as_str()),
            _ => continue,
        };
        plugins.insert(entry);
    }
    plugins.into_iter().map(|(format, id)| json!({"format":format,"id":id})).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::{name_bytes, ClapId, Graph, Lv2Uri};
    use crate::session::{unique_suffix, SESSION_FILE, STATE_DIR};
    use crate::setlist::{Part, PartRig};
    use std::fs;

    struct Folder(PathBuf);
    impl Folder {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("ksalat-check-{}", unique_suffix()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn track(&self) -> String {
            let file = self.0.join("backing.flac");
            fs::write(&file, include_bytes!("../../assets/factory/drums/claves.flac")).unwrap();
            file.to_str().unwrap().to_owned()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn song(name: &str, backing: Option<String>) -> Song {
        let mut song = Song::new(name, vec![Part::new("Intro", vec![])]);
        song.backing = backing;
        song
    }

    #[test]
    fn copied_song_is_independent_and_read_only() {
        let dir = Folder::new();
        let source = dir.track();
        let original = dir.0.join("Original.ksalat-song");
        let copy = dir.0.join("Moved.ksalat-song");
        let mut s = Session::new("Example", Graph::default());
        s.setlist.songs.push(song("First", Some(source.clone())));
        s.save(&original).unwrap();
        let local = report(&original, false);
        assert_eq!(local["ok"], true, "{local}");
        assert_eq!(local["songs"][0]["external"], true);
        let portable = report(&original, true);
        assert_eq!(portable["ok"], false);
        assert!(portable.to_string().contains("Save with audio"));
        s.save_with_backings(&original, true).unwrap();
        fs::rename(&original, &copy).unwrap();
        fs::remove_file(source).unwrap();
        let manifest = copy.join(SESSION_FILE);
        let before = fs::read(&manifest).unwrap();
        let checked = report(&copy, true);
        assert_eq!(checked["ok"], true, "{checked}");
        assert_eq!(checked["songs"][0]["external"], false);
        assert_eq!(checked["songs"][0]["duration_seconds"], local["songs"][0]["duration_seconds"]);
        assert_eq!(fs::read(manifest).unwrap(), before);
        let audio = copy.join(checked["songs"][0]["backing"].as_str().unwrap());
        assert_eq!(fs::read(&audio).unwrap(), include_bytes!("../../assets/factory/drums/claves.flac"));
        fs::remove_file(audio).unwrap();
        let missing = report(&copy, true);
        assert_eq!(missing["ok"], false);
        assert!(missing.to_string().contains("Missing audio"));
    }

    #[test]
    fn checks_later_songs_and_reuses_audio_without_reusing_cue_results() {
        let dir = Folder::new();
        let track = dir.track();
        let duration = crate::player::load_file(Path::new(&track)).unwrap().duration();
        let mut s = Session::new("Tour", Graph::default());
        s.setlist.songs.push(song("First", Some(track.clone())));
        let mut second = song("Second", Some(track.clone()));
        second.parts[0].at_seconds = Some(duration);
        s.setlist.songs.push(second);
        let mut third = song("Third", Some(track));
        third.notes = "[A]".into();
        third.chart_timing = serde_json::from_value(json!([{"chord":"B","seconds":duration}])).unwrap();
        s.setlist.songs.push(third);
        let bad = dir.0.join("Broken.wav");
        fs::write(&bad, b"not a WAV").unwrap();
        s.setlist.songs.push(song("Fourth", Some(bad.display().to_string())));
        let mut fifth = song("Fifth", None);
        fifth.parts[0].rigs.push(PartRig::new(1));
        fifth.parts[0].at_seconds = Some(0.0);
        s.setlist.songs.push(fifth);
        s.setlist.songs.push(song("Unaccompanied", None));
        let path = dir.0.join("Tour.ksalat");
        s.save(&path).unwrap();
        let r = report(&path, false);
        assert_eq!(r["ok"], false, "{r}");
        let songs = &r["songs"];
        assert_eq!(songs[0]["issues"], json!([]));
        assert_eq!(songs[1]["name"], "Second");
        assert!(songs[1]["issues"].to_string().contains("Intro"));
        assert!(songs[2]["issues"].to_string().contains("beyond the recording"));
        assert!(songs[2]["issues"].to_string().contains("expected [A]"));
        assert!(songs[3]["issues"].to_string().contains("Cannot decode"));
        assert!(songs[4]["issues"].to_string().contains("need a backing"));
        assert!(songs[4]["issues"].to_string().contains("missing rack 2"));
        assert_eq!(songs[5]["issues"], json!([]));
    }

    #[test]
    fn lists_distinct_external_instruments_effects_and_midi_plugins_without_loading_them() {
        let mut graph = Graph::default();
        for kind in [
            NodeKind::Clap { plugin_id: ClapId::new(crate::factory::PIANO_ID) },
            NodeKind::Clap { plugin_id: ClapId::new("Surge XT") },
            NodeKind::Clap { plugin_id: ClapId::new(crate::control::SURGE_PLUGIN_ID) },
            NodeKind::Lv2 { uri: Lv2Uri::new("urn:fx") },
            NodeKind::MidiFx { plugin: MidiFxPlugin::Lv2 { uri: Lv2Uri::new("urn:transpose") } },
            NodeKind::Vst3 { plugin_id: ClapId::new("0123456789ABCDEF0123456789ABCDEF") },
        ] {
            graph.add_node(kind, name_bytes("Test"));
        }
        let plugins = requirements(&Session::new("Tour", graph));
        assert_eq!(
            json!(plugins),
            json!([
                {"format":"CLAP","id":crate::control::SURGE_PLUGIN_ID},
                {"format":"LV2","id":"urn:fx"},
                {"format":"LV2","id":"urn:transpose"},
                {"format":"VST3","id":"0123456789ABCDEF0123456789ABCDEF"}
            ])
        );
    }

    #[test]
    fn out_of_range_rack_is_reported_even_at_the_maximum_stored_index() {
        let dir = Folder::new();
        let path = dir.0.join("Tour.ksalat");
        let mut s = Session::new("Tour", Graph::default());
        s.setlist.songs.push(song("Finale", None));
        s.save(&path).unwrap();
        let manifest = path.join(SESSION_FILE);
        let mut data: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
        data["setlist"]["songs"][0]["parts"][0]["rigs"] = json!([{"rig":255}]);
        fs::write(manifest, serde_json::to_vec(&data).unwrap()).unwrap();
        let r = report(&path, true);
        assert_eq!(r["ok"], false);
        let message = r["error"].as_str().unwrap();
        assert!(message.contains("Finale") && message.contains("rack 256"), "{message}");
    }

    #[test]
    fn unreadable_packages_empty_sets_and_missing_plugin_state_fail_cleanly() {
        let dir = Folder::new();
        let path = dir.0.join("Tour.ksalat");
        assert_eq!(report(&path, false)["ok"], false);
        let mut s = Session::new("Tour", Graph::default());
        s.save(&path).unwrap();
        assert!(report(&path, false)["error"].as_str().unwrap().contains("empty"));
        let id = s.graph.add_node(NodeKind::Clap { plugin_id: ClapId::new("test") }, name_bytes("Test"));
        s.set_plugin_state(id, "test", vec![42]);
        s.setlist.songs.push(song("First", None));
        s.save(&path).unwrap();
        assert_eq!(report(&path, false)["ok"], true);
        fs::remove_dir_all(path.join(STATE_DIR)).unwrap();
        let missing = report(&path, false);
        assert_eq!(missing["ok"], false);
        assert!(missing["error"].as_str().unwrap().contains("plugin state file"));
        assert!(run(&[]).is_err());
        assert!(run(&[path.into_os_string(), "--replace".into()]).is_err());
    }
}
