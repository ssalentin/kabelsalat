//! A read-only view of the score at the player's published file position.
//! Timed part names are a fallback for scores without section information.
//! Looking up a section never recalls a part or changes a sound.
use super::*;
use crate::engine::PlayerPub;
use crate::setlist::{parse_chart, validate_chart_timing, ChartCue, ChartDirective, Song};
use crate::ui::songs::structure;

mod strip;

#[derive(Default)]
pub(super) struct Timeline {
    notes: String,
    shift: i8,
    cues: Vec<ChartCue>,
    meter: Option<crate::transport::TimeSig>,
    pub(super) score: score::Score,
    pub(super) revision: u64,
    /// Printed chord ordinal → time-track event. A rest need not be printed.
    pub(super) tag_events: Vec<usize>,
    markers: Vec<(f64, String)>,
    sections: Vec<Section>,
    invalid: bool,
}

struct Section {
    first: usize,
    start: f64,
    heading: Option<usize>,
    name: String,
    bars: Option<(u32, u32)>,
}

#[derive(Clone, Copy)]
pub(super) struct Playhead {
    elapsed: f64,
    duration: f64,
    ab: Option<(f64, f64)>,
    active_section: Option<usize>,
}

/// One frame. The pinned readout and the scrollable chart use the same cue.
pub(super) struct Position {
    pub file: u64,
    pub ab: Option<(f64, f64)>,
    pub index: Option<usize>,
    /// Keep a page under the player's position even during an unprinted
    /// rest, without leaving any chord highlighted.
    pub page_tag: usize,
    /// First and last printed tags reached by the loop. B is exclusive.
    pub repeat: Option<(usize, usize)>,
    pub heading: Option<usize>,
    pub written: String,
    /// Zero-based position, only between recorded beat anchors.
    pub beat: Option<f64>,
    section: String,
    location: String,
    chord: String,
    state: &'static str,
    progress: f32,
    next_chord: String,
    chord_wait: String,
    next_section: String,
    section_hint: &'static str,
    section_wait: String,
    show_setup: bool,
}

pub(super) fn clock(seconds: f64) -> String {
    let n = seconds as u64;
    format!("{}:{:02}", n / 60, n % 60)
}

impl Timeline {
    /// Build the section index only when the score changes. Prefer the
    /// optional TSV labels, falling back to ChordPro section headings.
    #[cfg(test)]
    pub fn update(&mut self, song: &Song, duration: f64) {
        self.update_shifted(song, duration, 0);
    }

