//! On-stage sound choices stay below the score and above the meters. They
//! use a dedicated hit area, independent of the usual rack editor shortcuts.
use super::*;

/// Rack names often repeat the keyboard printed above the buttons. Never
/// shorten just one option, or remove a word from the actual sound name.
fn button_prefix(names: &[String]) -> &str {
    let Some(first) = names.first().filter(|_| names.len() >= 2) else { return "" };
    for separator in [" - ", " – ", " — "] {
        let Some((head, _)) = first.split_once(separator) else { continue };
        let prefix = &first[..head.len() + separator.len()];
        if !head.trim().is_empty() && names.iter().all(|n| n.strip_prefix(prefix).is_some_and(|s| !s.trim().is_empty())) {
            return prefix;
        }
    }
    ""
}

impl Regions {
    /// Leave room above the chart for the transport. On short screens use
    /// part of the generous exit row to keep the notes legible.
    pub(super) fn sound_strip(&mut self) -> Rect {
        let compact = self.hero.height() < 320.0 || self.bottom.bottom() < 650.0;
        let height = if compact { 56.0 } else { 72.0 };
        let gap = if compact { 6.0 } else { 12.0 };
        if compact {
            self.bottom.min.y += 24.0;
            let shift = self.bottom.top() - self.meters.bottom() - 8.0;
            self.meters = self.meters.translate(Vec2::new(0.0, shift));
        }
        let bottom = self.meters.top() - gap;
        let strip =
            Rect::from_min_max(Pos2::new(self.meters.left(), bottom - height), Pos2::new(self.meters.right(), bottom));
        let shift = self.next.bottom() + gap - strip.top();
        self.next = self.next.translate(Vec2::new(0.0, -shift));
        self.hero.max.y -= shift;
        strip
    }
}

