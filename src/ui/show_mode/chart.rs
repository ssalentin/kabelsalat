//! Wrapped song notes. Cache geometry and text jobs, never atlas-dependent
//! galleys. Steady-state painting visits just the lines inside the viewport.
use super::*;
use super::timeline::Position;
use crate::setlist::{ChartDirective, ChartLine, ChartSegment};
use egui::text::LayoutJob;

mod pages;
use pages::{Block, Spread};

// Make room at each page boundary for the two-point A/B outline and its
// outside stroke, including subpixel rounding at fractional display scales.
const EDGE: f32 = 5.0;

struct Row {
    y: f32,
    bottom: f32,
    job: LayoutJob,
    section: bool,
    /// Exclusive chord index at the end of this row.
    after: usize,
    hits: Vec<ChordHit>,
    bars: Vec<(Rect, usize)>,
}

struct ChordHit {
    cue: usize,
    section: usize,
    rect: Rect,
}

/// Use actual laid-out glyphs, including leading space, Unicode and wraps.
/// A split chord gets a separate hit rectangle on each visual line, never
/// one oversized rectangle across the lyrics between its two fragments.
fn chord_hits(text: &egui::Galley, sections: &[usize], first: usize) -> Vec<ChordHit> {
    let mut hits: Vec<ChordHit> = Vec::new();
    let (mut offset, mut chord) = (0, 0);
    for row in &text.rows {
        let start = hits.len();
        for glyph in &row.glyphs {
            while chord < sections.len() && text.job.sections[sections[chord]].byte_range.end.0 <= offset {
                chord += 1;
            }
            let Some(&section) = sections.get(chord) else { return hits };
            if text.job.sections[section].byte_range.start.0 <= offset {
                let rect = glyph.logical_rect().translate(row.pos.to_vec2());
                if let Some(hit) = hits[start..].last_mut().filter(|h| h.section == section) {
                    hit.rect = hit.rect.union(rect);
                } else {
                    hits.push(ChordHit { cue: first + chord, section, rect });
                }
            }
            offset += glyph.chr.len_utf8();
        }
        offset += usize::from(row.ends_with_newline);
    }
    hits
}

/// A click in the space around a measure selects its first chord. Keep
/// chord glyphs as the more specific targets, including changes on beat 3/4.
fn bar_hits(text: &egui::Galley, hits: &[ChordHit]) -> Vec<(Rect, usize)> {
    let mut bars = Vec::new();
    for row in &text.rows {
        let mut start = None;
        for g in row.glyphs.iter().filter(|g| g.chr == '|') {
            let rule = g.logical_rect().translate(row.pos.to_vec2());
            if let Some(left) = start {
                let cell = Rect::from_min_max(Pos2::new(left, rule.top()), Pos2::new(rule.center().x, rule.bottom()));
                if let Some(hit) = hits.iter().find(|h| cell.contains(h.rect.center())) {
                    bars.push((cell, hit.cue));
                }
            }
            start = Some(rule.center().x);
        }
    }
    bars
}

#[derive(Default)]
pub(super) struct Chart {
    source: String,
    width: f32,
    scale: f32,
    large: bool,
    timed: bool,
    rolling: bool,
    page_height: f32,
    blocks: Vec<Block>,
    /// Arming A/B or pausing Follow must not move a target under the pointer.
    pinned: Option<(f32, usize)>,
    rows: Vec<Row>,
    height: f32,
    part: Option<(usize, String)>,
    active: Option<usize>,
    file: Option<u64>,
    pub(super) detached: bool,
}

