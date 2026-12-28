//! Break the score once for a given viewport. A page has no dependence on
//! the direction of travel, play state, current section or previous scroll.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct Block {
    /// Bounds in the original, continuously laid out document.
    pub top: f32,
    pub bottom: f32,
    /// The first printed chord and the exclusive end, ignoring silent cues.
    pub first: usize,
    pub after: usize,
    /// A leading section directive moves into the column header.
    pub heading: Option<usize>,
}

#[derive(Clone, Copy)]
pub(super) struct Spread {
    pub left: Block,
    pub right: Option<Block>,
    pub wraps: bool,
}

struct Line {
    top: f32,
    bottom: f32,
    after: usize,
    heading: Option<usize>,
}

impl Chart {
    pub(super) fn paginate(&mut self, p: &egui::Painter, height: f32) {
        let room = height - 2.0 * EDGE;
        let mut lines = Vec::with_capacity(self.rows.len());
        for (i, row) in self.rows.iter().enumerate() {
            if row.bottom - row.y <= room {
                lines.push(Line {
                    top: row.y,
                    bottom: row.bottom,
                    after: row.after,
                    heading: row.section.then_some(i),
                });
                continue;
            }

            // Only a line taller than the entire stand may break within
            // itself. Split at actual wraps, preserving the original glyph
            // positions and UTF-8 chord/measure targets on both sides.
            let text = p.layout_job(row.job.clone());
            let mut after = i.checked_sub(1).map_or(0, |j| self.rows[j].after);
            let mut hits = row.hits.iter().peekable();
            for run in &text.rows {
                let bottom = run.pos.y + run.size.y;
                while let Some(hit) = hits.next_if(|h| h.rect.center().y < bottom) {
                    after = hit.cue + 1;
                }
                lines.push(Line { top: row.y + run.pos.y, bottom: row.y + bottom, after, heading: None });
            }
        }

        self.blocks.clear();
        let mut start = 0;
        while start < lines.len() {
            let first = if start == 0 { 0 } else { lines[start - 1].after };
            let heading = lines[start].heading.filter(|_| self.rolling && start + 1 < lines.len());
            start += usize::from(heading.is_some());
            let top = lines[start].top;
            let mut end = start + 1;
            while end < lines.len() && lines[end].bottom - top <= room {
                // Give a section its own column heading. A lone pickup
                // can share the next phrase instead of filling the preview.
                if lines[end].heading.is_some()
                    && lines[end - 1].after >= first + 2
                    && (self.rolling || lines[end - 1].bottom - top >= room * 0.5)
                {
                    break;
                }
                end += 1;
            }
            // Never strand a heading at the foot of the previous column.
            if end < lines.len() && end > start + 1 && lines[end - 1].heading.is_some() {
                end -= 1;
            }
            // Balance a three-plus-one split into two pairs when both fit.
            if self.rolling
                && end >= start + 3
                && end < lines.len()
                && lines[end].heading.is_none()
                && (end + 1 == lines.len() || lines[end + 1].heading.is_some())
                && lines[end].bottom - lines[end - 1].top <= room
            {
                end -= 1;
            }
            let last = &lines[end - 1];
            self.blocks.push(Block { top, bottom: last.bottom, first, after: last.after, heading });
            start = end;
        }
    }

    pub(super) fn spread(&self, page_tag: usize, repeat: Option<(usize, usize)>) -> Option<Spread> {
        let block_at = |tag| self.blocks.partition_point(|b| b.after <= tag);
        let index = block_at(page_tag);
        let left = *self.blocks.get(index)?;
        let mut next = index + 1;
        let mut wraps = false;
        if let Some((a, b)) = repeat {
            if left.after > b {
                next = block_at(a);
                wraps = true;
            }
        }
        let right = self.blocks.get(next).copied().filter(|_| self.rolling && next != index);
        Some(Spread { left, right, wraps })
    }

    pub(super) fn block_title<'a>(&'a self, page: Block, timeline: &'a timeline::Timeline) -> &'a str {
        let name = timeline.section_at_tag(page.first);
        if let Some(i) = page.heading {
            let printed = crate::ui::songs::structure::strip_leading_timestamp(&self.rows[i].job.text);
            // Keep a descriptive heading even when the time track uses a short code.
            if name.is_none_or(|n| !n.starts_with(printed)) {
                return printed;
            }
        }
        name.unwrap_or("Song notes")
    }

    /// Return the beginning of the remaining space for the live bar/beat.
    pub(super) fn paint_headers(
        &self,
        p: &egui::Painter,
        origin: Pos2,
        right: f32,
        pages: Spread,
        timeline: &timeline::Timeline,
        at: &Position,
    ) -> f32 {
        let mut title = self.block_title(pages.left, timeline);
        // A timing label can change mid-line with no printed heading.
        if !self.detached && timeline.section_at_tag(pages.left.first) != timeline.section_at_tag(at.page_tag) {
            if let Some(current) = timeline.section_at_tag(at.page_tag) {
                title = current;
            }
        }
        let ink = if self.detached { theme::CREAM_META } else { theme::CABLE_CYAN };
        let g = fitted(p, title, 21.0, 14.0, self.width * 0.48, ink);
        let left = origin.x + g.size().x + 16.0;
        p.galley(origin - Vec2::new(0.0, 3.0), g, ink);

        let preview = origin + Vec2::new(self.width + 40.0, 0.0);
        let available = right - preview.x - 12.0;
        let sep = if available < 250.0 { " · " } else { "    ·    " };
        let label = if let Some(next) = pages.right {
            // A can be the second change in a bar, well inside the block.
            // Label its exact destination while keeping the same lines.
            let (prefix, tag) = match at.repeat {
                Some((a, _)) if pages.wraps && at.ab.is_some() => ("Back to A", a),
                Some((a, _)) if pages.wraps => ("File loop", a),
                _ => ("Next block", next.first),
            };
            let title = self.block_title(next, timeline);
            let mut label = format!("{prefix}{sep}{title}");
            if let Some(cue) = timeline.cue_at_tag(tag) {
                let location = match (cue.bar, cue.beat) {
                    (Some(0), _) => "Pickup".to_owned(),
                    (Some(n), Some(beat)) if beat > 1 => format!("Bar {n} · Beat {beat}"),
                    (Some(n), _) => format!("Bar {n}"),
                    _ => timeline::clock(cue.seconds),
                };
                label.push_str(&format!("{sep}{location}"));
            }
            label
        } else if pages.wraps {
            "Loop in this block".into()
        } else {
            "End of chart".into()
        };
        let g = fitted(p, &label, 18.0, 11.5, available, theme::CREAM_META);
        p.galley(preview, g, theme::CREAM_META);
        left
    }
}
