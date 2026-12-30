//! Compact instrument displays. All geometry is in rack coordinates.
//! No audio processing or plugin calls on the paint path.
use super::*;

mod model;

const BINS: usize = 64;
const STEP: f32 = 1.0 / 24.0;

pub(super) struct Signal {
    samples: [f32; BINS],
    pub(super) level: f32,
    peak_lin: f32,
    elapsed: f32,
    peak: f32,
}
impl Default for Signal {
    fn default() -> Self {
        Self {
            peak_lin: 0.0,
            samples: [0.0; BINS],
            level: 0.0,
            elapsed: 0.0,
            peak: 0.0,
        }
    }
}

impl Signal {
    fn advance(&mut self, dt: f32, reading: f32) {
        self.level = reading;
        self.peak = self.peak.max(reading);
        self.elapsed += dt;
        if self.elapsed >= STEP {
            self.samples.rotate_left(1);
            self.samples[BINS - 1] = self.peak;
            self.elapsed %= STEP;
            self.peak = 0.0;
        }
    }
}

#[derive(Default)]
pub(super) struct Stereo {
    pub(super) level: [f32; 2],
    hold: [f32; 2],
    reduction: f32,
}

pub(super) fn weight(u: &Unit) -> f32 {
    match u.node_kind {
        UnitKind::Clap if !u.clap_fx => 1.25,
        _ if u.lv2_inst => 1.25,
        UnitKind::Dsp(DspKind::Gain | DspKind::Pan) if u.main_from.is_none() => 0.45,
        _ => 1.0,
    }
}

impl DemoApp {
    pub(super) fn sample_instruments(&mut self, dt: f32) {
        let (lr, gain) = self.edge_levels.as_ref().map(|l| l.master()).unwrap_or(([0.0; 2], 1.0));
        for (i, peak) in lr.into_iter().enumerate() {
            self.stereo.level[i] = peak.max(self.stereo.level[i] * (-dt / 0.20).exp());
            self.stereo.hold[i] = peak.max(self.stereo.hold[i] - dt * 0.25);
        }
        self.stereo.reduction = -20.0 * gain.clamp(1e-5, 1.0).log10();
        if !self.show_mode_rack_active() && (self.show_mode.is_some() || !self.stage_view.is_rack()) {
            return;
        }
        for u in &mut self.units {
            u.signal.level = 0.0;
            u.signal.peak_lin = 0.0;
        }
        for c in &self.cables {
            if c.kind == PortKind::Audio && c.dying < 0.0 {
                if let Some(u) = self.units.get_mut(c.src) {
                    u.signal.level = u.signal.level.max(c.level.min(1.0));
                    u.signal.peak_lin = u.signal.peak_lin.max(c.peak_lin);
                }
            }
        }
        for u in &mut self.units {
            let v = if matches!(u.node_kind, UnitKind::Master) {
                meter_db_pos(lr[0].max(lr[1]))
            } else if matches!(u.node_kind, UnitKind::MidiFx) {
                u.led.clamp(0.0, 1.0)
            } else {
                u.signal.level
            };
            u.signal.advance(dt, v);
        }
    }

    pub(super) fn panel_rect(&self, i: usize) -> Option<Rect> {
        let u = &self.units[i];
        if u.transport || matches!(u.node_kind, UnitKind::Arp | UnitKind::AudioIn) {
            return None;
        }
        let r = self.unit_rects[i];
        let short = self.stage_view == StageView::Instruments && r.width() >= 268.0 && (184.0..203.0).contains(&r.height());
        let mut y = r.top() + if short { 64.0 } else if self.stage_view != StageView::Instruments && self.joint_units.contains(&i) { 82.0 } else { 68.0 };
        if matches!(u.node_kind, UnitKind::Keys) {
            for (_, b) in [self.split_rects(i), self.scale_rects(i)].into_iter().flatten() {
                y = y.max(b.bottom() + 12.0);
            }
            if let Some(zones) = self.zone_rects(i) {
                for zone in zones {
                    y = y.max(zone.value.bottom() + 12.0);
                }
            }
        }
        let panel = Rect::from_min_max(
            Pos2::new(r.left() + FACE_X, y),
            Pos2::new(r.right() - FACE_PAD_R, self.knob_row_y(i) - KNOB_R - if short { 10.0 } else { 19.0 }),
        );
        let min_h = match u.node_kind {
            UnitKind::Master => 88.0,
            UnitKind::Keys => 64.0,
            _ if short => 38.0,
            _ => 46.0,
        };
        (panel.width() >= 114.0 && panel.height() >= min_h).then_some(panel)
    }