/// A pipe-delimited measure line has no lyrics. Keep each bar on the
/// same baseline as its chords and align successive four-bar phrases.
/// Preserve beat annotations such as "@3" and fall back to normal wrapping
/// whenever the contents would need to be shrunk to illegibility.
fn measures(p: &egui::Painter, segments: &[ChartSegment], size: f32, width: f32) -> Option<(LayoutJob, Vec<usize>)> {
    let pipe = |s: &ChartSegment| matches!(s, ChartSegment::Text(t) if t.trim() == "|");
    if segments.len() < 3 || !pipe(segments.first()?) || !pipe(segments.last()?) { return None; }
    let bars = segments[1..segments.len() - 1].split(pipe);
    let divider = egui::TextFormat::simple(theme::medium_font(size), theme::CREAM_DIM);
    let measure = |s: &str, fmt: &egui::TextFormat| p.layout_no_wrap(s.to_owned(), fmt.font_id.clone(), fmt.color).size().x;
    let line = measure("|", &divider);
    let cell = (width - line - 4.0) / bars.clone().count() as f32;
    let mut job = LayoutJob::default();
    let mut chords = Vec::new();
    job.append("|", 0.0, divider.clone());
    for bar in bars {
        let mut pieces = Vec::new();
        for segment in bar {
            let (s, is_chord) = match segment {
                ChartSegment::Text(t) if t.trim().is_empty() => continue,
                ChartSegment::Text(t) if t.trim().strip_prefix('@').is_some_and(|s| s.parse::<u32>().is_ok()) => (t.trim(), false),
                ChartSegment::Chord(c) => (c.as_str(), true),
                _ => return None,
            };
            pieces.push((s, is_chord));
        }
        let mut font_size = size;
        let gap = size * 0.22;
        let available = cell - line - 10.0;
        let (formats, free) = loop {
            let formats: Vec<_> = pieces.iter().map(|&(_, chord)| {
                if chord {
                    egui::TextFormat::simple(theme::medium_font(font_size), theme::CABLE_AMBER)
                } else {
                    egui::TextFormat::simple(theme::medium_font(font_size * 0.68), theme::CREAM_META)
                }
            }).collect();
            let content = pieces.iter().zip(&formats).map(|(&(s, _), f)| measure(s, f)).sum::<f32>()
                + gap * pieces.len().saturating_sub(1) as f32;
            if content <= available { break (formats, (cell - line - content) * 0.5); }
            font_size -= 1.0;
            if font_size < 15.0 { return None; }
        };
        for (i, ((text, chord), format)) in pieces.into_iter().zip(formats).enumerate() {
            if chord { chords.push(job.sections.len()); }
            job.append(text, if i == 0 { free } else { gap }, format);
        }
        job.append("|", free, divider.clone());
    }
    Some((job, chords))
}

/// Align each chord with the syllable after it, allowing space for long
/// chord names. Fall back to the inline layout if the pair would wrap.
fn chord_pair(p: &egui::Painter, segments: &[ChartSegment], size: f32, width: f32) -> Option<LayoutJob> {
    let lyric = egui::TextFormat::simple(FontId::proportional(size), theme::CREAM);
    let chord = egui::TextFormat::simple(theme::medium_font(size * 0.84), theme::CABLE_AMBER);
    let mut job = LayoutJob::default();
    let mut lyrics = Vec::new();
    let (mut text_end, mut chord_end) = (0.0_f32, 0.0_f32);
    let mut start = 0.0;
    for segment in segments {
        match segment {
            ChartSegment::Chord(c) => {
                start = text_end.max(if chord_end == 0.0 { 0.0 } else { chord_end + size * 0.4 });
                job.append(c, start - chord_end, chord.clone());
                chord_end = start + p.layout_no_wrap(c.clone(), chord.font_id.clone(), chord.color).size().x;
            }
            ChartSegment::Text(t) => {
                lyrics.push((t, start - text_end));
                text_end = start + p.layout_no_wrap(t.clone(), lyric.font_id.clone(), lyric.color).size().x;
                start = text_end;
            }
        }
        if text_end.max(chord_end) > width {
            return None;
        }
    }
    if lyrics.is_empty() || job.text.is_empty() {
        return None;
    }
    job.append("\n", 0.0, chord);
    for (text, gap) in lyrics {
        job.append(text, gap, lyric.clone());
    }
    Some(job)
}

impl Chart {
    pub fn manual_scroll(&mut self) {
        self.detached = self.file.is_some();
    }

    pub fn resume_follow(&mut self) {
        self.detached = false;
    }

