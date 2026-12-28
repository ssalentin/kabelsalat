use super::*;
use crate::control::MAX_RIGS;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Plan {
    enabled: bool,
    song: Option<usize>,
    groups: [u8; MAX_RIGS],
    leads: u32,
}

impl Plan {
    pub(super) fn command(self) -> Command {
        Command::SetAutoBalance {
            enabled: self.enabled,
            groups: self.groups,
            leads: self.leads,
        }
    }
}

impl DemoApp {
    pub(super) fn balance_on(&self) -> bool {
        !self
            .setlist
            .current()
            .map_or(self.free_manual_balance, |(s, _, _)| s.manual_balance)
    }
    pub(super) fn toggle_balance(&mut self) {
        let manual = self.balance_on();
        if let Some(pos) = self.setlist.active {
            if let Some(song) = self.setlist.songs.get_mut(pos.song) {
                song.manual_balance = manual;
            }
        } else {
            self.free_manual_balance = manual;
        }
        self.publish_show();
    }

    pub(super) fn balance_plan(&self) -> Plan {
        let mut plan = Plan {
            enabled: self.show_mode.is_some() && self.balance_on(),
            song: self.setlist.active.map(|p| p.song),
            groups: std::array::from_fn(|r| r as u8),
            leads: 0,
        };
        if !plan.enabled {
            return plan;
        }
        // Racks sharing one physical input form a layer. Distinct unbound
        // racks remain independent. A rack's internal layers already sum.
        let inputs = self.sound_inputs();
        for (r, device) in inputs.iter().take(MAX_RIGS).enumerate() {
            if device.is_some() {
                plan.groups[r] = inputs[..=r].iter().position(|d| d == device).unwrap_or(r) as u8;
            }
            if self.rig_zones.get(r).is_none_or(|z| z.live)
                && self
                    .rig_name(r)
                    .split(|c: char| !c.is_alphanumeric())
                    .any(|s| s.eq_ignore_ascii_case("lead") || s.eq_ignore_ascii_case("solo"))
            {
                plan.leads |= 1 << r;
            }
        }
        plan
    }
    pub(super) fn balance_db(&self, rig: usize) -> f32 {
        self.edge_levels.as_ref().map_or(0.0, |m| m.trim_db(rig))
    }
    pub(super) fn balance_label(&self, rig: usize, name: String) -> String {
        let db = self.balance_db(rig);
        if db < -0.05 {
            format!("{name}  {db:.1} dB")
        } else {
            name
        }
    }
    pub(super) fn balance_button(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let enabled = self.balance_on();
        let db = self.balance_db(MAX_RIGS);
        let mut label = if enabled {
            "Auto Balance".to_owned()
        } else {
            "Manual".to_owned()
        };
        if db < -0.05 {
            label.push_str(&format!("  ♫ {db:.1} dB"));
        }
        let resp = ui.interact(rect, ui.scope_id().with("auto_balance"), egui::Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text("Auto Balance · temporary group and backing trims. Click to switch between automatic and manual levels for this song.");
        let (bg, fg) = if enabled {
            (theme::CHIP_ON, theme::DARK_PANEL)
        } else {
            (theme::HAIRLINE, theme::CREAM)
        };
        ui.painter().rect_filled(rect, 4.0, bg);
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            label,
            theme::medium_font(14.0),
            fg,
        );
        if resp.clicked() {
            self.toggle_balance();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No hardware ports, app socket, user config, audio exports or package writes.
    #[test]
    #[ignore = "requires a local Dreamline song and its instrument plugins"]
    fn dreamline_balance() -> anyhow::Result<()> {
        let path = std::path::PathBuf::from(std::env::var("KS_BALANCE_SONG")?);
        let session = crate::session::Session::load_song_file(&path)?;
        let ports: Vec<_> = session
            .hw_ports()
            .values()
            .map(|name| (name.as_str(), "24:0"))
            .collect();
        let data = crate::player::load_file(
            &path.join(session.setlist.songs[0].backing.as_ref().unwrap()),
        )?;
        for (comp, lead) in [
            ("Neo Soul Mk I", "Amber Lead"),
            ("Jazz Trio B3", "Round Fusion Lead"),
        ] {
            let mut r = TestRig::new()?;
            crate::ui::rig_switch_tests::list_midi_ports(&mut r.app, &ports);
            r.app.apply_session(&session)?;
            r.settle();
            let index = |label: &str| {
                session
                    .rig_names
                    .iter()
                    .position(|n| n.contains(label))
                    .unwrap()
            };
            let (c, l) = (index(comp), index(lead));
            for group in &mut r.app.setlist.songs[0].sound_variants {
                group.selected = if group.rigs.contains(&(c as u8)) {
                    c as u8
                } else {
                    l as u8
                };
            }
            r.app.select_setlist(0, 0).unwrap();
            r.app.set_show_mode(true);
            r.settle();
            let inputs = r.app.sound_inputs();
            let plan = r.app.balance_plan();
            eprintln!(
                "inputs={inputs:?} racks={c},{l} leads={:x} unrestored={}",
                plan.leads,
                r.app.unrestored_patches.len()
            );
            assert!(r.app.unrestored_patches.is_empty());
            assert_ne!(plan.leads & (1 << l), 0);
            let (mut tx, rx) = rtrb::RingBuffer::new(2);
            let (back, _retired) = rtrb::RingBuffer::new(2);
            r.engine.set_player_channels(rx, back);
            tx.push(crate::player::PlayerData {
                samples: data.samples.clone(),
                sample_rate: data.sample_rate,
                bpm: None,
                id: 0,
                autoplay: true,
            })
            .ok()
            .unwrap();
            let bus = r.app.bus.as_ref().unwrap().clone();
            let send = |cmd| assert!(bus.lock().unwrap().send(cmd));
            send(Command::SetPlayer { gain: 0.8 });
            let meters = r.engine.edge_levels_handle();
            let mut before = [0.0f64; 3];
            let mut after = before;
            let mut peak = 0.0f32;
            let mut count = 0;
            let mut min = [0.0f32; 3];
            // Repeated isolated test notes, no transcription of the recording.
            for block in 0..3000 {
                let t = block % 150;
                if t == 0 || t == 135 {
                    let velocity = [0.55, 0.8, 0.95, 0.7][block / 150 % 4];
                    for (rig, note) in [(c, 55), (c, 62), (c, 65), (l, 76)] {
                        let source = SourceId::Hardware(inputs[rig].unwrap());
                        send(if t == 0 {
                            Command::NoteOn {
                                note,
                                velocity,
                                source,
                                channel: 0,
                            }
                        } else {
                            Command::NoteOff {
                                note,
                                source,
                                channel: 0,
                            }
                        });
                    }
                }
                r.engine.render(&mut r.buf, 2);
                for s in &r.buf {
                    assert!(s.is_finite());
                    peak = peak.max(s.abs());
                }
                if block < 1500 {
                    continue;
                }
                for (i, rig) in [c, l, MAX_RIGS].into_iter().enumerate() {
                    let (dry, wet) = r.engine.balance_energy(rig);
                    let db = meters.trim_db(rig);
                    min[i] = min[i].min(db);
                    before[i] += dry;
                    after[i] += wet;
                }
                count += r.buf.len() / 2;
            }
            let db = |e: f64| 10.0 * (e / count as f64).log10();
            eprintln!(
                "{comp} / {lead} / backing: before {:?} after {:?} min trims {min:?}, peak {peak}",
                before.map(db),
                after.map(db)
            );
            assert!(before.iter().all(|e| *e > 1e-6) && peak <= 1.001);
            assert!(min.iter().any(|d| *d < -0.1));
            let gap = db(after[1]) - db(after[0]);
            assert!((1.0..6.0).contains(&gap), "lead/comp gap {gap} dB");
            assert!(db(after[0]) >= db(after[2]) - 1.0, "backing masks comping");
        }
        Ok(())
    }
}
