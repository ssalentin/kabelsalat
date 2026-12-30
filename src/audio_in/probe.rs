//! Exercise the selected input and output through the actual capture ring
//! and the Audio In monitor graph. No input samples leave the process or
//! reach the speakers. The hardware runner also verifies both process links.
use super::{list_input_devices, open_observed, sh};
use crate::audio_backend::{self, AudioBackendChoice, StreamFault};
use crate::control::{command_bus, name_bytes, AudioInChannel, Command, Graph, NodeKind};
use crate::engine::{GraphEngine, P_AUDIO_IN_MONITOR};
use anyhow::{bail, ensure, Context, Result};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};

const RATE: u32 = 48_000;
const MEASURE: Duration = Duration::from_secs(6);

#[derive(Default)]
pub(super) struct Counters {
    batches: AtomicU64,
    captured: AtomicU64,
    overflow: AtomicU64,
    callbacks: AtomicU64,
    rendered: AtomicU64,
    quantum: AtomicU64,
    starved: AtomicU64,
    corrections: AtomicU64,
    fill: AtomicU64,
    lost: AtomicBool,
}

impl Counters {
    pub(super) fn input(&self, frames: usize, dropped: usize) {
        if frames > 0 {
            self.batches.fetch_add(1, Relaxed);
            self.captured.fetch_add(frames as u64, Relaxed);
            self.overflow.fetch_add(dropped as u64, Relaxed);
        }
    }

    fn snapshot(&self) -> [u64; 7] {
        [
            &self.batches,
            &self.captured,
            &self.overflow,
            &self.callbacks,
            &self.rendered,
            &self.starved,
            &self.corrections,
        ]
        .map(|c| c.load(Relaxed))
    }
}

fn endpoints(mut args: impl Iterator<Item = String>) -> Result<(String, String)> {
    let (mut source, mut sink) = (None, None);
    while let Some(flag) = args.next() {
        let v = args.next().filter(|v| !v.trim().is_empty() && !v.starts_with('-')).context("Missing node name")?;
        match flag.as_str() {
            "--source" if source.is_none() && !v.ends_with(".monitor") => source = Some(v),
            "--sink" if sink.is_none() => sink = Some(v),
            _ => bail!("Specify one input and one output with --source NAME --sink NAME"),
        }
    }
    source.zip(sink).context("Both --source and --sink are required")
}

fn complete(frames: u64, elapsed: Duration) -> bool {
    let expected = elapsed.as_secs_f64() * f64::from(RATE);
    elapsed >= MEASURE && (0.99..=1.01).contains(&(frames as f64 / expected))
}

