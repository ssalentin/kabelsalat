//! Interchange files reference the 1-based ChordPro occurrence and require
//! no timing syntax in the score. The session itself keeps resolved cues.
use super::{chords, parse_chart, validate_chart_timing, ChartCue, ChartTimingInput};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::Path;

#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TimingFile {
    /// File format version, currently 1.
    version: u32,
    events: Vec<Event>,
}

#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Event {
    /// Milliseconds from the start of the decoded audio.
    ms: u64,
    /// 1-based occurrence in the unchanged ChordPro score, including repeats.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    chord: Option<usize>,
    /// A rest with no printed chord. Does not consume a tag.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    rest: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bar: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    beat: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    section: Option<String>,
}

impl TimingFile {
    pub(super) fn resolve(self, notes: &str) -> Result<Vec<ChartCue>, String> {
        if self.version != 1 {
            return Err(format!(
                "Unsupported timing version {}. Use version 1.",
                self.version
            ));
        }
        if self.events.is_empty() {
            return Err("Timing JSON has no events.".into());
        }
        let lines = parse_chart(notes);
        let mut tags = chords(&lines).enumerate();
        self.events
            .into_iter()
            .enumerate()
            .map(|(i, event)| {
                let n = i + 1;
                let chord = match (event.chord, event.rest) {
                    (None, true) => String::new(),
                    (Some(ordinal), false) => {
                        let (index, tag) = tags
                            .next()
                            .ok_or_else(|| format!("Event {n} has no matching chord."))?;
                        if ordinal != index + 1 {
                            return Err(format!(
                                "Event {n} must reference chord {} ([{tag}]).",
                                index + 1
                            ));
                        }
                        tag.to_owned()
                    }
                    _ => {
                        return Err(format!(
                            "Event {n} needs either a chord number or rest=true."
                        ))
                    }
                };
                Ok(ChartCue {
                    seconds: event.ms as f64 / 1000.0,
                    chord,
                    bar: event.bar,
                    beat: event.beat,
                    section: event.section,
                })
            })
            .collect()
    }
}

impl ChartTimingInput {
    pub(crate) fn from_file(path: &Path, notes: &str) -> Result<Vec<ChartCue>, String> {
        if !path.is_file() {
            return Err("Choose a timing TSV or JSON file.".into());
        }
        let text = std::fs::read_to_string(path).map_err(|e| format!("Cannot read timing: {e}"))?;
        let source = if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        {
            let raw = text.trim_start_matches('\u{feff}').trim_start();
            if raw.starts_with('[') {
                Self::Cues(
                    serde_json::from_str(raw)
                        .map_err(|e| format!("Invalid chart_timing array: {e}"))?,
                )
            } else {
                Self::Json(
                    serde_json::from_str(raw).map_err(|e| format!("Invalid timing JSON: {e}"))?,
                )
            }
        } else {
            Self::Tsv(text)
        };
        let cues = source.resolve(notes)?;
        if cues.is_empty() {
            return Err("No timing events. Use Clear timing to remove an existing track.".into());
        }
        Ok(cues)
    }

    /// Validate and serialize before opening the destination. Never overwrite
    /// another file, even if a path appears between validation and creation.
    pub(crate) fn export(path: &Path, notes: &str, cues: &[ChartCue]) -> Result<(), String> {
        if cues.is_empty() {
            return Err("No timing to export.".into());
        }
        validate_chart_timing(cues, &parse_chart(notes))?;
        let text = match path.extension().and_then(|s| s.to_str()) {
            Some(ext) if ext.eq_ignore_ascii_case("json") => to_json(cues)?,
            Some(ext) if ext.eq_ignore_ascii_case("tsv") => to_tsv(cues)?,
            _ => return Err("Use a new .json or .tsv filename.".into()),
        };
        let mut out = std::fs::File::create_new(path)
            .map_err(|e| format!("Cannot create timing file: {e}"))?;
        if let Err(e) = out.write_all(text.as_bytes()).and_then(|_| out.sync_all()) {
            let _ = std::fs::remove_file(path);
            return Err(format!("Cannot write timing: {e}"));
        }
        Ok(())
    }
}

