//! Show mode Rack layout (`R`): displays large, read-only front faceplates
//! for the instruments that are currently selected and live, including their
//! controls, LEDs, signal histories, and live `Frequency | Model` displays.
//! Switching between `Frequency` and `Model` is a local view toggle that keeps
//! Show mode locked.
use super::*;

const CARD_GAP: f32 = 12.0;
const RIBBON_H: f32 = 26.0;
const RIBBON_MIN_ROW_H: f32 = 230.0;
const MIN_SCROLL_ROW_H: f32 = 184.0;
const SCROLL_ROW_H: f32 = 204.0;
const MIN_COL_W: f32 = 210.0;

struct RackCard {
    unit: usize,
    input_name: String,
    rack_name: String,
    offline: bool,
    muted: bool,
    zone: Option<crate::control::RigZone>,
}

/// Score a `(w, h)` card by the area of its fitted 1:0.32 model wireframe,
/// matching `DemoApp::panel_rect` and `instruments::model::Layout::new`.
/// A tiny width tiebreaker prefers wider faces so more knobs remain visible.
fn card_score(w: f32, h: f32) -> f32 {
    let ribbon_h = if h >= RIBBON_MIN_ROW_H { RIBBON_H } else { 0.0 };
    let face_h = (h - ribbon_h).max(0.0);
    let knob_row_offset = FACE_PAD_B + KNOB_LABEL_H + KNOB_LABEL_GAP + KNOB_R;
    let panel_h = (face_h - 68.0 - (knob_row_offset + KNOB_R + 19.0)).max(0.0);
    let panel_w = (w - FACE_X - FACE_PAD_R).max(0.0);
    let inner_w = (panel_w - 4.0).max(0.0);
    let inner_h = (panel_h - 4.0).max(0.0);
    let tab_h = if inner_h < 60.0 { 17.0 } else { 23.0 };
    let below_w = (inner_w - 10.0).max(0.0);
    let below_h = (inner_h - tab_h - 1.0 - if tab_h < 20.0 { 2.0 } else { 6.0 }).max(0.0);
    let side_tab_w = if inner_w >= 260.0 { 80.0 } else { 52.0 };
    let beside_w = (inner_w - side_tab_w - 3.0 - 6.0).max(0.0);
    let beside_h = (inner_h - 6.0).max(0.0);
    let fit_w = |cw: f32, ch: f32| cw.min(ch / 0.32).max(0.0);
    let best_w = fit_w(below_w, below_h).max(fit_w(beside_w, beside_h));
    best_w * (best_w * 0.32) + w * 0.01
}

/// Choose `(cols, rows, row_h)` maximizing the model wireframe area while
/// clamping multi-row heights so narrow/short viewports scroll instead of
/// crushing faceplates.
fn grid_layout(count: usize, rect: Rect) -> (usize, usize, f32) {
    let max_cols = count.clamp(1, 4);
    let mut best = (1usize, count.max(1), rect.height());
    let mut best_score = f32::NEG_INFINITY;
    for cols in 1..=max_cols {
        let card_w = (rect.width() - CARD_GAP * (cols - 1) as f32) / cols as f32;
        if cols > 1 && card_w < MIN_COL_W {
            continue;
        }
        let rows = count.div_ceil(cols);
        let card_h = (rect.height() - CARD_GAP * (rows - 1) as f32) / rows as f32;
        let score = card_score(card_w, card_h);
        if score > best_score {
            best_score = score;
            best = (cols, rows, card_h);
        }
    }
    let (cols, rows, raw_row_h) = best;
    let row_h = if rows > 1 && raw_row_h < MIN_SCROLL_ROW_H {
        SCROLL_ROW_H.min(rect.height().max(MIN_UNIT_H))
    } else {
        raw_row_h.max(MIN_UNIT_H.min(rect.height()))
    };
    (cols, rows, row_h)
}

fn zone_badge(zone: crate::control::RigZone) -> Option<String> {
    let range = (zone.key_lo > 0 || zone.key_hi < 127)
        .then(|| format!("{}–{}", note_name(zone.key_lo), note_name(zone.key_hi)));
    let transpose = (zone.transpose != 0).then(|| format!("{:+} st", zone.transpose));
    match (range, transpose) {
        (Some(r), Some(t)) => Some(format!("{r} · {t}")),
        (Some(r), None) => Some(r),
        (None, Some(t)) => Some(t),
        (None, None) => None,
    }
}