    fn panel_label(&self, p: &egui::Painter, r: Rect, text: &str, size: f32, ink: Color32) {
        if self.text_alpha < 0.01 || r.width() < 12.0 {
            return;
        }
        let g = fit_galley(p, text, theme::medium_font, &[size, (size * 0.8).max(10.0)], r.width(), ink);
        let mut tp = p.clone();
        tp.set_opacity(self.text_alpha);
        tp.galley(
            self.xf.p(r.left_center().to_vec2() - Vec2::new(0.0, g.size().y * 0.5)),
            g,
            ink,
        );
    }

    fn history(&self, p: &egui::Painter, r: Rect, signal: &Signal, ink: Color32) {
        let mut mesh = egui::Mesh::default();
        mesh.reserve_vertices((BINS + 8) * 4);
        mesh.reserve_triangles((BINS + 8) * 2);
        let center = r.center().y;
        let pitch = r.width() / BINS as f32;
        let base = Rect::from_center_size(r.center(), Vec2::new(r.width(), 1.0));
        mesh.add_colored_rect(self.xf.rect(base), theme::KNOB_RIM);
        for i in 1..8 {
            let c = Pos2::new(r.left() + r.width() * i as f32 / 8.0, center);
            mesh.add_colored_rect(
                self.xf.rect(Rect::from_center_size(c, Vec2::new(1.0, r.height()))),
                alpha(theme::KNOB_RIM, 0.50),
            );
        }
        for (i, &v) in signal.samples.iter().enumerate() {
            if v < 0.002 {
                continue;
            }
            let c = Pos2::new(r.left() + pitch * (i as f32 + 0.5), center);
            let bar = Rect::from_center_size(c, Vec2::new(pitch * 0.70, (r.height() * v).max(1.0)));
            mesh.add_colored_rect(self.xf.rect(bar), mix(theme::KNOB_RIM, ink, 0.5 + 0.5 * v));
        }
        p.add(Shape::mesh(mesh));
    }

    /// The dense variant occupies the existing readout beside the knob row.
    fn compact_display(&self, i: usize) -> Option<Rect> {
        let u = &self.units[i];
        if u.transport
            || !matches!(
                u.node_kind,
                UnitKind::Clap | UnitKind::Dsp(DspKind::Eq3 | DspKind::Filter | DspKind::Saturation | DspKind::Reverb)
            )
        {
            return None;
        }
        let (left, w) = self.display_area(i);
        (w >= 100.0).then(|| Rect::from_min_size(Pos2::new(left, self.knob_row_y(i) - 20.0), Vec2::new(w, 40.0)))
    }