impl DemoApp {
    pub(super) fn show_song_sounds(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let Some((song, part, pos)) = self.setlist.current() else { return };
        let inputs = self.sound_inputs();
        let groups = &song.sound_variants;
        let gap = if rect.width() > 900.0 { 28.0 } else { 14.0 };
        let compact = rect.height() < 70.0;
        let button_h = if compact { 34.0 } else { 44.0 };
        let min_button = if rect.width() > 1000.0 { 116.0 } else { 91.0 };
        // Give every sound the same hit area, including a keyboard with
        // twice as many choices as its neighbour.
        let count = groups.iter().map(|g| g.rigs.len()).sum::<usize>().max(1) as f32;
        let gaps = gap * groups.len().saturating_sub(1) as f32 - 6.0 * groups.len() as f32;
        let pitch = ((rect.width() - gaps) / count).max(min_button + 6.0);
        let base = pitch * count + gaps;
        let mut clicked = None;
        let mut change = None;
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
            ui.shrink_clip_rect(rect);
            egui::ScrollArea::horizontal()
                .id_salt(("show_sounds", pos.song))
                .auto_shrink([false, false])
                .max_width(rect.width())
                .max_height(rect.height())
                .show(ui, |ui| {
                    let origin = ui.min_rect().min;
                    ui.set_min_size(Vec2::new(base.max(rect.width()), rect.height()));
                    let p = ui.painter().clone();
                    let mut x = origin.x;
                    for group in groups {
                        let width = pitch * group.rigs.len() as f32 - 6.0;
                        let on = group.split_source(part).is_some();
                        let device = group.device(groups, |r| inputs.get(r as usize).copied().flatten());
                        let status = if self.focus_rig().is_some() {
                            Some("Rack focus on")
                        } else if device.is_none() {
                            Some("Check Matrix input")
                        } else if !on {
                            Some("Off in this part")
                        } else {
                            None
                        };
                        let name = match status {
                            Some(s) => format!("{}    ·    {s}", group.instrument),
                            None if base > rect.width() + 0.5 => {
                                format!("{}    ·    {}", group.instrument, self.rig_name(group.selected as usize))
                            }
                            None => self.balance_label(group.selected as usize,group.instrument.clone()),
                        };
                        let ink = if status.is_some() { theme::CABLE_AMBER } else { theme::CABLE_CYAN };
                        let mut title_width = width;
                        if status.is_none() {
                            let cell = (width * 0.30).min(138.0);
                            let controls = self.macros.iter()
                                .filter(|m| self.macro_home_rig(m.home) == Some(group.selected)).take(2);
                            title_width -= cell * controls.clone().count() as f32;
                            for (i, m) in controls.enumerate() {
                                let area = Rect::from_min_size(Pos2::new(x + title_width + cell * i as f32 + 3.0, origin.y),
                                    Vec2::new(cell - 4.0, rect.height() - button_h - 2.0));
                                let resp = ui.interact(area, ui.id().with(("show-macro", m.id)), egui::Sense::click_and_drag())
                                    .on_hover_text(&m.name);
                                if let Some(at) = resp.interact_pointer_pos() {
                                    change = Some((m.id, ((at.x - area.left()) / area.width()).clamp(0.0, 1.0)));
                                } else if let Some(value) = accessibility::adjust(&resp, &m.name, m.value, 0.0, 1.0, 0.01) {
                                    change = Some((m.id, value));
                                }
                                p.rect_filled(area, 3.0, theme::HAIRLINE);
                                let mut fill = area;
                                fill.max.x = area.left() + area.width() * m.value;
                                p.rect_filled(fill, 3.0, theme::CHIP_ON.gamma_multiply(0.35));
                                let label = format!("{} {:.0}", m.name, m.value * 100.0);
                                let g = fitted(&p, &label, 13.0, 10.0, area.width() - 4.0, theme::CREAM);
                                p.galley(area.center() - g.size() * 0.5, g, theme::CREAM);
                            }
                        }
                        let g = fitted(&p, &name, if compact { 15.0 } else { 19.0 }, 12.0, title_width, ink);
                        p.galley(Pos2::new(x, origin.y), g, ink);
                        let labels: Vec<_> = group.rigs.iter().map(|&r| self.rig_name(r as usize)).collect();
                        let prefix = button_prefix(&labels);
                        for (i, &rig) in group.rigs.iter().enumerate() {
                            let selected = rig == group.selected && status.is_none();
                            let button = Rect::from_min_size(
                                Pos2::new(x + pitch * i as f32, origin.y + rect.height() - button_h),
                                Vec2::new(pitch - 6.0, button_h),
                            );
                            let hit = button.intersect(ui.clip_rect());
                            if !hit.is_positive() {
                                continue;
                            }
                            let short = labels[i][prefix.len()..].trim();
                            let label = if labels.iter().filter(|n| **n == labels[i]).count() > 1 {
                                format!("{} · {short}", rig + 1)
                            } else {
                                short.to_owned()
                            };
                            let mut hover = false;
                            if status.is_none() {
                                let id = ui.scope_id().with((&group.instrument, rig, device));
                                let resp = ui
                                    .interact(hit, id, egui::Sense::click())
                                    .on_hover_cursor(CursorIcon::PointingHand)
                                    .on_hover_text(format!("{} · {}", group.instrument, labels[i]));
                                hover = resp.hovered();
                                resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, selected,
                                    format!("{} · {}", group.instrument, labels[i])));
                                if !selected && accessibility::activated(&resp) {
                                    clicked = Some((pos.song, group.instrument.clone(), rig));
                                }
                            }
                            let (bg, ink) = if selected {
                                (theme::CHIP_ON, theme::DARK_PANEL)
                            } else if hover {
                                (theme::HAIRLINE, theme::CREAM)
                            } else if status.is_some() {
                                (theme::DARK_PANEL, theme::CREAM_DIM)
                            } else {
                                (theme::DARK_PANEL, theme::CREAM)
                            };
                            p.rect_filled(button, 4.0, bg);
                            if !selected {
                                p.rect_stroke(button, 4.0, Stroke::new(1.0, theme::HAIRLINE), egui::StrokeKind::Inside);
                            }
                            let narrow = button.width() < 140.0;
                            let mark = if selected {
                                if narrow {
                                    16.0
                                } else {
                                    19.0
                                }
                            } else {
                                0.0
                            };
                            let g = fitted(
                                &p,
                                &label,
                                if compact { 18.0 } else { 23.0 },
                                if narrow { 12.0 } else { 13.0 },
                                button.width() - mark - if narrow { 8.0 } else { 12.0 },
                                ink,
                            );
                            let at = button.center() - g.size() * 0.5 + Vec2::new(mark * 0.5, 0.0);
                            if selected {
                                let c = Pos2::new(at.x - mark + 7.0, button.center().y);
                                p.line_segment([c - Vec2::new(6.0, 0.5), c + Vec2::new(-1.5, 4.0)], Stroke::new(2.5, ink));
                                p.line_segment([c + Vec2::new(-1.5, 4.0), c + Vec2::new(6.0, -5.0)], Stroke::new(2.5, ink));
                            }
                            p.galley(at, g, ink);
                        }
                        x += width + gap;
                    }
                });
        });
        if let Some((id, value)) = change { self.set_macro_value(id, value as f64); }
        if let Some((si, instrument, rig)) = clicked {
            if let Err(message) = self.select_song_sound(si, &instrument, rig) {
                self.show_error(message);
            }
        }
    }
}
