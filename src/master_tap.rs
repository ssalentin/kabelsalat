//! Lock-free Master Out audio tap for external multimodal MCP agents.
//!
//! `GraphEngine::render` owns a [`MasterTap`] and copies the final stereo
//! master output (post-inserts, post-limiter, post-volume, pre-stage-output
//! matrix) into an SPSC `rtrb` ring only while a [`MasterCapture`] is armed.
//! When idle, the audio callback pays a single relaxed/acquire atomic load.
//!
//! On the agent side, [`MasterCapture`] drains chunks off the audio thread,
//! optionally waits for a signal above a dBFS threshold (with 150 ms pre-roll
//! so note attacks are never clipped), computes objective level/stereo/pitch/
//! band measurements on the full-rate stereo signal, resamples with a
//! 4th-order Butterworth anti-aliasing lowpass when downsampling, encodes
//! 16-bit PCM WAV + RFC 4648 base64, and optionally saves rolling temp files.

use std::collections::VecDeque;
use std::f64::consts::PI;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rtrb::{Consumer, Producer, RingBuffer};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::analysis::{self, Clip, Spectrum};

pub const DEFAULT_SECS: f32 = 4.0;
pub const MIN_SECS: f32 = 0.25;
pub const MAX_SECS: f32 = 15.0;

pub const DEFAULT_WAIT_SECS: f32 = 8.0;
pub const MIN_WAIT_SECS: f32 = 0.5;
pub const MAX_WAIT_SECS: f32 = 15.0;

pub const DEFAULT_THRESHOLD_DB: f32 = -55.0;
pub const MIN_THRESHOLD_DB: f32 = -90.0;
pub const MAX_THRESHOLD_DB: f32 = -6.0;

pub const DEFAULT_SAMPLE_RATE: u32 = 24_000;
pub const MIN_SAMPLE_RATE: u32 = 8_000;

/// Pre-roll kept before a threshold trigger so attacks are never cut off.
pub const PREROLL_SECS: f32 = 0.15;

/// Capacity of the SPSC ring buffer between engine and reader, in seconds.
const RING_SECS: usize = 2;

/// Maximum saved temporary WAV files retained in the monitor directory.
const MAX_SAVED_WAVS: usize = 5;

/// Sample rate requested from `parec` when monitoring a PipeWire/PulseAudio sink.
pub const SYSTEM_MONITOR_RATE: u32 = 48_000;

const SILENT_DBFS: f32 = -60.0;
const FLOOR_DBFS: f32 = -120.0;

/// Which audio source `listen_master` captures.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureSource {
    /// kabelsalat's own Master Out (post-inserts, post-limiter, post-volume).
    #[default]
    Master,
    /// PipeWire/PulseAudio `<sink>.monitor` (all desktop/system output).
    System,
}

impl CaptureSource {
    pub fn parse(raw: Option<&str>) -> Result<Self, String> {
        match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            None | Some("") | Some("master") | Some("master_out") => Ok(Self::Master),
            Some("system") | Some("system_out") | Some("desktop") => Ok(Self::System),
            Some(other) => Err(format!(
                "unknown source '{other}' (use \"master\" or \"system\")"
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Master => "master",
            Self::System => "system",
        }
    }
}

/// Engine-side half: pushes the final stereo Master Out while armed.
/// Strictly RT-safe: no allocation, no locks, drops frames cleanly if full.
pub struct MasterTap {
    producer: Producer<f32>,
    armed: Arc<AtomicBool>,
    dropped_frames: Arc<AtomicU64>,
}

impl MasterTap {
    /// Copy stereo frames from interleaved `data` (`ch` channels).
    /// Mono sources duplicate channel 0 to both L and R; multichannel sources
    /// tap channels 0 and 1.
    #[inline]
    pub fn push_stereo(&mut self, data: &[f32], ch: usize) {
        if !self.armed.load(Ordering::Acquire) {
            return;
        }
        let ch = ch.max(1);
        let frames = data.len() / ch;
        let avail_frames = self.producer.slots() / 2;
        let n = frames.min(avail_frames);
        if n < frames {
            self.dropped_frames
                .fetch_add((frames - n) as u64, Ordering::Relaxed);
        }
        for frame in data.chunks_exact(ch).take(n) {
            let l = frame[0];
            let r = if ch > 1 { frame[1] } else { l };
            let _ = self.producer.push(l);
            let _ = self.producer.push(r);
        }
    }

    /// Push `frames` stereo frames of silence (used when no MasterOut is ready
    /// so caller buffers are never leaked into the tap).
    #[inline]
    pub fn push_silence(&mut self, frames: usize) {
        if !self.armed.load(Ordering::Acquire) {
            return;
        }
        let avail_frames = self.producer.slots() / 2;
        let n = frames.min(avail_frames);
        if n < frames {
            self.dropped_frames
                .fetch_add((frames - n) as u64, Ordering::Relaxed);
        }
        for _ in 0..n {
            let _ = self.producer.push(0.0);
            let _ = self.producer.push(0.0);
        }
    }
}

/// Reader-side handle shared with the bridge or headless MCP server.
pub struct MasterCapture {
    consumer: Mutex<Consumer<f32>>,
    armed: Arc<AtomicBool>,
    dropped_frames: Arc<AtomicU64>,
    sample_rate: u32,
}

/// RAII guard keeping the tap armed until capture ends or fails.
pub struct ArmedCapture<'a> {
    consumer: std::sync::MutexGuard<'a, Consumer<f32>>,
    armed: &'a AtomicBool,
    dropped_frames: &'a AtomicU64,
    sample_rate: u32,
}

impl Drop for ArmedCapture<'_> {
    fn drop(&mut self) {
        self.armed.store(false, Ordering::Release);
    }
}

/// Create a paired [`MasterTap`] (for `GraphEngine`) and [`MasterCapture`].
pub fn tap(sample_rate: u32) -> (MasterTap, Arc<MasterCapture>) {
    let sr = sample_rate.max(1);
    let capacity = sr as usize * 2 * RING_SECS;
    let (producer, consumer) = RingBuffer::new(capacity);
    let armed = Arc::new(AtomicBool::new(false));
    let dropped_frames = Arc::new(AtomicU64::new(0));
    (
        MasterTap {
            producer,
            armed: armed.clone(),
            dropped_frames: dropped_frames.clone(),
        },
        Arc::new(MasterCapture {
            consumer: Mutex::new(consumer),
            armed,
            dropped_frames,
            sample_rate: sr,
        }),
    )
}

impl MasterCapture {
    #[allow(dead_code)]
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Arm the tap for one exclusive capture, draining any stale audio first.
    pub fn arm(&self) -> Result<ArmedCapture<'_>, String> {
        let mut consumer = self
            .consumer
            .try_lock()
            .map_err(|_| "another master capture is already in progress".to_string())?;
        while consumer.pop().is_ok() {}
        self.dropped_frames.store(0, Ordering::Relaxed);
        self.armed.store(true, Ordering::Release);
        Ok(ArmedCapture {
            consumer,
            armed: &self.armed,
            dropped_frames: &self.dropped_frames,
            sample_rate: self.sample_rate,
        })
    }
}

