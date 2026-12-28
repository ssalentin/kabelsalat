//! The printed score is independent of the playback clock. Resolve notation
//! once, before wrapping, so changing columns never changes a musical time.
use crate::setlist::{ChartCue, ChartDirective, ChartLine, ChartSegment};
use crate::transport::TimeSig;

#[derive(Default)]
pub(super) struct Score {
    pub lines: Vec<Line>,
    /// One clock per printed occurrence, never one per chord name.
    clocks: Vec<Option<Clock>>,
}

pub(super) struct Line {
    pub first: usize,
    pub after: usize,
    pub content: Content,
}

pub(super) enum Content {
    Blank,
    Heading(ChartDirective, String),
    Words(Vec<ChartSegment>),
    Music(Vec<Bar>),
}

pub(super) struct Bar {
    pub changes: Vec<Change>,
    /// Only complete, ordered measures get a numbered beat grid.
    pub beats: Option<u8>,
    /// Without a meter we can still show elapsed time between downbeats.
    recording: Option<Vec<(f64, f64)>>,
}

pub(super) struct Change {
    pub symbol: String,
    /// Zero-based position in the bar. Fractional positions are not rounded
    /// to eighths or sixteenths.
    pub start: Option<f64>,
    pub end: Option<f64>,
}

#[derive(Clone, Copy)]
struct Clock {
    from: (f64, f64), // (file seconds, zero-based beat)
    to: (f64, f64),
}

impl Clock {
    /// Lyric alignment takes priority over grid spacing. The fixed readout
    /// can still count through a hold between two explicit beat labels.
    fn for_words(cue: &ChartCue, next: &ChartCue, sig: TimeSig) -> Option<Self> {
        let (bar, beat, end) = (cue.bar?, cue.beat?, next.beat?);
        let to = if next.bar == Some(bar) {
            end - 1
        } else if bar > 0 && next.bar? == bar.checked_add(1)? && end == 1 {
            u32::from(sig.num)
        } else {
            return None;
        };
        (beat <= to && to <= u32::from(sig.num))
            .then_some(Self { from: (cue.seconds, f64::from(beat - 1)), to: (next.seconds, f64::from(to)) })
    }

    fn beat(self, seconds: f64) -> f64 {
        let fraction = (seconds - self.from.0) / (self.to.0 - self.from.0);
        self.from.1 + (self.to.1 - self.from.1) * fraction
    }
}

/// Keep useful metadata (including tempo, meter and key). A notation
/// legend in a comment must not become a section on the song timeline.
pub(super) fn heading(text: &str) -> String {
    if !text.contains(['@', '[']) && !text.contains("One bar per cell") {
        return text.to_owned();
    }
    let mut label = text
        .split('·')
        .map(str::trim)
        .filter_map(|piece| {
            if piece.eq_ignore_ascii_case("one bar per cell") {
                return None;
            }
            let mut visible = piece;
            if let Some((before, after)) = piece.split_once('@') {
                let lower = after.to_lowercase();
                if lower.contains('=') && ["beat", "schlag", "zählzeit"].iter().any(|key| lower.contains(key)) {
                    visible = before.trim_end_matches([' ', '(', ',', '-', '|']);
                }
            }
            (!visible.is_empty()).then_some(visible)
        })
        .collect::<Vec<_>>()
        .join(" · ");
    annotations(&mut label, 0, &mut []);
    // Chords inside a title or a comment are not timed occurrences.
    if label.contains('[') {
        return crate::setlist::parse_chart_segments(&label)
            .into_iter()
            .map(|part| match part {
                ChartSegment::Text(t) | ChartSegment::Chord(t) => t,
            })
            .collect();
    }
    label.trim().to_owned()
}

/// Both "[C]@3" (suffix) and "@3 [C]" (prefix) occur in existing scores.
/// Consume only the marker, never the following barline or lyric.
fn annotations(text: &mut String, before: usize, beats: &mut [Option<u32>]) {
    let mut cursor = 0;
    while let Some(i) = text[cursor..].find('@').map(|i| cursor + i) {
        let digits = text[i + 1..].bytes().take_while(u8::is_ascii_digit).count();
        let end = i + 1 + digits;
        cursor = end;
        let attached = before > 0 && i == 0;
        if digits == 0
            || text[..i].ends_with(char::is_alphanumeric)
            || (!attached && text[end..].starts_with(char::is_alphanumeric))
            || text[end..].starts_with('.')
        {
            continue;
        }
        let suffix = attached || (before > 0 && (before == beats.len() || text[end..].trim_start().starts_with('|')));
        let target = if suffix { before - 1 } else { before };
        if let Some(beat) = beats.get_mut(target) {
            *beat = text[i + 1..end].parse().ok().filter(|n| *n > 0);
        }
        text.replace_range(i..end, "");
        cursor = i;
    }
}

