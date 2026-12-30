//! Agent-authored song files. Compile a description against the saved rack
//! library without touching a running engine, instantiating plugins, or
//! depending on the order of the performer's current racks.
use crate::config::libraries::{check_folder, Library};
use crate::control::{name_str, MAX_RIGS};
use crate::session::{RigPreset, Session};
use crate::setlist::{ChartTimingInput, Part, PartRig, Song, StageLayout};
use anyhow::{anyhow, ensure, Context, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub(crate) mod check;
pub(crate) mod groups;

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SongSpec {
    /// Title and library name. One folder called <name>.ksalat-song.
    name: String,
    /// Original audio file. Paths are absolute over MCP and may be
    /// relative to the description file in the song-build CLI.
    backing: Option<PathBuf>,
    backing_gain: Option<f32>,
    /// Wait for Play on setlist changes (default true).
    manual_start: Option<bool>,
    bpm: Option<f32>,
    time_signature: Option<Meter>,
    stage_layout: Option<StageLayout>,
    /// Inline ChordPro or plain text. Mutually exclusive with chart_file.
    notes: Option<String>,
    chart_file: Option<PathBuf>,
    /// Inline timing data. Mutually exclusive with timing_file.
    chart_timing: Option<ChartTimingInput>,
    /// TSV or JSON chord timing, checked against the chart and recording.
    timing_file: Option<PathBuf>,
    /// Default on when any part has a time or chord cue.
    follow_parts: Option<bool>,
    /// In pedal order. Use an empty rigs list for a playback-only section.
    parts: Vec<PartSpec>,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Meter {
    numerator: u8,
    denominator: u8,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PartSpec {
    name: String,
    /// Start in the original recording. Use either seconds or at_chord.
    at_seconds: Option<f64>,
    /// One-based printed chord occurrence, excluding unprinted rests.
    at_chord: Option<usize>,
    #[serde(default)]
    rigs: Vec<RackSpec>,
    /// Saved instrument groups. Reuse a name in multiple parts to preload it once.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    group_presets: Vec<String>,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RackSpec {
    /// Exact saved rack preset name. Repeating a name reuses its snapshot.
    preset: String,
    key_lo: Option<u8>,
    key_hi: Option<u8>,
    transpose: Option<i8>,
    /// 0..1, defaults to the saved level.
    level: Option<f32>,
    /// -1..1, defaults to the saved pan.
    pan: Option<f32>,
}

impl RackSpec {
    fn resolve(&self, dir: &Path, loaded: &mut Vec<RigPreset>) -> Result<PartRig> {
        let name = self.preset.trim();
        let index = if let Some(i) = loaded.iter().position(|p| p.name == name) {
            i
        } else {
            ensure!(loaded.len() < MAX_RIGS, "A song can use at most {MAX_RIGS} racks.");
            let mut rack = RigPreset::load(&RigPreset::package_path(dir, name)?)
                .with_context(|| format!("Cannot load rack preset '{name}'"))?;
            ensure!(!rack.session.graph.nodes.is_empty(), "Rack preset '{name}' is empty.");
            // The library filename is authoritative, also after a rename.
            rack.name = name.to_owned();
            loaded.push(rack);
            loaded.len() - 1
        };
        let rack = &loaded[index];
        let r = PartRig {
            rig: index as u8,
            key_lo: self.key_lo.unwrap_or(0),
            key_hi: self.key_hi.unwrap_or(127),
            transpose: self.transpose.unwrap_or(0),
            level: self.level.unwrap_or(rack.mix.vol),
            pan: Some(self.pan.unwrap_or(rack.mix.pan)),
        };
        ensure!(r.key_lo <= r.key_hi && r.key_hi <= 127, "Invalid key range for '{name}'.");
        ensure!((-48..=48).contains(&r.transpose), "Transpose for '{name}' must be -48..48.");
        ensure!((0.0..=1.0).contains(&r.level), "Level for '{name}' must be 0..1.");
        ensure!(r.pan.is_some_and(|p| (-1.0..=1.0).contains(&p)), "Pan for '{name}' must be -1..1.");
        Ok(r)
    }
}

impl SongSpec {
    /// Capture all dependencies before the atomic package swap. Call on the
    /// CLI/MCP worker, never on a UI or audio callback.
    pub(crate) fn build(
        self,
        base: Option<&Path>,
        racks: &Path,
        songs: &Path,
        replace: bool,
        check_only: bool,
        history: &[Song],
    ) -> Result<Value> {
        let name = self.name.trim();
        let destination = Session::song_path(songs, name)?;
        if !check_only {
            check_folder(songs).map_err(anyhow::Error::msg)?;
            ensure!(
                replace || !destination.try_exists()?,
                "Song '{name}' already exists. Set replace explicitly to update it."
            );
        }
        let resolve = |path: PathBuf| -> Result<PathBuf> {
            let path = base.map_or_else(|| path.clone(), |dir| dir.join(&path));
            ensure!(path.is_absolute(), "Use an absolute input path over MCP.");
            ensure!(path.is_file(), "Missing input file '{}'.", path.display());
            Ok(path)
        };
        ensure!(!self.parts.is_empty(), "A song needs a part.");
        let mut song = Song::new(name, Vec::new());
        song.manual_start = self.manual_start.unwrap_or(true);
        song.backing_gain = self.backing_gain;
        song.bpm = self.bpm;
        song.time_sig = self
            .time_signature
            .map(|m| crate::transport::TimeSig::checked(m.numerator.into(), m.denominator.into()))
            .transpose()
            .map_err(anyhow::Error::msg)?;
        song.stage_layout = self.stage_layout.unwrap_or(StageLayout::Musician);
        song.notes = match (self.chart_file, self.notes) {
            (Some(_), Some(_)) => anyhow::bail!("Supply chart_file or notes, only one."),
            (Some(file), None) => std::fs::read_to_string(resolve(file)?)?.trim_start_matches('\u{feff}').to_owned(),
            (None, notes) => notes.unwrap_or_default(),
        };
        song.chart_timing = match (self.timing_file, self.chart_timing) {
            (Some(_), Some(_)) => anyhow::bail!("Supply timing_file or chart_timing, only one."),
            (Some(file), None) => ChartTimingInput::from_file(&resolve(file)?, &song.notes),
            (None, Some(input)) => input.resolve(&song.notes),
            (None, None) => Ok(vec![]),
        }
        .map_err(anyhow::Error::msg)?;
        let mut presets = Vec::new();
        let mut groups = Vec::<(String, Session, Vec<usize>)>::new();
        for row in self.parts {
            let mut part = Part::new(row.name.trim(), vec![]);
            part.at_seconds = match (row.at_seconds, row.at_chord) {
                (Some(_), Some(_)) => anyhow::bail!("'{}' has two start cues.", part.name),
                (time, None) => time,
                (None, Some(n)) => Some(
                    n.checked_sub(1)
                        .and_then(|i| song.chart_timing.iter().filter(|c| !c.is_rest()).nth(i))
                        .ok_or_else(|| anyhow!("'{}' refers to missing chord {n}.", part.name))?
                        .seconds,
                ),
            };
            for spec in row.rigs {
                let r = spec.resolve(racks, &mut presets)?;
                ensure!(
                    part.rigs.iter().all(|other| other.rig != r.rig),
                    "Rack '{}' occurs twice in part '{}'.",
                    spec.preset,
                    part.name
                );
                part.set_rig(r);
            }
            for name in row.group_presets {
                let name = name.trim();
                let index = song.parts.len();
                if let Some((_, _, parts)) = groups.iter_mut().find(|(n, _, _)| n == name) {
                    ensure!(!parts.contains(&index), "Group '{name}' occurs twice in part '{}'.", part.name);
                    parts.push(index);
                } else {
                    let preset = Session::load_group(racks, name)
                        .with_context(|| format!("Cannot open group preset '{name}'"))?;
                    groups.push((name.to_owned(), preset, vec![index]));
                }
            }
            song.parts.push(part);
        }
        let markers = song.parts.iter().any(|p| p.at_seconds.is_some());
        song.follow_parts = self.follow_parts.unwrap_or(markers);
        ensure!(!song.follow_parts || markers, "follow_parts needs a part cue.");
        ensure!(
            self.backing.is_some() || (!markers && song.chart_timing.is_empty()),
            "Timed changes need a backing track."
        );
        let mut duration = None;
        if let Some(file) = self.backing {
            let file = resolve(file)?;
            let seconds = crate::player::load_file(&file)
                .with_context(|| format!("Cannot decode '{}'", file.display()))?
                .duration();
            check_recording_bounds(&song, seconds)?;
            duration = Some(seconds);
            song.backing = Some(file.to_str().context("Audio path must be UTF-8.")?.to_owned());
        }
        let mut package = crate::ui::assemble_song(song, presets, groups)?;
        if !check_only {
            package.setlist = package.save_with_history(&destination, true, history.iter())?;
        }
        let mut result = describe(&package);
        result["path"] = json!(destination);
        result["written"] = json!(!check_only);
        result["duration"] = json!(duration);
        Ok(result)
    }
}

fn check_recording_bounds(song: &Song, seconds: f64) -> Result<()> {
    ensure!(
        song.chart_timing.iter().all(|c| c.seconds < seconds),
        "Chord timing extends beyond the recording ({seconds:.3} s)."
    );
    for part in &song.parts {
        ensure!(
            part.at_seconds.is_none_or(|t| t < seconds),
            "'{}' starts outside the recording ({seconds:.3} s).",
            part.name
        );
    }
    Ok(())
}

/// Read the finished file back without loading its plugins or selecting it.
pub(crate) fn describe(s: &Session) -> Value {
    let rigs: Vec<_> = s
        .rig_names
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let device = s.rig_devices.get(i).copied().flatten().and_then(|d| s.hw_ports().get(&d));
            let units: Vec<_> =
                s.graph.nodes.iter().filter(|n| n.rig as usize == i).map(|n| name_str(&n.name)).collect();
            json!({"rig":i, "name":name, "device":device, "units":units})
        })
        .collect();
    json!({"name":s.name, "song":s.setlist.songs[0], "rigs":rigs})
}

pub(crate) fn inspect(dir: &Path, query: Option<&str>, group: Option<&str>, filter: Option<&str>) -> Result<Value> {
    let catalog = groups::Catalog::read(dir);
    if let Some(group) = group {
        ensure!(catalog.groups.contains_key(group), "Unknown song group '{group}'.");
    }
    if let Some(name) = query {
        let name = name.trim();
        ensure!(
            catalog.visible(group, filter.unwrap_or_default()).any(|s| s == name),
            "No matching library song '{name}'."
        );
        let path = Session::song_path(dir, name)?;
        let mut info = Session::preview_song(&path, describe)?;
        info["path"] = json!(path);
        info["groups"] = json!(catalog.groups.iter()
            .filter(|(_, songs)| songs.contains(name)).map(|(g, _)| g).collect::<Vec<_>>());
        Ok(info)
    } else {
        Ok(catalog.listing(dir, group, filter))
    }
}

pub(crate) fn run_cli(args: &[String]) -> Result<()> {
    let usage = "usage: kabelsalat song-build <description.json> [--check | --replace]";
    let (input, rest) = args.split_first().context(usage)?;
    ensure!(rest.is_empty() || rest == ["--check"] || rest == ["--replace"], "{usage}");
    let file = std::path::absolute(input)?;
    let spec: SongSpec = serde_json::from_slice(&std::fs::read(&file)?)?;
    let result = spec.build(
        file.parent(),
        &Library::Racks.load(),
        &Library::Songs.load(),
        rest == ["--replace"],
        rest == ["--check"],
        &[],
    )?;
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}

/// Losslessly convert embedded 16/24-bit integer PCM WAV files inside a
/// `.ksalat-song` package to FLAC, verifying bit-exact decoded PCM before
/// atomically swapping the package directory.
pub(crate) fn compress_song_package(pkg: &Path, dry_run: bool) -> Result<Value> {
    let pkg = std::path::absolute(pkg)?;
    let manifest = crate::session::SESSION_FILE;
    let id = crate::session::package_id(&pkg, manifest)?
        .with_context(|| format!("Song package not found: {}", pkg.display()))?;
    let session = Session::load_song_file(&pkg)?;
    let mut targets = Vec::new();
    for (i, song) in session.setlist.songs.iter().enumerate() {
        if !song.is_embedded() {
            continue;
        }
        let Some(file) = song.backing_file()? else {
            continue;
        };
        if !file.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav")) {
            continue;
        }
        ensure!(file.is_file(), "Missing audio file '{}'.", file.display());
        if crate::session::wav_flac_eligible(&file)?.is_none() {
            continue;
        }
        let before = std::fs::metadata(&file)?.len();
        targets.push((i, file, before));
    }
    if targets.is_empty() {
        return Ok(json!({
            "path": pkg,
            "status": "skipped",
            "reason": "no eligible embedded PCM WAV files",
        }));
    }
    let before_bytes: u64 = targets.iter().map(|(_, _, sz)| *sz).sum();
    if dry_run {
        return Ok(json!({
            "path": pkg,
            "status": "would_compress",
            "files": targets.len(),
            "before_bytes": before_bytes,
        }));
    }
    let mut originals = Vec::with_capacity(targets.len());
    for (i, file, _) in &targets {
        let data = crate::player::load_file(file)
            .with_context(|| format!("Cannot decode '{}'", file.display()))?;
        originals.push((*i, data));
    }
    let parent = pkg.parent().context("Song package has no parent directory.")?;
    let basename = pkg.file_name().and_then(|s| s.to_str()).context("Invalid package name.")?;
    let staging_root = parent.join(format!(".{basename}.compress-{}", crate::session::unique_suffix()));
    std::fs::create_dir(&staging_root)?;
    let staging = staging_root.join(basename);
    let result = (|| -> Result<Value> {
        let saved = session.save_with_backings(&staging, true)?;
        let verified = Session::load_song_file(&staging)?;
        let mut after_bytes = 0u64;
        let mut samples_verified = 0u64;
        let mut checked_files = std::collections::BTreeSet::new();
        for (i, orig) in &originals {
            let song = &verified.setlist.songs[*i];
            let flac_ref = song.backing.as_deref().context("Missing backing reference after compression.")?;
            ensure!(
                Path::new(flac_ref).extension().is_some_and(|e| e.eq_ignore_ascii_case("flac")),
                "Expected FLAC output for '{}', got '{flac_ref}'.",
                song.name
            );
            let flac_path = song.backing_file()?.context("Missing FLAC file after compression.")?;
            let dec = crate::player::load_file(&flac_path)
                .with_context(|| format!("Cannot decode compressed '{}'", flac_path.display()))?;
            ensure!(
                dec.sample_rate == orig.sample_rate && dec.samples == orig.samples,
                "Decoded PCM mismatch after FLAC compression for '{}'.",
                flac_path.display()
            );
            samples_verified += dec.samples.len() as u64;
            if checked_files.insert(flac_path.clone()) {
                after_bytes += std::fs::metadata(&flac_path)?.len();
            }
        }
        crate::session::swap_verified_package(&pkg, &staging, manifest, Some(id))?;
        let _ = saved;
        let saved_bytes = before_bytes.saturating_sub(after_bytes);
        Ok(json!({
            "path": pkg,
            "status": "compressed",
            "files": checked_files.len(),
            "before_bytes": before_bytes,
            "after_bytes": after_bytes,
            "saved_bytes": saved_bytes,
            "samples_verified": samples_verified,
        }))
    })();
    let _ = std::fs::remove_dir_all(&staging_root);
    result
}

