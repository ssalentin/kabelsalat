//! File transport, independent of the master clock and of the active part.
//! Times on the bus refer to the original recording, including in varispeed.
use super::{player_start_now, read_frame, GraphEngine, PlayerFile};
use crate::control::PlayerAction;

/// Store the requested cue times for the UI, but address only source frames
/// inside [A,B) when interpolating. Fractional progress survives every wrap.
#[derive(Clone, Copy)]
pub(super) struct Section {
    pub(super) seconds: (f64, f64),
    // Keep the period fractional. A millisecond at 44.1 kHz is 44.1
    // frames. Rounding both anchors to samples would drift each pass.
    from: f64,
    length: f64,
    first: usize,
    after: usize,
    ramp: f64,
}

impl Section {
    pub(super) fn new(file: &PlayerFile, start: f64, end: f64) -> Option<Self> {
        if !crate::player::loop_fits(start, end, file.duration, file.file_sr) {
            return None;
        }
        // The first sample at or after a cue belongs to the new chord.
        // Tolerate a sub-microframe of binary roundoff at integer boundaries.
        let frame = |s: f64| (s * file.file_sr - 1e-7).ceil() as usize;
        let first = frame(start);
        let after = frame(end).min(file.frames);
        let length = (end - start) * file.file_sr;
        if after <= first {
            return None;
        }
        Some(Self {
            seconds: (start, end),
            from: start * file.file_sr,
            length,
            first,
            after,
            ramp: (file.file_sr * 0.001).min(length / 4.0),
        })
    }

    pub(super) fn start(self) -> f64 {
        self.seconds.0
    }

    pub(super) fn wrap(self, frame: f64) -> f64 {
        let offset = frame - self.from;
        if (0.0..self.length - 1e-7).contains(&offset) {
            return frame;
        }
        let relative = offset.rem_euclid(self.length);
        self.from
            + if self.length - relative <= 1e-7 {
                0.0
            } else {
                relative
            }
    }

    pub(super) fn read(self, samples: &[f32], frame: f64) -> [f32; 2] {
        let data = &samples[2 * self.first..2 * self.after];
        let mut out = read_frame(
            data,
            self.after - self.first,
            frame - self.first as f64,
            false,
        );
        // A live selection may cut through a loud note. Ease only the last
        // millisecond into A, keeping its attack and the exact loop length.
        let remaining = self.length - (frame - self.from);
        if remaining < self.ramp {
            let t = (remaining / self.ramp) as f32;
            let mix = t * t * (3.0 - 2.0 * t);
            for ch in 0..2 {
                out[ch] = data[ch] + mix * (out[ch] - data[ch]);
            }
        }
        out
    }
}

impl PlayerFile {
    pub(super) fn reanchor(&mut self, bpm: f64, song_beats: f64) {
        self.anchor_file_beats = self.pos / self.file_sr * bpm / 60.0;
        self.anchor_song_beats = song_beats;
    }
}

impl GraphEngine {
    pub(super) fn player_transport(&mut self, file: u64, action: PlayerAction) {
        let Some(p) = self.player.as_mut().filter(|p| file != 0 && p.id == file) else {
            return;
        };
        let start = p.section.map_or(0.0, Section::start);
        match action {
            PlayerAction::Toggle => {
                let next = if p.enabled && !p.finished {
                    PlayerAction::Stop
                } else {
                    PlayerAction::Play
                };
                return self.player_transport(file, next);
            }
            PlayerAction::SetJumps { enabled } => p.jumps_enabled = enabled,
            PlayerAction::Pause => {
                if !p.enabled || p.finished {
                    return;
                }
                if !p.pending {
                    p.cue_seconds = Some(p.pos / p.file_sr);
                }
                p.paused = true;
                p.enabled = false;
                p.pending = false;
                p.seek_fade.settle();
            }
            PlayerAction::Play => {
                if p.enabled && !p.finished {
                    return;
                }
                if p.finished {
                    p.cue_seconds = Some(start);
                }
                // Resume immediately at the held sample. An initial start
                // still observes count-in and the existing bar quantization.
                if p.paused && p.cue_seconds.is_some() && !self.master_clock.is_counting_in() {
                    p.enabled = true;
                    player_start_now(p, self.player_cfg, self.transport.beats);
                } else {
                    self.set_player_enable(true);
                }
            }
            PlayerAction::Stop => {
                p.paused = false;
                p.enabled = false;
                p.pending = false;
                p.finished = false;
                p.cue_seconds = Some(start);
                p.pos = start * p.file_sr;
                p.seek_fade.settle();
                self.follow_playback(true);
            }
            PlayerAction::Restart => {
                let running = p.enabled;
                self.seek_player(file, start);
                if !running {
                    self.set_player_enable(true);
                }
            }
            PlayerAction::SetLoop { start, end } => {
                let Some(section) = Section::new(p, start, end) else {
                    return;
                };
                self.seek_player_into(file, start, Some(section));
            }
            PlayerAction::ClearLoop => {
                if p.section.take().is_none() {
                    return;
                }
                p.reanchor(self.player_cfg.ref_bpm(p.duration), self.transport.beats);
            }
        }
        self.player_dirty = true;
    }
}
