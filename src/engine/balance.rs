//! Show-only, attenuation-only balance. Analyse before our trim so the gain
//! cannot feed back into its own detector. No block-sized storage or locks.
use super::MAX_RIGS;
use std::sync::atomic::{AtomicU32, Ordering};

pub(super) const BACKING: usize = MAX_RIGS;
const N: usize = MAX_RIGS + 1;
const FLOOR: f32 = -48.0;
const REFERENCE_FLOOR: f32 = -40.0;
const WARMUP: f32 = 0.55;
const MAX_LIVE_CUT: f32 = 2.0;
const MAX_BACKING_CUT: f32 = 1.5;

#[derive(Clone, Copy, Default)]
struct Detector {
    low: [f32; 2],
    mid: [f32; 2],
}
impl Detector {
    // First-order bass rejection and a broad presence shelf. This is a
    // relative loudness proxy, not a calibrated integrated LUFS meter.
    fn power(&mut self, pcm: &[f32], bass: f32, presence: f32) -> f64 {
        let mut sum = 0.0;
        for pair in pcm.chunks_exact(2) {
            for (i, &sample) in pair.iter().enumerate() {
                let x = if sample.is_finite() {
                    sample.clamp(-16.0, 16.0)
                } else {
                    0.0
                };
                self.low[i] += bass * (x - self.low[i]);
                let hp = x - self.low[i];
                self.mid[i] += presence * (hp - self.mid[i]);
                let y = hp + 0.55 * (hp - self.mid[i]);
                sum += (y * y) as f64;
            }
        }
        sum * 0.5
    }
}

#[derive(Clone, Copy, Default)]
struct Reference {
    energy: f64,
    level: f32,
    age: f32,
    quiet: f32,
    gap: f32,
    target: f32,
}

impl Reference {
    fn observe(&mut self, frames: usize, dt: f32) -> bool {
        let db = 10.0
            * ((std::mem::take(&mut self.energy) / frames as f64) as f32)
                .max(1e-12)
                .log10();
        if db < FLOOR || (self.age > 0.0 && db < self.level - 15.0) {
            self.quiet += dt;
            if self.quiet > 1.6 {
                *self = Self::default();
            }
            return false;
        }
        self.quiet = 0.0;
        if self.age == 0.0 {
            self.level = db;
        }
        // Track the body of phrases. A softer attack or breath must not
        // immediately pull the rest of the band down.
        let tau = if db > self.level { 0.8 } else { 9.0 };
        self.level += (db - self.level) * (dt / tau).min(1.0);
        self.age += dt;
        self.age >= WARMUP
    }
}

pub(super) struct Balance {
    #[cfg(test)]
    pub(super) measured: [(f64, f64); N],
    #[cfg(test)]
    after: [Detector; N],
    enabled: bool,
    groups: [u8; MAX_RIGS],
    lead_groups: [bool; N],
    detectors: [Detector; N],
    refs: [Reference; N],
    db: [f32; N],
    gain: [f32; N],
    frames: usize,
    rate: f32,
    bass: f32,
    presence: f32,
    bypass: bool,
}
impl Balance {
    pub fn new(rate: f32) -> Self {
        let coeff = |hz: f32| 1.0 - (-std::f32::consts::TAU * hz / rate).exp();
        Self {
            #[cfg(test)]
            measured: [(0.0, 0.0); N],
            #[cfg(test)]
            after: [Detector::default(); N],
            enabled: false,
            groups: std::array::from_fn(|r| r as u8),
            lead_groups: [false; N],
            detectors: [Detector::default(); N],
            refs: [Reference::default(); N],
            db: [0.0; N],
            gain: [1.0; N],
            frames: 0,
            rate,
            bass: coeff(80.0),
            presence: coeff(1600.0),
            bypass: false,
        }
    }
    pub fn configure(&mut self, enabled: bool, groups: [u8; MAX_RIGS], leads: u32) {
        self.groups = groups.map(|g| g.min((MAX_RIGS - 1) as u8));
        self.enabled = enabled;
        // Protect the whole input, even when the named layer isn't the
        // first rack on that keyboard.
        self.lead_groups.fill(false);
        for (r, &group) in self.groups.iter().enumerate() {
            if leads & (1 << r) != 0 {
                self.lead_groups[group as usize] = true;
            }
        }
        self.reset();
    }
    pub fn reset(&mut self) {
        self.refs.fill(Reference::default());
        self.detectors.fill(Detector::default());
        #[cfg(test)]
        self.after.fill(Detector::default());
        self.frames = 0;
    }
    fn group(&self, r: usize) -> usize {
        if r == BACKING {
            BACKING
        } else {
            self.groups[r] as usize
        }
    }
    pub fn begin(&mut self, solo: bool) {
        #[cfg(test)]
        self.measured.fill((0.0, 0.0));
        if self.bypass != solo {
            self.reset();
            self.bypass = solo;
        }
    }
    pub fn measure(&mut self, r: usize, pcm: &[f32], held: bool, gain: f32) {
        if !self.enabled || self.bypass || !held {
            return;
        }
        let g = self.group(r);
        let power = self.detectors[r].power(pcm, self.bass, self.presence) * (gain * gain) as f64;
        self.refs[g].energy += power;
        #[cfg(test)]
        {
            self.measured[r].0 += power;
        }
    }
    #[cfg(test)]
    pub fn measure_output(&mut self, r: usize, pcm: &[f32]) {
        if self.measured[r].0 > 0.0 {
            self.measured[r].1 += self.after[r].power(pcm, self.bass, self.presence);
        }
    }