    fn layout(&mut self, p: &egui::Painter, notes: &str, width: f32, height: f32, large: bool, timed: bool, rolling: bool) {
        let scale = p.ctx().pixels_per_point();
        if self.source == notes && self.width == width && self.scale == scale && self.large == large
            && self.timed == timed && self.rolling == rolling && (!timed || self.page_height == height)
        {
            return;
        }
        self.source.clear();
        self.source.push_str(notes);
        self.width = width;
        self.scale = scale;
        self.large = large;
        self.timed = timed;
        self.rolling = rolling;
        self.page_height = height;
        self.rows.clear();
        self.pinned = None;
        self.height = if timed { EDGE } else { 0.0 };
        self.part = None;
        self.active = None;
        let mut after = 0;
        let size = if rolling {
            // Leave room for two chord/lyric pairs when possible.
            (width / 17.0).min((height - 2.0 * EDGE) / 5.6).clamp(21.0, 32.0).floor()
        } else if large { 32.0 } else { (width / 25.0).clamp(18.0, 25.0) };
        let fmt = |factor, color| egui::TextFormat::simple(theme::medium_font(size * factor), color);
        for line in crate::setlist::parse_chart(notes) {
            let mut job = LayoutJob::default();
            job.wrap.max_width = width;
            let mut section = false;
            let mut chord_sections = Vec::new();
            match line {
                ChartLine::Blank => {
                    self.height += size * 0.55;
                    continue;
                }
                ChartLine::Directive { kind, text } => {
                    let style = match kind {
                        ChartDirective::Title => fmt(1.2, theme::CREAM),
                        ChartDirective::Subtitle => fmt(0.9, theme::CREAM_META),
                        ChartDirective::Section => {
                            section = true;
                            if !self.rows.is_empty() {
                                self.height += size * 0.4;
                            }
                            fmt(0.95, theme::CABLE_CYAN)
                        }
                    };
                    job.append(&text, 0.0, style);
                }
                ChartLine::Line(segments) => {
                    let bar_line = timed && matches!(segments.first(), Some(ChartSegment::Text(t)) if t.trim() == "|");
                    if let Some(grid) = bar_line.then(|| measures(p, &segments, size, width)).flatten() {
                        (job, chord_sections) = grid;
                    } else if let Some(pair) = ((large || rolling) && !bar_line && (!timed || height >= size * 2.5 + 2.0 * EDGE))
                        .then(|| chord_pair(p, &segments, size, width)).flatten() {
                        // The paired layout puts all chord sections before the lyrics.
                        chord_sections.extend(0..segments.iter().filter(|s| matches!(s, ChartSegment::Chord(_))).count());
                        job = pair;
                    } else {
                        let mut chord = false;
                        for seg in segments {
                            match seg {
                                ChartSegment::Chord(c) => {
                                    chord_sections.push(job.sections.len());
                                    let lead = if chord { size * 0.35 } else { 0.0 };
                                    job.append(&format!("[{c}]"), lead, fmt(1.0, theme::CABLE_AMBER));
                                    chord = true;
                                }
                                ChartSegment::Text(t) => {
                                    let lead = if chord && !t.starts_with(char::is_whitespace) {
                                        size * 0.2
                                    } else {
                                        0.0
                                    };
                                    job.append(&t, lead, egui::TextFormat::simple(FontId::proportional(size), theme::CREAM));
                                    chord = false;
                                }
                            }
                        }
                    }
                }
            }
            let y = self.height;
            let text = p.layout_job(job.clone());
            let bottom = y + text.size().y;
            let hits = chord_hits(&text, &chord_sections, after);
            after += chord_sections.len();
            self.height = bottom + size * 0.25;
            let bars = if timed { bar_hits(&text, &hits) } else { Vec::new() };
            self.rows.push(Row { y, bottom, job, section, after, hits, bars });
        }
        if timed { self.paginate(p, height); }
    }

