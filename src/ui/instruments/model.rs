//! Two views of the existing instrument well. Painting, pointer hit tests and
//! keyboard navigation use the same local rectangles at every rack zoom.
use super::*;
use crate::host::sandbox::model::{Client, Picture};

#[derive(Clone, Copy)]
struct Layout {
    tabs: [Rect; 2],
    chart: Rect,
    stacked: bool,
}

impl Layout {
    fn new(panel: Rect) -> Self {
        let r = panel.shrink(2.0);
        let h = if r.height() < 60.0 { 17.0 } else { 23.0 };
        let strip = r.with_max_y(r.top() + h);
        let below = r.with_min_y(strip.bottom() + 1.0).shrink2(Vec2::new(5.0, if h < 20.0 { 1.0 } else { 3.0 }));
        // Opening Keys can leave a wide but very short display. Move the
        // controls to its left when that makes the fitted model ≥10% larger.
        let w = if r.width() >= 260.0 { 80.0 } else { 52.0 };
        let beside = r.with_min_x(r.left() + w + 3.0).shrink(3.0);
        if Self::fit(beside).width() > Self::fit(below).width() * 1.1 {
            let strip = r.with_max_x(r.left() + w);
            let tabs = [strip.with_max_y(strip.center().y), strip.with_min_y(strip.center().y)];
            Self { tabs, chart: beside, stacked: true }
        } else {
            let tabs = [strip.with_max_x(strip.center().x), strip.with_min_x(strip.center().x)];
            Self { tabs, chart: below, stacked: false }
        }
    }

    fn fit(chart: Rect) -> Rect {
        let width = chart.width().min(chart.height() / 0.32);
        Rect::from_center_size(chart.center(), Vec2::new(width, width * 0.32))
    }
}

impl DemoApp {
    fn model_client(&self, unit: usize) -> Option<(usize, &Client)> {
        let u = self.units.get(unit)?;
        if !matches!(u.node_kind, UnitKind::Clap) || u.clap_fx {
            return None;
        }
        let idx = self.clap_pool_idx(self.voice_slot_of_node(u.node_id)?)?;
        let HostedClapMain::Sandbox(worker) = self._surge_main.get(idx)? else { return None };
        let client = worker.model.as_ref()?;
        // During a live swap the graph may already describe the incoming
        // instrument while the engine is still publishing the old binding.
        self.base_graph.node(u.node_id)?.kind.voice_matches(self.clap_plugin_ids.get(idx)?).then_some((idx, client))
    }

    pub(in crate::ui) fn showing_model(&self, unit: usize) -> bool {
        self.side == Side::Front && self.model_client(unit).is_some_and(|(_, client)| client.selected())
    }

    /// Reserve enough height for the rack renderer’s 1000 × 320 view.
    /// The rest of the stack keeps its normal face height. The cap leaves
    /// room for the instrument header and knobs on a short stage.
    pub(in crate::ui) fn model_face_height(&self, unit: usize, width: f32, stage: f32) -> Option<f32> {
        if !self.showing_model(unit) {
            return None;
        }
        let knobs = FACE_PAD_B + KNOB_LABEL_H + KNOB_LABEL_GAP + 2.0 * KNOB_R;
        let frame = 68.0 + 19.0 + knobs;
        let chart = (width - FACE_X - FACE_PAD_R - 14.0).max(0.0) * 0.32;
        Some(frame + 34.0 + chart.min(stage * 0.44))
    }

    pub(in crate::ui) fn model_tabs(&self, unit: usize) -> Option<([Rect; 2], bool)> {
        let (_, client) = self.model_client(unit)?;
        let panel = self.panel_rect(unit).or_else(|| self.compact_display(unit))?;
        Some((Layout::new(panel).tabs, client.selected()))
    }

    pub(in crate::ui) fn select_model_tab(&mut self, unit: usize, pos: Pos2) -> bool {
        let Some((idx, _)) = self.model_client(unit) else { return false };
        let Some(panel) = self.panel_rect(unit).or_else(|| self.compact_display(unit)) else { return false };
        let Some(tab) = Layout::new(panel).tabs.iter().position(|tab| tab.contains(pos)) else { return false };
        let HostedClapMain::Sandbox(worker) = &mut self._surge_main[idx] else { return false };
        if let Some(client) = &mut worker.model {
            client.select(tab == 1);
            self.last_unit_click = None;
            return true;
        }
        false
    }