impl DemoApp {
    fn show_rack_cards(&self) -> Vec<RackCard> {
        let rack = self.workspace();
        let mut cards = Vec::new();
        let mut seen = Vec::new();
        for inst in &rack.instruments {
            for &unit in &inst.units {
                let u = &self.units[unit];
                if !inst.layout.sources.contains(&u.node_id) {
                    continue;
                }
                let rig = u.rig as usize;
                let zone = self.rig_zones.get(rig).copied();
                if zone.is_some_and(|z| !z.live) || self.rig_out_of_focus(rig) {
                    continue;
                }
                if seen.contains(&unit) {
                    continue;
                }
                seen.push(unit);
                let rack_name = self.rig_name(rig);
                let muted = self.rig_mix.get(rig).is_some_and(|m| m.mute) || self.strip_row(u.node_id).mute;
                cards.push(RackCard {
                    unit,
                    input_name: inst.name.clone(),
                    rack_name,
                    offline: inst.offline,
                    muted,
                    zone,
                });
            }
        }
        cards
    }

    #[cfg(test)]
    pub(super) fn show_rack_cards_for_test(&self) -> Vec<usize> {
        self.show_rack_cards().into_iter().map(|c| c.unit).collect()
    }

    fn paint_card_ribbon(&self, p: &egui::Painter, ribbon: Rect, card: &RackCard) {
        let top_corners = egui::CornerRadius { nw: 4, ne: 4, sw: 0, se: 0 };
        p.rect_filled(ribbon, top_corners, theme::DARK_PANEL);
        p.hline(ribbon.x_range(), ribbon.bottom() - 0.5, Stroke::new(1.0, theme::RAIL_EDGE));
        let rp = p.with_clip_rect(ribbon.intersect(p.clip_rect()));
        let inner = ribbon.shrink2(Vec2::new(12.0, 2.0));
        let badge = if ribbon.width() >= 180.0 {
            if card.offline {
                Some(("OFFLINE".to_owned(), theme::CABLE_AMBER))
            } else if card.muted {
                Some(("MUTED".to_owned(), theme::CABLE_AMBER))
            } else {
                card.zone.and_then(zone_badge).map(|t| (t, theme::CREAM_META))
            }
        } else {
            None
        };
        let mut left_w = inner.width();
        if let Some((text, col)) = badge {
            let max_badge = (inner.width() * 0.45).max(32.0);
            let g = fitted(&rp, &text, 11.5, 10.0, max_badge, col);
            let bx = inner.right() - g.size().x;
            let by = inner.center().y - g.size().y * 0.5;
            rp.galley(Pos2::new(bx, by), g, col);
            left_w = (bx - inner.left() - 10.0).max(1.0);
        }
        let u = &self.units[card.unit];
        let show_rack = !card.rack_name.is_empty()
            && !card.rack_name.eq_ignore_ascii_case(&card.input_name)
            && !card.rack_name.eq_ignore_ascii_case(&u.name)
            && !u.sub.to_ascii_lowercase().contains(&card.rack_name.to_ascii_lowercase());
        let mut size = 12.5_f32;
        let galley = loop {
            let mut job = egui::text::LayoutJob::default();
            job.append(&card.input_name, 0.0, egui::TextFormat::simple(theme::medium_font(size), theme::CABLE_CYAN));
            if show_rack {
                job.append(
                    &format!("  ·  {}", card.rack_name),
                    0.0,
                    egui::TextFormat::simple(theme::medium_font(size), theme::CREAM_META),
                );
            }
            let natural = rp.layout_job(job.clone()).size().x;
            if natural <= left_w || size <= 10.5 {
                job.wrap = egui::text::TextWrapping::truncate_at_width(left_w.max(1.0));
                break rp.layout_job(job);
            }
            size = (size - 0.5).max(10.5);
        };
        let ly = inner.center().y - galley.size().y * 0.5;
        rp.galley(Pos2::new(inner.left(), ly), galley, theme::CABLE_CYAN);
    }

