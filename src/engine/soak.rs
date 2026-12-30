//! A repeatable set, a real decoder and two isolated CLAP effects. The main
//! thread drives the pedal and consumes snapshots. The device callback is
//! identical in the offline run, where no device xruns can be measured.
use super::{GraphEngine, PlayerPub};
use crate::audio_backend::{self, AudioBackendChoice, RenderCb, StreamFault};
use crate::control::{name_bytes, ClapId, Command, CommandBus, Graph, NodeKind, PortKind, PortRef};
use crate::factory::Kind;
use crate::host::{sandbox, ClapVoice};
use crate::matrix::SourceId;
use crate::session::Session;
use crate::setlist::{ChartCue, Part, PartRig, Song};
use crate::show::{ShowAction, ShowMsg, ShowParts};
use anyhow::{bail, ensure, Context, Result};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};

const SR: f64 = 48000.;
const QUANTUM: usize = 512;
const SONGS: usize = 20;
const FX: &str = "org.surge-synth-team.surge-xt-fx";
const CC: u8 = 82;
const HOURS_4: u64 = 4 * 3600;
const CUE: f64 = 0.7;
const LAYERS: [Kind; 2] = [Kind::Piano, Kind::Epiano];

struct Options {
    dir: PathBuf,
    seconds: u64,
    backend: Option<AudioBackendChoice>,
    device: Option<String>,
}

impl Options {
    fn parse(mut args: impl Iterator<Item = String>) -> Result<Self> {
        let path = args
            .next()
            .filter(|s| !s.starts_with('-') && !s.is_empty())
            .context("stage-soak needs a new output directory")?;
        let mut o = Self { dir: path.into(), seconds: HOURS_4, backend: None, device: None };
        while let Some(flag) = args.next() {
            let value = args.next().with_context(|| format!("{flag} needs a value"))?;
            match flag.as_str() {
                "--seconds" => o.seconds = value.parse()?,
                "--backend" => {
                    let b = AudioBackendChoice::parse(&value)
                        .filter(|b| *b != AudioBackendChoice::Auto)
                        .context("Choose pipewire, jack or alsa, or omit --backend for offline timing")?;
                    o.backend = Some(b);
                }
                "--device" => o.device = Some(value),
                _ => bail!("Unknown stage-soak argument {flag}"),
            }
        }
        ensure!(o.seconds >= SONGS as u64 * 2 && o.seconds <= 86400, "Use 40–86400 seconds");
        ensure!(o.backend.is_some() || o.device.is_none(), "Specify --backend with --device");
        Ok(o)
    }
}

/// Save a portable show. Only the reloaded package is used during the run.
fn prepare(root: &Path) -> Result<Session> {
    let source = root.join("Piano.flac");
    fs::write(&source, include_bytes!("../../assets/factory/piano/a4.flac"))?;
    let mut g = Graph::default();
    g.reserve(16, 16);
    let keys = g.add_node(NodeKind::Keys, name_bytes("KEYS"));
    for (i, kind) in LAYERS.into_iter().enumerate() {
        let voice = g.add_node(NodeKind::Clap { plugin_id: ClapId::new(kind.id()) }, name_bytes(kind.name()));
        let fx = g.add_node(NodeKind::Clap { plugin_id: ClapId::new(FX) }, name_bytes("EFFECTS"));
        let out = g.add_node(NodeKind::MasterOut, name_bytes("MASTER"));
        for node in [voice, fx, out] {
            g.set_rig(node, i as u8);
        }
        for (j, (from, to, port)) in
            [(keys, voice, PortKind::Midi), (voice, fx, PortKind::Audio), (fx, out, PortKind::Audio)]
                .into_iter()
                .enumerate()
        {
            g.connect_with_id(
                (3 * i + j + 1) as u32,
                PortRef { node: from, port: 0 },
                PortRef { node: to, port: 0 },
                port,
            );
        }
    }
    let mut s = Session::new("Soundcheck", g);
    s.rig_names = vec!["Piano".into(), "Electric piano".into()];
    s.setlist.learn(ShowAction::NextSong, Some(0), ShowMsg::Cc(CC));
    let path = source.canonicalize()?;
    for n in 0..SONGS {
        let mut a = Part::new("Layers", vec![PartRig::new(0), PartRig::new(1)]);
        a.at_seconds = Some(0.);
        let mut b = Part::new("Solo", vec![PartRig::new((n % 2) as u8)]);
        b.at_seconds = Some(CUE);
        let mut song = Song::new(format!("Check {:02}", n + 1), vec![a, b]);
        song.backing = Some(path.to_str().context("Use a UTF-8 output path")?.to_owned());
        song.follow_parts = true;
        song.notes = "[A]Layers\n[A5]Solo".to_string();
        song.chart_timing = [(0., "A"), (CUE, "A5")]
            .map(|(seconds, chord)| ChartCue { seconds, chord: chord.into(), section: None, bar: None, beat: None })
            .into();
        s.setlist.songs.push(song);
    }
    s.setlist.select(0, 0).context("Empty show")?;
    let package = root.join("Soundcheck.ksalat");
    s.save_with_backings(&package, true)?;
    fs::remove_file(source)?;
    let show = Session::load(&package)?;
    ensure!(show.load_warnings.is_empty(), "Load warnings: {:?}", show.load_warnings);
    ensure!(
        show.setlist.songs.len() == SONGS && show.setlist.songs.iter().all(Song::is_embedded),
        "incomplete portable set"
    );
    Ok(show)
}