    pub(super) fn model_panel(&self, painter: &egui::Painter, unit: usize, panel: Rect, ink: Color32) -> bool {
        let Some((_, client)) = self.model_client(unit) else { return false };
        let layout = Layout::new(panel);
        let x = &self.xf;
        let p = painter.with_clip_rect(x.rect(panel).intersect(painter.clip_rect()));
        for (i, tab) in layout.tabs.into_iter().enumerate() {
            let active = client.selected() == (i == 1);
            let label = if i == 1 {
                "Model"
            } else if tab.width() >= 78.0 {
                "Frequency"
            } else {
                "Freq"
            };
            let size = if tab.height() < 20.0 {
                11.0
            } else if tab.width() < 60.0 {
                12.0
            } else {
                13.0
            };
            let t = x.rect(tab);
            let bar = if layout.stacked {
                tab.with_max_x(tab.left() + 2.0).shrink2(Vec2::new(0.0, 3.0))
            } else {
                tab.with_min_y(tab.bottom() - 2.0).shrink2(Vec2::new(4.0, 0.0))
            };
            p.rect_filled(x.rect(bar), 0.0, if active { theme::ACCENT } else { theme::KNOB_RIM });
            if self.text_alpha > 0.01 {
                let col = if active { theme::ACCENT_BRIGHT } else { theme::CREAM_META };
                let center = t.center() - Vec2::new(0.0, if layout.stacked { 0.0 } else { 1.0 });
                p.text(
                    center,
                    egui::Align2::CENTER_CENTER,
                    label,
                    theme::medium_font(size),
                    alpha(col, self.text_alpha),
                );
            }
        }
        let chart = layout.chart;
        if !p.clip_rect().intersects(x.rect(chart)) {
            return true;
        }
        if client.selected() && !self.flipping {
            let target = Layout::fit(chart);
            if !p.clip_rect().intersects(x.rect(target)) {
                return true;
            }
            if let Some(picture) = client.shown_picture() {
                self.paint_model(&p, target, picture);
                if chart.bottom() - target.bottom() >= 32.0 {
                    let center = target.center_bottom() + Vec2::new(0.0, 17.0);
                    let label = picture.key.map(note_name).unwrap_or_else(|| "Idle".to_owned());
                    p.text(
                        x.p(center.to_vec2()),
                        egui::Align2::CENTER_CENTER,
                        label,
                        theme::medium_font(13.0),
                        theme::CREAM_META,
                    );
                }
                return true;
            }
        }
        // The existing history remains live, including during initial startup.
        self.history(&p, chart, &self.units[unit].signal, ink);
        true
    }

    /// The narrow stacks of a song share one full-width view per input.
    /// Read the same snapshot as the module, even when it is below the fold.
    pub(in crate::ui) fn paint_model_overview(&self, painter: &egui::Painter, unit: usize, panel: Rect) {
        let screen = self.xf.rect(panel);
        if self.flipping || !painter.clip_rect().intersects(screen) {
            return;
        }
        let Some((_, client)) = self.model_client(unit) else { return };
        let p = painter.with_clip_rect(screen.intersect(painter.clip_rect()));
        p.rect(screen, 4.0, theme::KNOB_WELL, Stroke::new(1.0, theme::KNOB_RIM), egui::StrokeKind::Inside);
        let inside = panel.shrink2(Vec2::new(12.0, 7.0));
        let header = inside.with_max_y(inside.top() + 22.0);
        let chart = inside.with_min_y(header.bottom() + 2.0);
        let picture = client.shown_picture();
        let name = &self.units[unit].name;
        self.panel_label(&p, header.with_max_x(header.right() - 70.0), name, 16.0, theme::CREAM);
        let note = picture.and_then(|v| v.key).map(note_name);
        p.text(
            self.xf.p(header.right_center().to_vec2()),
            egui::Align2::RIGHT_CENTER,
            note.as_deref().unwrap_or("Idle"),
            theme::medium_font(13.0),
            if note.is_some() { theme::CABLE_CYAN } else { theme::CREAM_DIM },
        );
        if let Some(picture) = picture {
            self.paint_model(&p, Layout::fit(chart), picture);
        }
    }

    fn paint_model(&self, p: &egui::Painter, target: Rect, picture: &Picture) {
        let rect = self.xf.rect(target);
        let point = |[x, y]: [u16; 2]| rect.min + rect.size() * Vec2::new(x as f32, y as f32) / 65535.0;
        let scale = (rect.width() / 200.0).clamp(0.8, 2.0);
        p.extend(picture.lines.iter().map(|line| {
            let col = alpha(theme::MODEL_INK[line.ink as usize], line.alpha as f32 / 255.0);
            let width = [0.7, 1.0, 1.4][line.width as usize - 1] * scale;
            Shape::line_segment([point(line.from), point(line.to)], Stroke::new(width, col))
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_the_keyboard_keeps_the_wireframe_readable() {
        let layout = |h| Layout::new(Rect::from_min_size(Pos2::ZERO, Vec2::new(226.0, h)));
        assert!(!layout(89.0).stacked);
        assert!(layout(73.0).stacked);
        assert!(Layout::fit(layout(73.0).chart).width() >= 160.0);
    }

    #[test]
    fn short_tall_and_compact_views_keep_their_targets_separate() {
        for (w, h) in [(100.0, 40.0), (114.0, 46.0), (226.0, 38.0), (226.0, 89.0), (226.0, 341.0)] {
            let panel = Rect::from_min_size(Pos2::new(73.0, 24.0), Vec2::new(w, h));
            let layout = Layout::new(panel);
            for (i, tab) in layout.tabs.iter().enumerate() {
                assert!(panel.contains_rect(*tab));
                assert!(tab.width() >= 48.0 && tab.height() >= 17.0);
                assert!(!tab.contains(layout.tabs[1 - i].center()));
                assert!(!tab.intersect(layout.chart).is_positive());
            }
            let target = Layout::fit(layout.chart);
            assert!(layout.chart.expand(0.01).contains_rect(target));
            assert!((target.width() * 0.32 - target.height()).abs() < 0.01);
            assert!(target.center().distance(layout.chart.center()) < 0.01);
        }
    }
}
