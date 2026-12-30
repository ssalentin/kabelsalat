//! Unattended live-backend checks. Feed the exact app hardware entry point,
//! use the saved graph, patch bytes and port mappings, never open an editor,
//! and meter the worker outputs before silencing the device buffer.
pub(crate) mod capture;

use super::{hw_midi_in, DemoApp, Graph, GraphEngine, HostedClapMain, NodeKind, VOICE_RING};
use crate::audio_backend::{self, AudioBackendChoice, StreamFault};
use crate::control::{command_bus, instrument_rig_graph, ClapId, NodeId};
use crate::matrix::{CcTarget, SourceId};
use crate::session::Session;
use anyhow::{bail, ensure, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const DEXED: &str = "com.digital-suburban.dexed";
const SR: f64 = 48_000.;

#[derive(Clone, Debug, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Event {
    ms: u64,
    bytes: Vec<u8>,
}

struct Options {
    session: Option<PathBuf>,
    midi: Option<PathBuf>,
    input: u32,
    compare: bool,
    seconds: u64,
    buffer: u32,
    backend: AudioBackendChoice,
    device: Option<String>,
}

impl Options {
    fn parse(mut args: impl Iterator<Item = String>) -> Result<Self> {
        let (mut dexed, mut compare) = (false, false);
        let (mut session, mut midi, mut input, mut backend, mut device) = (None, None, None, None, None);
        let mut seconds = 60;
        let mut buffer = crate::bridge::BUFFER_FRAMES;
        while let Some(flag) = args.next() {
            let mut value = || args.next().with_context(|| format!("{flag} requires a value"));
            match flag.as_str() {
                "--dexed" => dexed = true,
                "--session" => session = Some(PathBuf::from(value()?)),
                "--midi" => midi = Some(PathBuf::from(value()?)),
                "--compare-breath" => compare = true,
                "--seconds" => seconds = value()?.parse()?,
                "--buffer" => buffer = value()?.parse()?,
                "--backend" => backend = Some(AudioBackendChoice::parse(&value()?).context("Unknown backend")?),
                "--device" => device = Some(value()?),
                "--device-id" => input = Some(value()?.parse::<u32>()?),
                _ => bail!("Unknown live-input-test argument {flag}"),
            }
        }
        let backend = backend.context("Choose --backend pipewire|alsa|jack")?;
        ensure!(backend != AudioBackendChoice::Auto, "Choose one explicit audio backend");
        ensure!((2..=3600).contains(&seconds), "Choose a duration between 2 and 3600 seconds");
        if dexed {
            ensure!(
                session.is_none() && midi.is_none() && input.is_none() && !compare,
                "Use either --dexed or a captured input with a session"
            );
        } else {
            ensure!(
                session.is_some() && midi.is_some() && input.is_some(),
                "Supply --dexed or --session PATH --midi PATH --device-id N"
            );
        }
        let input = input.unwrap_or(0);
        ensure!(input < crate::engine::MAX_HW_DEVICES, "Invalid hardware input index");
        ensure!(crate::bridge::valid_buffer_frames(buffer), "Choose a supported audio buffer size in frames");
        Ok(Self { session, midi, input, compare, seconds, buffer, backend, device })
    }

    fn load(&self) -> Result<(Session, Vec<Event>)> {
        if let (Some(path), Some(events)) = (&self.session, &self.midi) {
            let s = Session::load(path)?;
            let capture: Vec<Event> = serde_json::from_slice(&std::fs::read(events)?)?;
            // apply_session re-bases per-rack node ids. Compare the meter
            // targets in the same id space even after deleting a rack.
            return Ok((super::canonical_rig_session(&s), capture));
        }
        let graph = instrument_rig_graph(NodeKind::Clap { plugin_id: ClapId::new(DEXED) }, "Dexed");
        // Repeat the same isolated key to keep the tested worker active.
        let mut events = Vec::new();
        for n in 0..self.seconds {
            events.push(Event { ms: n * 1000, bytes: vec![0x90, 60, 90] });
            events.push(Event { ms: n * 1000 + 750, bytes: vec![0x80, 60, 0] });
        }
        Ok((Session::new("Dexed scheduling check", graph), events))
    }
}