    /// The matching section follows a part change once. A manual scroll
    /// stays put until another change, including when a pedal drives it.
    fn follow(&mut self, part: usize, name: &str, previous: &[crate::setlist::Part], scroll: &mut f32) {
        if self.part.as_ref().is_some_and(|(i, n)| *i == part && n == name) {
            return;
        }
        let occurrence = previous.iter().filter(|s| s.name.eq_ignore_ascii_case(name)).count();
        self.part = Some((part, name.to_owned()));
        let mut matches = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row.section && row.job.text.trim().eq_ignore_ascii_case(name.trim()))
            .map(|(i, _)| i);
        let first = matches.next();
        self.active = if occurrence == 0 {
            first
        } else {
            matches.nth(occurrence - 1).or(first)
        };
        if let Some(i) = self.active {
            *scroll = self.rows[i].y;
        }
    }

    fn columns(&self, viewport: Rect) -> (usize, Option<usize>) {
        let first = self.rows.partition_point(|r| r.bottom <= viewport.top());
        // A wide music stand reads down the left column, then the right.
        // Keep the first column anchored to the normal scroll offset so
        // pedal changes and manual scrolling both land at the top left.
        let edge = if self.timed { EDGE } else { 0.0 };
        let mut split = self.rows.partition_point(|r| r.bottom + edge <= viewport.bottom());
        let two = (self.large || self.rolling) && self.width + 64.0 < viewport.width() && split > first && split < self.rows.len();
        if two && split > first + 1 && self.rows[split - 1].section {
            split -= 1;
        }
        (first, two.then_some(split))
    }

    fn follow_player(&mut self, at: &Position, scroll: &mut f32) -> Option<Spread> {
        if self.file != Some(at.file) {
            self.file = Some(at.file);
            self.resume_follow();
        }
        self.part = None;
        self.active = at.heading;
        if self.detached {
            if self.pinned.is_some_and(|(offset, _)| (offset - *scroll).abs() > 0.5) {
                self.pinned = None;
            }
            return self.pinned.and_then(|(_, tag)| self.spread(tag, at.repeat));
        }
        let spread = self.spread(at.page_tag, at.repeat)?;
        // Keep the continuous document's offset ready for manual reading.
        // Automatic painting is anchored to the block, even on a short last page.
        let max = (self.height - self.page_height).max(0.0);
        *scroll = if spread.left.first == 0 { 0.0 } else { (spread.left.top - EDGE).clamp(0.0, max) };
        self.pinned = Some((*scroll, at.page_tag));
        Some(spread)
    }

    fn paint(&self, ui: &mut egui::Ui, origin: Pos2, viewport: Rect, spread: Option<Spread>, song: &crate::setlist::Song,
        at: Option<&Position>, jumps: bool, pick: Pick, tag_events: &[usize]) -> Option<usize> {
        ui.set_min_height(self.height);
        let edge = if self.timed { EDGE } else { 0.0 };
        let (left, right, inset) = if let Some(spread) = spread {
            let bounds = |b: Block| b.top..b.bottom;
            (bounds(spread.left), spread.right.map(bounds), edge)
        } else {
            let (_, split) = self.columns(viewport);
            let stop = split.map_or(viewport.bottom(), |i| self.rows[i].y - edge);
            (viewport.top()..stop, split.map(|_| stop..stop + viewport.height()), 0.0)
        };
        let pitch = self.width + 40.0;
        if right.is_some() {
            let at = origin + Vec2::new(pitch - 12.0, 0.0);
            ui.painter().line_segment(
                [at, at + Vec2::new(0.0, viewport.height())],
                Stroke::new(1.0, theme::HAIRLINE),
            );
        }
        let mut clicked = None;
        for (x, bounds) in [(0.0, Some(left)), (pitch, right)] {
            let Some(bounds) = bounds else { continue };
            let first = self.rows.partition_point(|r| r.bottom <= bounds.start);
            let offset = origin + Vec2::new(8.0 + x, inset);
            for (i, row) in self.rows.iter().enumerate().skip(first) {
                if row.y >= bounds.end { break; }
                let pos = offset + Vec2::new(0.0, row.y - bounds.start);
                // Wrapped paragraphs can span two pages. Clip both the
                // glyphs and the interactive regions to this exact slice.
                let mut clip = ui.clip_rect();
                if row.y < bounds.start { clip.min.y = clip.top().max(offset.y); }
                if row.bottom > bounds.end { clip.max.y = clip.bottom().min(offset.y + (bounds.end - bounds.start)); }
                let p = ui.painter().with_clip_rect(clip);
                let mut job = row.job.clone();
                if let Some(at) = at {
                    let action = match pick {
                        Pick::A => "Start loop at",
                        Pick::B { .. } => "Loop until",
                        Pick::Idle => "Jump to",
                    };
                    let unlocked = jumps || pick != Pick::Idle;
                    for (area, index) in row.bars.iter().filter(|_| unlocked) {
                        let event = tag_events[*index];
                        let cue = &song.chart_timing[event];
                        let rect = area.translate(pos.to_vec2()).intersect(clip);
                        if !rect.is_positive() { continue; }
                        let id = ui.scope_id().with(("measure", at.file, index, cue.seconds.to_bits()));
                        let label = cue.bar.map_or_else(|| cue.chord.clone(), |n| format!("bar {n}"));
                        if ui.interact(rect, id, egui::Sense::click()).on_hover_cursor(CursorIcon::PointingHand)
                            .on_hover_text(format!("{action} {label} · {:.3} s", cue.seconds)).clicked()
                        {
                            clicked = Some(event);
                        }
                    }
                    for (fragment, hit) in row.hits.iter().enumerate() {
                        let event = tag_events[hit.cue];
                        let cue = &song.chart_timing[event];
                        let r = hit.rect.translate(pos.to_vec2()).expand2(Vec2::new(3.0, 0.0));
                        let target = r.intersect(clip);
                        if !target.is_positive() { continue; }
                        let mut hovered = false;
                        if unlocked {
                            let id = ui.scope_id().with(("chord", at.file, hit.cue, cue.seconds.to_bits(), fragment));
                            let response = ui.interact(target, id, egui::Sense::click())
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .on_hover_text(format!("{action} {} · {:.3} s", cue.chord, cue.seconds));
                            if response.clicked() && response.contains_pointer() {
                                clicked = Some(event);
                            }
                            hovered = response.hovered();
                        }
                        if matches!(pick, Pick::B { first } if first == event)
                            || at.ab.is_some_and(|(a,b)| (a..b).contains(&cue.seconds))
                        {
                            p.rect_stroke(r.expand(2.0), 5.0, Stroke::new(1.7, theme::CABLE_AMBER), egui::StrokeKind::Outside);
                        }
                        if at.index == Some(hit.cue) && (x == 0.0 || self.detached) {
                            p.rect_filled(r, 4.0, theme::ACCENT);
                            job.sections[hit.section].format.color = theme::PAPER_SINK;
                        } else if hovered {
                            p.rect_filled(r, 4.0, theme::HAIRLINE);
                        }
                    }
                }
                let text = p.layout_job(job);
                if Some(i) == self.active {
                    p.rect_filled(
                        Rect::from_min_size(pos - Vec2::new(8.0, 0.0), Vec2::new(3.0, text.size().y)),
                        1.5,
                        theme::ACCENT,
                    );
                }
                p.galley(pos, text, theme::CREAM);
            }
        }
        clicked
    }
}