    pub fn update_shifted(&mut self, song: &Song, duration: f64, shift: i8) {
        let timed = song.parts.iter().any(|part| part.at_seconds.is_some());
        let markers = || structure::part_starts(song).zip(&song.parts).enumerate()
            .filter(move |(i, (time, part))| timed && *time < duration && (*i == 0 || part.at_seconds.is_some()))
            .map(|(_, (time, part))| (time, part.name.as_str()));
        if self.shift == shift && self.notes == song.notes && self.cues == song.chart_timing && self.meter == song.time_sig
            && markers().eq(self.markers.iter().map(|(time, name)| (*time, name.as_str())))
        {
            return;
        }
        self.markers = markers().map(|(time, name)| (time, name.to_owned())).collect();
        self.notes.clone_from(&song.notes);
        self.cues.clone_from(&song.chart_timing);
        self.sections.clear();
        self.tag_events.clear();
        let mut lines = parse_chart(&song.notes);
        self.invalid = !self.cues.is_empty() && validate_chart_timing(&self.cues, &lines).is_err();
        if !self.invalid {
            self.tag_events.extend(self.cues.iter().enumerate().filter_map(|(i, c)| (!c.is_rest()).then_some(i)));
        }
        self.shift = shift;
        if shift != 0 {
            use crate::setlist::{ChartLine, ChartSegment};
            for line in &mut lines {
                if let ChartLine::Line(segments) = line {
                    for segment in segments {
                        if let ChartSegment::Chord(text) = segment {
                            *text = practice::chord(text, shift);
                        }
                    }
                }
            }
        }
        self.meter = song.time_sig;
        self.score = score::Score::new(lines, self.meter, &self.cues, &self.tag_events);
        self.revision += 1;
        if self.invalid { return; }
        let mut headings = vec![None; self.cues.len()];
        let mut heading = None;
        // Logical source lines stay stable when one phrase wraps into
        // several systems at a smaller column width.
        for (row, line) in self.score.lines.iter().enumerate() {
            if let score::Content::Heading(ChartDirective::Section, text) = &line.content {
                heading = Some((row, text.clone()));
            } else if line.first < line.after {
                if let Some(&event) = self.tag_events.get(line.first) { headings[event] = heading.take(); }
            }
        }
        for (i, (cue, heading)) in self.cues.iter().zip(headings).enumerate() {
            let label = cue.section.as_deref().map(str::trim).filter(|s| !s.is_empty());
            let changed = self.sections.last().is_none_or(|s| label.is_some_and(|l| l != s.name));
            if heading.is_some() || changed {
                let name = label.or_else(|| heading.as_ref().map(|(_, t)| t.as_str())).unwrap_or("");
                self.sections.push(Section {
                    first: i,
                    start: cue.seconds,
                    name: name.to_owned(),
                    heading: heading.map(|(r, _)| r),
                    bars: cue.bar.map(|bar| (bar, bar)),
                });
            }
        }
        if !self.markers.is_empty() && self.sections.iter().all(|s| s.name.is_empty()) {
            self.sections = self.markers.iter().map(|(time, name)| {
                let first = self.cues.partition_point(|c| c.seconds < *time);
                Section {
                    first, start: *time, name: name.clone(), heading: None,
                    bars: self.cues.get(first).and_then(|c| c.bar).map(|bar| (bar, bar)),
                }
            }).collect();
            self.sections.sort_by(|a, b| a.start.total_cmp(&b.start));
            self.sections.dedup_by(|a, b| a.start == b.start);
        }
        for i in 0..self.sections.len() {
            let end = self.sections.get(i + 1).map_or(self.cues.len(), |s| s.first);
            let section = &mut self.sections[i];
            for cue in self.cues[section.first..end].iter().skip(1) {
                if cue.is_rest() && cue.bar.is_none() { continue; }
                section.bars = match (section.bars, cue.bar) {
                    (Some((first, last)), Some(bar)) if bar >= last => Some((first, bar)),
                    _ => None,
                };
            }
        }
        // Do this after grouping the original labels: a display suffix must
        // never cause an extra section on the next cue. Preserve explicit
        // names such as "Chorus 2" when the author already numbered them.
        let mut names = std::collections::HashMap::<String, usize>::new();
        for section in &mut self.sections {
            section.name = score::heading(structure::strip_leading_timestamp(&section.name).trim());
            *names.entry(section.name.to_lowercase()).or_default() += 1;
        }
        let mut occurrences = std::collections::HashMap::<String, usize>::new();
        for section in &mut self.sections {
            let key = section.name.to_lowercase();
            if !key.is_empty() && names[&key] > 1 {
                let n = occurrences.entry(key.clone()).or_default();
                *n += 1;
                while names.contains_key(&format!("{key} {n}")) { *n += 1; }
                section.name.push_str(&format!(" {n}"));
            }
        }
    }

    pub fn cue_at_tag(&self, tag: usize) -> Option<&ChartCue> {
        self.tag_events.get(tag).map(|&event| &self.cues[event])
    }

    pub fn section_at_tag(&self, tag: usize) -> Option<&str> {
        let event = *self.tag_events.get(tag)?;
        let end = self.sections.partition_point(|s| s.first <= event);
        let name = &self.sections[end.checked_sub(1)?].name;
        (!name.is_empty()).then_some(name)
    }

    pub fn printed_heading<'a>(&'a self, tag: usize, title: &'a str) -> &'a str {
        let printed = structure::strip_leading_timestamp(title);
        // Keep detailed printed titles when the time track uses short codes.
        self.section_at_tag(tag).filter(|name| name.starts_with(printed)).unwrap_or(printed)
    }

