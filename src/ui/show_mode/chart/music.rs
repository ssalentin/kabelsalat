//! Engrave complete measures. The ruler fixes the attack and duration even
//! when a very long symbol needs a little of its neighbour's white space.
use super::super::score::Bar;
use super::*;

const GAP: f32 = 12.0;
const GUTTER: f32 = 18.0;

pub(super) struct Measure {
    first: usize,
    after: usize,
    left: f32,
    right: f32,
    beats: Option<u8>,
    /// x coordinates of each onset and the end of its sustain.
    spans: Vec<(f32, Option<f32>)>,
    /// Written counts, when the meter or some other beat is unknown.
    counts: Vec<Option<u32>>,
}

fn width(p: &egui::Painter, s: &str, size: f32) -> f32 {
    p.layout_no_wrap(s.to_owned(), theme::medium_font(size), theme::CABLE_AMBER).size().x
}

fn minimum(p: &egui::Painter, bar: &Bar, size: f32) -> f32 {
    let labels = bar.changes.iter().map(|c| width(p, &c.symbol, size) + GAP);
    // Leave room for the beat numbers even on a bar with one short chord.
    let beats = f32::from(bar.beats.unwrap_or(0));
    let mut needed = labels.clone().sum::<f32>().max(beats * 22.0).max(size * 4.0);
    for (i, w) in labels.enumerate() {
        if let Some((a, Some(b))) = bar.span(i) {
            needed = needed.max(w / (b - a).max(0.5 / beats.max(4.0)));
        }
    }
    needed + GUTTER
}

/// Borrow space from a held beat before reducing the entire measure.
/// A long symbol is always printed in full.
fn fit(p: &egui::Painter, bar: &Bar, size: f32, space: f32, gap: f32) -> Vec<(f32, f32)> {
    let mut labels: Vec<_> = bar
        .changes
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let font = if let Some((a, Some(b))) = bar.span(i) {
                let slot = (b - a) * space - gap;
                let natural = width(p, &c.symbol, size);
                (slot * size / natural.max(1.0)).clamp(size.min(20.0), size).floor()
            } else {
                size
            };
            (font, width(p, &c.symbol, font))
        })
        .collect();
    let total = labels.iter().map(|(_, w)| w).sum::<f32>();
    let available = (space - gap * labels.len() as f32).max(1.0);
    if total > available {
        for ((font, w), change) in labels.iter_mut().zip(&bar.changes) {
            *font = (*font * (available / total) * 0.98).floor().max(1.0);
            *w = width(p, &change.symbol, *font);
        }
    }
    labels
}

/// Keep the two halves of a phrase independent. A dense pickup can
/// occupy a whole line without forcing the following held chords to do so.
fn systems(widths: &[f32], width: f32, lengths: &mut Vec<usize>) {
    if widths.len() <= 1 || widths.iter().all(|w| w * widths.len() as f32 <= width) {
        lengths.push(widths.len());
    } else {
        let (a, b) = widths.split_at(widths.len().div_ceil(2));
        systems(a, width, lengths);
        systems(b, width, lengths);
    }
}