impl ShowMode {
    pub(super) fn draw_chart(&mut self, ui: &mut egui::Ui, rect: Rect, song: &crate::setlist::Song, part: usize, large: bool,
        at: Option<&Position>, warning: Option<&str>) -> Option<usize> {
        let p = ui.painter().clone();
        p.rect_filled(rect, 24.0, theme::DARK_PANEL);
        p.rect_stroke(rect, 24.0, Stroke::new(1.0, theme::HAIRLINE), egui::StrokeKind::Inside);
        let pad = if rect.height() < 130.0 || (at.is_some() && large && rect.height() < 190.0) {
            8.0
        } else if at.is_some() && large {
            16.0
        } else if rect.width() < 400.0 || rect.height() < 180.0 {
            14.0
        } else {
            24.0
        };
        let inner = rect.shrink(pad);
        // A short landscape window can have room for exactly one full
        // line of music. Put Follow and the bar next to it in that case.
        let rolling = at.is_some() && inner.height() >= 64.0 && (large && inner.width() >= 1160.0
            || self.file_song.is_some() && inner.width() >= 560.0);
        let beside = !rolling && at.is_some() && inner.height() < 90.0 && inner.width() > 440.0;
        let heading = if rolling {
            Vec2::new(0.0, if inner.height() < 160.0 { 15.0 } else { 20.0 })
        } else if beside {
            Vec2::ZERO
        } else {
            caption(&p, inner.min, "Song notes", 14.0, theme::CREAM_MID)
        };
        let body = if beside {
            inner.with_max_x(inner.right() - 142.0)
        } else {
            inner.with_min_y(inner.top() + heading.y + 12.0)
        };
        if body.width() <= 40.0 || body.height() <= 24.0 {
            return None;
        }
        let width = if rolling || (large && body.width() >= 1160.0) {
            (body.width() - 64.0) * 0.5
        } else {
            body.width() - 24.0
        };
        let chart = &mut self.chart;
        chart.layout(&p, &song.notes, width, body.height(), large, at.is_some(), rolling);
        let spread = if let Some(at) = at {
            chart.follow_player(at, &mut self.notes_scroll_y)
        } else {
            chart.file = None;
            chart.detached = false;
            let name = &song.parts[part].name;
            chart.follow(part, name, &song.parts[..part], &mut self.notes_scroll_y);
            None
        };
        if let Some(at) = at {
            let label = if chart.detached { "Follow" } else { "Following" };
            let w = theme::chip_button_width(ui, label);
            let button_at = if beside {
                Pos2::new(body.right() + 10.0, inner.center().y + 1.0)
            } else {
                Pos2::new(inner.right() - w, inner.top() - 4.0)
            };
            let button = Rect::from_min_size(button_at, Vec2::new(w, 27.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(button), |ui| {
                if theme::chip_button(ui, label, !chart.detached)
                    .on_hover_text("Follow the current chord or scroll the chart independently")
                    .clicked()
                {
                    if chart.detached { chart.resume_follow(); } else { chart.manual_scroll(); }
                }
            });
            let (left, right, y) = if let Some(pages) = spread.filter(|_| rolling) {
                let origin = inner.min + Vec2::new(8.0, 0.0);
                let left = chart.paint_headers(&p, origin, button_at.x, pages, &self.timeline, at);
                (left, origin.x + width, origin.y)
            } else if beside {
                (button_at.x, inner.right(), inner.center().y - 24.0)
            } else {
                (inner.left() + heading.x + 14.0, button_at.x, inner.top())
            };
            if right - left > 85.0 {
                let status = if right - left > 330.0 {
                    let hint = match self.pick {
                        Pick::A => "Choose A on a chord or bar",
                        Pick::B { .. } => "Choose the first chord after the loop or B at end",
                        Pick::Idle if chart.detached => "Manual scroll",
                        Pick::Idle if self.jumps_enabled => "Click a chord or bar to jump",
                        Pick::Idle if self.file_song.is_none() => "F2 for jumps and loops",
                        Pick::Idle => "Enable Jumps to seek",
                    };
                    format!("{}     ·     {hint}", at.written)
                } else if right - left < 210.0 {
                    at.written.replacen("Chart bar ", "Bar ", 1).replace("  ·  ", " · ")
                } else { at.written.clone() };
                let g = fitted(&p, &status, 16.0, 11.0, right - left - 12.0, theme::CREAM_META);
                p.galley(Pos2::new(left, y), g, theme::CREAM_META);
            }
        } else if let Some(message) = warning {
            let left = inner.left() + heading.x + 14.0;
            let g = fitted(&p, message, 14.0, 11.0, inner.right() - left, theme::CABLE_AMBER);
            p.galley(Pos2::new(left, inner.top()), g, theme::CABLE_AMBER);
        }
        let max = (chart.height - body.height()).max(0.0);
        self.notes_scroll_y = self.notes_scroll_y.clamp(0.0, max);
        if at.is_none() && warning.is_none() && max > 0.0 && inner.width() > heading.x + 110.0 {
            let bar = Rect::from_min_size(
                Pos2::new(inner.right() - 92.0, inner.top() + heading.y * 0.5),
                Vec2::new(92.0, 4.0),
            );
            p.rect_filled(bar, 2.0, theme::METER_TRACK);
            let w = (bar.width() * body.height() / chart.height).max(10.0);
            let x = bar.left() + (bar.width() - w) * self.notes_scroll_y / max;
            p.rect_filled(
                Rect::from_min_size(Pos2::new(x, bar.top()), Vec2::new(w, 4.0)),
                2.0,
                theme::CREAM_META,
            );
        }
        ui.scope_builder(egui::UiBuilder::new().max_rect(body), |ui| {
            ui.shrink_clip_rect(body);
            // egui also adjusts the offset when resizing the window or
            // changing scale. Only detach for scroll or drag input.
            let scrolling = ui.input(|i| i.smooth_scroll_delta.y != 0.0 || i.pointer.primary_down());
            let out = egui::ScrollArea::vertical()
                .id_salt("show_mode_notes_scroll")
                .vertical_scroll_offset(self.notes_scroll_y)
                .max_height(body.height())
                .auto_shrink([false, false])
                .show_viewport(ui, |ui, viewport| chart.paint(ui, body.min, viewport, spread, song, at, self.jumps_enabled, self.pick, &self.timeline.tag_events));
            let offset = out.state.clamped_offset().y;
            if scrolling && (self.notes_scroll_y - offset).abs() > 0.5 {
                chart.manual_scroll();
            }
            self.notes_scroll_y = offset;
            out.inner
        }).inner
    }
}