pub(crate) fn run_compress_cli(args: &[String]) -> Result<()> {
    let usage = "usage: kabelsalat song-compress [--dry-run] [<package.ksalat-song>...]";
    let mut dry_run = false;
    let mut paths = Vec::new();
    for arg in args {
        if arg == "--dry-run" {
            dry_run = true;
        } else if arg.starts_with('-') {
            anyhow::bail!("{usage}");
        } else {
            paths.push(PathBuf::from(arg));
        }
    }
    if paths.is_empty() {
        let dir = Library::Songs.load();
        for name in crate::session::list_songs(&dir) {
            paths.push(Session::song_path(&dir, &name)?);
        }
    }
    let mut results = Vec::with_capacity(paths.len());
    for pkg in paths {
        results.push(compress_song_package(&pkg, dry_run)?);
    }
    println!("{}", serde_json::to_string_pretty(&results)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compress_song_package_converts_legacy_wav_losslessly_and_is_idempotent() {
        let root = std::env::temp_dir().join(format!("ksalat-song-compress-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let pkg = root.join("Demo.ksalat-song");
        let samples: Vec<f32> = (0..9600).map(|i| (i as f32 * 0.05).sin() * 0.7).collect();
        let wav_bytes = crate::analysis::Clip { sample_rate: 48000, channels: 2, samples }.wav();
        let mut s = Session::new("Demo", crate::control::Graph::default());
        s.setlist.songs.push(crate::setlist::Song::new("Demo", vec![crate::setlist::Part::new("Intro", vec![])]));
        s.save(&pkg).unwrap();
        let audio_dir = pkg.join("audio");
        std::fs::create_dir_all(&audio_dir).unwrap();
        let wav_path = audio_dir.join("backing.wav");
        std::fs::write(&wav_path, &wav_bytes).unwrap();
        let manifest_path = pkg.join(crate::session::SESSION_FILE);
        let mut doc: Value = serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
        doc["format"] = json!(crate::session::FORMAT_VERSION);
        doc["setlist"]["songs"][0]["backing"] = json!("audio/backing.wav");
        std::fs::write(&manifest_path, serde_json::to_vec_pretty(&doc).unwrap()).unwrap();
        let orig = crate::player::load_file(&wav_path).unwrap();

        let dry = compress_song_package(&pkg, true).unwrap();
        assert_eq!(dry["status"], "would_compress");
        assert!(wav_path.is_file());

        let done = compress_song_package(&pkg, false).unwrap();
        assert_eq!(done["status"], "compressed");
        assert_eq!(done["samples_verified"], orig.samples.len() as u64);
        assert!(!wav_path.exists());
        let reloaded = Session::load_song_file(&pkg).unwrap();
        assert_eq!(reloaded.setlist.songs[0].backing.as_deref(), Some("audio/backing.flac"));
        let flac_path = reloaded.setlist.songs[0].backing_file().unwrap().unwrap();
        let dec = crate::player::load_file(&flac_path).unwrap();
        assert_eq!(dec.sample_rate, orig.sample_rate);
        assert_eq!(&dec.samples[..], &orig.samples[..]);

        let again = compress_song_package(&pkg, false).unwrap();
        assert_eq!(again["status"], "skipped");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