/// A score can declare its own meter even before the song has been set up.
fn meter_in(text: &str) -> Option<TimeSig> {
    text.split('·').find_map(|field| {
        let (num, den) = field.trim().split_once('/')?;
        TimeSig::checked(num.trim().parse().ok()?, den.trim().parse().ok()?).ok()
    })
}

fn music_or_words(mut parts: Vec<ChartSegment>, first: usize, cues: &[ChartCue], tags: &[usize]) -> (Content, usize) {
    let count = parts.iter().filter(|p| matches!(p, ChartSegment::Chord(_))).count();
    let mut marks = vec![None; count];
    let (mut n, mut words) = (0, false);
    let mut cuts = Vec::new();
    for part in &mut parts {
        match part {
            ChartSegment::Chord(_) => n += 1,
            ChartSegment::Text(t) => {
                if t.contains('@') && t.contains('=') {
                    *t = heading(t);
                }
                if count > 0 {
                    annotations(t, n, &mut marks);
                }
                words |= t.chars().any(|c| !c.is_whitespace() && c != '|');
                if t.contains('|') {
                    cuts.push(n);
                }
            }
        }
    }
    parts.retain(|p| !matches!(p, ChartSegment::Text(t) if t.is_empty()));
    if words || count == 0 {
        return (Content::Words(parts), count);
    }

    let cue = |i: usize| tags.get(first + i).map(|&event| &cues[event]);
    let written = !cuts.is_empty();
    if !written {
        // With no pipes, only group a chord-only line if the author gave
        // bar numbers or wrote beat markers.
        if (0..count).all(|i| cue(i).is_some_and(|c| c.bar.is_some())) {
            cuts.extend((1..count).filter(|&i| cue(i - 1).unwrap().bar != cue(i).unwrap().bar));
        } else if marks.iter().all(Option::is_none) {
            return (Content::Words(parts), count);
        }
    }

    let mut symbols = parts.into_iter().filter_map(|part| match part {
        ChartSegment::Chord(c) => Some(c),
        _ => None,
    });
    let mut bars = Vec::new();
    let mut start = 0;
    for end in cuts.into_iter().chain([count]) {
        if start == end {
            continue;
        }
        let mut changes = Vec::new();
        for (i, symbol) in (start..end).zip(&mut symbols) {
            let change = cue(i);
            let downbeat = i == start && written && change.and_then(|c| c.bar) != Some(0);
            let beat = change.and_then(|c| c.beat).or(marks[i]).or(downbeat.then_some(1));
            changes.push(Change { symbol, start: beat.map(|b| f64::from(b - 1)), end: None });
        }
        bars.push(Bar { changes, beats: None, recording: None });
        start = end;
    }
    (Content::Music(bars), count)
}

impl Score {
    pub fn new(lines: Vec<ChartLine>, meter: Option<TimeSig>, cues: &[ChartCue], tags: &[usize]) -> Self {
        let mut score = Self::default();
        let meter = meter.or_else(|| {
            lines.iter().find_map(|line| match line {
                ChartLine::Directive { kind: ChartDirective::Subtitle, text } => meter_in(text),
                ChartLine::Directive { text, .. } => meter_in(text.strip_prefix("time:")?),
                _ => None,
            })
        });
        for line in lines {
            let first = score.clocks.len();
            let content = match line {
                ChartLine::Blank => Content::Blank,
                ChartLine::Directive { kind, text } => {
                    let text = heading(&text);
                    if text.is_empty() {
                        continue;
                    }
                    let signature = text.strip_prefix("time:").and_then(meter_in);
                    if signature.is_some() && kind == ChartDirective::Section {
                        continue;
                    }
                    Content::Heading(kind, text)
                }
                ChartLine::Line(parts) => {
                    let (content, count) = music_or_words(parts, first, cues, tags);
                    if matches!(&content, Content::Words(parts) if parts.is_empty()) {
                        continue;
                    }
                    score.clocks.resize(first + count, None);
                    content
                }
            };
            score.lines.push(Line { first, after: score.clocks.len(), content });
        }
        // Walking backwards lets a real downbeat on the next line close a
        // measure. The duration of the recording is never a beat anchor.
        let mut downbeat = false;
        for line in score.lines.iter_mut().rev() {
            match &mut line.content {
                Content::Music(bars) => {
                    let mut to = line.after;
                    for bar in bars.iter_mut().rev() {
                        let from = to - bar.changes.len();
                        bar.beats = meter.map(|sig| sig.num);
                        if bar.beats.is_some() {
                            bar.resolve(cues, tags, from, &mut score.clocks[from..to], downbeat);
                        } else if downbeat && bar.changes[0].start == Some(0.0) {
                            bar.recording = tags.get(from..=to).and_then(|events| recorded_spans(cues, events));
                        }
                        downbeat = bar.changes[0].start == Some(0.0);
                        to = from;
                    }
                }
                Content::Words(_) if line.after > line.first => {
                    downbeat = false;
                    let Some(sig) = meter else { continue };
                    for tag in line.first..line.after {
                        let Some(&i) = tags.get(tag) else { break };
                        let Some(next) = cues.get(i + 1) else { break };
                        score.clocks[tag] = Clock::for_words(&cues[i], next, sig);
                    }
                }
                _ => {}
            }
        }
        score
    }