pub(super) fn run(args: impl Iterator<Item = String>) -> Result<()> {
    let (source, sink) = endpoints(args)?;
    let outputs = sh(&["pactl", "-f", "json", "list", "sinks"]).context("Cannot enumerate outputs")?;
    ensure!(crate::audio_out::parse_sinks(&outputs, "").iter().any(|d| d.raw == sink), "Unknown output node");
    ensure!(list_input_devices().iter().any(|d| d.raw == source), "Unknown input node");
    let buffer = crate::bridge::BUFFER_FRAMES;
    let stats = Arc::new(Counters::default());
    let cap = open_observed(Some(&source), RATE, buffer, Some(stats.clone())).context("Cannot open selected input")?;
    eprintln!("audio-in-test: capture pid {}", cap.stream.0.id());

    let mut graph = Graph::default();
    let node = graph
        .add_node(NodeKind::AudioIn { device: Some(source), channels: AudioInChannel::Stereo }, name_bytes("AUDIO IN"));
    graph.add_node(NodeKind::MasterOut, name_bytes("MASTER"));
    let (mut bus, drain) = command_bus();
    let mut engine = GraphEngine::new(graph, drain, f64::from(RATE), vec![]);
    let (mut tx, rx) = rtrb::RingBuffer::new(1);
    engine.set_audio_in_channel(rx);
    ensure!(tx.push((node, cap.engine_rx)).is_ok(), "Cannot attach the capture ring");
    ensure!(bus.send(Command::SetParam { node, param: P_AUDIO_IN_MONITOR, value: 1.0 }), "Cannot enable monitoring");

    let out = stats.clone();
    let faults = stats.clone();
    let stream = audio_backend::open_probe(
        AudioBackendChoice::PipeWire,
        Some(&sink),
        f64::from(RATE),
        buffer,
        Box::new(move |samples, ch, _| {
            engine.render(samples, ch);
            samples.fill(0.0);
            let frames = (samples.len() / ch) as u64;
            out.rendered.fetch_add(frames, Relaxed);
            out.callbacks.fetch_add(1, Relaxed);
            out.quantum.store(frames, Relaxed);
            if let Some((removed, starved, added, fill)) = engine.audio_in_status(node) {
                out.starved.store(starved / 2, Relaxed);
                out.corrections.store(removed + added, Relaxed);
                out.fill.store(fill as u64, Relaxed);
            }
        }),
        Box::new(move |fault| {
            if matches!(fault, StreamFault::Lost(_)) {
                faults.lost.store(true, Relaxed);
            }
        }),
    )?;
    let connected = || cap.live.load(Relaxed) && !stats.lost.load(Relaxed);
    let warmup = Instant::now();
    while stats.captured.load(Relaxed) < u64::from(RATE) / 2 || stats.rendered.load(Relaxed) < u64::from(RATE) / 2 {
        ensure!(connected() && warmup.elapsed() < Duration::from_secs(5), "No sustained input and output");
        std::thread::sleep(Duration::from_millis(10));
    }
    let before = stats.snapshot();
    let start = Instant::now();
    std::thread::sleep(MEASURE);
    let elapsed = start.elapsed();
    let after = stats.snapshot();
    let [batches, captured, dropped, callbacks, rendered, starved, drift] =
        std::array::from_fn(|i| after[i].saturating_sub(before[i]));
    let live = connected();
    let quantum = stats.quantum.load(Relaxed);
    let fill = stats.fill.load(Relaxed);
    drop(stream);
    drop(cap.stream);
    println!("input batches: {batches}");
    println!("output callbacks: {callbacks}");
    println!("sample rate: {RATE} Hz, quantum: {quantum} frames");
    println!("input frames: {captured}, output frames: {rendered}, seconds: {:.3}", elapsed.as_secs_f64());
    println!("ring: {dropped} dropped (full), {starved} starved (empty), {drift} drift corrections, fill {fill}");
    ensure!(
        live && complete(captured, elapsed) && complete(rendered, elapsed) && quantum > 0,
        "The named streams did not both run continuously"
    );
    ensure!(dropped < captured / 100 && starved < rendered / 100, "Excessive input loss or starvation");
    println!("audio-in-test: OK — named PipeWire capture and playback, silent at the device");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_or_ambiguous_endpoint_never_selects_the_system_default() {
        let parse = |args: &[&str]| endpoints(args.iter().map(|s| s.to_string()));
        assert_eq!(parse(&["--sink", "out", "--source", "in"]).unwrap(), ("in".into(), "out".into()));
        assert!(parse(&["--sink", "out"]).is_err());
        assert!(parse(&["--source", "in"]).is_err());
        assert!(parse(&["--source", "out.monitor", "--sink", "out"]).is_err());
        assert!(parse(&["--source", "in", "--source", "in", "--sink", "out"]).is_err());
        assert!(parse(&["--source", "in", "--sink", " "]).is_err());
    }

    #[test]
    fn silent_capture_counts_only_real_batches_and_requires_sustained_callbacks() {
        let stats = Counters::default();
        stats.input(0, 0);
        stats.input(256, 2);
        stats.input(512, 0);
        assert_eq!(stats.snapshot(), [2, 768, 2, 0, 0, 0, 0]);
        assert!(complete(288_000, MEASURE));
        assert!(!complete(0, MEASURE));
        assert!(!complete(240_000, MEASURE));
        assert!(!complete(288_000, Duration::from_secs(7)));
        assert!(!complete(96_000, Duration::from_secs(2)));
    }
}