    pub(super) fn instrument_panel(&self, p: &egui::Painter, i: usize) -> bool {
        let full = self.panel_rect(i);
        let Some(panel) = full.or_else(|| self.compact_display(i)) else {
            return false;
        };
        let u = &self.units[i];
        let screen = self.xf.rect(panel);
        if !p.clip_rect().intersects(screen) {
            return true;
        }
        p.rect(
            screen,
            5.0,
            theme::KNOB_WELL,
            Stroke::new(1.0, theme::KNOB_RIM),
            egui::StrokeKind::Inside,
        );
        let r = panel.shrink2(if full.is_some() {
            Vec2::new(12.0, 10.0)
        } else {
            Vec2::new(7.0, 5.0)
        });
        let ink = unit_category_color(u);
        let (left, w) = self.display_area(i);
        let value = Rect::from_min_size(Pos2::new(left, self.knob_row_y(i) - 17.0), Vec2::new(w, 34.0));
        let readout = |s: &str, col| {
            if full.is_some() && w >= 64.0 {
                self.panel_label(p, value, s, 18.0, col);
            }
        };
        match u.node_kind {
            UnitKind::Keys => {
                self.key_monitor(p, r, u);
                if w >= 64.0 {
                    let held = self.notes_down.iter().filter(|&&m| m != 0).count();
                    readout(&format!("{held} held"), theme::CREAM_META);
                }
            }
            UnitKind::Master => {
                self.stereo_panel(p, r, &u.signal);
                readout(
                    if self.master_mute {
                        "MUTED".to_owned()
                    } else {
                        db_readout(self.meter_peak)
                    }
                    .as_str(),
                    if self.master_mute { theme::CLIP_BRIGHT } else { theme::CREAM },
                );
            }
            UnitKind::MidiFx => {
                // A tall strip has room to spell out the visible knobs.
                // Keep the activity trace even on a compact face.
                let visible = u.knobs.iter().filter(|k| !k.hidden).count();
                let rows = visible.min(((r.height() - 50.0) / 26.0) as usize);
                let top = r.bottom() - rows as f32 * 26.0;
                let chart = Rect::from_min_max(r.min, Pos2::new(r.right(), top - if rows > 0 { 10.0 } else { 0.0 }));
                self.history(p, chart, &u.signal, ink);
                for (row, (ki, k)) in u.knobs.iter().enumerate().filter(|(_, k)| !k.hidden).take(rows).enumerate() {
                    let y = top + row as f32 * 26.0;
                    let value_w = (r.width() * 0.30).min(60.0);
                    let label = Rect::from_min_size(Pos2::new(r.left(), y), Vec2::new(r.width() - value_w - 4.0, 26.0));
                    let value = Rect::from_min_size(Pos2::new(r.right() - value_w, y), Vec2::new(value_w, 26.0));
                    self.panel_label(p, label, k.source.plugin_name().unwrap_or(&k.label), 13.0, theme::CREAM_META);
                    self.panel_label(p, value, &self.knob_value_text(i, ki), 14.0, theme::CREAM);
                }
            }
            UnitKind::Dsp(DspKind::Delay) => {
                let t = knob_val(u, P_TIME, 0.4);
                let wet = knob_val(u, P_MIX, 0.5);
                let seconds = crate::dsp::DELAY_MIN_S * (crate::dsp::DELAY_MAX_S / crate::dsp::DELAY_MIN_S).powf(t);
                let spacing = r.width() * seconds / 2.0;
                let origin = r.left() + 1.0;
                let feedback = self.node_params.get(&(u.node_id, 0)).copied().unwrap_or(0.35) * 0.95;
                // Batch the grid and the taps, just like history and the
                // master meter. A tempo change only alters their positions.
                let mut taps = egui::Mesh::default();
                taps.reserve_vertices(50 * 4);
                taps.reserve_triangles(50 * 2);
                for i in 0..=8 {
                    let x = r.left() + r.width() * i as f32 / 8.0;
                    let line = Rect::from_center_size(Pos2::new(x, r.center().y), Vec2::new(1.0, r.height()));
                    taps.add_colored_rect(self.xf.rect(line), alpha(theme::KNOB_RIM, 0.65));
                }
                // A fixed two-second ruler. The first line is dry, subsequent
                // lines mark the repeat interval, tinted by the wet control.
                for j in 0..=40 {
                    let x = origin + j as f32 * spacing;
                    if x > r.right() + 1.0 {
                        break;
                    }
                    let strength = if j == 0 { 1.0 - wet } else { wet * feedback.powi(j - 1) };
                    if strength < 0.015 {
                        continue;
                    }
                    let h = r.height() * strength.sqrt();
                    let color = if j == 0 { theme::CREAM } else { theme::CABLE_AMBER };
                    let bar = Rect::from_center_size(Pos2::new(x, r.center().y), Vec2::new(3.0, h));
                    taps.add_colored_rect(self.xf.rect(bar), color);
                }
                p.add(Shape::mesh(taps));
                let time = KnobFormat::LogSecs {
                    lo: crate::dsp::DELAY_MIN_S,
                    hi: crate::dsp::DELAY_MAX_S,
                }
                .format(t);
                readout(&time, theme::CABLE_AMBER);
            }
            UnitKind::Dsp(DspKind::Reverb) => {
                let size = knob_val(u, 1, 0.5);
                let wet = knob_val(u, 0, 0.35);
                let mut tail = egui::Mesh::default();
                for i in 0..48 {
                    let f = i as f32 / 48.0;
                    let h = r.height() * wet.sqrt() * (-f * (7.0 - 5.0 * size)).exp();
                    let bar = Rect::from_center_size(
                        Pos2::new(r.left() + (f + 0.01) * r.width(), r.center().y),
                        Vec2::new(r.width() / 80.0, h.max(1.0)),
                    );
                    tail.add_colored_rect(self.xf.rect(bar), theme::CABLE_CYAN);
                }
                p.add(Shape::mesh(tail));
                readout(&format!("{:.0}% wet", wet * 100.0), theme::CABLE_CYAN);
            }
            UnitKind::Dsp(DspKind::Eq3 | DspKind::Filter | DspKind::Saturation) => {
                let (s, color) = self.response_panel(p, i, r);
                readout(&s, color);
            }
            _ => {
                if !self.model_panel(p, i, panel, ink) {
                    self.history(p, r, &u.signal, ink);
                }
                if full.is_none() {
                    return true;
                }
                let patch = self
                    .voice_slot_of_node(u.node_id)
                    .and_then(|slot| self.patch_names.get(slot))
                    .and_then(Option::as_deref);
                if let Some(name) = patch {
                    readout(name, ink);
                } else if u.signal.peak_lin > 0.001 {
                    readout(&format!("{:.1} dBFS", 20.0 * u.signal.peak_lin.log10()), ink);
                } else {
                    readout("Silent", theme::CREAM_DIM);
                }
            }
        }
        true
    }