    pub fn playhead(&self, p: PlayerPub) -> Option<Playhead> {
        if self.invalid || self.sections.is_empty() || self.cues.last().is_some_and(|c| c.seconds >= p.duration) {
            return None;
        }
        let elapsed = if p.loop_on { p.pos.rem_euclid(p.duration) } else { p.pos.min(p.duration) };
        let active_section = self.sections.partition_point(|s| s.start <= elapsed.next_up()).checked_sub(1)
            .filter(|_| !p.pending);
        Some(Playhead { elapsed, duration: p.duration, ab: p.ab, active_section })
    }

    pub fn position(&self, player: Option<PlayerPub>, song: &Song, bpm: f32) -> Result<Position, &'static str> {
        if self.invalid { return Err("Check chord timing"); }
        let p = player.ok_or("Backing not loaded")?;
        let head = self.playhead(p).filter(|_| !self.cues.is_empty()).ok_or("Timing exceeds track")?;
        let looping = p.loop_on || p.ab.is_some();
        let (a, b) = p.ab.unwrap_or((0.0, p.duration));
        let ended = p.pos >= p.duration && !looping;
        let pos = head.elapsed;
        // Conversion to and from fractional file frames can put a freshly
        // cued position one floating point step below the exact timestamp.
        let after = if p.pending { 0 } else { self.cues.partition_point(|c| c.seconds <= pos.next_up()) };
        let index = after.checked_sub(1).filter(|_| !ended);
        let cue = index.map(|i| &self.cues[i]);
        let section_end = head.active_section.map_or(0, |i| i + 1);
        let section = head.active_section.map(|i| &self.sections[i]);
        let next_section = self.sections.get(section_end);
        let next = self.cues.get(after).filter(|c| c.seconds < b);
        let location = match (section, cue, index) {
            (Some(s), Some(_), Some(i)) if i < s.first => format!("Section {} / {}", section_end, self.sections.len()),
            (Some(s), Some(c), Some(i)) => {
                let mut text = match (s.bars, c.bar) {
                    (_, Some(0)) => "Pickup".to_owned(),
                    (Some((first, last)), Some(bar)) => {
                        let start = first.max(1);
                        format!("Bar {} / {}", bar - start + 1, last - start + 1)
                    }
                    _ => format!("Chord {} / {}", i + 1 - s.first, next_section.map_or(self.cues.len(), |n| n.first) - s.first),
                };
                if self.sections.len() > 1 {
                    text.push_str(&format!("    ·    Section {} / {}", section_end, self.sections.len()));
                }
                text
            }
            _ if ended => "End of track".into(),
            _ if p.pending => "Waiting for downbeat".into(),
            _ if cue.is_some() => "Lead-in".into(),
            _ => "Before first chord".into(),
        };
        let until = |t: f64| {
            if ended || p.pending || p.paused || !p.playing { return String::new(); }
            // Only countdowns depend on the playback rate. Cue choice always
            // uses the actual file clock, including after a jump or loop.
            let rate = if p.sync && p.eff_bpm > 0.0 && bpm > 0.0 { f64::from(bpm) / f64::from(p.eff_bpm) } else { p.practice.rate() };
            let left = (t - pos).max(0.0) / rate;
            if left < 10.0 { format!("in {:.1} s", (left * 10.0).ceil() / 10.0) }
            else { format!("in {}", clock(left.ceil())) }
        };
        // A/B takes precedence over File loop. Show what actually sounds
        // after B, not the next printed chord or a later section.
        let end = next.map_or(b, |c| c.seconds);
        let progress = cue.map_or(0.0, |c| ((pos - c.seconds) / (end - c.seconds)).clamp(0.0, 1.0) as f32);
        let restart = self.cues.partition_point(|c| c.seconds <= a.next_up()).saturating_sub(1);
        let next_chord = next.or_else(|| looping.then(|| &self.cues[restart]).filter(|c| c.seconds < b));
        let restart_section = self.sections.partition_point(|s| s.start <= a.next_up()).saturating_sub(1);
        let direct = next_section.filter(|s| s.start < b);
        let upcoming = direct.or_else(|| looping.then(|| &self.sections[restart_section])
            .filter(|s| s.start < b));
        let change = upcoming.map_or(b, |s| {
            let time = s.start;
            if direct.is_some() { time } else { b + (time - a).max(0.0) }
        });
        let page_tag = self.tag_events.partition_point(|&event| event < after).saturating_sub(1);
        let printed = index.filter(|&event| self.tag_events[page_tag] == event).map(|_| page_tag);
        let beat = printed.and_then(|tag| self.score.beat(tag, pos));
        let written = match cue {
            Some(c) if c.bar.is_some() => {
                let mut bar = match c.bar { Some(0) => "Pickup".to_owned(), Some(n) => format!("Chart bar {n}"), None => unreachable!() };
                if let Some(b) = beat {
                    bar.push_str(&format!("  ·  Beat {}", b.floor() as u32 + 1));
                } else if let Some(b) = c.beat {
                    // Without another anchor this is a written entry only.
                    let label = if self.meter.is_some() { "Starts on" } else { "Beat" };
                    bar.push_str(&format!("  ·  {label} {b}"));
                }
                bar
            }
            _ => format!("{} / {}", clock(pos), clock(p.duration)),
        };
        let repeat = looping.then(|| {
            let first = self.tag_events.partition_point(|&i| self.cues[i].seconds <= a.next_up()).saturating_sub(1);
            let last = self.tag_events.partition_point(|&i| self.cues[i].seconds < b).saturating_sub(1);
            (first, last)
        });
        Ok(Position {
            file: p.file,
            ab: p.ab,
            index: printed,
            beat,
            page_tag,
            repeat,
            heading: section.and_then(|s| s.heading),
            written,
            section: section.map(|s| s.name.as_str()).filter(|s| !s.is_empty()).unwrap_or(&song.name).to_owned(),
            location,
            chord: practice::chord(cue.map_or("—", ChartCue::label), self.shift),
            state: if ended { "End" } else if p.pending { "Waiting" } else if p.paused { "Paused" } else if !p.playing { "Stopped" } else { "Now" },
            progress,
            next_chord: practice::chord(next_chord.map_or("—", ChartCue::label), self.shift),
            chord_wait: next_chord.map_or_else(String::new, |c|
                until(if next.is_some() { c.seconds } else { b + (c.seconds - a).max(0.0) })),
            next_section: upcoming.map(|s| if s.name.is_empty() { &song.name } else { &s.name }).cloned()
                .unwrap_or_else(|| if ended { "—" } else { "End of track" }.into()),
            section_hint: if direct.is_none() && looping {
                if p.ab.is_some() { "Back to A" } else { "File loop" }
            } else {
                "Next section"
            },
            section_wait: until(change),
            // Part labels can describe an entirely different section. Only
            // show one when it identifies a real difference in sound.
            show_setup: song.parts.windows(2).any(|pair| {
                let (a, b) = (&pair[0], &pair[1]);
                a.rigs.len() != b.rigs.len() || a.rigs.iter().any(|r| !b.rigs.contains(r))
                    || a.params != b.params || a.plugin_params != b.plugin_params || a.fx != b.fx
            }),
        })
    }
}