/// A partial capture can conceal a channel mismatch or a dropped release.
fn validate(events: &[Event], seconds: u64, compare: bool) -> Result<u16> {
    let mut notes = [0u128; 16];
    let (mut seen, mut breath, mut last) = (0u16, 0u16, 0);
    for ev in events {
        ensure!(ev.ms >= last && ev.ms < seconds * 1000 - 100, "Unordered or incomplete MIDI capture");
        last = ev.ms;
        let status = *ev.bytes.first().context("Empty message")?;
        let channel = (status & 15) as usize;
        let kind = status & 0xf0;
        ensure!(
            (0x80..=0xe0).contains(&kind)
                && ev.bytes.len() == if matches!(kind, 0xc0 | 0xd0) { 2 } else { 3 }
                && ev.bytes[1..].iter().all(|&b| b < 128),
            "Invalid channel message at {} ms",
            ev.ms
        );
        let number = ev.bytes[1];
        match kind {
            0x90 if ev.bytes[2] > 0 => {
                ensure!(notes[channel] & (1u128 << number) == 0, "Overlapping note-on without release");
                notes[channel] |= 1u128 << number;
                seen |= 1 << channel;
            }
            0x80 | 0x90 => {
                ensure!(notes[channel] & (1u128 << number) != 0, "Note-off without matching note-on");
                notes[channel] &= !(1u128 << number);
            }
            0xb0 if number == 2 && ev.bytes[2] > 0 => breath |= 1 << channel,
            _ => {}
        }
    }
    ensure!(seen != 0 && notes == [0; 16], "The capture needs a key press and all matching note-offs");
    if compare {
        ensure!(seen & breath == seen, "Missing positive CC2 breath on a played channel");
    }
    Ok(seen)
}

/// Remove only real breath mappings in the second, in-memory copy. Preserve
/// channel/key filters, the same source, and other performance mappings.
fn remove_breath(s: &mut Session, input: u32, channels: u16) -> Result<Vec<NodeId>> {
    let mut rules = s.saved_rules()?;
    let mut mapped = Vec::new();
    for r in &mut rules {
        if !r.edit.enabled
            || r.source != SourceId::Hardware(input)
            || r.edit.channel.is_some_and(|c| channels & (1 << c) == 0)
        {
            continue;
        }
        let before = r.edit.cc_map.len();
        r.edit.cc_map.retain(|m| !matches!(m.cc, 2 | 34) || m.target != CcTarget::PluginParam);
        if r.edit.cc_map.len() != before && !mapped.contains(&r.dest) {
            mapped.push(r.dest);
        }
    }
    ensure!(!mapped.is_empty(), "No saved breath-to-parameter binding matches this hardware source and channel");
    s.set_matrix(Some(serde_json::to_value(rules)?));
    Ok(mapped)
}

#[derive(Default)]
struct StreamStats {
    frames: AtomicU64,
    xruns: AtomicU32,
    lost: AtomicBool,
    invalid: AtomicBool,
    recording: AtomicBool,
    callbacks: AtomicU64,
    render_max_ns: AtomicU64,
    over_budget: AtomicU64,
    loader_failure: AtomicBool,
}

impl StreamStats {
    fn record_render(&self, frames: usize, duration: Duration) {
        let ns = duration.as_nanos() as u64;
        self.callbacks.fetch_add(1, Relaxed);
        self.render_max_ns.fetch_max(ns, Relaxed);
        if ns > frames as u64 * 1_000_000_000 / SR as u64 {
            self.over_budget.fetch_add(1, Relaxed);
        }
    }
}

