//! Rehearse a decoded recording. Only the decoder thread runs the stretcher.
//! Every edit starts from the original PCM, so reset is lossless and changing
//! the settings repeatedly never accumulates conversion errors.
use super::PlayerData;

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize)]
pub(crate) struct Practice {
    pub speed_percent: u16,
    pub semitones: i8,
}

impl Default for Practice {
    fn default() -> Self {
        Self { speed_percent: 100, semitones: 0 }
    }
}

impl Practice {
    pub const SPEED: std::ops::RangeInclusive<u16> = 50..=150;
    pub const KEY: std::ops::RangeInclusive<i8> = -12..=12;

    pub fn validate(self) -> Result<Self, &'static str> {
        if Self::SPEED.contains(&self.speed_percent) && Self::KEY.contains(&self.semitones) {
            Ok(self)
        } else {
            Err("Choose a speed of 50–150% and a pitch between −12 and +12 semitones.")
        }
    }

    pub fn rate(self) -> f64 {
        f64::from(self.speed_percent) / 100.0
    }

    /// The caller checks the request number at each chunk, including while
    /// flushing the latency. A new song never waits for a whole old render.
    pub(super) fn render(
        self,
        original: &PlayerData,
        revision: u64,
        current: impl Fn() -> bool,
    ) -> anyhow::Result<PlayerData> {
        self.validate().map_err(anyhow::Error::msg)?;
        let mut data = original.clone();
        data.practice = self;
        data.revision = revision;
        if self == Self::default() {
            return Ok(data);
        }

        let sr = original.sample_rate;
        anyhow::ensure!((8_000..=384_000).contains(&sr) && original.frames() > 0, "unsupported practice sample rate");
        let mut stretch = ssstretch::Stretch::with_seed(73);
        stretch.preset_default(2, sr as f32);
        stretch.set_transpose_semitones(f32::from(self.semitones), None);
        let speed = self.rate();
        let wanted = ((original.frames() as f64 / speed).round() as usize).max(1);
        // Consume a little zero padding after EOF. Discard both halves of
        // the algorithmic delay in output time, keeping source zero at zero.
        let skip = (stretch.input_latency() as f64 / speed).round() as usize + stretch.output_latency() as usize;
        let mut samples = Vec::new();
        samples.try_reserve_exact(wanted * 2)?;
        let mut input = [vec![0.0; 4096], vec![0.0; 4096]];
        let mut output = [Vec::new(), Vec::new()];
        let (mut read, mut made) = (0, 0);
        while made < wanted + skip {
            anyhow::ensure!(current(), "practice render superseded");
            let n = input[0].len();
            for channel in &mut input {
                channel.fill(0.0);
            }
            if read < original.frames() {
                let end = original.frames().min(read + n);
                for (i, frame) in original.samples[2 * read..2 * end].chunks_exact(2).enumerate() {
                    input[0][i] = frame[0];
                    input[1][i] = frame[1];
                }
            }
            read += n;
            // Round cumulative endpoints, not each block's length.
            let end = (read as f64 / speed).round() as usize;
            stretch.process_vec(&input, n as i32, &mut output, (end - made) as i32);
            for i in made.max(skip)..end.min(wanted + skip) {
                samples.push(output[0][i - made]);
                samples.push(output[1][i - made]);
            }
            made = end;
        }
        data.samples = samples.into();
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn recording() -> PlayerData {
        super::super::load_file(Path::new("assets/factory/piano/a4.flac")).unwrap()
    }

    // A one-sample lag at 32 kHz is roughly 24 cents around A4. Measure
    // the recorded piano spectrum instead. Goertzel evaluates only the
    // fundamental's neighbourhood, with 1/8 Hz spacing and a Hann window.
    fn pitch(data: &PlayerData, expected: f64) -> f64 {
        let sr = f64::from(data.sample_rate);
        let len = (0.98 * sr).round() as usize;
        let window: Vec<_> = data
            .samples
            .chunks_exact(2)
            .skip((0.16 * sr).round() as usize)
            .take(len)
            .enumerate()
            .map(|(i, p)| {
                let phase = std::f64::consts::TAU * i as f64 / (len - 1) as f64;
                f64::from(p[0]) * (0.5 - 0.5 * phase.cos())
            })
            .collect();
        assert_eq!(window.len(), len);
        let energy = |bin: i32| {
            let coefficient = 2. * (std::f64::consts::TAU * f64::from(bin) / (8. * sr)).cos();
            let (mut a, mut b) = (0., 0.);
            for &sample in &window {
                (a, b) = (sample + coefficient * a - b, a);
            }
            a * a + b * b - coefficient * a * b
        };
        let center = (8. * expected).round() as i32;
        let (bin, power) = (center - 160..=center + 160)
            .map(|bin| (bin, energy(bin)))
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap();
        assert!(power > 1., "no recorded fundamental near {expected} Hz");
        let (left, right) = (energy(bin - 1), energy(bin + 1));
        let offset = 0.5 * (left - right) / (left - 2. * power + right);
        (f64::from(bin) + offset) / 8.
    }

    #[test]
    fn recording_changes_tempo_and_pitch_independently_and_reset_reuses_pcm() {
        let original = recording();
        let hz = pitch(&original, 440.);
        assert!((hz - 440.).abs() < 7., "{hz}");
        for (speed_percent, semitones) in [(80, 0), (100, 2), (80, 2), (115, -2)] {
            let setting = Practice { speed_percent, semitones };
            let data = setting.render(&original, 7, || true).unwrap();
            let expected = hz * 2f64.powf(f64::from(semitones) / 12.);
            let shifted = pitch(&data, expected);
            let cents = 1200. * (shifted / expected).log2();
            let tolerance = if semitones == 0 { 4.0 } else { 10.0 };
            eprintln!("{setting:?} {shifted:.3} Hz, {cents:+.2} cents, {} frames", data.frames());
            assert!(cents.abs() < tolerance, "{setting:?} expected {expected} Hz, got {shifted}");
            assert_eq!(data.frames(), (original.frames() as f64 / setting.rate()).round() as usize);
            assert!(data.samples.iter().all(|v| v.is_finite()));
        }
        let reset = Practice::default().render(&original, 8, || true).unwrap();
        assert!(std::sync::Arc::ptr_eq(&original.samples, &reset.samples));
    }

    #[test]
    fn loop_pause_and_seek_stay_in_original_seconds_while_changing_rate() {
        use crate::control::{Command, PlayerAction};
        let mut r = crate::player::selftest::Rig::new();
        let mut src = recording();
        src.id = 19;
        let action = |action| Command::PlayerTransport { file: 19, action };
        let slow = Practice { speed_percent: 80, semitones: 2 };
        let mut late = slow.render(&src, 2, || true).unwrap();
        r.load(src.clone());
        r.run(4800, 113, |_, _, _| {});
        let before = r.engine.player_pub();
        assert!((before.pos - 0.1).abs() < 0.0001);
        r.load(late.clone());
        r.send(Command::SetPlayerCfg { sync: Some(true), loop_on: None, beats: None, bpm: None, offset: None });
        r.run(12_000, 113, |_, _, _| {});
        assert!(!r.engine.player_pub().sync);
        let after = r.engine.player_pub();
        assert_eq!(after.file, before.file);
        assert_eq!(after.duration, before.duration);
        assert_eq!(after.source_sample_rate, before.source_sample_rate);
        assert!((after.pos - 0.3).abs() < 0.0001, "{after:?}");
        r.send(action(PlayerAction::SetLoop { start: 0.14, end: 0.34 }));
        r.run(15_000, 83, |_, _, _| {});
        let looping = r.engine.player_pub();
        assert_eq!(looping.ab, Some((0.14, 0.34)));
        assert!((looping.pos - 0.19).abs() < 0.0001, "{looping:?}");
        r.send(action(PlayerAction::Pause));
        r.run(17, 17, |_, _, _| {});
        r.load(Practice::default().render(&src, 3, || true).unwrap());
        r.run(180, 90, |_, _, _| {});
        assert!(r.engine.player_pub().paused);
        assert!((r.engine.player_pub().pos - looping.pos).abs() < 1e-6);
        assert_eq!(r.engine.player_pub().ab, looping.ab);
        r.send(action(PlayerAction::Play));
        late.revision = 2;
        r.load(late);
        r.run(4800, 113, |_, _, _| {});
        let normal = r.engine.player_pub();
        assert_eq!(normal.practice_revision, 3);
        assert_eq!(normal.practice, Practice::default());
        assert!((normal.pos - 0.29).abs() < 0.0001, "{normal:?}");
    }

    #[test]
    fn invalid_or_superseded_work_never_produces_a_partial_buffer() {
        let src = recording();
        let setting = Practice { speed_percent: 50, semitones: -12 };
        assert!(setting.render(&src, 3, || false).is_err());
        assert!(Practice { speed_percent: 0, ..setting }.render(&src, 4, || true).is_err());
        assert!(Practice { semitones: 13, ..setting }.validate().is_err());
    }
}