#[derive(Default)]
struct Faults {
    xruns: AtomicU64,
    disconnected: AtomicBool,
    lost: AtomicU64,
}

#[derive(Clone, Copy)]
struct Block {
    frames: usize,
    part: Option<usize>,
    player: PlayerPub,
    held: u32,
    layers: [f32; 2],
    master: f32,
    render_us: u64,
}

fn callback(mut engine: GraphEngine, mut tx: rtrb::Producer<Block>, faults: Arc<Faults>) -> RenderCb {
    let levels = engine.edge_levels_handle();
    Box::new(move |buf, channels, _| {
        let t = Instant::now();
        engine.render(buf, channels);
        let held = engine.voices.iter().flat_map(|v| &v.held_notes).map(|h| h.count_ones()).sum();
        let master = if buf.iter().all(|v| v.is_finite()) { super::block_peak(buf) } else { f32::NAN };
        let block = Block {
            frames: buf.len() / channels,
            part: engine.show.part(),
            player: engine.player_pub(),
            held,
            layers: [levels.load(3), levels.load(6)],
            master,
            render_us: t.elapsed().as_micros() as u64,
        };
        if tx.push(block).is_err() {
            faults.lost.fetch_add(1, Relaxed);
        }
    })
}

/// Keep the stream alive until the main loop leaves, including on failure.
struct Stream {
    device: Option<audio_backend::OpenedStream>,
    offline: Option<(Arc<AtomicBool>, std::thread::JoinHandle<()>)>,
}

impl Stream {
    fn open(o: &Options, mut render: RenderCb, faults: Arc<Faults>) -> Result<Self> {
        if let Some(backend) = o.backend {
            let stream = audio_backend::open_probe(
                backend,
                o.device.as_deref(),
                SR,
                QUANTUM as u32,
                Box::new(move |buf, channels, latency| {
                    render(buf, channels, latency);
                    // Meter the entire graph, then keep the unattended check
                    // silent on the physical stage outputs.
                    buf.fill(0.);
                }),
                Box::new(move |fault| match fault {
                    StreamFault::Xrun(_) => {
                        faults.xruns.fetch_add(1, Relaxed);
                    }
                    StreamFault::Lost(_) => faults.disconnected.store(true, Relaxed),
                }),
            )?;
            ensure!(
                stream.sample_rate == SR && stream.backend.as_str() == backend.as_str(),
                "Backend or sample rate changed"
            );
            return Ok(Self { device: Some(stream), offline: None });
        }
        let stop = Arc::new(AtomicBool::new(false));
        let done = stop.clone();
        let handle = std::thread::Builder::new().name("offline-stage".into()).spawn(move || {
            let _priority = if std::env::var_os("KABELSALAT_NO_RT").is_none() {
                audio_thread_priority::promote_current_thread_to_real_time(SR as u32, SR as u32).ok()
            } else {
                None
            };
            eprintln!("stage-soak: offline audio thread realtime: {}", _priority.is_some());
            let mut data = [0.; QUANTUM * 2];
            let period = Duration::from_secs_f64(QUANTUM as f64 / SR);
            let mut next = Instant::now();
            while !done.load(Relaxed) {
                render(&mut data, 2, None);
                next += period;
                std::thread::sleep(next.saturating_duration_since(Instant::now()));
                // Suspend is a gap, never try to catch up a night of audio.
                if next.elapsed() > Duration::from_secs(1) {
                    next = Instant::now();
                }
            }
        })?;
        Ok(Self { device: None, offline: Some((stop, handle)) })
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        if let Some((stop, handle)) = self.offline.take() {
            stop.store(true, Relaxed);
            let _ = handle.join();
        }
    }
}