fn worker_report(node: NodeId, pid: u32, rows: &[crate::engine_info::NodeTime]) -> Value {
    // All process inspection happens on the control thread, outside the measured interval.
    let policy = crate::host::sandbox::worker_audio_policy(pid);
    let rt = policy.map(|p| matches!(p, libc::SCHED_FIFO | libc::SCHED_RR));
    let timing = rows.iter().find(|r| r.node == node);
    json!({
        "node":node,"worker_pid":pid,"policy":policy,"realtime":rt,
        "max_us":timing.map(|r| r.max_ns as f64 / 1000.),
        "smoothed_us":timing.map(|r| r.avg_ns as f64 / 1000.)
    })
}

fn prepare(s: &Session, input: u32, buffer: u32) -> Result<(DemoApp, GraphEngine, u32)> {
    ensure!(crate::host::sandbox_enabled(), "Enable plugin sandboxing for this check");
    let (bus, drain) = command_bus();
    let mut engine = GraphEngine::new(Graph::default(), drain, SR, vec![]);
    let mut app = DemoApp::new_app(None, false);
    app.base_graph = Graph::default();
    let (tx, rx) = rtrb::RingBuffer::new(VOICE_RING);
    let (back, retire) = rtrb::RingBuffer::new(VOICE_RING);
    engine.set_voice_channels(rx, back);
    engine.spawn_lv2_loader();
    app.lv2_loader_client = engine.lv2_loader_client();
    app.attach_engine(vec![], vec![], vec![], SR, tx, retire, Arc::new(Mutex::new(bus)));
    *app.hw_direct.bus.lock().unwrap() = app.bus.clone();
    app.hw_direct.set_keys_vel(1.);
    let port = app.hw_index_map(s.hw_ports()).get(input);
    ensure!(port < crate::engine::MAX_HW_DEVICES, "The saved input cannot be placed");
    app.apply_session(s)?;
    ensure!(
        app.unrestored_patches.is_empty() && s.load_warnings.is_empty(),
        "The session has missing state or load repairs"
    );
    let expected = app.lv2_states.len() as u64;
    let mut buf = vec![0f32; buffer as usize * 2];
    let started = Instant::now();
    for i in 0.. {
        engine.render(&mut buf, 2);
        if i >= 4 && !engine.has_lv2_in_flight() && engine.lv2_states().0 >= expected {
            break;
        }
        ensure!(started.elapsed() < Duration::from_secs(60), "Timed out loading the session");
        std::thread::sleep(Duration::from_millis(5));
    }
    for n in &app.base_graph.nodes {
        if n.kind.is_hosted_voice() || matches!(n.kind, NodeKind::Lv2 { .. }) {
            ensure!(engine.node_out(n.id).is_some(), "Unit {} could not be loaded. {}", n.id, app.plugin_msg);
        }
    }
    let (answers, restored) = engine.lv2_states();
    ensure!(answers == expected && restored == expected, "An LV2 patch failed to restore");
    Ok((app, engine, port))
}