    pub fn beat(&self, tag: usize, seconds: f64) -> Option<f64> {
        let clock = self.clocks.get(tag).copied().flatten()?;
        (clock.from.0 <= seconds.next_up() && seconds < clock.to.0).then(|| clock.beat(seconds.max(clock.from.0)))
    }
}

/// Events include both downbeats. A rest ends the preceding stroke early.
/// No spacing is inferred across skipped bars, pickups or an open ending.
fn recorded_spans(cues: &[ChartCue], events: &[usize]) -> Option<Vec<(f64, f64)>> {
    let first = &cues[events[0]];
    let last = &cues[*events.last()?];
    if first.bar == Some(0)
        || first.bar.zip(last.bar).is_some_and(|(a, b)| a.checked_add(1) != Some(b))
        || cues[events[0]..*events.last()?].iter().any(|c| c.bar.zip(first.bar).is_some_and(|(a, b)| a != b))
    {
        return None;
    }
    let fraction = |i: usize| (cues[i].seconds - first.seconds) / (last.seconds - first.seconds);
    Some(events[..events.len() - 1].iter().map(|&i| (fraction(i), fraction(i + 1))).collect())
}

impl Bar {
    /// A position and optional stroke end in fractions of the printed bar.
    pub fn span(&self, index: usize) -> Option<(f32, Option<f32>)> {
        if let Some(n) = self.beats {
            let change = &self.changes[index];
            let fraction = |beat: f64| (beat / f64::from(n)) as f32;
            Some((fraction(change.start?), change.end.map(fraction)))
        } else {
            self.recording.as_ref().map(|spans| {
                let (start, end) = spans[index];
                (start as f32, Some(end as f32))
            })
        }
    }

