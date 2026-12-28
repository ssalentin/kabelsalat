//! Show-only, attenuation-only balance. Analyse before our trim so the gain
//! cannot feed back into its own detector. No block-sized storage or locks.
use super::MAX_RIGS;
use std::sync::atomic::{AtomicU32, Ordering};

pub(super) const BACKING: usize = MAX_RIGS;
const N: usize = MAX_RIGS + 1;
const FLOOR: f32 = -48.0;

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
        self.age >= 0.55
    }
}

pub(super) struct Balance {
    #[cfg(test)]
    pub(super) measured: [(f64, f64); N],
    #[cfg(test)]
    after: [Detector; N],
    enabled: bool,
    groups: [u8; MAX_RIGS],
    leads: u32,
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
            leads: 0,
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
        self.leads = leads;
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

    pub fn ramp(&self, r: usize, frames: usize) -> (f32, f32) {
        let start = self.gain[r];
        let end = if self.db[r] == 0.0 {
            1.0
        } else {
            10f32.powf(self.db[r] / 20.0)
        };
        (start, (end - start) / frames.max(1) as f32)
    }
    pub fn apply(&self, r: usize, pcm: &mut [f32], frames: usize) {
        if self.gain[r] == 1.0 && self.db[r] == 0.0 {
            return;
        }
        let (mut gain, step) = self.ramp(r, frames);
        for pair in pcm.chunks_exact_mut(2) {
            gain += step;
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
            let target = self.refs[self.group(r)].target;
            if self.db[r] == 0.0 && target == 0.0 && self.gain[r] == 1.0 {
                continue;
            }
            self.gain[r] = 10f32.powf(self.db[r] / 20.0);
            let slew = if !active {
                12.0
            } else if target < self.db[r] {
                2.0
            } else {
                1.0
            };
            let max = slew * frames as f32 / self.rate;
            self.db[r] += (target - self.db[r]).clamp(-max, max);
            meters[r].store(self.db[r].to_bits(), Ordering::Relaxed);
        }
    }
    fn update(&mut self, dt: f32) {
        let mut role = [0.0; N];
        for r in 0..MAX_RIGS {
            if self.leads & (1 << r) != 0 {
                role[self.group(r)] = 4.0;
            }
        }
        // Leave space for comping above the recorded arrangement. A quiet
        // backing must not spend all the trim budget needed for lead clarity.
        role[BACKING] = -1.5;
        let mut loudest_live = f32::NEG_INFINITY;
        let mut floor = f32::INFINITY;
        let mut count = 0;
        let mut ready = [false; N];
        for (i, m) in self.refs.iter_mut().enumerate() {
            ready[i] = m.observe(self.frames, dt);
            if ready[i] {
                floor = floor.min(m.level - role[i]);
                if i != BACKING {
                    loudest_live = loudest_live.max(m.level - role[i]);
                }
                count += 1;
            }
        }
        // Preserve the live role offset even when the backing or one
        // deliberately soft part is far below the rest of the ensemble.
        let floor = floor.max(loudest_live - 8.5);
        for (i, m) in self.refs.iter_mut().enumerate() {
            if ready[i] && count >= 2 {
                let limit = if i == BACKING { 6.0 } else { 7.0 };
                m.target = -((m.level - role[i] - floor - 0.7) * 0.9).clamp(0.0, limit);
            } else if ready[i] && !self.bypass {
                // Hold through short gaps before returning to solo level.
                m.target = (m.target + dt * 0.5).min(0.0);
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
        for _ in 0..blocks {
            let prev = b.db;
            for (r, level) in [0, 1, 2, BACKING].into_iter().zip(levels) {
                let mut pcm = [0.0; FRAMES * 2];
                for (i, pair) in pcm.chunks_exact_mut(2).enumerate() {
                    pair.fill(level * (std::f32::consts::TAU * i as f32 / 48.0).sin());
                }
                b.measure(r, &pcm, held || r == BACKING, 1.0);
                b.apply(r, &mut pcm, FRAMES);
                assert!(pcm
                    .iter()
                    .all(|s| s.is_finite() && s.abs() <= level + 0.00001));
            }
            b.finish(FRAMES, &meters);
            for (r, old) in prev.iter().enumerate() {
                assert!((-7.0..=0.0).contains(&b.db[r]));
                assert!((b.db[r] - old).abs() <= 0.121);
            }
        }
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
        assert!(b.db[0] < -5.0 && b.db[1] == 0.0 && b.db[BACKING] == -6.0);
        b.begin(true);
        run(&mut b, 1, levels, true);
        assert!(b.db[0] < -4.0);
        run(&mut b, 70, levels, true);
        assert_eq!(b.db, [0.0; N]);
        b.begin(false);
        run(&mut b, 500, levels, true);
        b.configure(false, groups, 2);
        run(&mut b, 70, levels, true);
        assert_eq!(b.db, [0.0; N]);
    }

    #[test]
    fn balance_no_backing_multiple_groups_dynamics_tails_and_silence() {
        let mut b = Balance::new(48000.0);
        b.configure(true, std::array::from_fn(|r| r as u8), 2);
        run(&mut b, 200, [0.15, 0., 0., 0.], true);
        assert_eq!(b.db, [0.0; N]);
        run(&mut b, 550, [0.15, 0.09, 0.14, 0.], true);
        assert!(b.db[0] < -3.0 && b.db[2] < -3.0 && b.db[1] == 0.0);
        let prev = b.db;
        run(&mut b, 30, [0.025, 0.01, 0.02, 0.], true);
        assert!((b.db[0] - prev[0]).abs() < 0.35);
        // Allow the 1.6 s tail hold plus up to 7 dB at 1 dB/s.
        run(&mut b, 900, [0.05, 0.01, 0.04, 0.], false);
        assert_eq!(b.db, [0.0; N]);
        run(&mut b, 300, [0.0001, 0., 0., 0.2], true);
        assert_eq!(b.db, [0.0; N]);
    }
}