#[derive(Default, serde::Serialize)]
struct Stats {
    blocks: u64,
    frames: u64,
    render_max_us: u64,
    budget_overruns: u64,
    render_histogram: [u64; 16],
    songs_checked: usize,
    pedal_changes: u64,
    timed_changes: u64,
    chart_changes: u64,
    layered_attacks: u64,
    final_held_notes: u32,
    peak_held_notes: u32,
    stuck_notes: u64,
    worker_crashes: u32,
    memory_start_kib: Option<u64>,
    memory_end_kib: Option<u64>,
    memory_peak_kib: u64,
    plugin_late_blocks: u32,
    xruns: Option<u64>,
    pipewire_clock_samples: Option<u64>,
    last_quantum: Option<usize>,
    observations_lost: u64,
    elapsed_seconds: f64,
}

impl Stats {
    fn observe(&mut self, b: Block) -> Result<()> {
        ensure!(b.master.is_finite(), "Nonfinite audio at block {}", self.blocks);
        self.blocks += 1;
        self.frames += b.frames as u64;
        self.last_quantum = Some(b.frames);
        self.render_max_us = self.render_max_us.max(b.render_us);
        let budget = b.frames as f64 * 1_000_000.0 / SR;
        self.budget_overruns += u64::from(b.render_us as f64 > budget);
        self.render_histogram[(b.render_us.max(1).ilog2() as usize).min(15)] += 1;
        self.final_held_notes = b.held;
        self.peak_held_notes = self.peak_held_notes.max(b.held);
        Ok(())
    }

    fn sample(&mut self, start: Instant, workers: &[sandbox::SandboxMain], faults: &Faults, stream: &Stream) {
        self.elapsed_seconds = start.elapsed().as_secs_f64();
        self.observations_lost = faults.lost.load(Relaxed);
        if let Some(device) = &stream.device {
            let clock = device.pipewire_clock();
            self.pipewire_clock_samples = clock.map(|c| c.samples);
            self.xruns = Some(faults.xruns.load(Relaxed) + clock.map_or(0, |c| c.gaps));
        }
        self.plugin_late_blocks = crate::bridge::PLUGIN_LATE.load(Relaxed);
        self.worker_crashes = workers.iter().map(|m| m.crash_count()).sum();
        self.memory_end_kib = std::iter::once(std::process::id())
            .chain(workers.iter().map(|m| m.worker_pid()))
            .map(rss_kib)
            .sum::<Option<u64>>();
        self.memory_peak_kib = self.memory_peak_kib.max(self.memory_end_kib.unwrap_or(0));
        if self.songs_checked >= SONGS && self.memory_start_kib.is_none() {
            self.memory_start_kib = self.memory_end_kib;
        }
    }