    /// Interpolate between actual local anchors. A second change on the
    /// same beat is an event inside that beat, not another downbeat.
    fn resolve(
        &mut self,
        cues: &[ChartCue],
        tags: &[usize],
        first: usize,
        clocks: &mut [Option<Clock>],
        has_next: bool,
    ) {
        let Some(n) = self.beats.map(f64::from) else { return };
        let mut anchors = Vec::new();
        if let Some(&event) = tags.get(first) {
            let bar = cues[event].bar;
            // "Bar zero" can cover an entire count-in or free lead-in.
            // A lone cue there supplies no length in beats.
            if bar == Some(0) && self.changes.len() == 1 && self.changes[0].start == Some(0.0) {
                self.beats = None;
                return;
            }
            let after = tags.get(first + self.changes.len()).copied().unwrap_or(cues.len());
            let mut printed = 0;
            for (i, c) in cues[event..].iter().enumerate() {
                let next = event + i == after;
                let downbeat = match (bar, c.bar) {
                    (Some(a), Some(b)) => a.checked_add(1) == Some(b),
                    _ => next && has_next,
                };
                if (next || c.is_rest()) && downbeat && (c.beat == Some(1) || (next && c.beat.is_none() && has_next)) {
                    anchors.push((c.seconds, n));
                    break;
                }
                if next {
                    break;
                }
                if !c.is_rest() && c.bar.zip(bar).is_some_and(|(a, b)| a != b) {
                    self.beats = None;
                    return;
                }
                let beat = if c.is_rest() {
                    c.beat.map(|b| f64::from(b - 1))
                } else {
                    printed += 1;
                    self.changes[printed - 1].start
                };
                if let Some(b) = beat.filter(|b| *b < n && anchors.last().is_none_or(|&(_, prev)| *b > prev)) {
                    anchors.push((c.seconds, b));
                }
            }
            for (i, change) in self.changes.iter_mut().enumerate() {
                let t = cues[tags[first + i]].seconds;
                let to = anchors.partition_point(|&(s, _)| s <= t);
                if to == 0 || to == anchors.len() {
                    continue;
                }
                let clock = Clock { from: anchors[to - 1], to: anchors[to] };
                let beat = clock.beat(t);
                if change.start.is_none_or(|written| written == beat.floor()) {
                    change.start = Some(beat);
                    clocks[i] = Some(clock);
                }
            }
        }
        let mut end = n;
        for (i, change) in self.changes.iter_mut().enumerate().rev() {
            let Some(start) = change.start.filter(|&b| b < end) else {
                // Incomplete or contradictory notation stays in written
                // order, with no made-up beat lengths.
                self.beats = None;
                clocks.fill(None);
                return;
            };
            change.end = match tags.get(first + i).and_then(|&event| cues.get(event + 1)) {
                Some(rest) if rest.is_rest() => {
                    clocks[i].filter(|c| rest.seconds <= c.to.0).map(|c| c.beat(rest.seconds).min(end))
                }
                _ => Some(end),
            };
            end = start;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::setlist::{parse_chart, ChartTimingInput};

    fn score(notes: &str, times: &str, meter: Option<TimeSig>) -> Score {
        let cues = if times.is_empty() {
            vec![]
        } else {
            ChartTimingInput::Tsv(format!("seconds\tchord\tbar\tbeat\trest\n{times}")).resolve(notes).unwrap()
        };
        let printed: Vec<_> = cues.iter().enumerate().filter_map(|(i, c)| (!c.is_rest()).then_some(i)).collect();
        Score::new(parse_chart(notes), meter, &cues, &printed)
    }

    fn bars(score: &Score) -> Vec<&Bar> {
        score
            .lines
            .iter()
            .filter_map(|line| match &line.content {
                Content::Music(bars) => Some(bars),
                _ => None,
            })
            .flatten()
            .collect()
    }

    #[test]
    fn both_beat_spellings_preserve_barlines_extensions_and_metadata_without_audio() {
        let chart = score(
            "{st: Db · 4/4 · One bar per cell · @3 = beat 3 · @4 = beat 4}\n\
            {c: @ = beat}\n| [Dbadd9] [Ab/C]@3 | [Ebm9]   @3 [Ab7] | [G] [A]@2 [B]@3 [C]@4|",
            "",
            None,
        );
        assert!(matches!(&chart.lines[0].content, Content::Heading(ChartDirective::Subtitle, s) if s == "Db · 4/4"));
        assert_eq!(chart.lines.len(), 2);
        let b = bars(&chart);
        assert_eq!(b.len(), 3);
        assert_eq!(b[0].changes[0].symbol, "Dbadd9");
        assert_eq!(b[0].changes[1].symbol, "Ab/C");
        for bar in &b[..2] {
            assert_eq!(bar.beats, Some(4));
            assert_eq!(bar.changes[0].end, Some(2.0));
            assert_eq!(bar.changes[1].start, Some(2.0));
            assert_eq!(bar.changes[1].end, Some(4.0));
        }
        for (i, c) in b[2].changes.iter().enumerate() {
            assert_eq!(c.start, Some(i as f64));
            assert_eq!(c.end, Some(i as f64 + 1.0));
        }
        assert!(chart.beat(0, 0.0).is_none());
    }

    #[test]
    fn local_times_place_unmarked_and_repeated_beat_changes_between_known_attacks() {
        let notes = "| [A] [Bb] [C] [D]@4 |\n| [F] |";
        let chart = score(
            notes,
            "1\tA\t7\t1\t\n1.15\tBb\t7\t1\t\n1.45\tC\t7\t\t\n1.6\tD\t7\t2\t\n3.7\tF\t8\t1\t",
            Some(TimeSig::FOUR_FOUR),
        );
        let b = bars(&chart);
        for (ch, expected) in b[0].changes.iter().zip([0.0, 0.25, 0.75, 1.0]) {
            assert!((ch.start.unwrap() - expected).abs() < 1e-8);
        }
        assert!((chart.beat(3, 3.0).unwrap() - 3.0).abs() < 1e-8);
        assert!((chart.beat(1, 1.3).unwrap() - 0.5).abs() < 1e-8);
        assert_eq!(chart.beat(4, 3.71), None, "no invented final bar duration");
    }

    #[test]
    fn an_offbeat_before_the_barline_uses_the_next_lines_downbeat() {
        let notes = "{st: 4/4}\n| [A] [B]@4 [C]@4 |\n{c: Chorus}\n| [D] |";
        let timed = score(notes, "0\tA\t\t\t\n1.5\tB\t\t\t\n1.75\tC\t\t\t\n2\tD\t\t\t", None);
        let b = bars(&timed);
        assert_eq!(b[0].changes[1].end, Some(3.5));
        assert_eq!(b[0].changes[2].start, Some(3.5));
        assert_eq!(timed.beat(2, 1.875), Some(3.75));
        assert_eq!(timed.beat(2, 2.0), None);
        let untimed = score(notes, "", None);
        assert_eq!(bars(&untimed)[0].beats, None, "no invented subdivisions without timestamps");
    }

    #[test]
    fn timed_barlines_without_a_meter_show_actual_lengths_and_silence_without_counting() {
        let chart =
            score("| [C] [A] [E] | [G] |", "1\tC\t\t\t\n1.25\tA\t\t\t\n1.5\t\t\t\ttrue\n2\tE\t\t\t\n3\tG\t\t\t", None);
        let b = bars(&chart);
        assert_eq!(b[0].beats, None);
        assert_eq!(b[0].span(0), Some((0.0, Some(0.125))));
        assert_eq!(b[0].span(1), Some((0.125, Some(0.25))));
        assert_eq!(b[0].span(2), Some((0.5, Some(1.0))));
        assert_eq!(b[1].span(0), None);
        assert_eq!(chart.beat(1, 1.3), None);
        let gap = score("| [C] | [D] |", "1\tC\t2\t1\t\n5\tD\t4\t1\t", None);
        assert_eq!(bars(&gap)[0].span(0), None);
    }

    #[test]
    fn rests_stop_the_duration_and_unmetered_or_unbounded_changes_stay_in_order() {
        let chart = score("| [G] [C]@4 |", "0\tG\t1\t1\t\n0.7\t\t1\t2\ttrue\n1.9\tC\t1\t4\t", Some(TimeSig::FOUR_FOUR));
        let b = bars(&chart);
        assert_eq!(b[0].changes[0].end, Some(1.0));
        assert_eq!(b[0].changes[1].start, Some(3.0));
        for (notes, times, meter) in [
            ("| [D] [C] |", "", Some(TimeSig::FOUR_FOUR)),
            ("| [D] [C]@3 |", "", None),
            ("| [D] [C] |", "0\tD\t1\t3\t\n0.2\tC\t1\t3\t", Some(TimeSig::FOUR_FOUR)),
            ("| [D] [C]@4 |", "", Some(TimeSig { num: 3, den: 4 })),
        ] {
            let chart = score(notes, times, meter);
            let b = bars(&chart);
            assert_eq!(b[0].beats, None);
            assert_eq!(b[0].changes.iter().map(|c| c.symbol.as_str()).collect::<Vec<_>>(), ["D", "C"]);
            assert_eq!(chart.beat(0, 0.1), None);
        }
    }

    #[test]
    fn pickup_and_three_four_use_written_beats_without_extending_over_a_gap() {
        let notes = "{time: 3/4}\n[A] [B] [C] [D]";
        let chart = score(notes, "0.5\tA\t0\t3\t\n1\tB\t1\t1\t\n1.6\tC\t1\t2\t\n4.7\tD\t3\t1\t", None);
        let b = bars(&chart);
        assert_eq!(b.len(), 3);
        assert_eq!(b[0].beats, Some(3));
        assert_eq!(b[0].changes[0].start, Some(2.0));
        assert_eq!(chart.beat(0, 0.75), Some(2.5));
        assert_eq!(chart.beat(2, 2.7), None);
        let lead = score("| [N.C.] | [C] |", "0\tN.C.\t0\t1\t\n4.1\tC\t1\t1\t", Some(TimeSig::FOUR_FOUR));
        assert!(lead.beat(0, 2.5).is_none());
    }
}