    fn key_monitor(&self, p: &egui::Painter, r: Rect, u: &Unit) {
        // Four octaves centred on middle C or the split, including both end Cs.
        let anchor = u.split.map(usize::from).unwrap_or_else(|| {
            // Keep the familiar centre until the entire phrase is off-screen.
            let low = self.notes_down.iter().position(|&bits| bits != 0).unwrap_or(60);
            let high = self.notes_down.iter().rposition(|&bits| bits != 0).unwrap_or(60);
            if high < 36 || low > 84 {
                (low + high) / 2
            } else {
                60
            }
        });
        let first = ((anchor / 12).saturating_sub(2)).min(6) * 12;
        let area = Rect::from_center_size(r.center(), Vec2::new(r.width(), (r.width() * 0.32).min(r.height() - 16.0)));
        let pitch = area.width() / 29.0;
        let mut keys = egui::Mesh::default();
        keys.reserve_vertices(49 * 4);
        keys.reserve_triangles(49 * 2);
        let mut whites = 0;
        for n in first..=first + 48 {
            if matches!(n % 12, 1 | 3 | 6 | 8 | 10) {
                continue;
            }
            let key = Rect::from_min_size(
                area.min + Vec2::new(whites as f32 * pitch, 0.0),
                Vec2::new((pitch - 1.0).max(1.0), area.height()),
            );
            let tint = if u.split.is_some_and(|s| n >= s as usize) {
                theme::CABLE_VIOLET
            } else {
                theme::CABLE_CYAN
            };
            let base = if u.split.is_some() {
                mix(theme::CREAM_META, tint, 0.35)
            } else {
                theme::CREAM_META
            };
            keys.add_colored_rect(self.xf.rect(key), mix(base, tint, self.note_leds[n]));
            if n % 12 == 0 && pitch >= 6.0 && n != first + 48 {
                self.face_text(
                    p,
                    Pos2::new(key.left() + 7.0, area.bottom() + 10.0),
                    &note_name(n as u8),
                    theme::medium_font(10.0),
                    theme::CREAM_MID,
                );
            }
            whites += 1;
        }
        whites = 0;
        for n in first..=first + 48 {
            if !matches!(n % 12, 1 | 3 | 6 | 8 | 10) {
                whites += 1;
                continue;
            }
            let key = Rect::from_min_size(
                area.min + Vec2::new((whites as f32 - 0.35) * pitch, 0.0),
                Vec2::new(pitch * 0.62, area.height() * 0.59),
            );
            keys.add_colored_rect(
                self.xf.rect(key),
                mix(
                    theme::PAPER_SINK,
                    if u.split.is_some_and(|s| n >= s as usize) {
                        theme::CABLE_VIOLET
                    } else {
                        theme::CABLE_CYAN
                    },
                    self.note_leds[n],
                ),
            );
        }
        p.add(Shape::mesh(keys));
        if area.top() - r.top() >= 32.0 {
            let held = self.held_note_list();
            let title = if held.is_empty() {
                "Note monitor".into()
            } else {
                held.iter().map(|&n| note_name(n)).collect::<Vec<_>>().join("  ")
            };
            let room = r.bottom() - area.bottom() - 24.0;
            if room >= 46.0 && held.len() > 1 {
                if let Some(chord) = crate::keyboard::detect_chord(&held) {
                    let panel = Rect::from_min_size(Pos2::new(r.left(), area.bottom() + 24.0), Vec2::new(r.width(), room));
                    self.panel_label(p, panel, &chord, 32.0, theme::CABLE_CYAN);
                }
            }
            self.panel_label(
                p,
                Rect::from_min_size(r.min, Vec2::new(r.width(), 24.0)),
                &title,
                20.0,
                theme::CREAM,
            );
        }
    }

