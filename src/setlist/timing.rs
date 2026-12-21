//! Optional ChordPro timing. File seconds are authoritative. Bars, beats and
//! section names describe the score and never drive the transport or rack.
use super::{parse_chart, ChartLine, ChartSegment};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ChartCue {
    /// Start in the backing WAV, in strictly increasing, non-negative seconds.
    pub seconds: f64,
    /// Exact text inside the corresponding [tag], without brackets.
    pub chord: String,
    /// Written bar number (zero is a pickup).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bar: Option<u32>,
    /// Written beat of this change, starting at one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beat: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
}

/// The session always stores the array. Editors may also supply TSV text.
#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub(crate) enum ChartTimingInput {
    Cues(Vec<ChartCue>),
    Tsv(String),
}

impl ChartTimingInput {
    pub fn resolve(self, notes: &str) -> Result<Vec<ChartCue>, String> {
        let cues = match self {
            Self::Cues(cues) => cues,
            Self::Tsv(text) => parse_tsv(&text)?,
        };
        if !cues.is_empty() {
            validate_chart_timing(&cues, &parse_chart(notes))?;
        }
        Ok(cues)
    }
}

/// Validate the entire correspondence before replacing a working track.
/// Recheck at display time too: the notes can be edited independently.
pub(crate) fn validate_chart_timing(cues: &[ChartCue], lines: &[ChartLine]) -> Result<(), String> {
    let tags = lines.iter().filter_map(|line| match line {
        ChartLine::Line(segments) => Some(segments),
        _ => None,
    }).flatten().filter_map(|segment| match segment {
        ChartSegment::Chord(chord) => Some(chord),
        _ => None,
    });
    let count = tags.clone().count();
    if cues.len() != count {
        return Err(format!("Timing has {} entries for {count} chord tags. Include repeats and rests.", cues.len()));
    }
    for (i, (cue, tag)) in cues.iter().zip(tags).enumerate() {
        let n = i + 1;
        if !cue.seconds.is_finite() || cue.seconds < 0.0 || (i > 0 && cue.seconds <= cues[i - 1].seconds) {
            return Err(format!("Timing {n}: seconds must be finite, non-negative and strictly increasing."));
        }
        if cue.beat == Some(0) {
            return Err(format!("Timing {n}: beats start at 1."));
        }
        if *tag != cue.chord {
            return Err(format!("Timing {n}: expected [{tag}], found [{}].", cue.chord));
        }
    }
    Ok(())
}

fn parse_tsv(text: &str) -> Result<Vec<ChartCue>, String> {
    let mut lines = text.trim_start_matches('\u{feff}').lines().enumerate().filter(|(_, l)| !l.trim().is_empty());
    let (_, header) = lines.next().ok_or("Timing TSV is empty.")?;
    let fields: Vec<_> = header.split('\t').map(|s| s.trim().to_ascii_lowercase()).collect();
    let column = |en: &str, de: &str| -> Result<Option<usize>, String> {
        let mut cols = fields.iter().enumerate().filter(|(_, s)| *s == en || *s == de);
        let first = cols.next().map(|(i, _)| i);
        if cols.next().is_some() {
            return Err(format!("Timing TSV: duplicate {en} column."));
        }
        Ok(first)
    };
    let seconds = column("seconds", "sekunden")?.ok_or("Timing TSV needs a seconds or sekunden column.")?;
    let chord = column("chord", "akkord")?.ok_or("Timing TSV needs a chord or akkord column.")?;
    let bar = column("bar", "takt")?;
    let beat = column("beat", "schlag")?;
    let section = column("section", "abschnitt")?;
    let mut cues = Vec::new();
    for (line, row) in lines {
        let n = line + 1;
        let cells: Vec<_> = row.split('\t').map(str::trim).collect();
        if cells.len() != fields.len() {
            return Err(format!("Timing TSV line {n}: expected {} tab-separated fields.", fields.len()));
        }
        let optional = |col: Option<usize>| col.map(|i| cells[i]).filter(|s| !s.is_empty());
        let number = |col, name| optional(col).map(|s| s.parse::<u32>()
            .map_err(|_| format!("Timing TSV line {n}: invalid {name}."))).transpose();
        cues.push(ChartCue {
            seconds: cells[seconds].parse().map_err(|_| format!("Timing TSV line {n}: invalid seconds."))?,
            chord: cells[chord].to_owned(),
            bar: number(bar, "bar")?,
            beat: number(beat, "beat")?,
            section: optional(section).map(str::to_owned),
        });
    }
    if cues.is_empty() {
        return Err("Timing TSV has no chord rows.".into());
    }
    Ok(cues)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timing_tsv_preserves_pickup_repeats_rests_and_irregular_changes() {
        let notes = "{t: Test [ignored]}\nPickup [D] | [Gm7] [Gm7] @4 [Pause] | [F♯/A♯]";
        let tsv = "\u{feff}sekunden\ttakt\tschlag\takkord\tabschnitt\r\n\
                   0.000\t0\t3\tD\tPickup\r\n\
                   0.847\t1\t1\tGm7\tA\r\n\
                   2.576\t2\t1\tGm7\tA\r\n\
                   3.559\t2\t4\tPause\tA\r\n\
                   4.231\t3\t1\tF♯/A♯\tB · Reprise\r\n";
        let cues = ChartTimingInput::Tsv(tsv.into()).resolve(notes).unwrap();
        assert_eq!(cues.len(), 5);
        assert_eq!(cues[0].bar, Some(0));
        assert_eq!(cues[1].chord, cues[2].chord);
        assert_eq!((cues[3].seconds, cues[3].beat), (3.559, Some(4)));
        assert_eq!(cues[4].section.as_deref(), Some("B · Reprise"));
        let small = ChartTimingInput::Tsv("chord\tseconds\n\nG\t1.5\n".into()).resolve("[G]").unwrap();
        assert_eq!(serde_json::to_value(small).unwrap(), serde_json::json!([{"seconds":1.5,"chord":"G"}]));
    }

    #[test]
    fn timing_rejects_bad_rows_and_out_of_sync_tags() {
        for tsv in [
            "", "seconds\tchord", "0\tG", "time\tchord\n0\tG", "seconds\tkey\n0\tG",
            "seconds\tchord\takkord\n0\tG\tG", "seconds\tchord\n0",
            "seconds\tchord\n0\tG\tD", "seconds\tchord\n-1\tG",
            "seconds\tchord\nNaN\tG", "seconds\tchord\ninf\tG", "seconds\tchord\n0:04\tG",
            "seconds\tchord\n0\t", "seconds\tchord\tbeat\n0\tG\t0", "seconds\tchord\tbar\n0\tG\t-1",
        ] {
            assert!(ChartTimingInput::Tsv(tsv.into()).resolve("[G]").is_err(), "{tsv:?}");
        }
        for rows in ["0\tG", "1\tG\n1\tD", "2\tG\n1\tD", "0\tD\n1\tG", "0\tG\n1\tD\n2\tD"] {
            let input = ChartTimingInput::Tsv(format!("seconds\tchord\n{rows}"));
            assert!(input.resolve("[G] [D]").is_err(), "{rows:?}");
        }
    }
}
