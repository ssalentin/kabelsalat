//! Wrapped song notes. Cache geometry and text jobs, never atlas-dependent
//! galleys. Steady-state painting visits just the lines inside the viewport.
use super::*;
use crate::setlist::{ChartDirective, ChartLine, ChartSegment};
use egui::text::LayoutJob;

struct Row {
    y: f32,
    bottom: f32,
    job: LayoutJob,
    section: bool,
}

#[derive(Default)]
pub(super) struct Chart {
    source: String,
    width: f32,
    scale: f32,
    large: bool,
    rows: Vec<Row>,
    height: f32,
    part: Option<(usize, String)>,
    active: Option<usize>,
}

impl Chart {
    fn layout(&mut self, p: &egui::Painter, notes: &str, width: f32, large: bool) {
        let scale = p.ctx().pixels_per_point();
        if self.source == notes && self.width == width && self.scale == scale && self.large == large {
            return;
        }
        self.source.clear();
        self.source.push_str(notes);
        self.width = width;
        self.scale = scale;
        self.large = large;
        self.rows.clear();
        self.height = 0.0;
        self.part = None;
        self.active = None;
        let size = if large { 32.0 } else { (width / 25.0).clamp(18.0, 25.0) };
        let fmt = |factor, color| egui::TextFormat::simple(theme::medium_font(size * factor), color);
        for line in crate::setlist::parse_chart(notes) {
            let mut job = LayoutJob::default();
            job.wrap.max_width = width;
            let mut section = false;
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
                    let mut chord = false;
                    for seg in segments {
                        match seg {
                            ChartSegment::Chord(c) => {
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
            let y = self.height;
            let bottom = y + p.layout_job(job.clone()).size().y;
            self.height = bottom + size * 0.25;
            self.rows.push(Row { y, bottom, job, section });
        }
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

    fn paint(&self, ui: &mut egui::Ui, viewport: Rect) {
        let origin = ui.min_rect().min;
        ui.set_min_height(self.height);
        let first = self.rows.partition_point(|r| r.bottom <= viewport.top());
        for (i, row) in self.rows.iter().enumerate().skip(first) {
            if row.y > viewport.bottom() {
                break;
            }
            let p = ui.painter();
            let pos = origin + Vec2::new(8.0, row.y);
            let text = p.layout_job(row.job.clone());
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
}

impl ShowMode {
    pub(super) fn draw_chart(&mut self, ui: &mut egui::Ui, rect: Rect, song: &crate::setlist::Song, part: usize, large: bool) {
        let p = ui.painter().clone();
        p.rect_filled(rect, 24.0, theme::DARK_PANEL);
        p.rect_stroke(rect, 24.0, Stroke::new(1.0, theme::HAIRLINE), egui::StrokeKind::Inside);
        let pad = if rect.height() < 130.0 {
            8.0
        } else if rect.width() < 400.0 || rect.height() < 180.0 {
            14.0
        } else {
            24.0
        };
        let inner = rect.shrink(pad);
        let heading = caption(&p, inner.min, "Song notes", 14.0, theme::CREAM_MID);
        let body = Rect::from_min_max(inner.min + Vec2::new(0.0, heading.y + 12.0), inner.max);
        if body.width() <= 40.0 || body.height() <= 24.0 {
            return;
        }
        let chart = &mut self.chart;
        chart.layout(&p, &song.notes, body.width() - 24.0, large);
        let name = &song.parts[part].name;
        chart.follow(part, name, &song.parts[..part], &mut self.notes_scroll_y);
        let max = (chart.height - body.height()).max(0.0);
        self.notes_scroll_y = self.notes_scroll_y.clamp(0.0, max);
        if max > 0.0 && inner.width() > heading.x + 110.0 {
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
            let out = egui::ScrollArea::vertical()
                .id_salt("show_mode_notes_scroll")
                .vertical_scroll_offset(self.notes_scroll_y)
                .max_height(body.height())
                .auto_shrink([false, false])
                .show_viewport(ui, |ui, viewport| chart.paint(ui, viewport));
            self.notes_scroll_y = out.state.clamped_offset().y;
        });
    }
}