    pub(super) fn output_monitor_ui(&self, ui: &mut egui::Ui) {
        ui.add_space(16.0);
        theme::section_label(ui, "Stereo peak");
        let (r, _) = ui.allocate_exact_size(Vec2::new(144.0, 94.0), egui::Sense::hover());
        let p = ui.painter();
        for (i, label) in ["L", "R"].iter().enumerate() {
            let at = r.min + Vec2::new(0.0, 46.0 * i as f32);
            let peak = self.stereo.level[i];
            p.text(at, egui::Align2::LEFT_TOP, *label, theme::medium_font(13.0), theme::CREAM);
            p.text(
                at + Vec2::new(r.width(), 0.0),
                egui::Align2::RIGHT_TOP,
                db_readout(peak),
                theme::medium_font(13.0),
                theme::CREAM_META,
            );
            let start = at + Vec2::new(0.0, 21.0);
            let bar = Rect::from_min_size(start, Vec2::new(r.width(), 10.0));
            p.rect_filled(bar, 2.0, theme::METER_TRACK);
            if peak > 0.001 {
                p.rect_filled(
                    Rect::from_min_size(start, Vec2::new(bar.width() * meter_db_pos(peak), bar.height())),
                    2.0,
                    theme::LIVE_TEAL,
                );
            }
            if self.stereo.hold[i] > 0.001 {
                let x = bar.left() + bar.width() * meter_db_pos(self.stereo.hold[i]);
                p.vline(x, bar.y_range(), Stroke::new(2.0, theme::CREAM));
            }
        }
        theme::section_label(ui, "Limiter");
        let gr = self.stereo.reduction.abs();
        ui.label(
            egui::RichText::new(format!("{gr:.1} dB reduction"))
                .size(13.0)
                .color(if gr > 0.1 { theme::CABLE_AMBER } else { theme::CREAM_META }),
        );
    }

