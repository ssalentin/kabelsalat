//! A read-only monitor for the player's hardware controls and live sources.
//! Show mode never accepts pointer edits to the mix.
use super::*;

struct Reading<'a> {
    name: &'a str,
    kind: &'static str,
    value: f32,
    color: Color32,
    unit: &'static str,
}

impl DemoApp {
    pub(super) fn paint_live_controls(&self, p: &egui::Painter, rect: Rect) {
        if rect.height() < 36.0 {
            return;
        }
        let p = p.with_clip_rect(rect.intersect(p.clip_rect()));
        let cols = ((rect.width() / 360.0).floor() as usize).clamp(1, 4);
        let rows = ((rect.height() / 98.0).floor() as usize).max(1);
        let live = |rig: u8| self.rig_zones.get(rig as usize).is_none_or(|z| z.live);
        let macros = self
            .macros
            .iter()
            .filter(|m| self.units.iter().any(|u| u.node_id == m.home && live(u.rig)))
            .map(|m| Reading {
                name: &m.name,
                kind: if m.morph { "A    →    B" } else { "Macro" },
                value: m.value,
                color: if m.morph { theme::CABLE_VIOLET } else { theme::CABLE_AMBER },
                unit: "%",
            });
        let sources = (0..self.rig_count() as u8)
            .filter(|r| live(*r))
            .flat_map(|rig| self.rig_strip_sources(rig))
            .map(|i| {
                let u = &self.units[i];
                let row = self.strip_row(u.node_id);
                Reading {
                    name: &u.name,
                    kind: if row.mute {
                        "Muted"
                    } else if row.solo {
                        "Solo"
                    } else {
                        "Source"
                    },
                    value: meter_db_pos(self.strip_audio_peak(i)),
                    color: if row.mute { theme::CABLE_AMBER } else { theme::LIVE_TEAL },
                    unit: "dB",
                }
            });
        let stereo = ["Master L", "Master R"]
            .into_iter()
            .zip(self.stereo.level)
            .map(|(name, level)| Reading {
                name,
                kind: "Output",
                value: meter_db_pos(level),
                color: theme::CABLE_CYAN,
                unit: "dB",
            });
        let readings: Vec<_> = macros.chain(sources).chain(stereo).take(rows * cols).collect();
        // Balance the final row instead of leaving a single control on its own.
        let cols = readings.len().div_ceil(readings.len().div_ceil(cols));
        let rows = readings.len().div_ceil(cols);
        let pitch = Vec2::new(
            (rect.width() + 12.0) / cols as f32,
            ((rect.height() + 12.0) / rows as f32).min(210.0),
        );
        let origin = rect.min + Vec2::new(0.0, (rect.height() + 12.0 - pitch.y * rows as f32) / 2.0);
        for (i, reading) in readings.into_iter().enumerate() {
            let at = origin + Vec2::new(pitch.x * (i % cols) as f32, pitch.y * (i / cols) as f32);
            let card = Rect::from_min_size(at, pitch - Vec2::splat(12.0));
            p.rect_filled(card, 12.0, theme::DARK_PANEL);
            let pad = (card.height() * 0.13).min(24.0);
            let r = card.shrink(pad);
            let size = (r.height() * 0.32).clamp(12.0, 40.0);
            let ink = reading.color;
            let value = reading.value.clamp(0.0, 1.0);
            let text = if reading.unit == "%" {
                format!("{:.0}%", value * 100.0)
            } else if value < 0.001 {
                "−∞ dB".into()
            } else {
                format!("{:.1} dB", value * 60.0 - 60.0)
            };
            let g = fitted(&p, &text, size, 11.0, r.width() * 0.45, ink);
            let x = r.right() - g.size().x;
            let y = r.center().y - g.size().y * 0.52;
            p.galley(Pos2::new(x, y), g, ink);
            let name = fitted(&p, reading.name, size, 11.0, x - r.left() - 12.0, theme::CREAM);
            p.galley(Pos2::new(r.left(), y), name, theme::CREAM);
            if r.height() >= 56.0 {
                caption(&p, r.min, reading.kind, (r.height() * 0.16).min(15.0), theme::CREAM_META);
            }
            let bar = Rect::from_min_size(r.left_bottom() - Vec2::new(0.0, pad * 0.54), Vec2::new(r.width(), pad * 0.54));
            p.rect_filled(bar, 3.0, theme::METER_TRACK);
            if value > 0.0 {
                p.rect_filled(
                    Rect::from_min_size(bar.min, Vec2::new(bar.width() * value, bar.height())),
                    3.0,
                    ink,
                );
            }
        }
    }
}