    fn validate(&self, seconds: u64) -> Result<()> {
        ensure!(
            self.elapsed_seconds >= seconds as f64 && self.frames >= (seconds as f64 * SR * 0.99) as u64,
            "Incomplete render"
        );
        ensure!(
            self.songs_checked >= SONGS && self.pedal_changes >= SONGS as u64 - 1,
            "Missing songs or pedal changes"
        );
        let songs = self.songs_checked as u64;
        ensure!(
            self.layered_attacks >= songs && self.timed_changes >= songs && self.chart_changes >= songs,
            "Incomplete song coverage"
        );
        ensure!(self.stuck_notes == 0 && self.final_held_notes == 0 && self.peak_held_notes >= 2, "Unbalanced notes");
        ensure!(self.worker_crashes == 0 && self.observations_lost == 0, "Worker failed or observations lost");
        ensure!(self.xruns.unwrap_or(0) == 0, "Audio device reported xruns");
        if self.xruns.is_some() {
            if let Some(samples) = self.pipewire_clock_samples {
                ensure!(samples >= 2 && samples >= self.blocks * 99 / 100, "Incomplete PipeWire clock data");
            }
            ensure!(self.plugin_late_blocks == 0, "Plugin blocks late on the audio device");
            ensure!(self.budget_overruns == 0, "Render exceeded the audio buffer duration");
        }
        let start = self.memory_start_kib.context("Cannot measure starting resident memory")?;
        let end = self.memory_end_kib.context("Cannot measure final resident memory")?;
        // Bound allocator churn across the host and both processes after
        // every song and plugin has already run at least once.
        ensure!(end <= start + 16 * 1024, "RSS grew by more than 16 MiB after warmup");
        Ok(())
    }
}

fn rss_kib(pid: u32) -> Option<u64> {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    status.lines().find(|line| line.starts_with("VmRSS:"))?.split_whitespace().nth(1)?.parse().ok()
}

fn send(bus: &mut CommandBus, cmd: Command) -> Result<()> {
    ensure!(bus.send(cmd), "Control queue full");
    Ok(())
}

#[derive(Default)]
struct SongCheck {
    opened: bool,
    chord: Option<usize>,
    changed: bool,
    layered: bool,
    release: bool,
    silent: bool,
    next_attack: f64,
    previous_pos: f64,
    pressed: bool,
}

impl SongCheck {
    fn block(
        &mut self,
        bus: &mut CommandBus,
        song: &Song,
        n: usize,
        timeline: &mut crate::ui::StageTimeline,
        b: Block,
        remaining: f64,
        stats: &mut Stats,
    ) -> Result<()> {
        let p = b.player;
        if !self.opened {
            ensure!(b.part == Some(2 * n), "Expected song {} on the pedal, got part {:?}", n + 1, b.part);
            if n > 0 {
                stats.pedal_changes += 1;
            }
            self.opened = true;
            timeline.update_shifted(song, p.duration, 0);
        }
        ensure!(p.playing && b.part.map(|i| i / 2) == Some(n), "Song {} lost playback or its sound setup", n + 1);
        let chord = timeline.position(Some(p), song, 120.).map_err(anyhow::Error::msg)?.index;
        if chord != self.chord {
            if self.chord.is_some() {
                stats.chart_changes += 1;
            }
            self.chord = chord;
        }
        // The published position is the next frame. The marker is applied
        // at the start of the next render block, not one block early.
        if p.pos > CUE + b.frames as f64 / SR + 1e-4 {
            ensure!(chord == Some(1) && b.part == Some(2 * n + 1), "Song {} missed the timed change", n + 1);
            if !self.changed {
                stats.timed_changes += 1;
            }
            self.changed = true;
        }
        if p.pos < self.previous_pos {
            if self.release && !self.silent {
                stats.stuck_notes += u64::from(b.held.max(1));
                bail!("Unreleased notes at loop wrap on song {}", n + 1);
            }
            self.next_attack = 0.1;
        }
        self.previous_pos = p.pos;
        if !self.pressed && remaining > 1.1 && p.pos >= self.next_attack && p.pos < 0.35 {
            send(bus, Command::NoteOn { source: SourceId::Keys, channel: 0, note: 69, velocity: 0.38 })?;
            self.next_attack = p.duration;
            self.pressed = true;
            self.release = false;
            self.silent = false;
        }
        if self.pressed && b.held >= 2 && b.layers.into_iter().all(|v| v > 1e-5) {
            if !self.layered {
                stats.layered_attacks += 1;
            }
            self.layered = true;
        }
        if self.pressed && (p.pos > CUE + 0.12 || remaining < 0.5) {
            send(bus, Command::NoteOff { source: SourceId::Keys, channel: 0, note: 69 })?;
            self.pressed = false;
            self.release = true;
        } else if self.release && !self.pressed && b.held == 0 {
            self.silent = true;
        }
        Ok(())
    }