/// Fit one line inside its own band. Keep a fixed width for the next chord
/// so a ticking countdown never shifts the chord names.
fn line(p: &egui::Painter, rect: Rect, text: &str, max: f32, ink: Color32) {
    if rect.width() < 4.0 || rect.height() < 4.0 { return; }
    let size = (rect.height() * 0.82).min(max);
    let g = fitted(p, text, size, size.min(13.0), rect.width(), ink);
    p.galley(rect.left_center() - Vec2::new(0.0, g.size().y * 0.5), g, ink);
}

fn band(rect: Rect, from: f32, to: f32) -> Rect {
    Rect::from_min_max(
        Pos2::new(rect.left(), rect.top() + rect.height() * from),
        Pos2::new(rect.right(), rect.top() + rect.height() * to),
    )
}

impl Position {
    pub fn paint(&self, p: &egui::Painter, hero: Rect) {
        if hero.height() < 24.0 || hero.width() < 120.0 { return; }
        let p = &p.with_clip_rect(p.clip_rect().intersect(hero));
        let pad = (hero.height() * 0.09).clamp(5.0, 28.0);
        let inner = hero.shrink2(Vec2::new(pad.max(14.0), pad));
        // The sound switches can make a split view shorter. Keep the two
        // changes below the section while its column is too narrow for a
        // full countdown beside it.
        let stacked = hero.width() < 900.0 && (hero.height() >= 195.0 || (hero.width() < 600.0 && hero.height() >= 124.0));
        let (section, changes) = if stacked {
            (band(inner, 0.0, 0.41), band(inner, 0.49, 1.0))
        } else {
            let x = inner.left() + inner.width() * 0.44;
            (inner.with_max_x(x - 10.0), inner.with_min_x(x + 10.0))
        };
        line(p, band(section, 0.0, 0.63), &self.section, 64.0, theme::CREAM);
        line(p, band(section, 0.66, 1.0), &self.location, 28.0, theme::CABLE_CYAN);

        let split = changes.left() + changes.width() * 0.48;
        let current = changes.with_max_x(split - 10.0);
        let next = changes.with_min_x(split + 10.0);
        let compact = changes.height() < 64.0;
        let track = current.with_min_y(current.bottom() - (current.height() * 0.06).min(7.0));
        p.rect_filled(track, 2.0, theme::METER_TRACK);
        p.rect_filled(track.with_max_x(track.left() + track.width() * self.progress), 2.0, theme::ACCENT);
        let caption = if compact { 0.34 } else { 0.26 };
        line(p, band(current, 0.0, caption), self.state, 21.0, theme::CREAM_META);
        line(p, band(current, caption, 0.93), &self.chord, 88.0, theme::CABLE_AMBER);
        let hint = format!("Next chord   {}", self.chord_wait);
        line(p, band(next, 0.0, caption), hint.trim_end(), 21.0, theme::CREAM_META);
        line(p, band(next, caption, 0.93), &self.next_chord, 68.0, theme::CREAM);
    }