    fn stereo_panel(&self, p: &egui::Painter, r: Rect, signal: &Signal) {
        let history = r.height() > 170.0;
        let header = if r.height() > 105.0 { 26.0 } else { 0.0 };
        if header > 0.0 {
            let line = Rect::from_min_size(r.min, Vec2::new(r.width(), 16.0));
            let suffix = if r.width() < 160.0 { "" } else { " reduction" };
            self.panel_label(
                p,
                line,
                &format!("Limiter    {:.1} dB{suffix}", self.stereo.reduction.abs()),
                12.0,
                theme::CREAM_META,
            );
        }
        let h = if history { r.height() * 0.38 } else { 0.0 };
        if history {
            self.history(
                p,
                Rect::from_min_size(r.min + Vec2::new(0.0, header), Vec2::new(r.width(), h - 10.0)),
                signal,
                theme::LIVE_TEAL,
            );
        }
        let row = (r.height() - h - header) / 2.0;
        if row >= 52.0 && r.width() > 185.0 {
            for db in [-48, -36, -24, -12, 0] {
                let x = r.right() + db as f32 * (r.width() - 20.0) / 60.0;
                self.face_text(
                    p,
                    Pos2::new(x, r.top() + header + h + row),
                    &db.to_string(),
                    theme::medium_font(10.0),
                    theme::CREAM_MID,
                );
            }
        }
        let bars = (((r.width() - 22.0) / 6.0) as usize).clamp(10, 48);
        let mut mesh = egui::Mesh::default();
        mesh.reserve_vertices(bars * 8);
        mesh.reserve_triangles(bars * 4);
        for (i, label) in ["L", "R"].into_iter().enumerate() {
            let y = r.top() + h + header + (i as f32 + 0.5) * row;
            self.face_text(
                p,
                Pos2::new(r.left() + 5.0, y),
                label,
                theme::medium_font(12.0),
                theme::CREAM_META,
            );
            let pitch = (r.width() - 20.0) / bars as f32;
            let n = lit_segments(meter_db_pos(self.stereo.level[i]), bars);
            let hold = lit_segments(meter_db_pos(self.stereo.hold[i]), bars);
            for j in 0..bars {
                let c = Pos2::new(r.left() + 20.0 + pitch * (j as f32 + 0.5), y);
                let rect = Rect::from_center_size(c, Vec2::new(pitch - 1.5, (row * 0.55).min(28.0)));
                let col = if j < n {
                    theme::meter_color(j as f32 / (bars - 1) as f32)
                } else if j + 1 == hold {
                    theme::CREAM
                } else {
                    theme::METER_TRACK
                };
                mesh.add_colored_rect(self.xf.rect(rect), col);
            }
        }
        p.add(Shape::mesh(mesh));
    }
}

impl DemoApp {
    /// Keep a link's destination visible above the socket, even where
    /// several cables share a plug. Narrow faces keep the hover tooltip.
    pub(super) fn jack_route_rect(&self, unit: usize, jack: usize) -> Option<Rect> {
        let r = self.unit_rects[unit];
        if r.height() < 182.0 {
            return None;
        }
        let c = self.jack_pos(unit, jack);
        let mut half = (c.x - r.left() - 20.0).min(r.right() - c.x - 10.0).min(76.0);
        for (i, _) in self.units[unit].jacks.iter().enumerate() {
            if i != jack {
                half = half.min((c.x - self.jack_pos(unit, i).x).abs() * 0.5 - 2.0);
            }
        }
        (half >= 27.0).then(|| Rect::from_center_size((c - Vec2::new(0.0, 39.0)).to_pos2(), Vec2::new(half * 2.0, 24.0)))
    }