    fn finish(&self, n: usize, stats: &mut Stats) -> Result<()> {
        ensure!(
            self.opened && self.changed && self.layered,
            "Song {} did not play its chart, both layers and marker",
            n + 1
        );
        if !self.release || !self.silent || stats.final_held_notes != 0 {
            stats.stuck_notes += u64::from(stats.final_held_notes.max(1));
            bail!("Unreleased notes at song {}", n + 1);
        }
        stats.songs_checked += 1;
        Ok(())
    }
}

fn select_song(set: &Session, n: usize, bus: &mut CommandBus) -> Result<()> {
    if n == 0 {
        send(bus, Command::SetShowPart { part: Some(0) })?;
        send(bus, Command::SetRigZones { zones: set.setlist.active_zones() })?;
    } else {
        for value in [127, 0] {
            send(bus, Command::Cc { source: SourceId::Hardware(0), channel: 0, cc: CC, value })?;
        }
    }
    Ok(())
}

// The decoder and control bus have independent queues. Like the UI, start
// the backing only when the engine has acknowledged the pedal. A decoder
// can otherwise publish in fill_player *after* that block drained commands.
fn selected_song(n: usize, part: Option<usize>, waiting: Duration) -> Result<bool> {
    if part == Some(2 * n) {
        return Ok(true);
    }
    ensure!(waiting < Duration::from_secs(1), "Pedal did not select song {}, still at part {:?}", n + 1, part);
    Ok(false)
}

fn write_report(
    root: &Path,
    meta: &serde_json::Value,
    stats: &Stats,
    state: &str,
    error: Option<String>,
) -> Result<()> {
    let pending = root.join("report.tmp");
    let growth = stats.memory_end_kib.zip(stats.memory_start_kib).map(|(end, start)| end as i64 - start as i64);
    fs::write(
        &pending,
        serde_json::to_vec_pretty(&json!({
            "format":1, "state":state, "machine":meta, "measurements":stats, "error":error,
            "rss_growth_kib":growth, "songs":SONGS, "effect":FX, "sample_rate":SR,
            "render_histogram_units":"microseconds, floor(log2), final bin includes overflow",
        }))?,
    )?;
    fs::rename(pending, root.join("report.json"))?;
    Ok(())
}