fn to_json(cues: &[ChartCue]) -> Result<String, String> {
    let mut occurrence = 0;
    let mut events = Vec::with_capacity(cues.len());
    for cue in cues {
        let ms = (cue.seconds * 1000.0).round() as u64;
        if (ms as f64 / 1000.0 - cue.seconds).abs() > 1e-9 {
            return Err("Use TSV to preserve sub-millisecond timing.".into());
        }
        let rest = cue.is_rest();
        let chord = (!rest).then(|| {
            occurrence += 1;
            occurrence
        });
        events.push(Event {
            ms,
            chord,
            rest,
            bar: cue.bar,
            beat: cue.beat,
            section: cue.section.clone(),
        });
    }
    serde_json::to_string_pretty(&TimingFile { version: 1, events })
        .map(|s| s + "\n")
        .map_err(|e| e.to_string())
}

fn to_tsv(cues: &[ChartCue]) -> Result<String, String> {
    let mut out = String::from("seconds\tbar\tbeat\tchord\tsection\trest\n");
    for cue in cues {
        let value = |n: Option<u32>| n.map(|v| v.to_string()).unwrap_or_default();
        let section = cue.section.as_deref().unwrap_or_default();
        if [&cue.chord[..], section]
            .iter()
            .any(|s| s.contains(['\t', '\n', '\r']) || s.trim() != *s)
        {
            return Err("Use JSON for tabs, line breaks or surrounding spaces in labels.".into());
        }
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\n",
            cue.seconds,
            value(cue.bar),
            value(cue.beat),
            cue.chord,
            section,
            if cue.is_rest() { "true" } else { "" }
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTES: &str = "[G7]\n{c: Theme}\n| [C] @3 [Am] @4 [G] | [C] |";
    const JSON: &str = r#"{"version":1,"events":[
        {"ms":0,"bar":0,"beat":4,"chord":1,"section":"Pickup"},
        {"ms":435,"bar":1,"beat":1,"chord":2},
        {"ms":1304,"bar":1,"beat":3,"chord":3},
        {"ms":1739,"bar":1,"beat":4,"chord":4},
        {"ms":2111,"rest":true},
        {"ms":2250,"bar":2,"beat":1,"chord":5},
        {"ms":3960,"bar":3,"beat":1,"rest":true}]}"#;

    #[test]
    fn timing_json_and_tsv_round_trip_unchanged_chordpro_with_untagged_rests() {
        let cues = serde_json::from_str::<ChartTimingInput>(JSON)
            .unwrap()
            .resolve(NOTES)
            .unwrap();
        assert_eq!(cues[0].bar, Some(0));
        assert_eq!((cues[2].seconds, cues[2].beat), (1.304, Some(3)));
        assert!(cues[4].is_rest() && cues[6].is_rest());
        assert_eq!(cues[5].chord, "C");
        let dir = std::env::temp_dir().join(format!("ksalat-times-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for ext in ["json", "TSV"] {
            let path = dir.join(format!("live.{ext}"));
            ChartTimingInput::export(&path, NOTES, &cues).unwrap();
            assert_eq!(ChartTimingInput::from_file(&path, NOTES).unwrap(), cues);
            let bytes = std::fs::read(&path).unwrap();
            assert!(ChartTimingInput::export(&path, NOTES, &cues).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn timing_json_rejects_bad_versions_references_mixed_events_and_time_order() {
        for text in [
            JSON.replace("\"version\":1", "\"version\":2"),
            JSON.replace("\"chord\":2", "\"chord\":0"),
            JSON.replace("\"chord\":3", "\"chord\":4"),
            JSON.replace("\"rest\":true", "\"chord\":5,\"rest\":true"),
            JSON.replace("\"rest\":true", "\"rest\":false"),
            JSON.replace("\"ms\":435", "\"ms\":1304"),
        ] {
            assert!(
                serde_json::from_str::<ChartTimingInput>(&text)
                    .unwrap()
                    .resolve(NOTES)
                    .is_err(),
                "{text}"
            );
        }
        let mut cues = serde_json::from_str::<ChartTimingInput>(JSON)
            .unwrap()
            .resolve(NOTES)
            .unwrap();
        cues[1].seconds += 0.0001;
        assert!(to_json(&cues).is_err());
        assert!(to_tsv(&cues).is_ok());
    }
}