    pub(super) fn draw_jack_route(&self, p: &egui::Painter, unit: usize, jack: usize, hl: &[bool; MAX_CABLES], focus: bool) {
        let Some(r) = self.jack_route_rect(unit, jack) else {
            return;
        };
        let screen = self.xf.rect(r);
        if !p.clip_rect().intersects(screen) {
            return;
        }
        let u = &self.units[unit];
        let j = &u.jacks[jack];
        let output = j.dir == Dir::Out;
        let mut peer = None;
        let mut count = 0;
        let mut active = false;
        let mut level = 0.0_f32;
        for (c, &traced) in self.cables.iter().zip(hl) {
            if c.dying >= 0.0 {
                continue;
            }
            let other = if output && c.src == unit && c.src_port == j.port {
                c.dst
            } else if !output && c.dst == unit && c.dst_port == j.port {
                c.src
            } else {
                continue;
            };
            if peer.is_none() || (traced && !active) {
                peer = Some(other);
            }
            active |= traced;
            count += 1;
            level = level.max(if c.kind == PortKind::Midi {
                if c.pulses.iter().any(|p| p.active) {
                    1.0
                } else {
                    0.0
                }
            } else {
                c.level
            });
        }
        let Some(other) = peer.and_then(|i| self.units.get(i)) else {
            return;
        };
        let name = sentence_case(&other.name);
        let mut caption = if output {
            format!("→ {name}")
        } else {
            format!("← {name}")
        };
        if count > 1 {
            caption.push_str(&format!(" +{}", count - 1));
        }
        let tint = if focus && !active {
            theme::CREAM_DIM
        } else if u.kind(j.dir, j.port) == PortKind::Midi {
            theme::CABLE_CYAN
        } else {
            theme::CABLE_SAND
        };
        let text = fit_galley(p, &caption, theme::medium_font, &[12.0, 11.0], r.width() - 4.0, tint);
        let w = (text.size().x + 8.0).min(r.width());
        let plate = Rect::from_center_size(r.center(), Vec2::new(w, 24.0));
        p.rect_filled(self.xf.rect(plate), 0.0, theme::UNIT_FACE);
        let mut tp = p.clone();
        tp.set_opacity(self.text_alpha);
        tp.galley(
            self.xf.p(r.center().to_vec2() - text.size() * 0.5 - Vec2::new(0.0, 2.0)),
            text,
            tint,
        );
        let track = Rect::from_min_size(plate.left_bottom() + Vec2::new(4.0, -3.0), Vec2::new(w - 8.0, 2.0));
        p.rect_filled(self.xf.rect(track), 0.0, alpha(tint, 0.28));
        if level > 0.01 {
            p.rect_filled(
                self.xf
                    .rect(Rect::from_min_size(track.min, Vec2::new(track.width() * level.min(1.0), 2.0))),
                0.0,
                tint,
            );
        }
    }

    fn response_panel(&self, p: &egui::Painter, i: usize, r: Rect) -> (String, Color32) {
        use crate::dsp::Processor;
        let u = &self.units[i];
        let UnitKind::Dsp(kind) = &u.node_kind else { unreachable!() };
        let sr = self.sample_rate.max(8000.0);
        let configure = |processor: &mut dyn Processor, count| {
            for id in 0..count {
                let Some(native) = crate::engine::dsp_native_param(kind, id) else {
                    continue;
                };
                if let Some(value) = u
                    .knobs
                    .iter()
                    .find(|k| k.param == Some(id))
                    .map(|k| k.value)
                    .or_else(|| self.node_params.get(&(u.node_id, id)).copied())
                {
                    processor.set_param(native, value);
                }
            }
        };
        let max_hz = (sr as f32 * 0.49).min(20000.0);
        let freq = |x: f32| 20.0 * (max_hz / 20.0).powf(x);
        let screen = self.xf.rect(r);
        p.hline(screen.x_range(), screen.center().y, Stroke::new(1.0, theme::KNOB_RIM));
        let at = |x: f32, y: f32| {
            self.xf.p(Vec2::new(
                r.left() + x * r.width(),
                r.center().y - r.height() * 0.5 * y.clamp(-1.0, 1.0),
            ))
        };
        let curve = |y: &dyn Fn(f32) -> f32, ink| {
            let points = (0..=72)
                .map(|k| {
                    let x = k as f32 / 72.0;
                    at(x, y(x))
                })
                .collect();
            p.add(Shape::line(points, Stroke::new(1.8, ink)));
        };
        if !matches!(kind, DspKind::Saturation) {
            for hz in [100.0_f32, 1000.0, 10000.0] {
                let x = (hz / 20.0).ln() / (max_hz / 20.0).ln();
                if x < 1.0 {
                    p.vline(at(x, 0.0).x, screen.y_range(), Stroke::new(1.0, theme::KNOB_RIM));
                }
            }
        }
        match kind {
            DspKind::Eq3 => {
                let mut eq = crate::dsp::Eq3::new(sr);
                configure(&mut eq, 7);
                let y = |x| eq.response_db(freq(x)) / 20.0;
                curve(&y, theme::CABLE_AMBER);
                for x in [0.15, 0.85] {
                    p.circle_filled(at(x, y(x)), 4.0, theme::CREAM);
                }
                ("Low / High".into(), theme::CREAM_META)
            }
            DspKind::Filter => {
                let mut filter = crate::dsp::Filter::new(sr);
                configure(&mut filter, 3);
                let y = |x| filter.response_db(freq(x)) / 30.0;
                curve(&y, theme::CABLE_CYAN);
                let hz = filter.cutoff_hz();
                let x = ((hz / 20.0).ln() / (max_hz / 20.0).ln()).clamp(0.0, 1.0);
                p.circle_filled(at(x, y(x)), 4.0, theme::CREAM);
                (format!("{hz:.0} Hz"), theme::CABLE_CYAN)
            }
            DspKind::Saturation => {
                let mut sat = crate::dsp::Saturation::new(sr);
                configure(&mut sat, 3);
                p.line_segment([screen.left_bottom(), screen.right_top()], Stroke::new(1.0, theme::KNOB_RIM));
                curve(&|x| sat.transfer(x * 2.0 - 1.0), theme::CABLE_ROSE);
                (format!("{:.1}×", 40.0_f32.powf(knob_val(u, 0, 0.4))), theme::CABLE_ROSE)
            }
            _ => unreachable!(),
        }
    }