/// Wire-serializable capture request shared between MCP args and the bridge.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CaptureRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_for_signal: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_secs: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threshold_db: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_rate: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channels: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_audio: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub save_wav: Option<bool>,
}

/// Validated capture options ready for [`ArmedCapture::record`] and encoding.
#[derive(Clone, Debug)]
pub struct CaptureOptions {
    pub source: CaptureSource,
    pub device: Option<String>,
    pub seconds: f32,
    pub wait_for_signal: bool,
    pub wait_secs: f32,
    pub threshold_db: f32,
    pub sample_rate: Option<u32>,
    pub stereo: bool,
    pub include_audio: bool,
    pub save_wav: bool,
}

impl CaptureRequest {
    pub fn validate(&self) -> Result<CaptureOptions, String> {
        let source = CaptureSource::parse(self.source.as_deref())?;
        let device = self
            .device
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let seconds = self.seconds.unwrap_or(DEFAULT_SECS);
        if !seconds.is_finite() || !(MIN_SECS..=MAX_SECS).contains(&seconds) {
            return Err(format!(
                "seconds must be between {MIN_SECS} and {MAX_SECS}, got {seconds}"
            ));
        }
        let wait_for_signal = self.wait_for_signal.unwrap_or(false);
        let wait_secs = self.wait_secs.unwrap_or(DEFAULT_WAIT_SECS);
        if !wait_secs.is_finite() || !(MIN_WAIT_SECS..=MAX_WAIT_SECS).contains(&wait_secs) {
            return Err(format!(
                "wait_secs must be between {MIN_WAIT_SECS} and {MAX_WAIT_SECS}, got {wait_secs}"
            ));
        }
        let threshold_db = self.threshold_db.unwrap_or(DEFAULT_THRESHOLD_DB);
        if !threshold_db.is_finite()
            || !(MIN_THRESHOLD_DB..=MAX_THRESHOLD_DB).contains(&threshold_db)
        {
            return Err(format!(
                "threshold_db must be between {MIN_THRESHOLD_DB} and {MAX_THRESHOLD_DB}, got {threshold_db}"
            ));
        }
        let sample_rate = match self.sample_rate {
            Some(sr) if sr < MIN_SAMPLE_RATE => {
                return Err(format!(
                    "sample_rate must be at least {MIN_SAMPLE_RATE} Hz, got {sr}"
                ));
            }
            Some(sr) => Some(sr),
            None => None,
        };
        let stereo = match self
            .channels
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase())
            .as_deref()
        {
            None | Some("") | Some("stereo") => true,
            Some("mono") => false,
            Some(other) => {
                return Err(format!(
                    "unknown channels '{other}' (use \"stereo\" or \"mono\")"
                ));
            }
        };
        Ok(CaptureOptions {
            source,
            device,
            seconds,
            wait_for_signal,
            wait_secs,
            threshold_db,
            sample_rate,
            stereo,
            include_audio: self.include_audio.unwrap_or(true),
            save_wav: self.save_wav.unwrap_or(false),
        })
    }
}

/// Raw native-rate stereo capture plus timing metadata.
#[derive(Clone, Debug)]
pub struct CapturedAudio {
    pub clip: Clip,
    pub triggered: bool,
    pub waited_secs: f32,
    pub dropped_frames: u64,
    pub monitor_device: Option<String>,
}

impl ArmedCapture<'_> {
    fn drain_stereo(&mut self, out: &mut Vec<f32>) -> usize {
        let n = self.consumer.slots() & !1;
        if n == 0 {
            return 0;
        }
        if let Ok(chunk) = self.consumer.read_chunk(n) {
            let (a, b) = chunk.as_slices();
            let got = a.len() + b.len();
            out.extend_from_slice(a);
            out.extend_from_slice(b);
            chunk.commit_all();
            return got;
        }
        0
    }

    /// Record from the armed tap according to `opts`. Blocks the calling
    /// thread until the requested duration has been collected or timed out.
    pub fn record(mut self, opts: &CaptureOptions) -> Result<CapturedAudio, String> {
        let sr = self.sample_rate;
        let want = (opts.seconds * sr as f32).round().max(1.0) as usize * 2;
        let mut samples = Vec::with_capacity(want);
        let mut scratch = Vec::with_capacity(4096);
        let mut triggered = false;
        let mut waited_secs = 0.0f32;

        if opts.wait_for_signal {
            let threshold = 10f32.powf(opts.threshold_db / 20.0);
            let preroll_samples = ((PREROLL_SECS * sr as f32) as usize).max(1) * 2;
            let mut preroll: VecDeque<f32> = VecDeque::with_capacity(preroll_samples);
            let wait_start = Instant::now();
            let wait_deadline = wait_start + Duration::from_secs_f32(opts.wait_secs);
            let mut total_frames_seen = 0usize;

            while Instant::now() < wait_deadline {
                scratch.clear();
                let got = self.drain_stereo(&mut scratch);
                if got == 0 {
                    std::thread::sleep(Duration::from_millis(10));
                    continue;
                }
                total_frames_seen += got / 2;
                let mut hit = None;
                for (i, frame) in scratch.chunks_exact(2).enumerate() {
                    if frame[0].abs().max(frame[1].abs()) >= threshold {
                        hit = Some(i * 2);
                        break;
                    }
                }
                if let Some(offset) = hit {
                    for &s in &scratch[..offset] {
                        if preroll.len() == preroll_samples {
                            preroll.pop_front();
                        }
                        preroll.push_back(s);
                    }
                    triggered = true;
                    waited_secs = wait_start.elapsed().as_secs_f32();
                    let (p1, p2) = preroll.as_slices();
                    samples.extend_from_slice(p1);
                    samples.extend_from_slice(p2);
                    let tail = &scratch[offset..];
                    let take = tail.len().min(want.saturating_sub(samples.len()));
                    samples.extend_from_slice(&tail[..take & !1]);
                    break;
                }
                for &s in &scratch {
                    if preroll.len() == preroll_samples {
                        preroll.pop_front();
                    }
                    preroll.push_back(s);
                }
            }

            if !triggered {
                let dropped_frames = self.dropped_frames.load(Ordering::Relaxed);
                if total_frames_seen == 0 {
                    return Err(
                        "no audio blocks rendered by the engine during wait — is audio output running?"
                            .into(),
                    );
                }
                return Ok(CapturedAudio {
                    clip: Clip {
                        sample_rate: sr,
                        channels: 2,
                        samples: Vec::new(),
                    },
                    triggered: false,
                    waited_secs: opts.wait_secs,
                    dropped_frames,
                    monitor_device: None,
                });
            }
        }

        let record_deadline = Instant::now() + Duration::from_secs_f32(opts.seconds + 2.5);
        while samples.len() < want && Instant::now() < record_deadline {
            let need = want - samples.len();
            let avail = (self.consumer.slots() & !1).min(need);
            if avail == 0 {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
            if let Ok(chunk) = self.consumer.read_chunk(avail) {
                let (a, b) = chunk.as_slices();
                samples.extend_from_slice(a);
                samples.extend_from_slice(b);
                chunk.commit_all();
            }
        }

        samples.truncate(samples.len() & !1);
        let dropped_frames = self.dropped_frames.load(Ordering::Relaxed);
        if samples.len() < want / 2 {
            return Err(format!(
                "the engine rendered only {:.2}s of {:.2}s — is audio output running?",
                samples.len() as f32 / 2.0 / sr as f32,
                opts.seconds
            ));
        }
        Ok(CapturedAudio {
            clip: Clip {
                sample_rate: sr,
                channels: 2,
                samples,
            },
            triggered,
            waited_secs,
            dropped_frames,
            monitor_device: None,
        })
    }
}

