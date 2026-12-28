//! The song overview has clickable, minimum-width cells. On stage the
//! playhead, loop and section edges must instead share one file-time scale.
use super::*;

impl Timeline {
    pub fn paint_strip(&self, p: &egui::Painter, mut rect: Rect, at: Playhead, show_name: bool) {
        // Outside the chart layouts there is no pinned chord readout. Give
        // even a very short section a fixed, readable place for its name.
        if show_name {
            let name = at.active_section.map(|i| self.sections[i].name.as_str()).unwrap_or("Lead-in");
            let slot = rect.with_max_x(rect.left() + (rect.width() * 0.24).min(300.0));
            line(p, slot, name, 22.0, theme::CABLE_CYAN);
            rect.min.x = slot.right() + 12.0;
        }
        let outer = p;
        let p = &p.with_clip_rect(p.clip_rect().intersect(rect));
        let x = |seconds: f64| rect.left() + rect.width() * (seconds / at.duration).clamp(0.0, 1.0) as f32;
        let cells = rect.with_max_y(rect.bottom() - 9.0);
        p.rect_filled(cells, 3.0, theme::RACK_BAY);
        for (i, section) in self.sections.iter().enumerate() {
            let end = self.sections.get(i + 1).map_or(at.duration, |s| s.start);
            let block = cells.with_min_x(x(section.start)).with_max_x(x(end));
            let live = at.active_section == Some(i);
            let fill = if live { theme::CABLE_CYAN } else { structure::section_fill(i) };
            p.rect_filled(block, 2.0, fill);
            if block.width() > 2.0 {
                p.vline(block.left(), block.y_range(), Stroke::new(1.0, theme::HAIRLINE));
            }
            if block.width() < 18.0 {
                continue;
            }
            let ink = if live { theme::PAPER_SINK } else { theme::CREAM_META };
            let size = (block.height() * 0.72).clamp(11.5, 16.0);
            if let Some(g) = structure::compact_label(p, &section.name, i, size, block.width() - 6.0, ink) {
                p.galley(block.center() - g.size() * 0.5, g, ink);
            }
        }

        // Put the moving marker on its own rail so it never hides a name.
        let y = rect.bottom() - 4.5;
        let head = Pos2::new(x(at.elapsed), y);
        p.hline(rect.x_range(), y, Stroke::new(3.0, theme::METER_TRACK));
        p.hline(rect.left()..=head.x, y, Stroke::new(3.0, theme::CABLE_CYAN));
        if let Some((a, b)) = at.ab {
            p.hline(x(a)..=x(b), y, Stroke::new(3.0, theme::CABLE_AMBER));
            for t in [a, b] {
                p.vline(x(t), (y - 4.0)..=(y + 4.0), Stroke::new(2.0, theme::CABLE_AMBER));
            }
        }
        // The dot straddles the boundary at 0:00 and at the exact end.
        outer.circle(head, 4.0, theme::ACCENT, Stroke::new(1.0, theme::CREAM));
    }
}