fn exercise(o: &Options, meta: &mut serde_json::Value, stats: &mut Stats) -> Result<()> {
    let set = prepare(&o.dir)?;
    let mut voices = Vec::new();
    let mut mains = Vec::new();
    let mut workers = Vec::new();
    for node in &set.graph.nodes {
        if let NodeKind::Clap { plugin_id } = &node.kind {
            if let Some(kind) = crate::factory::kind_of(plugin_id.as_str()) {
                ensure!(crate::factory::wait_ready(kind, Duration::from_secs(10)), "Sample bank unavailable");
                let (v, main) = ClapVoice::from_factory(kind, SR);
                mains.push(main);
                voices.push((node.id, v));
            } else {
                ensure!(plugin_id.as_str() == FX, "Unexpected effect");
                let (v, main) = sandbox::spawn_sandboxed_clap(SR, FX, None)?;
                ensure!(v.is_effect(), "Expected an audio effect");
                workers.push(main);
                voices.push((node.id, v));
            }
        }
    }
    ensure!(workers.len() == 2 && mains.len() == 2, "Incomplete show");
    meta["worker_pids"] = json!(workers.iter().map(|m| m.worker_pid()).collect::<Vec<_>>());
    let (mut bus, drain) = crate::control::command_bus();
    let mut engine = GraphEngine::new(set.graph.clone(), drain, SR, voices);
    let (load, files) = rtrb::RingBuffer::new(4);
    let (back, mut retire) = rtrb::RingBuffer::new(4);
    let ctl = crate::player::start(load);
    engine.set_player_channels(files, back);
    engine.set_player_requests(ctl.requests());
    // Retain the table off the audio thread, even during shutdown.
    let parts = ShowParts::new(set.setlist.show_parts());
    send(&mut bus, Command::SetShowParts { parts: parts.clone() })?;
    send(&mut bus, Command::SetShowControls { controls: set.setlist.show_controls() })?;
    send(
        &mut bus,
        Command::SetPlayerCfg { loop_on: Some(true), sync: Some(false), beats: None, offset: None, bpm: None },
    )?;
    send(&mut bus, Command::SetPlayer { gain: 0.08 })?;
    let (tx, mut rx) = rtrb::RingBuffer::new(4096);
    let faults = Arc::new(Faults::default());
    let stream = Stream::open(o, callback(engine, tx, faults.clone()), faults.clone())?;
    if let Some(device) = &stream.device {
        meta["backend"] = json!(device.backend.as_str());
        meta["device"] = json!(device.device_label);
        meta["quantum"] = json!(device.buffer_frames);
        stats.xruns = Some(0);
    }
    let mut timeline = crate::ui::StageTimeline::default();
    let start = Instant::now();
    let mut last_block = start;
    let mut sample = start;
    let cycles = (o.seconds / (SONGS as u64 * 30)).max(1);
    let count = SONGS * cycles as usize;
    let interval = o.seconds as f64 / count as f64;
    let run = (|| -> Result<()> {
        for step in 0..count {
            let n = step % SONGS;
            let path = set.setlist.songs[n].backing_file()?.context("No backing")?;
            let requested = Instant::now();
            select_song(&set, n, &mut bus)?;
            let mut file = None;
            let finish = start + Duration::from_secs_f64(interval * (step + 1) as f64);
            let mut check = SongCheck::default();
            while Instant::now() < finish {
                ensure!(last_block.elapsed() < Duration::from_secs(3), "Audio stopped");
                ensure!(!faults.disconnected.load(Relaxed), "Audio device lost");
                ensure!(!file.is_some_and(|id| ctl.failed(id)), "Cannot decode song {}", n + 1);
                while let Ok(block) = rx.pop() {
                    last_block = Instant::now();
                    stats.observe(block)?;
                    if file.is_none() && selected_song(n, block.part, requested.elapsed())? {
                        let id = ctl.play(&path);
                        send(&mut bus, Command::SetShowTrack { track: Some((n, id)) })?;
                        file = Some(id);
                    }
                    if Some(block.player.file) == file {
                        check.block(
                            &mut bus,
                            &set.setlist.songs[n],
                            n,
                            &mut timeline,
                            block,
                            finish.saturating_duration_since(last_block).as_secs_f64(),
                            stats,
                        )?;
                    }
                }
                while retire.pop().is_ok() {}
                if sample.elapsed() >= Duration::from_secs(1) {
                    for worker in &mut workers {
                        if let Some(message) = worker.poll_recovery() {
                            anyhow::bail!("Song {} at {:.1}s. {message}", n + 1, start.elapsed().as_secs_f64());
                        }
                    }
                    stats.sample(start, &workers, &faults, &stream);
                    ensure!(stats.worker_crashes == 0, "A plugin worker crashed");
                    ensure!(stats.observations_lost == 0, "Render observations lost");
                    sample = Instant::now();
                }
                std::thread::sleep(Duration::from_millis(4));
            }
            check.finish(n, stats)?;
            if let Some(device) = &stream.device {
                meta["host_policy"] = json!(device.render_policy());
                meta["host_realtime"] = json!(device.render_realtime());
            }
            stats.sample(start, &workers, &faults, &stream);
            write_report(&o.dir, meta, stats, "running", None)?;
            println!(
                "stage-soak: {}/{} · {} blocks · {} held · {} late · {} KiB",
                step + 1,
                count,
                stats.blocks,
                stats.final_held_notes,
                stats.plugin_late_blocks,
                stats.memory_end_kib.unwrap_or(0)
            );
        }
        Ok(())
    })();
    for worker in &mut workers {
        if let Some(message) = worker.poll_recovery() {
            eprintln!("stage-soak: {message}");
        }
    }
    stats.sample(start, &workers, &faults, &stream);
    drop(stream);
    run?;
    stats.validate(o.seconds)
}