// ---------------------------------------------------------------------------
// PipeWire / PulseAudio desktop sink monitor capture
// ---------------------------------------------------------------------------

/// Resolve a sink/source argument and optional default sink name into a
/// `<sink>.monitor` source name. Pure helper for deterministic unit tests.
pub fn resolve_monitor_source_name(
    device: Option<&str>,
    default_sink: Option<&str>,
) -> Result<String, String> {
    let raw = device
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| default_sink.map(str::trim).filter(|s| !s.is_empty()))
        .ok_or_else(|| {
            "could not resolve default PipeWire/PulseAudio sink (is `pactl` available?)".to_string()
        })?;
    if raw.ends_with(".monitor") {
        Ok(raw.to_string())
    } else {
        Ok(format!("{raw}.monitor"))
    }
}

fn resolve_monitor_device(device: Option<&str>) -> Result<String, String> {
    if let Some(d) = device.map(str::trim).filter(|s| !s.is_empty()) {
        return resolve_monitor_source_name(Some(d), None);
    }
    let default_sink = crate::audio_out::pactl(&["get-default-sink"]);
    resolve_monitor_source_name(None, default_sink.as_deref())
}

struct ChildGuard {
    child: Option<Child>,
    stderr: Option<std::process::ChildStderr>,
}

impl ChildGuard {
    fn new(mut child: Child) -> Self {
        let stderr = child.stderr.take();
        Self {
            child: Some(child),
            stderr,
        }
    }

    fn finish(&mut self) -> String {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        let mut text = String::new();
        if let Some(mut err) = self.stderr.take() {
            let _ = err.read_to_string(&mut text);
        }
        text.trim().to_string()
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// Capture stereo `f32le` frames from `reader` through the same [`MasterTap`]
/// / [`ArmedCapture::record`] pipeline (pre-roll, trigger, drop tracking).
/// Calls `on_done` **before** joining the reader thread so a pipe producer can
/// be stopped to unblock `read()`.
pub fn record_system_stream<R: Read + Send + 'static>(
    mut reader: R,
    sample_rate: u32,
    opts: &CaptureOptions,
    monitor_device: String,
    on_done: impl FnOnce(),
) -> Result<CapturedAudio, String> {
    let (mut tap_tx, cap) = tap(sample_rate);
    let armed = cap.arm()?;
    let armed_flag = cap.armed.clone();

    let handle = std::thread::Builder::new()
        .name("kabelsalat-monitor-read".into())
        .spawn(move || {
            let mut buf = [0u8; 8192];
            let mut held = 0usize;
            let mut samples = Vec::with_capacity(buf.len() / 4);
            while armed_flag.load(Ordering::Relaxed) {
                match reader.read(&mut buf[held..]) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let len = held + n;
                        let whole = len - len % 8;
                        if whole > 0 {
                            samples.clear();
                            for b in buf[..whole].chunks_exact(4) {
                                samples.push(f32::from_le_bytes([b[0], b[1], b[2], b[3]]));
                            }
                            tap_tx.push_stereo(&samples, 2);
                        }
                        buf.copy_within(whole..len, 0);
                        held = len - whole;
                    }
                }
            }
        })
        .map_err(|e| format!("spawning system monitor reader thread: {e}"))?;

    let result = armed.record(opts);
    on_done();
    let _ = handle.join();
    result.map(|mut captured| {
        captured.monitor_device = Some(monitor_device);
        captured
    })
}

/// Pure in-memory helper around [`record_system_stream`] for unit tests.
#[cfg(test)]
pub fn record_system_from_reader<R: Read + Send + 'static>(
    reader: R,
    sample_rate: u32,
    opts: &CaptureOptions,
    monitor_device: String,
) -> Result<CapturedAudio, String> {
    record_system_stream(reader, sample_rate, opts, monitor_device, || {})
}