    pub(super) fn curve_control(&self, i: usize, at: Pos2) -> Option<usize> {
        let u = &self.units[i];
        if !matches!(
            u.node_kind,
            UnitKind::Dsp(DspKind::Eq3 | DspKind::Filter | DspKind::Saturation)
        ) {
            return None;
        }
        let panel = self.panel_rect(i).or_else(|| self.compact_display(i))?;
        if !panel.contains(at) {
            return None;
        }
        let param = u32::from(matches!(u.node_kind, UnitKind::Dsp(DspKind::Eq3)) && at.x >= panel.center().x);
        u.knobs.iter().position(|k| k.param == Some(param) && !k.hidden)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::{name_bytes, Graph, NodeKind};

    #[test]
    fn history_keeps_short_peaks_and_scrolls_to_silence() {
        let mut s = Signal::default();
        s.advance(STEP * 0.4, 0.8);
        s.advance(STEP * 0.7, 0.0);
        assert_eq!(s.samples[BINS - 1], 0.8);
        for _ in 0..BINS {
            s.advance(STEP, 0.0);
        }
        assert_eq!(s.samples, [0.0; BINS]);
    }

    #[test]
    fn curve_uses_the_same_controls_as_the_two_shelf_knobs() {
        let mut g = Graph::default();
        g.reserve(4, 4);
        let id = g.add_node(NodeKind::Dsp(DspKind::Eq3), name_bytes("EQ"));
        let mut app = DemoApp::new_with_sink(None);
        app.build_rack(&g, &[]);
        let i = app.units.iter().position(|u| u.node_id == id).unwrap();
        app.unit_rects[i] = Rect::from_min_size(Pos2::ZERO, Vec2::new(350.0, 320.0));
        let panel = app.panel_rect(i).unwrap();
        for (x, param) in [(0.15, 0), (0.85, 1)] {
            let at = panel.left_center() + Vec2::new(panel.width() * x, 0.0);
            let k = app.curve_control(i, at).unwrap();
            assert_eq!(app.units[i].knobs[k].param, Some(param));
        }
        assert_eq!(app.curve_control(i, Pos2::ZERO), None);
        app.unit_rects[i].set_height(154.0);
        assert!(app.panel_rect(i).is_none());
        let compact = app.compact_display(i).unwrap();
        assert_eq!(app.curve_control(i, compact.left_center()), Some(0));
        assert_eq!(app.curve_control(i, compact.right_center()), Some(1));
    }
}