    /// Gain at a zero-based frame within this block. Interpolate from the
    /// same start each time so repeated float additions can't overshoot unity.
    pub fn ramp(&self, r: usize, frames: usize) -> impl Fn(usize) -> f32 {
        let start = self.gain[r];
        let end = if self.db[r] == 0.0 {
            1.0
        } else {
            10f32.powf(self.db[r] / 20.0)
        };
        let step = (end - start) / frames.max(1) as f32;
        move |i| start + step * (i + 1) as f32
    }
    pub fn apply(&self, r: usize, pcm: &mut [f32], frames: usize) {
        if self.gain[r] == 1.0 && self.db[r] == 0.0 {
            return;
        }
        let gain_at = self.ramp(r, frames);
        for (i, pair) in pcm.chunks_exact_mut(2).enumerate() {
            let gain = gain_at(i);
            pair[0] *= gain;
            pair[1] *= gain;
        }
    }
    pub fn finish(&mut self, frames: usize, meters: &[AtomicU32; N]) {
        let active = self.enabled && !self.bypass;
        if active {
            self.frames += frames;
            let dt = self.frames as f32 / self.rate;
            if dt >= 0.1 {
                self.update(dt);
                self.frames = 0;
            }
        }
        for r in 0..N {
            let reference = &self.refs[self.group(r)];
            let target = reference.target;
            if self.db[r] == 0.0 && target == 0.0 && self.gain[r] == 1.0 {
                continue;
            }
            self.gain[r] = 10f32.powf(self.db[r] / 20.0);
            // A new song or lead assignment must shed the previous trim
            // during warmup, just like switching to manual or solo.
            let slew = if !active || reference.age < WARMUP {
                12.0
            } else if target < self.db[r] {
                1.0
            } else {
                2.0
            };
            let max = slew * frames as f32 / self.rate;
            self.db[r] += (target - self.db[r]).clamp(-max, max);
            meters[r].store(self.db[r].to_bits(), Ordering::Relaxed);
        }
    }
    fn update(&mut self, dt: f32) {
        let has_lead = self.lead_groups.contains(&true);
        let mut live = [0.0; MAX_RIGS];
        let mut count = 0;
        let mut ready = [false; N];
        for (i, m) in self.refs.iter_mut().enumerate() {
            ready[i] = m.observe(self.frames, dt);
            // Playback can receive a trim but never sets anyone's level.
            // Don't use a barely audible phrase as a mix reference.
            if ready[i]
                && i != BACKING
                && m.level >= REFERENCE_FLOOR
                && (!has_lead || self.lead_groups[i])
            {
                live[count] = m.level;
                count += 1;
            }
        }
        let live = &mut live[..count];
        let threshold = if live.is_empty() {
            None
        } else if has_lead {
            // Leave up to 2 dB of space around the strongest playing lead.
            Some(live.iter().copied().fold(f32::NEG_INFINITY, f32::max) - 2.0)
        } else {
            // With no named lead, only tame clear outliers. The upper median
            // keeps a quiet part from setting the mix, even in a duo.
            live.sort_unstable_by(f32::total_cmp);
            Some(live[count / 2] + 3.0)
        };
        for (i, m) in self.refs.iter_mut().enumerate() {
            if let Some(db) = threshold.filter(|_| ready[i] && !self.lead_groups[i]) {
                let limit = if i == BACKING {
                    MAX_BACKING_CUT
                } else {
                    MAX_LIVE_CUT
                };
                m.target = -((m.level - db) * 0.5).clamp(0.0, limit);
                m.gap = 0.0;
            } else {
                // Bridge a short breath at the *current* gain. Never keep
                // deepening an unfinished cut once the overlap has ended.
                m.gap += dt;
                m.target = if m.gap <= 0.25 {
                    m.target.max(self.db[i])
                } else {
                    0.0
                };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const FRAMES: usize = 480;
    fn run(b: &mut Balance, blocks: usize, levels: [f32; 4], held: bool) {
        let meters = std::array::from_fn(|_| AtomicU32::new(0));
        let tone: [f32; FRAMES] =
            std::array::from_fn(|i| (std::f32::consts::TAU * i as f32 / 48.0).sin());
        for _ in 0..blocks {
            let prev = b.db;
            for (r, level) in [0, 1, 2, BACKING].into_iter().zip(levels) {
                let mut pcm = [0.0; FRAMES * 2];
                for (i, pair) in pcm.chunks_exact_mut(2).enumerate() {
                    pair.fill(level * tone[i]);
                }
                b.measure(r, &pcm, held || r == BACKING, 1.0);
                b.apply(r, &mut pcm, FRAMES);
                assert!(pcm
                    .iter()
                    .all(|s| s.is_finite() && s.abs() <= level + 0.00001));
            }
            b.finish(FRAMES, &meters);
            for (r, old) in prev.iter().enumerate() {
                let limit = if r == BACKING { 1.5 } else { 2.0 };
                assert!(
                    (-limit..=0.0).contains(&b.db[r]),
                    "source {r}: {} dB",
                    b.db[r]
                );
                assert!((b.db[r] - old).abs() <= 0.121);
            }
        }
    }

    #[test]
    fn balance_full_rack_and_backing_allocate_nothing() {
        use crate::dsp::tests::rt_alloc;
        let mut b = Balance::new(48000.0);
        let meters = std::array::from_fn(|_| AtomicU32::new(0));
        let tone: [f32; FRAMES * 2] =
            std::array::from_fn(|i| if (i / 2) % 48 < 24 { 0.1 } else { -0.1 });
        let before = rt_alloc::count();
        for leads in [0, 1 << (MAX_RIGS - 1)] {
            b.configure(true, std::array::from_fn(|r| r as u8), leads);
            for _ in 0..100 {
                b.begin(false);
                for r in 0..N {
                    let mut pcm = tone;
                    b.measure(
                        r,
                        &pcm,
                        true,
                        if r == 0 || r == BACKING { 2.0 } else { 1.0 },
                    );
                    b.apply(r, &mut pcm, FRAMES);
                }
                b.finish(FRAMES, &meters);
            }
            assert!(b.db[0] < 0.0 && b.db[BACKING] < 0.0);
            assert_eq!(b.db[MAX_RIGS - 1], 0.0);
        }
        assert_eq!(rt_alloc::count(), before);
    }

    #[test]
    fn balance_ramps_reach_the_exact_gain_on_the_last_frame() {
        let mut b = Balance::new(96000.0);
        for (r, db) in [(0, -2.0), (BACKING, -1.5)] {
            for frames in [64, 257, 1024, 2048] {
                for (start, end) in [(db, 0.0), (0.0, db)] {
                    b.gain[r] = 10f32.powf(start / 20.0);
                    b.db[r] = end;
                    let mut pcm = vec![1.0; frames * 2];
                    b.apply(r, &mut pcm, frames);
                    assert_eq!(pcm[frames * 2 - 1], 10f32.powf(end / 20.0));
                    let range = 10f32.powf(db / 20.0)..=1.0;
                    assert!(pcm.iter().all(|s| range.contains(s)));
                }
            }
        }
    }

    #[test]
    fn balance_quiet_backing_and_comp_never_reduce_a_lead_or_its_layers() {
        let mut b = Balance::new(48000.0);
        let mut groups = std::array::from_fn(|r| r as u8);
        groups[2] = 0;
        // The lead is the second layer, not the group index.
        b.configure(true, groups, 1 << 2);
        run(&mut b, 800, [0.09, 0.06, 0.18, 0.025], true);
        assert_eq!(b.db, [0.0; N]);
        assert_eq!(b.gain, [1.0; N]);
    }

    #[test]
    fn balance_only_a_competing_source_moves() {
        let mut b = Balance::new(48000.0);
        b.configure(true, std::array::from_fn(|r| r as u8), 1 << 1);
        run(&mut b, 400, [0.10, 0.10, 0.015, 0.03], true);
        assert!((b.db[0] + 1.0).abs() < 0.01);
        assert_eq!(b.db[1..], [0.0; N - 1]);
        // Even a second marked lead played softly cannot pull down the mix.
        b.configure(true, std::array::from_fn(|r| r as u8), (1 << 1) | (1 << 2));
        run(&mut b, 400, [0.07, 0.15, 0.025, 0.06], true);
        assert_eq!(b.db, [0.0; N]);
    }

    #[test]
    fn balance_unmarked_inputs_ignore_a_quiet_outlier_but_tame_a_loud_one() {
        let mut b = Balance::new(48000.0);
        let groups = std::array::from_fn(|r| r as u8);
        b.configure(true, groups, 0);
        run(&mut b, 400, [0.20, 0.03, 0., 0.02], true);
        assert_eq!(b.db, [0.0; N]);
        b.configure(true, groups, 0);
        run(&mut b, 400, [0.12, 0.10, 0.02, 0.03], true);
        assert_eq!(b.db, [0.0; N]);
        b.configure(true, groups, 0);
        run(&mut b, 400, [0.22, 0.08, 0.09, 0.28], true);
        assert!(b.db[0] < -1.0 && b.db[BACKING] < -1.0);
        assert_eq!([b.db[1], b.db[2]], [0.0; 2]);
    }

    #[test]
    fn balance_lead_pause_stops_new_cuts_and_restores_the_band() {
        let mut b = Balance::new(48000.0);
        b.configure(true, std::array::from_fn(|r| r as u8), 1 << 1);
        run(&mut b, 120, [0.15, 0.07, 0., 0.25], true);
        assert!(b.db[0] < -0.3 && b.db[BACKING] < -0.3);
        let gap = [0.15, 0., 0., 0.25];
        run(&mut b, 10, gap, true);
        let held = b.db;
        run(&mut b, 10, gap, true);
        assert_eq!(b.db, held);
        run(&mut b, 130, gap, true);
        assert_eq!(b.db, [0.0; N]);
    }

    #[test]
    fn balance_ignores_a_faint_lead_and_releases_a_promoted_input_during_warmup() {
        let mut b = Balance::new(48000.0);
        let groups = std::array::from_fn(|r| r as u8);
        b.configure(true, groups, 1 << 1);
        run(&mut b, 300, [0.18, 0.008, 0., 0.22], true);
        assert_eq!(b.db, [0.0; N]);
        let levels = [0.18, 0.07, 0., 0.22];
        run(&mut b, 400, levels, true);
        assert_eq!(b.db[0], -2.0);
        b.configure(true, groups, 1 << 0);
        run(&mut b, 1, levels, true);
        assert!(b.db[0] < -1.8, "no jump on a sound change");
        run(&mut b, 20, levels, true);
        assert_eq!(b.gain[0], 1.0);
        run(&mut b, 400, levels, true);
        assert_eq!(b.db[0], 0.0);
    }

    #[test]
    fn balance_layers_share_one_trim_and_manual_and_solo_ramp_back() {
        let mut b = Balance::new(48000.0);
        let mut groups = std::array::from_fn(|r| r as u8);
        groups[2] = 0;
        b.configure(true, groups, 2);
        let levels = [0.12, 0.06, 0.08, 0.28];
        run(&mut b, 500, levels, true);
        assert_eq!(b.db[0], b.db[2]);
        assert_eq!([b.db[0], b.db[1], b.db[BACKING]], [-2.0, 0.0, -1.5]);
        b.begin(true);
        run(&mut b, 1, levels, true);
        assert!(b.db[0] < -1.8);
        run(&mut b, 20, levels, true);
        assert_eq!(b.db, [0.0; N]);
        b.begin(false);
        run(&mut b, 500, levels, true);
        b.configure(false, groups, 2);
        run(&mut b, 20, levels, true);
        assert_eq!(b.db, [0.0; N]);
    }

    #[test]
    fn balance_no_backing_multiple_groups_dynamics_tails_and_silence() {
        let mut b = Balance::new(48000.0);
        b.configure(true, std::array::from_fn(|r| r as u8), 2);
        run(&mut b, 200, [0.15, 0., 0., 0.], true);
        assert_eq!(b.db, [0.0; N]);
        run(&mut b, 550, [0.15, 0.09, 0.14, 0.], true);
        assert_eq!([b.db[0], b.db[1], b.db[2]], [-2.0, 0.0, -2.0]);
        let prev = b.db;
        run(&mut b, 30, [0.025, 0.01, 0.02, 0.], true);
        assert!((b.db[0] - prev[0]).abs() < 0.35);
        run(&mut b, 150, [0.05, 0.01, 0.04, 0.], false);
        assert_eq!(b.db, [0.0; N]);
        run(&mut b, 300, [0.0001, 0., 0., 0.2], true);
        assert_eq!(b.db, [0.0; N]);
    }
}
