//! Rehearsal settings stay with the current decode. Chords are transposed
//! for display only, after validating against the original printed tags.
use super::*;
use crate::player::Practice;

impl DemoApp {
    pub(in crate::ui) fn set_practice(&mut self, file: u64, setting: Practice) -> Result<u64, String> {
        if !self.player.loaded
            || self.player.file != file
            || file == 0
            || self.player_request.as_ref().is_some_and(|(id, _)| *id != file)
        {
            return Err("Choose the current backing track first.".into());
        }
        if self.player.sync {
            return Err("Turn off tempo sync before practising at a different speed or key.".into());
        }
        let ctrl = self.player_ctrl.as_ref().ok_or("File player unavailable.")?;
        let revision = ctrl.rehearse(file, setting)?;
        self.practice_pending = Some((file, revision, setting));
        Ok(revision)
    }

    pub(in crate::ui) fn practice_settings(&self) -> Practice {
        self.practice_pending
            .filter(|(file, rev, _)| self.player.file == *file && self.player.practice_revision < *rev)
            .map_or(self.player.practice, |(_, _, setting)| setting)
    }

    pub(super) fn open_practice(&mut self) {
        if self.player.loaded && self.player.file != 0 {
            let settings = self.practice_settings();
            if let Some(show) = &mut self.show_mode {
                show.cancel_pick();
                show.practice = Some((self.player.file, settings));
            }
        }
    }

    pub(super) fn practice_dialog(&mut self, ctx: &egui::Context) {
        let Some((file, mut settings)) = self.show_mode.as_ref().and_then(|show| show.practice) else { return };
        if !self.player.loaded || self.player.file != file {
            self.show_mode.as_mut().unwrap().practice = None;
            return;
        }
        let mut apply = false;
        let mut cancel = false;
        ctx.input_mut(|i| {
            let key = |i: &mut egui::InputState, key| i.consume_key(Modifiers::NONE, key);
            let steps = i16::from(key(i, Key::ArrowRight)) - i16::from(key(i, Key::ArrowLeft));
            let shift = i8::from(key(i, Key::ArrowUp)) - i8::from(key(i, Key::ArrowDown));
            settings.speed_percent = settings.speed_percent.saturating_add_signed(5 * steps).clamp(50, 150);
            settings.semitones = (settings.semitones + shift).clamp(-12, 12);
            if key(i, Key::Home) {
                settings = Practice::default();
            }
            apply = key(i, Key::Enter);
        });
        let modal = egui::Modal::new(egui::Id::unique("practice_dialog")).show(ctx, |ui| {
            ui.set_width((ui.ctx().content_rect().width() - 48.0).clamp(220.0, 360.0));
            ui.label(egui::RichText::new("Practice").font(theme::medium_font(21.0)).color(theme::INK));
            ui.add_space(6.0);
            ui.label("Change this backing and its chart until you load another track.");
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                ui.label("Speed");
                ui.add(egui::Slider::new(&mut settings.speed_percent, Practice::SPEED).suffix("%"));
            });
            ui.horizontal(|ui| {
                ui.label("Key");
                ui.add(egui::Slider::new(&mut settings.semitones, Practice::KEY).suffix(" st"));
            });
            ui.add_space(8.0);
            ui.label(egui::RichText::new("← →  Speed      ↑ ↓  Key      Home  Reset").color(theme::INK_2));
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                apply |= theme::primary_button(ui, "Apply").clicked();
                if theme::chip_button(ui, "Original", false).clicked() {
                    settings = Practice::default();
                    apply = true;
                }
                cancel = theme::chip_button(ui, "Cancel", false).clicked();
            });
        });
        self.show_mode.as_mut().unwrap().practice =
            (!apply && !cancel && !modal.should_close()).then_some((file, settings));
        if apply {
            if let Err(message) = self.set_practice(file, settings) {
                self.show_error(message);
            }
        }
    }

    pub(super) fn practice_pending(&mut self) -> bool {
        let Some((file, revision, _)) = self.practice_pending else { return false };
        if file != self.player.file || revision <= self.player.practice_revision {
            self.practice_pending = None;
        } else if self.player_ctrl.as_ref().is_some_and(|c| c.rehearsal_failed(revision)) {
            self.practice_pending = None;
            self.show_error("Could not prepare practice audio. The current track is unchanged.".into());
        }
        self.practice_pending.is_some()
    }
}

/// Transpose standard chord symbols, including slash basses. Preserve quality,
/// extensions and the spelling of all other chart annotations.
pub(super) fn chord(label: &str, shift: i8) -> String {
    if shift.rem_euclid(12) == 0 {
        return label.into();
    }
    fn root(s: &str) -> Option<(i8, &str)> {
        let n = match s.as_bytes().first()? {
            b'C' => 0,
            b'D' => 2,
            b'E' => 4,
            b'F' => 5,
            b'G' => 7,
            b'A' => 9,
            b'B' => 11,
            _ => return None,
        };
        let suffix = &s[1..];
        if let Some(rest) = suffix.strip_prefix(['b', '♭']) {
            Some((n - 1, rest))
        } else if let Some(rest) = suffix.strip_prefix(['#', '♯']) {
            Some((n + 1, rest))
        } else {
            Some((n, suffix))
        }
    }
    let Some((pitch, suffix)) = root(label) else { return label.into() };
    let flats = label.contains(['b', '♭']) || (shift < 0 && !label.contains(['#', '♯']));
    let scale = if flats {
        ["C", "Db", "D", "Eb", "E", "F", "Gb", "G", "Ab", "A", "Bb", "B"]
    } else {
        ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"]
    };
    let name = |key: i8| scale[(key + shift).rem_euclid(12) as usize];
    let (quality, bass) = suffix
        .rsplit_once('/')
        .and_then(|(q, b)| {
            let (key, tail) = root(b)?;
            tail.is_empty().then_some((q, Some(name(key))))
        })
        .unwrap_or((suffix, None));
    // A word like "Bridge" is not a B chord.
    let mut rest = quality;
    while !rest.is_empty() {
        if let Some(tail) = ["maj", "Maj", "min", "dim", "aug", "sus", "add", "alt", "omit", "no", "m", "M"]
            .iter()
            .find_map(|token| rest.strip_prefix(token))
        {
            rest = tail;
        } else {
            let c = rest.chars().next().unwrap();
            if !c.is_ascii_digit() && !"+-#b♯♭°øΔ(),/".contains(c) {
                return label.into();
            }
            rest = &rest[c.len_utf8()..];
        }
    }
    let mut out = format!("{}{quality}", name(pitch));
    if let Some(bass) = bass {
        out.push('/');
        out.push_str(bass);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn transpose_roots_and_basses_but_leave_cues_alone() {
        for (a, b) in [
            ("Am7", "Bm7"),
            ("D/F#", "E/G#"),
            ("F6/9", "G6/9"),
            ("Bbmaj7/D", "Cmaj7/E"),
            ("Bridge", "Bridge"),
            ("N.C.", "N.C."),
            ("Rest", "Rest"),
        ] {
            assert_eq!(chord(a, 2), b);
        }
        assert_eq!(chord("Dm", -1), "Dbm");
    }
}