impl Chart {
    pub(super) fn music(&mut self, p: &egui::Painter, line: usize, first: usize, bars: &[Bar], size: f32) {
        let room = if self.timed { self.page_height - 2.0 * EDGE } else { f32::INFINITY };
        let size = (size * 1.12).min(room / 1.3).clamp(15.0, 36.0).floor();
        let widths: Vec<_> = bars.iter().map(|b| minimum(p, b, (size * 0.75).max(18.0))).collect();
        let mut lengths = Vec::new();
        systems(&widths, self.width, &mut lengths);
        let mut after = first;
        let mut rest = bars;
        for columns in lengths {
            let (system, tail) = rest.split_at(columns);
            rest = tail;
            let mut job = LayoutJob::default();
            let mut measures = Vec::new();
            let mut x = 0.0;
            let cell = self.width / system.len() as f32;
            let mut sections = Vec::new();
            let start = after;
            for (i, bar) in system.iter().enumerate() {
                let left = cell * i as f32;
                let right = left + cell;
                let origin = left + GUTTER.min(cell * 0.14);
                let space = right - origin;
                let mut measure = Measure {
                    first: after,
                    after: after + bar.changes.len(),
                    left,
                    right,
                    beats: bar.beats,
                    spans: Vec::new(),
                    counts: Vec::new(),
                };
                let position = |fraction: f32| origin + space * fraction;
                let gap = GAP.min(space * 0.35 / bar.changes.len() as f32);
                let labels = fit(p, bar, size, space, gap);
                let mut remaining = labels.iter().map(|(_, w)| w + gap).sum::<f32>();
                for (j, (change, (font, w))) in bar.changes.iter().zip(labels).enumerate() {
                    let span = bar.span(j);
                    let ideal = span.map_or(if j == 0 { origin } else { x + gap }, |(a, _)| position(a));
                    let at = ideal.min(right - remaining).max(if j == 0 { origin } else { x + gap });
                    sections.push(job.sections.len());
                    job.append(
                        &change.symbol,
                        (at - x).max(0.0),
                        egui::TextFormat::simple(theme::medium_font(font), theme::CABLE_AMBER),
                    );
                    x = at + w;
                    remaining -= w + gap;
                    after += 1;
                    measure.spans.push(match span {
                        Some((_, end)) => (ideal, end.map(position)),
                        None => (at, None),
                    });
                    measure.counts.push(change.start.map(|b| b.floor() as u32 + 1));
                }
                measures.push(measure);
            }
            let text = p.layout_job(job.clone());
            let hits = chord_hits(&text, &sections, start);
            let ink = text.size().y;
            let ruler = if measures.iter().any(|b| b.beats.is_some() || b.counts.iter().flatten().any(|&n| n > 1)) {
                (room - ink).clamp(0.0, (size * 0.91).max(21.0))
            } else if measures.iter().any(|b| b.spans.iter().any(|s| s.1.is_some())) {
                (room - ink).clamp(0.0, 10.0)
            } else {
                0.0
            };
            let height = ink + ruler;
            let bars = measures
                .iter()
                .map(|m| (Rect::from_min_max(Pos2::new(m.left, 0.0), Pos2::new(m.right, height)), m.first))
                .collect();
            let y = self.height;
            let bottom = y + height;
            self.rows.push(Row { line, y, bottom, job, section: false, after, hits, bars, measures });
            self.height = bottom + size * 0.38;
        }
    }
}

impl Row {
    pub(super) fn paint_music(&self, p: &egui::Painter, pos: Pos2, ink: f32, at: Option<&Position>) {
        let height = self.bottom - self.y;
        let ruler = height - ink;
        let y = pos.y + ink + if ruler >= 24.0 { 5.0 } else { 3.0 };
        for (i, bar) in self.measures.iter().enumerate() {
            let rule =
                |x: f32| p.vline(pos.x + x, pos.y + 2.0..=pos.y + height - 2.0, Stroke::new(1.6, theme::CREAM_DIM));
            if i == 0 {
                rule(bar.left);
            }
            rule(bar.right);

            let active = at.and_then(|a| a.index).filter(|tag| (bar.first..bar.after).contains(tag));
            let beat = active.and_then(|_| at?.beat);
            let count = |x: f32, n: u32| {
                if ruler < 17.0 {
                    return;
                }
                let live = beat.is_some_and(|b| b.floor() as u32 + 1 == n);
                let font = theme::medium_font((ruler * 0.50).clamp(10.0, 15.0));
                let at = Pos2::new(pos.x + x + 4.0, pos.y + height - font.size * 0.5);
                let ink = if live { theme::PAPER_SINK } else { theme::CREAM_DIM };
                if live {
                    p.circle_filled(at, (font.size * 0.67).min(ruler * 0.34), theme::CREAM);
                }
                p.text(at, egui::Align2::CENTER_CENTER, n.to_string(), font, ink);
            };
            if ruler >= 6.0 {
                for (j, &(x, end)) in bar.spans.iter().enumerate() {
                    let Some(end) = end else {
                        continue;
                    };
                    let live = active == Some(bar.first + j);
                    let color = if live { theme::ACCENT } else { theme::CREAM_DIM.gamma_multiply(0.58) };
                    let stop = end - ((end - x) * 0.18).min(9.0);
                    p.hline(pos.x + x..=pos.x + stop, y, Stroke::new(if live { 3.0 } else { 1.8 }, color));
                }
            }
            let Some(n) = bar.beats else {
                if bar.counts.iter().flatten().any(|&n| n > 1) {
                    for (&(x, _), &number) in bar.spans.iter().zip(&bar.counts) {
                        if let Some(number) = number {
                            count(x, number);
                        }
                    }
                }
                continue;
            };
            let start = bar.left + GUTTER.min((bar.right - bar.left) * 0.14);
            let step = (bar.right - start) / f32::from(n);
            for b in 0..n {
                let x = start + step * f32::from(b);
                if step >= 16.0 {
                    count(x, u32::from(b) + 1);
                }
                if let Some(beat) = beat.filter(|b0| b0.floor() == f64::from(b)) {
                    // A fixed baseline means even very fast changes can be
                    // read ahead. Only ink moves with the player's clock.
                    let y = if ruler >= 6.0 { y } else { pos.y + ink - 1.0 };
                    p.circle_filled(Pos2::new(pos.x + x + step * beat.fract() as f32, y), 3.2, theme::CREAM);
                }
            }
        }
    }
}