    pub(super) fn paint_show_rack(&mut self, ui: &mut egui::Ui, rect: Rect) {
        if rect.height() < 48.0 || rect.width() < 120.0 {
            return;
        }
        let cards = self.show_rack_cards();
        if cards.is_empty() {
            let p = ui.painter().with_clip_rect(rect.intersect(ui.painter().clip_rect()));
            p.rect_filled(rect, 24.0, theme::DARK_PANEL);
            let msg = if self.setlist.current().is_some() {
                "No active instruments in this part"
            } else {
                "No instruments in the rack"
            };
            let g = fitted(&p, msg, 24.0, 14.0, (rect.width() - 48.0).max(40.0), theme::CREAM_META);
            p.galley(rect.center() - g.size() * 0.5, g, theme::CREAM_META);
            return;
        }
        let (cols, rows, row_h) = grid_layout(cards.len(), rect);
        let content_h = rows as f32 * row_h + rows.saturating_sub(1) as f32 * CARD_GAP;
        let needs_scroll = content_h > rect.height() + 1.0;
        let ribbon_h = if row_h >= RIBBON_MIN_ROW_H { RIBBON_H } else { 0.0 };

        let layout_cards = |origin: Pos2| -> Vec<(Rect, Rect)> {
            let mut out = Vec::with_capacity(cards.len());
            for row in 0..rows {
                let start = row * cols;
                let end = (start + cols).min(cards.len());
                let row_cols = end - start;
                let w = (rect.width() - CARD_GAP * row_cols.saturating_sub(1) as f32) / row_cols as f32;
                let y = origin.y + row as f32 * (row_h + CARD_GAP);
                for col in 0..row_cols {
                    let x = origin.x + col as f32 * (w + CARD_GAP);
                    let outer = Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, row_h));
                    let face = Rect::from_min_max(Pos2::new(outer.left(), outer.top() + ribbon_h), outer.max);
                    out.push((outer, face));
                }
            }
            out
        };

        let mut toggle_model = None;
        let mut paint_cards = |this: &mut Self, ui: &mut egui::Ui, origin: Pos2| {
            let slots = layout_cards(origin);
            this.unit_rects.resize(this.units.len(), Rect::NOTHING);
            this.unit_rects.fill(Rect::NOTHING);
            for (card, &(_, face)) in cards.iter().zip(&slots) {
                this.unit_rects[card.unit] = face;
            }
            this.fit_plugin_knobs();
            this.ensure_galleys(ui.ctx());

            let saved_xf = this.xf;
            let saved_alpha = this.text_alpha;
            let saved_flipping = this.flipping;
            let saved_hover = this.hover;
            let saved_selected = this.selected_unit;
            let saved_stage = this.stage_view;
            this.xf = Xform {
                center: rect.center(),
                lc: rect.center().to_vec2(),
                sx: 1.0,
                sy: 1.0,
                zoom: 1.0,
                pivot: rect.center(),
            };
            this.text_alpha = 1.0;
            this.flipping = false;
            this.hover = None;
            this.selected_unit = None;
            this.stage_view = StageView::Instruments;

            let clip = rect.intersect(ui.painter().clip_rect());
            let rp = ui.painter().with_clip_rect(clip);
            this.rack_meshes.get_mut().begin(&rp, this.xf, true);

            for (card, &(outer, face)) in cards.iter().zip(&slots) {
                if !clip.intersects(outer) {
                    continue;
                }
                if face.top() > outer.top() {
                    let ribbon = Rect::from_min_max(outer.min, Pos2::new(outer.right(), face.top()));
                    this.paint_card_ribbon(&rp, ribbon, card);
                }
                this.draw_unit_front(&rp, card.unit);
                rp.rect_stroke(outer, 4.0, Stroke::new(1.0, theme::RAIL_EDGE), egui::StrokeKind::Inside);

                if let Some((tabs, model)) = this.model_tabs(card.unit) {
                    for (tab_i, tab_rect) in tabs.into_iter().enumerate() {
                        let hit = tab_rect.intersect(clip);
                        if !hit.is_positive() {
                            continue;
                        }
                        let label = if tab_i == 1 { "Model" } else { "Frequency" };
                        let id = ui.scope_id().with(("show_rack_display", this.units[card.unit].node_id, tab_i));
                        let resp = ui
                            .interact(hit, id, egui::Sense::click())
                            .on_hover_cursor(CursorIcon::PointingHand);
                        let unit_name = &this.units[card.unit].name;
                        resp.widget_info(|| {
                            egui::WidgetInfo::selected(
                                egui::Role::RadioButton,
                                true,
                                model == (tab_i == 1),
                                format!("{unit_name}, {label}"),
                            )
                        });
                        if accessibility::activated(&resp) {
                            toggle_model = Some((card.unit, tab_rect.center()));
                        }
                    }
                }
            }

            if let Some((unit, pos)) = toggle_model {
                this.select_model_tab(unit, pos);
            }

            this.xf = saved_xf;
            this.text_alpha = saved_alpha;
            this.flipping = saved_flipping;
            this.hover = saved_hover;
            this.selected_unit = saved_selected;
            this.stage_view = saved_stage;
        };

        ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
            ui.shrink_clip_rect(rect);
            if needs_scroll {
                egui::ScrollArea::vertical()
                    .id_salt("show_mode_rack_scroll")
                    .auto_shrink([false, false])
                    .max_width(rect.width())
                    .max_height(rect.height())
                    .show(ui, |ui| {
                        let (area, _) = ui.allocate_exact_size(Vec2::new(rect.width(), content_h), egui::Sense::hover());
                        paint_cards(self, ui, area.min);
                    });
            } else {
                paint_cards(self, ui, rect.min);
            }
        });
    }
}