    pub fn paint_next(&self, p: &egui::Painter, rect: Rect, board: &Board) {
        let split = rect.left() + rect.width() * 0.58;
        let left = rect.with_max_x(split - 10.0);
        let right = rect.with_min_x(split + 10.0);
        let label = format!("{}   {}", self.section_hint, self.section_wait);
        let caption_end = (left.left() + left.width() * 0.48).min(left.left() + 220.0);
        line(p, left.with_max_x(caption_end - 10.0), label.trim_end(), 18.0, theme::CREAM_MID);
        line(p, left.with_min_x(caption_end), &self.next_section, 28.0, theme::CREAM);
        let summary = format!("{}    ·    {}", board.song, board.tempo);
        if let Some(name) = board.part.as_deref().filter(|_| self.show_setup) {
            let x = right.left() + right.width() * 0.48;
            line(p, right.with_max_x(x - 8.0), &summary, 17.0, theme::CREAM_MID);
            line(p, right.with_min_x(x + 8.0), &format!("Sound setup   {name}"), 18.0, theme::CREAM_META);
        } else {
            line(p, right, &summary, 20.0, theme::CREAM_META);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::setlist::ChartTimingInput;

    #[test]
    fn unprinted_rests_do_not_shift_tag_highlights_or_section_headings() {
        let mut song = Song::new("Clock", vec![]);
        song.notes = "{c: Start}\n[G]\n{c: Theme}\n[Am]".into();
        song.chart_timing = ChartTimingInput::Tsv(
            "seconds\tchord\trest\n0\tG\t\n0.2\t\ttrue\n0.5\tAm\t\n1\t\ttrue".into()
        ).resolve(&song.notes).unwrap();
        let mut timeline = Timeline::default();
        timeline.update(&song, 1.5);
        let at = |pos| timeline.position(Some(PlayerPub { pos, duration: 1.5, playing: true, ..Default::default() }), &song, 138.0).unwrap();
        assert_eq!(timeline.tag_events, vec![0, 2]);
        let rest = at(0.2);
        assert_eq!((rest.index, rest.chord.as_str(), rest.next_chord.as_str()), (None, "Rest", "Am"));
        assert_eq!(rest.page_tag, 0);
        let theme = at(0.5);
        assert_eq!((theme.index, theme.section.as_str(), theme.heading), (Some(1), "Theme", Some(2)));
        let end = at(1.0);
        assert_eq!((end.index, end.chord.as_str(), end.next_chord.as_str()), (None, "Rest", "—"));
        assert_eq!(end.page_tag, 1);
        assert_eq!(at(1.5).state, "End");
    }

    #[test]
    fn ab_readout_previews_a_instead_of_b_and_pauses_countdowns() {
        let mut song = Song::new("Clock", vec![]);
        song.notes = "{c: Verse}\n[C][G][Am]\n{c: Chorus}\n[F]".into();
        song.chart_timing = ChartTimingInput::Tsv(
            "seconds\tchord\tbar\tbeat\n0\tC\t0\t4\n0.435\tG\t1\t1\n1.304\tAm\t1\t3\n1.739\tF\t1\t4".into()
        ).resolve(&song.notes).unwrap();
        let mut timeline = Timeline::default();
        timeline.update(&song, 2.5);
        let mut p = PlayerPub { pos: 1.5, duration: 2.5, playing:true, ab: Some((0.435,1.739)), ..Default::default() };
        for file_loop in [false, true] {
            p.loop_on = file_loop;
            let at = timeline.position(Some(p), &song, 138.0).unwrap();
            assert_eq!(at.chord, "Am");
            assert_eq!(at.written, "Chart bar 1  ·  Beat 3");
            assert_eq!(at.section_hint, "Back to A");
            assert_eq!(at.next_chord, "G");
            assert_eq!(at.next_section, "Verse");
            assert_eq!(at.chord_wait, "in 0.3 s");
        }
        p.playing = false;
        p.paused = true;
        let paused = timeline.position(Some(p), &song, 138.0).unwrap();
        assert_eq!(paused.chord, "Am");
        assert_eq!(paused.state, "Paused");
        assert!(paused.chord_wait.is_empty() && paused.section_wait.is_empty());
    }

    #[test]
    fn file_seconds_locate_pickup_rests_repeated_sections_and_tempo_changes() {
        let mut song = Song::new("Clock", vec![]);
        song.notes = "[D]\n{c: A}\n[Em] [Em] @4 [Pause]\n{c: A}\n[Em]\n[G]".into();
        song.chart_timing = ChartTimingInput::Tsv(
            "seconds\tchord\tbar\tsection\n0.25\tD\t0\tStart\n1\tEm\t1\t\n3.5\tEm\t2\t\n4.75\tPause\t2\t\n6\tEm\t3\t\n8.24\tG\t4\tEnd".into()
        ).resolve(&song.notes).unwrap();
        let mut t = Timeline::default();
        t.update(&song, 10.0);
        let at = |pos, bpm, pending: bool, loop_on| {
            t.position(Some(PlayerPub { pos, duration: 10.0, sync: true, eff_bpm: 120.0, playing: !pending, pending, loop_on, ..Default::default() }), &song, bpm).unwrap()
        };
        let playing = |pos| at(pos, 120.0, false, false);
        assert!(playing(0.0).index.is_none());
        assert_eq!(playing(0.0).next_section, "Start");
        assert!(playing(0.25).location.starts_with("Pickup"));
        let second = playing(3.5);
        assert_eq!(second.index, Some(2));
        assert_eq!(second.section, "A 1");
        assert_eq!(second.next_section, "A 2");
        assert_eq!(second.location, "Bar 2 / 2    ·    Section 2 / 4");
        assert_eq!(second.next_chord, "Pause");
        assert_eq!(second.chord_wait, "in 1.3 s");
        assert_eq!(second.section_wait, "in 2.5 s");
        let faster = at(3.5, 240.0, false, false);
        assert_eq!(faster.index, second.index);
        assert_eq!(faster.chord_wait, "in 0.7 s");
        assert_eq!(playing(4.75).chord, "Pause");
        let reprise = playing(6.0);
        assert_eq!(reprise.section, "A 2");
        assert_eq!(reprise.next_section, "End");
        assert_ne!(second.heading, reprise.heading);
        assert!(reprise.location.ends_with("Section 3 / 4"));
        assert!(playing(10.0).index.is_none());
        assert!(at(3.5, 120.0, true, false).index.is_none());
        let looping = at(9.25, 120.0, false, true);
        assert_eq!(looping.next_chord, "D");
        assert_eq!(looping.chord_wait, "in 1.0 s");
        assert_eq!(looping.section_wait, "in 1.0 s");
        assert_eq!(at(10.0, 120.0, false, true).index, None);
        assert_eq!(playing(0.25).index, Some(0), "backwards seek");
    }
}