pub fn run(args: impl Iterator<Item = String>) -> Result<()> {
    let o = Options::parse(args)?;
    fs::create_dir(&o.dir).context("Use a new report directory under an existing parent")?;
    let mut meta = json!({
        "arch":std::env::consts::ARCH, "os":std::env::consts::OS,
        "hostname":fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default().trim(),
        "cpu":fs::read_to_string("/proc/cpuinfo").unwrap_or_default().lines().find(|line|line.starts_with("model name") || line.starts_with("Hardware") || line.starts_with("CPU part")),
        "backend":"offline", "quantum":QUANTUM, "requested_seconds":o.seconds,
        "requested_device":o.device, "requested_backend":o.backend.map(|b|b.as_str()),
        "application_version":env!("CARGO_PKG_VERSION"),
        "source_commit":env!("KABELSALAT_COMMIT"),
    });
    let mut stats = Stats::default();
    write_report(&o.dir, &meta, &stats, "starting", None)?;
    let result = exercise(&o, &mut meta, &mut stats);
    let state = if result.is_ok() { "passed" } else { "failed" };
    write_report(&o.dir, &meta, &stats, state, result.as_ref().err().map(|e| format!("{e:#}")))?;
    result?;
    println!("stage-soak: PASS ({}, {} seconds), {}", meta["backend"], o.seconds, o.dir.join("report.json").display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pedal_must_reach_the_new_song_before_its_decoder_starts() {
        let block = Duration::from_millis(11);
        assert!(!selected_song(6, Some(10), block).unwrap());
        assert!(!selected_song(6, Some(11), block * 2).unwrap());
        assert!(selected_song(6, Some(12), block * 3).unwrap());
        assert!(selected_song(6, Some(10), Duration::from_secs(1)).is_err());
        assert!(selected_song(0, None, Duration::from_secs(1)).is_err());
        assert!(selected_song(0, Some(0), block).unwrap());
    }

    #[test]
    fn offline_is_explicitly_unmeasured_and_a_short_or_disconnected_run_fails() {
        let options = |s: &str| Options::parse(s.split_whitespace().map(str::to_owned));
        assert!(options("new").unwrap().backend.is_none());
        assert_eq!(options("new").unwrap().seconds, HOURS_4);
        for bad in ["", "--seconds 40", "new --seconds 39", "new --backend auto", "new --device test", "new --seconds"]
        {
            assert!(options(bad).is_err(), "{bad}");
        }
        let mut s = Stats {
            elapsed_seconds: 40.,
            frames: 40 * 48000,
            songs_checked: SONGS,
            pedal_changes: 19,
            chart_changes: 20,
            timed_changes: 20,
            layered_attacks: 20,
            peak_held_notes: 2,
            memory_start_kib: Some(1),
            memory_end_kib: Some(1),
            ..Default::default()
        };
        assert!(s.xruns.is_none());
        s.validate(40).unwrap();
        assert!(s.validate(HOURS_4).is_err());
        s.xruns = Some(1);
        assert!(s.validate(40).is_err());
        s.xruns = Some(0);
        s.blocks = 100;
        s.pipewire_clock_samples = Some(0);
        assert!(s.validate(40).is_err());
        s.pipewire_clock_samples = Some(100);
        s.validate(40).unwrap();
        s.budget_overruns = 1;
        assert!(s.validate(40).is_err());
        s.budget_overruns = 0;
        s.memory_end_kib = Some(16 * 1024 + 2);
        assert!(s.validate(40).is_err());
        s.memory_end_kib = Some(1);
        s.stuck_notes = 1;
        assert!(s.validate(40).is_err());
    }

    #[test]
    fn prepared_set_is_self_contained_and_each_music_stand_has_two_valid_cues() {
        let root = std::env::temp_dir().join(format!("stage-soak-test-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let s = prepare(&root).unwrap();
        let mut timeline = crate::ui::StageTimeline::default();
        for song in &s.setlist.songs {
            let file = song.backing_file().unwrap().unwrap();
            assert!(file.is_file() && file.starts_with(root.join("Soundcheck.ksalat")));
            let player = PlayerPub { duration: 2.9, loaded: true, playing: true, pos: 1., ..Default::default() };
            timeline.update_shifted(song, player.duration, 0);
            assert_eq!(timeline.position(Some(player), song, 120.).unwrap().index, Some(1));
        }
        fs::remove_dir_all(&root).unwrap();
    }
}