/// Capture unfiltered desktop/system audio from PipeWire/PulseAudio
/// `<sink>.monitor` via `parec`.
pub fn capture_system_monitor(opts: &CaptureOptions) -> Result<CapturedAudio, String> {
    let monitor_device = resolve_monitor_device(opts.device.as_deref())?;
    let mut child = Command::new("parec")
        .args([
            &format!("--device={monitor_device}"),
            "--format=float32le",
            &format!("--rate={SYSTEM_MONITOR_RATE}"),
            "--channels=2",
            "--raw",
            "--latency-msec=20",
            "--client-name=kabelsalat-monitor",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to spawn parec for {monitor_device}: {e}"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "parec stdout was not piped".to_string())?;
    let mut guard = ChildGuard::new(child);
    let mut stderr = String::new();
    let res = record_system_stream(stdout, SYSTEM_MONITOR_RATE, opts, monitor_device, || {
        stderr = guard.finish();
    });
    match res {
        Ok(captured) => Ok(captured),
        Err(e) if !stderr.is_empty() => Err(format!("{e} (parec: {stderr})")),
        Err(e) => Err(e),
    }
}

// ---------------------------------------------------------------------------
// Anti-aliased resampling & channel conversion
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    /// Robert Bristow-Johnson cookbook lowpass filter (Direct Form II Transposed).
    fn lowpass(fc_hz: f64, sample_rate: f64, q: f64) -> Self {
        let w0 = 2.0 * PI * fc_hz / sample_rate;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q);
        let a0 = 1.0 + alpha;
        let b1 = (1.0 - cos_w0) / a0;
        let b0 = b1 * 0.5;
        Self {
            b0,
            b1,
            b2: b0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let xf = x as f64;
        let y = self.b0 * xf + self.z1;
        self.z1 = self.b1 * xf - self.a1 * y + self.z2;
        self.z2 = self.b2 * xf - self.a2 * y;
        y as f32
    }
}

#[derive(Clone, Copy)]
struct Butterworth4Lowpass {
    s1: Biquad,
    s2: Biquad,
}

impl Butterworth4Lowpass {
    fn new(fc_hz: f64, sample_rate: f64) -> Self {
        let fc = fc_hz.clamp(20.0, sample_rate * 0.49);
        Self {
            s1: Biquad::lowpass(fc, sample_rate, 0.541_196_1),
            s2: Biquad::lowpass(fc, sample_rate, 1.306_563_0),
        }
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        self.s2.process(self.s1.process(x))
    }
}

/// Convert a native-rate clip to the requested channel layout and sample rate.
/// Downsampling applies a 4th-order Butterworth anti-aliasing lowpass at
/// `0.45 * target_rate` before linear interpolation.
pub fn format_clip(clip: &Clip, target_rate: u32, stereo: bool) -> Clip {
    let src_rate = clip.sample_rate.max(1);
    let src_ch = clip.channels.max(1) as usize;
    let out_ch = if stereo && src_ch >= 2 { 2usize } else { 1usize };
    let target_rate = target_rate.clamp(MIN_SAMPLE_RATE, src_rate.max(MIN_SAMPLE_RATE));

    let frames_in = clip.samples.len() / src_ch;
    if frames_in == 0 {
        return Clip {
            sample_rate: target_rate,
            channels: out_ch as u16,
            samples: Vec::new(),
        };
    }

    let mut base = Vec::with_capacity(frames_in * out_ch);
    if out_ch == 1 {
        for frame in clip.samples.chunks_exact(src_ch) {
            let sum: f32 = frame.iter().copied().sum();
            base.push(sum / src_ch as f32);
        }
    } else {
        for frame in clip.samples.chunks_exact(src_ch) {
            base.push(frame[0]);
            base.push(frame[1]);
        }
    }

    if target_rate >= src_rate {
        return Clip {
            sample_rate: src_rate,
            channels: out_ch as u16,
            samples: base,
        };
    }

    let fc = 0.45 * target_rate as f64;
    let mut filters = vec![Butterworth4Lowpass::new(fc, src_rate as f64); out_ch];
    for frame in base.chunks_exact_mut(out_ch) {
        for (c, s) in frame.iter_mut().enumerate() {
            *s = filters[c].process(*s);
        }
    }

    let step = src_rate as f64 / target_rate as f64;
    let frames_out = ((frames_in as f64 / step).round() as usize).max(1);
    let mut out = Vec::with_capacity(frames_out * out_ch);
    for i in 0..frames_out {
        let pos = i as f64 * step;
        let idx = (pos as usize).min(frames_in - 1);
        let next = (idx + 1).min(frames_in - 1);
        let frac = (pos - idx as f64).clamp(0.0, 1.0) as f32;
        for c in 0..out_ch {
            let a = base[idx * out_ch + c];
            let b = base[next * out_ch + c];
            out.push(a + (b - a) * frac);
        }
    }

    Clip {
        sample_rate: target_rate,
        channels: out_ch as u16,
        samples: out,
    }
}

// ---------------------------------------------------------------------------
// Objective audio analysis (full native-rate stereo clip)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize)]
pub struct BandLevelsDb {
    pub sub_bass_lt_120hz: f64,
    pub low_mid_120_500hz: f64,
    pub mid_500_4khz: f64,
    pub high_gt_4khz: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct MasterAnalysis {
    pub silent: bool,
    pub peak_dbfs: f64,
    pub rms_dbfs: f64,
    pub crest_db: f64,
    pub clipped: bool,
    pub near_ceiling_pct: f64,
    pub stereo_correlation: Option<f64>,
    pub lr_balance_db: Option<f64>,
    pub spectral_centroid_hz: f64,
    pub fundamental_hz: Option<f64>,
    pub bands_db: BandLevelsDb,
}

fn amp_to_db(amp: f64) -> f32 {
    if amp <= 0.0 || !amp.is_finite() {
        FLOOR_DBFS
    } else {
        (20.0 * amp.log10()).max(FLOOR_DBFS as f64) as f32
    }
}

fn round1(x: f32) -> f64 {
    if !x.is_finite() {
        0.0
    } else {
        ((x as f64) * 10.0).round() / 10.0
    }
}

fn round2(x: f32) -> f64 {
    if !x.is_finite() {
        0.0
    } else {
        ((x as f64) * 100.0).round() / 100.0
    }
}

fn round3(x: f32) -> f64 {
    if !x.is_finite() {
        0.0
    } else {
        ((x as f64) * 1000.0).round() / 1000.0
    }
}

impl MasterAnalysis {
    /// Measure a full native-rate clip before any downsampling or mono downmix.
    pub fn of(clip: &Clip) -> Self {
        let ch = clip.channels.max(1) as usize;
        let frames = clip.samples.len() / ch;
        if frames == 0 {
            return Self::empty();
        }
        let sr = clip.sample_rate.max(1) as f32;

        let mut left = Vec::with_capacity(frames);
        let mut right = Vec::with_capacity(frames);
        let mut mono = Vec::with_capacity(frames);
        let mut peak_amp = 0.0f32;
        let mut sum_sq = 0.0f64;
        let mut sum_l2 = 0.0f64;
        let mut sum_r2 = 0.0f64;
        let mut sum_lr = 0.0f64;

        for frame in clip.samples.chunks_exact(ch) {
            let l = if frame[0].is_finite() { frame[0] } else { 0.0 };
            let r = if ch > 1 {
                if frame[1].is_finite() { frame[1] } else { 0.0 }
            } else {
                l
            };
            left.push(l);
            right.push(r);
            mono.push((l + r) * 0.5);
            peak_amp = peak_amp.max(l.abs()).max(r.abs());
            let lf = l as f64;
            let rf = r as f64;
            sum_l2 += lf * lf;
            sum_r2 += rf * rf;
            sum_lr += lf * rf;
            sum_sq += 0.5 * (lf * lf + rf * rf);
        }

        let rms = (sum_sq / frames as f64).sqrt();
        let peak_dbfs = amp_to_db(peak_amp as f64);
        let rms_dbfs = amp_to_db(rms);
        let silent = peak_dbfs < SILENT_DBFS;
        let crest_db = if silent {
            0.0
        } else {
            (peak_dbfs - rms_dbfs).max(0.0)
        };
        let clipped = peak_amp >= 0.99
            || analysis::flat_top_run(&left) >= 20
            || analysis::flat_top_run(&right) >= 20;
        let near_ceiling_pct = analysis::hard_saturation_share(&clip.samples, 0.88) * 100.0;

        let stereo_correlation = if silent {
            None
        } else {
            let denom = (sum_l2 * sum_r2).sqrt();
            if denom > 1e-18 {
                Some(round3((sum_lr / denom).clamp(-1.0, 1.0) as f32))
            } else {
                None
            }
        };

        let lr_balance_db = if silent {
            None
        } else {
            let rms_l = (sum_l2 / frames as f64).sqrt();
            let rms_r = (sum_r2 / frames as f64).sqrt();
            Some(round2(
                (20.0 * ((rms_r + 1e-6) / (rms_l + 1e-6)).log10()) as f32,
            ))
        };

        if silent {
            return Self {
                silent: true,
                peak_dbfs: round1(peak_dbfs),
                rms_dbfs: round1(rms_dbfs),
                crest_db: 0.0,
                clipped,
                near_ceiling_pct: round2(near_ceiling_pct),
                stereo_correlation,
                lr_balance_db,
                spectral_centroid_hz: 0.0,
                fundamental_hz: None,
                bands_db: BandLevelsDb {
                    sub_bass_lt_120hz: FLOOR_DBFS as f64,
                    low_mid_120_500hz: FLOOR_DBFS as f64,
                    mid_500_4khz: FLOOR_DBFS as f64,
                    high_gt_4khz: FLOOR_DBFS as f64,
                },
            };
        }

        // Welch-style 4096-point Hann windows for fast, bounded CPU cost even on 15s clips.
        const WIN: usize = 4096;
        let hi_edge = sr * 0.5 + 1.0;
        let mut total_energy = 0.0f64;
        let mut centroid_num = 0.0f64;
        let mut band_e = [0.0f64; 4];

        for chunk in mono.chunks(WIN) {
            if chunk.len() < 16 {
                continue;
            }
            let e: f64 = chunk.iter().map(|&s| (s as f64) * (s as f64)).sum();
            if e <= 1e-18 {
                continue;
            }
            let spec = Spectrum::of(chunk, sr);
            total_energy += e;
            centroid_num += e * spec.centroid_hz() as f64;
            band_e[0] += e * spec.band_share(0.0, 120.0) as f64;
            band_e[1] += e * spec.band_share(120.0, 500.0) as f64;
            band_e[2] += e * spec.band_share(500.0, 4000.0) as f64;
            band_e[3] += e * spec.band_share(4000.0, hi_edge) as f64;
        }

        let (spectral_centroid_hz, bands_db) = if total_energy > 0.0 {
            let band_db = |be: f64| -> f64 {
                let share = (be / total_energy).max(0.0);
                if share <= 1e-12 {
                    FLOOR_DBFS as f64
                } else {
                    round1((rms_dbfs + (10.0 * share.log10()) as f32).max(FLOOR_DBFS))
                }
            };
            (
                round1((centroid_num / total_energy) as f32),
                BandLevelsDb {
                    sub_bass_lt_120hz: band_db(band_e[0]),
                    low_mid_120_500hz: band_db(band_e[1]),
                    mid_500_4khz: band_db(band_e[2]),
                    high_gt_4khz: band_db(band_e[3]),
                },
            )
        } else {
            (
                0.0,
                BandLevelsDb {
                    sub_bass_lt_120hz: FLOOR_DBFS as f64,
                    low_mid_120_500hz: FLOOR_DBFS as f64,
                    mid_500_4khz: FLOOR_DBFS as f64,
                    high_gt_4khz: FLOOR_DBFS as f64,
                },
            )
        };

        // Pitch estimate on the loudest 16384-sample window so fades do not hide the note.
        const PITCH_WIN: usize = 16_384;
        let pitch_slice = if mono.len() <= PITCH_WIN {
            &mono[..]
        } else {
            let mut best_start = 0usize;
            let mut best_e = -1.0f64;
            let step = PITCH_WIN / 2;
            let mut start = 0usize;
            while start + PITCH_WIN <= mono.len() {
                let e: f64 = mono[start..start + PITCH_WIN]
                    .iter()
                    .map(|&s| (s as f64) * (s as f64))
                    .sum();
                if e > best_e {
                    best_e = e;
                    best_start = start;
                }
                start += step;
            }
            if best_start + PITCH_WIN < mono.len() {
                let tail_start = mono.len() - PITCH_WIN;
                let e: f64 = mono[tail_start..]
                    .iter()
                    .map(|&s| (s as f64) * (s as f64))
                    .sum();
                if e > best_e {
                    best_start = tail_start;
                }
            }
            &mono[best_start..best_start + PITCH_WIN]
        };
        let fundamental_hz = Spectrum::of(pitch_slice, sr).fundamental_hz().map(round1);

        Self {
            silent: false,
            peak_dbfs: round1(peak_dbfs),
            rms_dbfs: round1(rms_dbfs),
            crest_db: round1(crest_db),
            clipped,
            near_ceiling_pct: round2(near_ceiling_pct),
            stereo_correlation,
            lr_balance_db,
            spectral_centroid_hz,
            fundamental_hz,
            bands_db,
        }
    }

    fn empty() -> Self {
        Self {
            silent: true,
            peak_dbfs: FLOOR_DBFS as f64,
            rms_dbfs: FLOOR_DBFS as f64,
            crest_db: 0.0,
            clipped: false,
            near_ceiling_pct: 0.0,
            stereo_correlation: None,
            lr_balance_db: None,
            spectral_centroid_hz: 0.0,
            fundamental_hz: None,
            bands_db: BandLevelsDb {
                sub_bass_lt_120hz: FLOOR_DBFS as f64,
                low_mid_120_500hz: FLOOR_DBFS as f64,
                mid_500_4khz: FLOOR_DBFS as f64,
                high_gt_4khz: FLOOR_DBFS as f64,
            },
        }
    }
}

// ---------------------------------------------------------------------------
// Pure Rust RFC 4648 Base64 codec (no extra crate needed)
// ---------------------------------------------------------------------------

const B64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Encode arbitrary bytes using standard RFC 4648 Base64 with `=` padding.
pub fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    let mut chunks = bytes.chunks_exact(3);
    for c in &mut chunks {
        let n = ((c[0] as u32) << 16) | ((c[1] as u32) << 8) | (c[2] as u32);
        out.push(B64_TABLE[((n >> 18) & 63) as usize] as char);
        out.push(B64_TABLE[((n >> 12) & 63) as usize] as char);
        out.push(B64_TABLE[((n >> 6) & 63) as usize] as char);
        out.push(B64_TABLE[(n & 63) as usize] as char);
    }
    let rem = chunks.remainder();
    match rem.len() {
        1 => {
            let n = (rem[0] as u32) << 16;
            out.push(B64_TABLE[((n >> 18) & 63) as usize] as char);
            out.push(B64_TABLE[((n >> 12) & 63) as usize] as char);
            out.push('=');
            out.push('=');
        }
        2 => {
            let n = ((rem[0] as u32) << 16) | ((rem[1] as u32) << 8);
            out.push(B64_TABLE[((n >> 18) & 63) as usize] as char);
            out.push(B64_TABLE[((n >> 12) & 63) as usize] as char);
            out.push(B64_TABLE[((n >> 6) & 63) as usize] as char);
            out.push('=');
        }
        _ => {}
    }
    out
}

/// Decode standard RFC 4648 Base64 bytes (rejecting malformed input).
pub fn base64_decode(s: &str) -> Result<Vec<u8>, String> {
    let val = |b: u8| -> Result<u8, String> {
        match b {
            b'A'..=b'Z' => Ok(b - b'A'),
            b'a'..=b'z' => Ok(b - b'a' + 26),
            b'0'..=b'9' => Ok(b - b'0' + 52),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err(format!("invalid base64 byte 0x{b:02x}")),
        }
    };
    let clean: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if clean.len() % 4 != 0 {
        return Err("invalid base64 length".into());
    }
    let mut out = Vec::with_capacity(clean.len() / 4 * 3);
    for (ci, c) in clean.chunks_exact(4).enumerate() {
        let is_last = ci + 1 == clean.len() / 4;
        let a = val(c[0])?;
        let b = val(c[1])?;
        match (c[2], c[3]) {
            (b'=', b'=') if is_last => {
                out.push((a << 2) | (b >> 4));
            }
            (p2, b'=') if is_last => {
                let d = val(p2)?;
                out.push((a << 2) | (b >> 4));
                out.push((b << 4) | (d >> 2));
            }
            (b'=', _) => return Err("unexpected base64 padding".into()),
            (_, b'=') => return Err("unexpected base64 padding".into()),
            (p2, p3) => {
                let d = val(p2)?;
                let e = val(p3)?;
                out.push((a << 2) | (b >> 4));
                out.push((b << 4) | (d >> 2));
                out.push((d << 6) | e);
            }
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Packaging & rolling temp WAV persistence
// ---------------------------------------------------------------------------

/// Encoded Master Out capture ready for MCP tool response or bridge transfer.
pub struct EncodedCapture {
    pub meta: Value,
    pub audio_base64: Option<String>,
    pub wav_bytes: Option<Vec<u8>>,
}

fn encode_capture_inner(
    captured: &CapturedAudio,
    opts: &CaptureOptions,
    master_mute: bool,
    force_base64_for_save: bool,
) -> EncodedCapture {
    if captured.clip.samples.is_empty() {
        let note = if opts.source == CaptureSource::System {
            "No audio signal above threshold detected on system output during wait window."
        } else {
            "No audio signal above threshold detected on Master Out during wait window."
        };
        let mut meta = json!({
            "source": opts.source.as_str(),
            "triggered": false,
            "silent": true,
            "duration_secs": 0.0,
            "waited_secs": round2(captured.waited_secs),
            "dropped_frames": captured.dropped_frames,
            "master_mute": master_mute,
            "note": note,
        });
        if let Some(dev) = &captured.monitor_device {
            meta["monitor_device"] = json!(dev);
        }
        return EncodedCapture {
            meta,
            audio_base64: None,
            wav_bytes: None,
        };
    }

    let analysis = MasterAnalysis::of(&captured.clip);
    let target_rate = opts
        .sample_rate
        .unwrap_or_else(|| DEFAULT_SAMPLE_RATE.min(captured.clip.sample_rate));
    let formatted = format_clip(&captured.clip, target_rate, opts.stereo);
    let frames = formatted.samples.len() / formatted.channels.max(1) as usize;
    let duration_secs = frames as f32 / formatted.sample_rate.max(1) as f32;
    let wav = formatted.wav();
    let wav_len = wav.len();

    let need_b64 = opts.include_audio || (force_base64_for_save && opts.save_wav);
    let audio_base64 = need_b64.then(|| base64_encode(&wav));
    let wav_bytes = opts.save_wav.then_some(wav);

    let mut meta = json!({
        "source": opts.source.as_str(),
        "sample_rate": formatted.sample_rate,
        "source_sample_rate": captured.clip.sample_rate,
        "channels": formatted.channels,
        "duration_secs": round3(duration_secs),
        "frames": frames,
        "wav_bytes": wav_len,
        "mime_type": "audio/wav",
        "triggered": captured.triggered,
        "waited_secs": round2(captured.waited_secs),
        "dropped_frames": captured.dropped_frames,
        "master_mute": master_mute,
        "silent": analysis.silent,
        "peak_dbfs": analysis.peak_dbfs,
        "rms_dbfs": analysis.rms_dbfs,
        "crest_db": analysis.crest_db,
        "clipped": analysis.clipped,
        "near_ceiling_pct": analysis.near_ceiling_pct,
        "stereo_correlation": analysis.stereo_correlation,
        "lr_balance_db": analysis.lr_balance_db,
        "spectral_centroid_hz": analysis.spectral_centroid_hz,
        "fundamental_hz": analysis.fundamental_hz,
        "bands_db": analysis.bands_db,
    });
    if let Some(dev) = &captured.monitor_device {
        meta["monitor_device"] = json!(dev);
    }

    EncodedCapture {
        meta,
        audio_base64,
        wav_bytes,
    }
}

/// Package a capture for direct local MCP consumption.
pub fn encode_capture(
    captured: &CapturedAudio,
    opts: &CaptureOptions,
    master_mute: bool,
) -> EncodedCapture {
    encode_capture_inner(captured, opts, master_mute, false)
}

/// Package a capture for Unix-socket bridge transfer (includes base64 when
/// `save_wav` is requested so the MCP client process can save the file).
pub fn encode_capture_for_wire(
    captured: &CapturedAudio,
    opts: &CaptureOptions,
    master_mute: bool,
) -> EncodedCapture {
    encode_capture_inner(captured, opts, master_mute, true)
}

fn monitor_wav_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("kabelsalat-monitor");
        }
    }
    std::env::temp_dir().join("kabelsalat-monitor")
}

/// Save a captured WAV to `$XDG_RUNTIME_DIR/kabelsalat-monitor` (or temp dir
/// fallback), pruning old captures so at most 5 remain.
pub fn save_monitor_wav(wav: &[u8]) -> Result<PathBuf, String> {
    save_monitor_wav_in(&monitor_wav_dir(), wav)
}

fn save_monitor_wav_in(dir: &std::path::Path, wav: &[u8]) -> Result<PathBuf, String> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    std::fs::create_dir_all(dir)
        .map_err(|e| format!("creating monitor WAV dir {}: {e}", dir.display()))?;
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let path = dir.join(format!("master-{ms}-{seq}.wav"));
    std::fs::write(&path, wav)
        .map_err(|e| format!("writing monitor WAV {}: {e}", path.display()))?;

    if let Ok(entries) = std::fs::read_dir(dir) {
        let mut wavs: Vec<(SystemTime, PathBuf)> = entries
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let p = e.path();
                if p.extension().is_some_and(|x| x == "wav") {
                    let t = e
                        .metadata()
                        .ok()
                        .and_then(|m| m.modified().ok())
                        .unwrap_or(UNIX_EPOCH);
                    Some((t, p))
                } else {
                    None
                }
            })
            .collect();
        if wavs.len() > MAX_SAVED_WAVS {
            wavs.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            let drop_count = wavs.len() - MAX_SAVED_WAVS;
            for (_, old) in wavs.into_iter().take(drop_count) {
                let _ = std::fs::remove_file(old);
            }
        }
    }

    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine_stereo(sr: u32, secs: f32, freq: f32, amp_l: f32, amp_r: f32) -> Clip {
        let frames = (sr as f32 * secs) as usize;
        let mut samples = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let v = (2.0 * PI * freq as f64 * i as f64 / sr as f64).sin() as f32;
            samples.push(v * amp_l);
            samples.push(v * amp_r);
        }
        Clip {
            sample_rate: sr,
            channels: 2,
            samples,
        }
    }

    #[test]
    fn base64_roundtrips_rfc4648_vectors_and_all_bytes() {
        for (plain, encoded) in [
            (&b""[..], ""),
            (&b"f"[..], "Zg=="),
            (&b"fo"[..], "Zm8="),
            (&b"foo"[..], "Zm9v"),
            (&b"foob"[..], "Zm9vYg=="),
            (&b"fooba"[..], "Zm9vYmE="),
            (&b"foobar"[..], "Zm9vYmFy"),
        ] {
            assert_eq!(base64_encode(plain), encoded);
            assert_eq!(base64_decode(encoded).unwrap(), plain);
        }
        let all: Vec<u8> = (0..=255).collect();
        assert_eq!(base64_decode(&base64_encode(&all)).unwrap(), all);
        assert!(base64_decode("abc").is_err());
        assert!(base64_decode("a=bc").is_err());
    }

    #[test]
    fn master_tap_idle_armed_silence_and_drop_count() {
        let (mut tap, cap) = tap(1000);
        // Idle pushes do nothing and never count as dropped.
        tap.push_stereo(&[0.5, -0.5, 0.25, -0.25], 2);
        tap.push_silence(16);
        assert_eq!(cap.dropped_frames.load(Ordering::Relaxed), 0);

        let armed = cap.arm().expect("arm");
        assert!(cap.arm().is_err(), "concurrent arm must be rejected");
        tap.push_stereo(&[0.25, -0.25, 0.5, -0.5], 2);
        tap.push_silence(2);
        let opts = CaptureRequest {
            seconds: Some(0.25),
            ..Default::default()
        }
        .validate()
        .unwrap();
        // Verify silence + stereo data landed in ring.
        let mut drained = Vec::new();
        let mut armed = armed;
        assert_eq!(armed.drain_stereo(&mut drained), 8);
        assert_eq!(drained, vec![0.25, -0.25, 0.5, -0.5, 0.0, 0.0, 0.0, 0.0]);
        drop(armed);
        assert!(!cap.armed.load(Ordering::Relaxed), "drop disarms tap");

        // Re-arming succeeds and filling beyond capacity increments dropped_frames.
        let _armed2 = cap.arm().expect("re-arm after drop");
        let big = vec![0.1f32; 1000 * 2 * (RING_SECS + 1) * 2];
        tap.push_stereo(&big, 2);
        assert!(cap.dropped_frames.load(Ordering::Relaxed) > 0);
        drop(_armed2);
        let _ = opts;
    }

    #[test]
    fn wait_for_signal_preserves_preroll_and_times_out_cleanly() {
        let sr = 8000u32;
        let (mut tap_tx, cap) = tap(sr);
        let opts = CaptureRequest {
            seconds: Some(0.3),
            wait_for_signal: Some(true),
            wait_secs: Some(0.5),
            threshold_db: Some(-40.0),
            ..Default::default()
        }
        .validate()
        .unwrap();

        let producer = std::thread::spawn(move || {
            // 200 ms of quiet audio (below threshold, tagged with tiny value 0.001 so we can detect pre-roll).
            let quiet = vec![0.001f32; (sr as usize / 5) * 2];
            for chunk in quiet.chunks(256) {
                tap_tx.push_stereo(chunk, 2);
                std::thread::sleep(Duration::from_millis(8));
            }
            // 350 ms of loud signal (0.5).
            let loud = vec![0.5f32; ((sr as usize * 35) / 100) * 2];
            for chunk in loud.chunks(256) {
                tap_tx.push_stereo(chunk, 2);
                std::thread::sleep(Duration::from_millis(8));
            }
        });
        let captured = cap.arm().unwrap().record(&opts).unwrap();
        producer.join().unwrap();
        assert!(captured.triggered, "threshold hit must trigger capture");
        // First samples should come from the quiet pre-roll (0.001), not start directly on 0.5.
        assert!(captured.clip.samples[0].abs() < 0.01, "pre-roll preserved before attack");
        assert!(
            captured.clip.samples.iter().any(|&s| (s - 0.5).abs() < 1e-6),
            "post-trigger signal captured"
        );

        // Timeout on continuous silence returns triggered=false and empty clip.
        let (mut tap2, cap2) = tap(sr);
        let producer2 = std::thread::spawn(move || {
            let silence = vec![0.0f32; 256];
            for _ in 0..45 {
                tap2.push_stereo(&silence, 2);
                std::thread::sleep(Duration::from_millis(15));
            }
        });
        let timed_out = cap2.arm().unwrap().record(&opts).unwrap();
        producer2.join().unwrap();
        assert!(!timed_out.triggered);
        assert!(timed_out.clip.samples.is_empty());
        let enc = encode_capture(&timed_out, &opts, false);
        assert_eq!(enc.meta["triggered"], json!(false));
        assert_eq!(enc.meta["silent"], json!(true));
        assert!(enc.audio_base64.is_none());
    }

    #[test]
    fn downsampler_attenuates_above_nyquist_without_aliasing() {
        let sr = 48_000u32;
        let frames = sr as usize;
        let mut samples = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let t = i as f64 / sr as f64;
            let s = (0.4 * (2.0 * PI * 440.0 * t).sin() + 0.4 * (2.0 * PI * 18_000.0 * t).sin()) as f32;
            samples.push(s);
            samples.push(s);
        }
        let clip = Clip {
            sample_rate: sr,
            channels: 2,
            samples,
        };
        let down = format_clip(&clip, 24_000, false);
        assert_eq!(down.sample_rate, 24_000);
        assert_eq!(down.channels, 1);
        let spec = Spectrum::of(&down.samples, 24_000.0);
        // 18 kHz would fold to 6 kHz at 24 kHz sample rate without anti-aliasing.
        assert!(spec.band_share(300.0, 600.0) > 0.95, "440 Hz kept cleanly");
        assert!(
            spec.band_share(5_500.0, 6_500.0) < 0.01,
            "18 kHz attenuated before downsampling (no 6 kHz alias)"
        );
    }

    #[test]
    fn master_analysis_measures_sine_phase_clip_and_silence() {
        let mono_sine = sine_stereo(48_000, 0.5, 440.0, 0.5, 0.5);
        let a = MasterAnalysis::of(&mono_sine);
        assert!(!a.silent);
        assert!((a.peak_dbfs - (-6.0)).abs() < 0.2, "peak {}", a.peak_dbfs);
        assert!((a.rms_dbfs - (-9.0)).abs() < 0.2, "rms {}", a.rms_dbfs);
        assert!((a.crest_db - 3.0).abs() < 0.2, "crest {}", a.crest_db);
        assert!(!a.clipped);
        assert_eq!(a.stereo_correlation, Some(1.0));
        assert_eq!(a.lr_balance_db, Some(0.0));
        assert!((a.fundamental_hz.unwrap() - 440.0).abs() < 2.0);
        assert!(a.bands_db.low_mid_120_500hz > a.bands_db.high_gt_4khz + 20.0);

        let inv = sine_stereo(48_000, 0.25, 440.0, 0.5, -0.5);
        assert_eq!(MasterAnalysis::of(&inv).stereo_correlation, Some(-1.0));

        let clipped_clip = Clip {
            sample_rate: 48_000,
            channels: 2,
            samples: sine_stereo(48_000, 0.25, 440.0, 1.5, 1.5)
                .samples
                .into_iter()
                .map(|s| s.clamp(-1.0, 1.0))
                .collect(),
        };
        assert!(MasterAnalysis::of(&clipped_clip).clipped);

        let silent_clip = Clip {
            sample_rate: 48_000,
            channels: 2,
            samples: vec![0.0; 4800],
        };
        let sa = MasterAnalysis::of(&silent_clip);
        assert!(sa.silent);
        assert_eq!(sa.stereo_correlation, None);
        assert_eq!(sa.lr_balance_db, None);
        assert_eq!(sa.fundamental_hz, None);
    }

    #[test]
    fn save_monitor_wav_prunes_to_five_newest() {
        let dir = std::env::temp_dir().join(format!("ksalat-monitor-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for i in 0..8 {
            let p = save_monitor_wav_in(&dir, format!("wav{i}").as_bytes()).unwrap();
            assert!(p.exists());
            std::thread::sleep(Duration::from_millis(2));
        }
        let remaining: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .collect();
        assert_eq!(remaining.len(), MAX_SAVED_WAVS);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn capture_source_parses_aliases_and_rejects_invalid() {
        assert_eq!(CaptureSource::parse(None).unwrap(), CaptureSource::Master);
        assert_eq!(CaptureSource::parse(Some("")).unwrap(), CaptureSource::Master);
        assert_eq!(CaptureSource::parse(Some("master")).unwrap(), CaptureSource::Master);
        assert_eq!(CaptureSource::parse(Some("Master_Out")).unwrap(), CaptureSource::Master);
        assert_eq!(CaptureSource::parse(Some("system")).unwrap(), CaptureSource::System);
        assert_eq!(CaptureSource::parse(Some("SYSTEM_OUT")).unwrap(), CaptureSource::System);
        assert_eq!(CaptureSource::parse(Some("desktop")).unwrap(), CaptureSource::System);
        assert!(CaptureSource::parse(Some("bogus")).is_err());

        let req = CaptureRequest {
            source: Some("system".into()),
            device: Some("  my-sink  ".into()),
            ..Default::default()
        };
        let opts = req.validate().unwrap();
        assert_eq!(opts.source, CaptureSource::System);
        assert_eq!(opts.device.as_deref(), Some("my-sink"));
    }

    #[test]
    fn resolve_monitor_source_name_handles_device_default_and_monitor_suffix() {
        assert_eq!(
            resolve_monitor_source_name(Some("alsa_out"), Some("fallback")).unwrap(),
            "alsa_out.monitor"
        );
        assert_eq!(
            resolve_monitor_source_name(Some("alsa_out.monitor"), None).unwrap(),
            "alsa_out.monitor"
        );
        assert_eq!(
            resolve_monitor_source_name(Some("   "), Some("default_sink\n")).unwrap(),
            "default_sink.monitor"
        );
        assert_eq!(
            resolve_monitor_source_name(None, Some("default_sink.monitor\n")).unwrap(),
            "default_sink.monitor"
        );
        assert!(resolve_monitor_source_name(None, None).is_err());
        assert!(resolve_monitor_source_name(Some(""), Some("  \n")).is_err());
    }

    struct ChunkedReader {
        bytes: Vec<u8>,
        pos: usize,
        chunk_size: usize,
    }

    impl Read for ChunkedReader {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.pos >= self.bytes.len() {
                return Ok(0);
            }
            let take = buf.len().min(self.chunk_size).min(self.bytes.len() - self.pos);
            buf[..take].copy_from_slice(&self.bytes[self.pos..self.pos + take]);
            self.pos += take;
            Ok(take)
        }
    }

    #[test]
    fn record_system_from_reader_handles_partial_reads_and_wait_trigger() {
        let sr = 8000u32;
        let encode_bytes = |samples: &[f32]| -> Vec<u8> {
            let mut b = Vec::with_capacity(samples.len() * 4);
            for &s in samples {
                b.extend_from_slice(&s.to_le_bytes());
            }
            b
        };

        // Immediate capture with unaligned 13-byte chunks.
        let mut imm_samples = Vec::new();
        for i in 0..(sr as usize / 2) {
            let v = 0.5 * (2.0 * PI * 440.0 * i as f64 / sr as f64).sin() as f32;
            imm_samples.push(v);
            imm_samples.push(v);
        }
        let imm_opts = CaptureRequest {
            source: Some("system".into()),
            seconds: Some(0.3),
            ..Default::default()
        }
        .validate()
        .unwrap();
        let imm_reader = ChunkedReader {
            bytes: encode_bytes(&imm_samples),
            pos: 0,
            chunk_size: 13,
        };
        let imm = record_system_from_reader(imm_reader, sr, &imm_opts, "test_sink.monitor".into())
            .expect("immediate system capture");
        assert_eq!(imm.monitor_device.as_deref(), Some("test_sink.monitor"));
        let enc = encode_capture(&imm, &imm_opts, false);
        assert_eq!(enc.meta["source"], json!("system"));
        assert_eq!(enc.meta["monitor_device"], json!("test_sink.monitor"));
        assert_eq!(enc.meta["silent"], json!(false));
        let freq = enc.meta["fundamental_hz"].as_f64().unwrap();
        assert!((freq - 440.0).abs() < 4.0, "expected ~440 Hz, got {freq}");

        // Wait-for-signal capture preserving pre-roll across 13-byte chunks.
        let mut trig_samples = vec![0.001f32; (sr as usize / 5) * 2];
        trig_samples.extend(vec![0.5f32; ((sr as usize * 35) / 100) * 2]);
        let trig_opts = CaptureRequest {
            source: Some("system".into()),
            seconds: Some(0.3),
            wait_for_signal: Some(true),
            wait_secs: Some(0.5),
            threshold_db: Some(-40.0),
            ..Default::default()
        }
        .validate()
        .unwrap();
        let trig_reader = ChunkedReader {
            bytes: encode_bytes(&trig_samples),
            pos: 0,
            chunk_size: 13,
        };
        let trig = record_system_from_reader(trig_reader, sr, &trig_opts, "test_sink.monitor".into())
            .expect("triggered system capture");
        assert!(trig.triggered, "threshold hit must trigger capture");
        assert_eq!(trig.monitor_device.as_deref(), Some("test_sink.monitor"));
        assert!(trig.clip.samples[0].abs() < 0.01, "pre-roll preserved before attack");
        assert!(trig.clip.samples.iter().any(|&s| (s - 0.5).abs() < 1e-6));
    }
}