fn run_pass(o: &Options, s: &Session, events: &[Event], required: &[NodeId]) -> Result<Value> {
    let (mut app, mut engine, port) = prepare(s, o.input, o.buffer)?;
    let times = engine.node_times_handle();
    let queues = app.hw_queues();
    let mut list = Vec::new();
    for n in &app.base_graph.nodes {
        let Some(id) = n.kind.voice_plugin_key() else {
            continue;
        };
        let slot =
            app.voice_slot_of_node(n.id).and_then(|i| app.clap_pool_idx(i)).context("Missing instrument slot")?;
        let pid = match &app._surge_main[slot] {
            HostedClapMain::Sandbox(worker) => Some(worker.worker_pid()),
            _ if crate::factory::kind_of(&id).is_some() => None,
            _ => bail!("Expected a sandboxed worker for {id}"),
        };
        list.push((n.id, id, pid, Arc::new(AtomicU32::new(0))));
    }
    ensure!(!list.is_empty(), "No instrument loaded");
    let mut workers: Vec<_> = list.iter().filter_map(|(n, _, pid, _)| pid.map(|p| (*n, p))).collect();
    for node in engine.lv2_attached() {
        let pid = engine.lv2_worker_pid(node).context("Expected a sandboxed effect worker")?;
        workers.push((node, pid));
    }
    let meters: Vec<_> = list.iter().map(|(n, _, _, peak)| (*n, peak.clone())).collect();
    let stats = Arc::new(StreamStats::default());
    let measurements = stats.clone();
    let faults = stats.clone();
    let stream = audio_backend::open_probe(
        o.backend,
        o.device.as_deref(),
        SR,
        o.buffer,
        Box::new(move |buf, ch, _| {
            let start = Instant::now();
            engine.render(buf, ch);
            let frames = buf.len() / ch;
            if engine.had_lv2_failure() {
                measurements.loader_failure.store(true, Relaxed);
            }
            if measurements.recording.load(Relaxed) {
                measurements.record_render(frames, start.elapsed());
                for (node, peak) in &meters {
                    if let Some(data) = engine.node_out(*node) {
                        let mut high = 0f32;
                        for &val in data.iter().take(frames * 2) {
                            if !val.is_finite() {
                                measurements.invalid.store(true, Relaxed);
                            }
                            high = high.max(val.abs());
                        }
                        peak.fetch_max(high.to_bits(), Relaxed);
                    }
                }
            }
            // No physical output from an unattended instrument check.
            buf.fill(0.);
            measurements.frames.fetch_add(frames as u64, Relaxed);
        }),
        Box::new(move |f| match f {
            StreamFault::Xrun(_) => {
                faults.xruns.fetch_add(1, Relaxed);
            }
            StreamFault::Lost(_) => faults.lost.store(true, Relaxed),
        }),
    )?;
    ensure!(
        stream.backend.as_str() == o.backend.as_str() && stream.sample_rate == SR,
        "Unexpected backend or sample rate"
    );
    let warmup = Instant::now();
    while stats.frames.load(Relaxed) < SR as u64 / 4 {
        ensure!(!stats.lost.load(Relaxed) && warmup.elapsed() < Duration::from_secs(8), "No live callback");
        std::thread::sleep(Duration::from_millis(5));
    }
    for (_, pid) in &workers {
        eprintln!("live-input-test: worker {pid}");
    }
    times.reset_peaks();
    let frames_start = stats.frames.load(Relaxed);
    let late_start = crate::bridge::PLUGIN_LATE.load(Relaxed);
    let xruns_start = stats.xruns.load(Relaxed);
    let clock_start = stream.pipewire_clock().unwrap_or_default();
    let start = Instant::now();
    stats.recording.store(true, Relaxed);
    let mut next = 0;
    let mut pumped = Instant::now();
    let mut recoveries = Vec::new();
    while start.elapsed() < Duration::from_secs(o.seconds) {
        if stats.lost.load(Relaxed) {
            break;
        }
        while let Some(ev) = events.get(next).filter(|e| e.ms <= start.elapsed().as_millis() as u64) {
            hw_midi_in(port, &ev.bytes, &queues, &app.hw_direct);
            next += 1;
        }
        if pumped.elapsed() >= Duration::from_millis(15) {
            for m in &mut app._surge_main {
                if let Some(message) = m.poll_recovery() {
                    eprintln!("live-input-test: {message}");
                    recoveries.push(message);
                }
                m.pump();
            }
            pumped = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    stats.recording.store(false, Relaxed);
    let seconds = start.elapsed().as_secs_f64();
    let frames = stats.frames.load(Relaxed).saturating_sub(frames_start);
    let clock = stream.pipewire_clock();
    let samples = clock.map(|c| c.samples.saturating_sub(clock_start.samples));
    let xruns = stats.xruns.load(Relaxed).saturating_sub(xruns_start) as u64
        + clock.map_or(0, |c| c.gaps.saturating_sub(clock_start.gaps));
    let late = crate::bridge::PLUGIN_LATE.load(Relaxed).saturating_sub(late_start);
    let (rows, untimed) = times.read();
    let workers: Vec<_> = workers.into_iter().map(|(node, pid)| worker_report(node, pid, &rows)).collect();
    let voices: Vec<_> = list
        .iter()
        .map(|(n, id, pid, peak)| {
            json!({
                "node":n,"plugin_id":id,"worker_pid":pid,"peak":f32::from_bits(peak.load(Relaxed))
            })
        })
        .collect();
    let heard =
        |n: NodeId| list.iter().any(|(node, _, _, peak)| *node == n && f32::from_bits(peak.load(Relaxed)) > 1e-5);
    let active =
        if required.is_empty() { list.iter().any(|(n, ..)| heard(*n)) } else { required.iter().all(|n| heard(*n)) };
    let failed_worker = stats.loader_failure.load(Relaxed)
        || !recoveries.is_empty()
        || app._surge_main.iter().any(|m| matches!(m,HostedClapMain::Sandbox(w) if w.crash_count()!=0));
    let blocks = stats.callbacks.load(Relaxed);
    let over_budget = stats.over_budget.load(Relaxed);
    let passed = active
        && over_budget == 0
        && samples.is_none_or(|n| n >= 2 && n >= blocks * 99 / 100)
        && !failed_worker
        && !stats.invalid.load(Relaxed)
        && !stats.lost.load(Relaxed)
        && next == events.len()
        && late == 0
        && xruns == 0
        && frames >= (o.seconds as f64 * SR * 0.99) as u64;
    let result = json!({"passed":passed,"seconds":seconds,"frames":frames,"blocks":blocks,"backend":stream.backend.as_str(),
        "device":stream.device_label,"quantum":clock.map_or(stream.buffer_frames as u64, |c| c.quantum),"sample_rate":stream.sample_rate,
        "requested_frames":o.buffer,"render_max_us":stats.render_max_ns.load(Relaxed) as f64 / 1000.,
        "budget_overruns":over_budget,"workers":workers,"nodes_not_timed":untimed,
        "host_policy":stream.render_policy(),"host_realtime":stream.render_realtime(),
        "pipewire_clock_samples":samples,"recoveries":recoveries,
        "plugin_late_blocks":late,"xruns":xruns,"events":next,"voices":voices,"worker_failed":failed_worker,
        "source_device_id":o.input,"engine_port":port,"disconnected":stats.lost.load(Relaxed)});
    drop(stream);
    Ok(result)
}

pub fn run(args: impl Iterator<Item = String>) -> Result<()> {
    let o = Options::parse(args)?;
    let (session, events) = o.load()?;
    let channels = validate(&events, o.seconds, o.compare)?;
    let mut comparison = o.compare.then(|| session.clone());
    let targets =
        comparison.as_mut().map(|copy| remove_breath(copy, o.input, channels)).transpose()?.unwrap_or_default();
    eprintln!("live-input-test: pass 1");
    let mut report = run_pass(&o, &session, &events, &targets)?;
    report["channel_mask"] = json!(channels);
    if let Some(copy) = comparison {
        eprintln!("live-input-test: pass 2");
        let unmapped = run_pass(&o, &copy, &events, &targets)?;
        report["passed"] = json!(report["passed"] == true && unmapped["passed"] == true);
        report["unmapped_voices"] = unmapped["voices"].clone();
        report["unmapped"] = unmapped;
        report["breath_targets"] = json!(targets);
    }
    println!("{report}");
    ensure!(report["passed"] == true, "Live input check failed. See the JSON measurements");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn event(ms: u64, bytes: &[u8]) -> Event {
        Event { ms, bytes: bytes.to_vec() }
    }
    #[test]
    fn saved_lv2_patch_is_live_before_worker_measurement_begins() {
        use crate::control::{name_bytes, Lv2Uri};
        let (dir, uri) = crate::lv2::ui::build_fixture_bundle("session-state").unwrap();
        let mut graph = Graph::default();
        let node = graph.add_node(NodeKind::Lv2 { uri: Lv2Uri::new(&uri) }, name_bytes("Gain"));
        let mut session = Session::new("Patched rack", graph);
        session.rig_names.push("Stage left".into());
        let bias = 0.375f32.to_le_bytes().to_vec();
        session.set_plugin_state(node, uri, bias.clone());
        let (app, mut engine, _) = prepare(&session, 0, 256).unwrap();
        assert_eq!(app.lv2_states.get(&node), Some(&bias));
        assert_eq!(engine.lv2_states(), (1, 1));
        assert!(!engine.has_lv2_in_flight());
        let worker = engine.lv2_worker_pid(node).unwrap();
        assert_eq!(engine.lv2_saved_state(node, "urn:kabelsalat:fixture:state_bias").unwrap(), bias);
        for _ in 0..8 {
            engine.render(&mut [0.; 512], 2);
        }
        assert_eq!(engine.lv2_worker_pid(node), Some(worker));
        drop(app);
        drop(engine);
        crate::lv2::remove_bundle(&dir);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn supported_buffers_use_the_negotiated_quantum_for_deadlines() {
        let parse = |extra: &[&str]| {
            Options::parse(
                ["--dexed", "--backend", "pipewire"].into_iter().chain(extra.iter().copied()).map(str::to_owned),
            )
        };
        assert_eq!(parse(&[]).unwrap().buffer, crate::bridge::BUFFER_FRAMES);
        assert_eq!(parse(&["--buffer", "512"]).unwrap().buffer, 512);
        for bad in ["0", "768", "-1", "4096"] {
            assert!(parse(&["--buffer", bad]).is_err());
        }
        let stats = StreamStats::default();
        stats.record_render(512, Duration::from_millis(6));
        assert_eq!(stats.over_budget.load(Relaxed), 0);
        stats.record_render(256, Duration::from_millis(6));
        assert_eq!(stats.over_budget.load(Relaxed), 1);
        assert_eq!(stats.render_max_ns.load(Relaxed), 6_000_000);
        assert_eq!(stats.callbacks.load(Relaxed), 2);
    }

    #[test]
    fn rejects_missing_or_wrong_channel_breath_unbalanced_notes_and_malformed_captures() {
        let mut events = vec![event(0, &[0xb7, 2, 100]), event(4, &[0x97, 64, 90]), event(9, &[0x97, 64, 0])];
        assert_eq!(validate(&events, 2, true).unwrap(), 1 << 7);
        let extra_on = vec![events[0].clone(), events[1].clone(), events[1].clone(), events[2].clone()];
        assert!(validate(&extra_on, 2, true).is_err());
        events.push(event(18, &[0x87, 64, 0]));
        assert!(validate(&events, 2, true).is_err());
        events.pop();
        events[0].bytes[0] = 0xb0;
        assert!(validate(&events, 2, true).is_err());
        assert!(validate(&events[..2], 2, false).is_err());
        for malformed in [vec![0x90], vec![0xb7, 2, 128], vec![0xf0, 0, 1], vec![]] {
            events[0].bytes = malformed;
            assert!(validate(&events, 2, false).is_err());
        }
    }

    #[test]
    fn only_removes_breath_binding_on_the_correct_source_and_channel() {
        let (mut s, events) =
            Options::parse(["--dexed", "--backend", "pipewire"].map(String::from).into_iter()).unwrap().load().unwrap();
        assert_eq!(validate(&events, 60, false).unwrap(), 1);
        let rule = |device: u32, ch: u8| {
            json!({
                "source":{"Hardware":device},"channel":ch,"dest":1,"transpose":0,"key_lo":0,"key_hi":127,
                "vel_lo":0,"vel_hi":127,"enabled":true,"cc_map":[{"cc":2,"param":42},{"cc":1,"param":44}]
            })
        };
        s.set_matrix(Some(json!([rule(1, 7), rule(2, 7), rule(1, 5)])));
        assert_eq!(remove_breath(&mut s, 1, 1 << 7).unwrap(), [1]);
        let rules = s.saved_rules().unwrap();
        assert_eq!(rules[0].edit.cc_map.len(), 1);
        assert_eq!(rules[0].edit.cc_map[0].cc, 1);
        assert_eq!(rules[1].edit.cc_map.len(), 2);
        assert_eq!(rules[2].edit.cc_map.len(), 2);
        assert!(remove_breath(&mut s, 1, 1 << 7).is_err());
    }
}
