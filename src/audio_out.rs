//! Audio output selection — which PipeWire sink kabelsalat plays to.
//!
//! The engine opens one cpal/ALSA output stream through PipeWire's ALSA
//! plugin; PipeWire decides where it goes (the system default sink). The
//! user picks an output in the mixer: the choice is stored in config.json
//! (`audio_output`) and a background thread moves the running stream there
//! with `pactl move-sink-input` — live, no stream reopen, no dropout — and
//! keeps it there across restarts and re-plugs. `None` = follow PipeWire's
//! default (the old behaviour).
//!
//! All `pactl` calls run on the device-scan thread (AGENTS.md rule 48);
//! the UI only reads the shared snapshot and writes the wanted output.

use serde_json::Value;

/// One output, as the mixer and agent tools show it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputDevice {
    /// PipeWire sink node name (stable; used to move the stream).
    pub raw: String,
    /// Readable label ("M Series Headphone + Monitor Out").
    pub name: String,
    /// PipeWire's current default sink.
    pub default: bool,
}

/// What the scan thread last saw: every output, the sink our stream
/// currently plays to (None = stream not found yet), and the other apps'
/// streams that SystemAudio capture may record.
#[derive(Clone, Debug, Default)]
pub struct OutputState {
    pub outputs: Vec<OutputDevice>,
    pub current: Option<String>,
    /// How many channels `current` has (#399); `None` = not known.
    pub current_channels: Option<usize>,
    /// Sink-input indices that the system-audio capture may record: those
    /// known to belong to another process.
    pub capturable: Vec<u64>,
}

/// Parse `pactl -f json list sinks`.
pub fn parse_sinks(json: &str, default: &str) -> Vec<OutputDevice> {
    let Ok(v) = serde_json::from_str::<Value>(json) else { return Vec::new() };
    let mut out: Vec<OutputDevice> = v.as_array().into_iter().flatten().filter_map(|s| {
        let raw = s.get("name")?.as_str()?.to_string();
        let name = s.get("description").and_then(Value::as_str).unwrap_or(&raw).to_string();
        Some(OutputDevice { default: raw == default, raw, name })
    }).collect();
    out.sort_by(|a, b| b.default.cmp(&a.default).then_with(|| a.name.cmp(&b.name)));
    out
}

/// How many channels the sink `name` has, from `pactl -f json list sinks`
/// (#399): the length of its channel map.
pub fn sink_channel_count(sinks_json: &str, name: &str) -> Option<usize> {
    let v: Value = serde_json::from_str(sinks_json).ok()?;
    let sink = v.as_array()?.iter().find(|s| s.get("name").and_then(Value::as_str) == Some(name))?;
    let n = sink.get("channel_map")?.as_str()?.split(',').filter(|c| !c.trim().is_empty()).count();
    (n > 0).then_some(n)
}

/// Channels the output stream opens with on a sink of `sink_channels`
/// (#399): every channel of an interface with more than two (up to
/// `engine::MAX_OUT_CH`), and plain stereo otherwise, which PipeWire remixes
/// for a mono or surround sink as it always did.
pub fn stream_channels(sink_channels: Option<usize>) -> usize {
    match sink_channels {
        Some(n) if n > 2 => n.min(crate::engine::MAX_OUT_CH),
        _ => 2,
    }
}

/// Channels to open the output stream with: those of the sink it will play
/// to, which is `target`, else the output chosen in Settings while it is
/// connected, else PipeWire's default. Blocking `pactl` calls: never on the
/// audio thread, and only where the stream is opened.
pub fn wanted_stream_channels(target: Option<&str>) -> usize {
    let Some(sinks_json) = pactl(&["-f", "json", "list", "sinks"]) else { return 2 };
    let chosen = crate::config::load_config_str("audio_output").filter(|s| !s.is_empty());
    let known = |n: &&str| sink_channel_count(&sinks_json, n).is_some();
    let default = pactl(&["get-default-sink"]).unwrap_or_default().trim().to_string();
    let sink = target.filter(known).or(chosen.as_deref().filter(known)).unwrap_or(default.as_str());
    stream_channels(sink_channel_count(&sinks_json, sink))
}

/// Our playback stream in `pactl -f json list sink-inputs`, matched through
/// its client's process id (`clients_json` = `pactl -f json list clients`):
/// returns (sink-input index, sink index).
pub fn find_our_stream(sink_inputs_json: &str, clients_json: &str, pid: u32) -> Option<(u64, u64)> {
    let clients: Value = serde_json::from_str(clients_json).ok()?;
    // pactl's client "index" is the object serial; a sink-input's top-level
    // "client" field holds the same serial (its "client.id" property is the
    // object id — a different number).
    let ours: Vec<u64> = clients.as_array()?.iter().filter(|c| {
        c.get("properties").and_then(|p| p.get("application.process.id")).and_then(Value::as_str)
            == Some(pid.to_string().as_str())
    }).filter_map(|c| c.get("index").and_then(Value::as_u64)).collect();
    let inputs: Value = serde_json::from_str(sink_inputs_json).ok()?;
    inputs.as_array()?.iter().find_map(|i| {
        // pactl prints this one as a STRING ("29124"), the client index as a number.
        let client = i.get("client").and_then(|c| c.as_u64().or_else(|| c.as_str()?.parse().ok()))?;
        let is_playback = i.get("properties").and_then(|p| p.get("media.class")).and_then(Value::as_str)
            == Some("Stream/Output/Audio");
        (is_playback && ours.contains(&client))
            .then(|| Some((i.get("index")?.as_u64()?, i.get("sink")?.as_u64()?)))?
    })
}

/// Sink-inputs that provably belong to another program: the stream's client
/// is listed with a process id, and `ours` says that process is not us. The
/// system-audio capture records only these, so a stream of ours that the
/// scan has not matched (or cannot match, because `pactl` gave no client
/// list) is never captured and cannot feed back (#27).
pub fn foreign_streams(sink_inputs_json: &str, clients_json: &str, ours: impl Fn(u32) -> bool) -> Vec<u64> {
    let (Ok(clients), Ok(inputs)) = (serde_json::from_str::<Value>(clients_json), serde_json::from_str::<Value>(sink_inputs_json))
    else { return Vec::new() };
    let foreign: Vec<u64> = clients.as_array().into_iter().flatten().filter(|c| {
        c.get("properties").and_then(|p| p.get("application.process.id")).and_then(Value::as_str)
            .and_then(|p| p.parse::<u32>().ok())
            .is_some_and(|p| !ours(p))
    }).filter_map(|c| c.get("index").and_then(Value::as_u64)).collect();
    inputs.as_array().into_iter().flatten().filter_map(|i| {
        let client = i.get("client").and_then(|c| c.as_u64().or_else(|| c.as_str()?.parse().ok()))?;
        foreign.contains(&client).then(|| i.get("index")?.as_u64())?
    }).collect()
}

/// Whether `pid` is this process or one it started (a helper that plays our
/// sound is our output too), by walking the parents in /proc. A process that
/// cannot be read is taken for ours: when in doubt, do not capture.
pub fn is_own_process(pid: u32) -> bool {
    let me = std::process::id();
    let mut p = pid;
    for _ in 0..64 {
        if p == me { return true; }
        if p <= 1 { return false; }
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{p}/stat")) else { return true };
        // "pid (comm) state ppid …": comm may hold spaces and parentheses.
        let Some(ppid) = stat.rsplit_once(')').and_then(|(_, rest)| rest.split_whitespace().nth(1)?.parse().ok())
        else { return true };
        p = ppid;
    }
    true
}

pub(crate) fn pactl(args: &[&str]) -> Option<String> {
    let o = std::process::Command::new("pactl").args(args).output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}

/// Where the scan thread should hold our stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target<'a> {
    /// Leave it where PipeWire put it (no choice made).
    Follow,
    /// The user went back to "System default": move it to the default sink
    /// once, then follow.
    Default,
    /// The chosen output; re-applied on every pass (restarts, re-plugs).
    Sink(&'a str),
}

/// What the next pass does, from the stored choice and the one the previous
/// pass saw: a choice that was just dropped moves the stream back once.
pub fn target_for<'a>(wanted: Option<&'a str>, previous: Option<&str>) -> Target<'a> {
    match (wanted, previous) {
        (Some(w), _) => Target::Sink(w),
        (None, Some(_)) => Target::Default,
        (None, None) => Target::Follow,
    }
}

/// The choice the next pass compares against: a dropped choice stays
/// remembered until a pass has seen our stream on the default sink, so the
/// move back is asked for again when PipeWire did not carry it out.
pub fn remember(wanted: Option<String>, previous: Option<String>, seen: &OutputState) -> Option<String> {
    let on_default = seen.current.as_ref()
        .is_some_and(|c| seen.outputs.iter().any(|o| o.default && &o.raw == c));
    match wanted {
        Some(w) => Some(w),
        None if on_default => None,
        None => previous,
    }
}

/// One scan + enforce pass: list outputs, find our stream, move it to the
/// target if it plays elsewhere. Blocking I/O — scan thread only.
pub fn scan_and_apply(target: Target) -> OutputState {
    let default = pactl(&["get-default-sink"]).unwrap_or_default().trim().to_string();
    let sinks_json = pactl(&["-f", "json", "list", "sinks"]).unwrap_or_default();
    let outputs = parse_sinks(&sinks_json, &default);
    let index_to_name = |idx: u64| -> Option<String> {
        let v: Value = serde_json::from_str(&sinks_json).ok()?;
        v.as_array()?.iter().find(|s| s.get("index").and_then(Value::as_u64) == Some(idx))
            .and_then(|s| s.get("name")?.as_str().map(str::to_string))
    };
    let inputs_json = pactl(&["-f", "json", "list", "sink-inputs"]).unwrap_or_default();
    let clients_json = pactl(&["-f", "json", "list", "clients"]).unwrap_or_default();
    let stream = find_our_stream(&inputs_json, &clients_json, std::process::id());
    let capturable = foreign_streams(&inputs_json, &clients_json, is_own_process);
    let current = stream.and_then(|(_, sink)| index_to_name(sink));
    let wanted = match target {
        Target::Follow => None,
        Target::Default => Some(default.as_str()),
        Target::Sink(w) => Some(w),
    };
    if let (Some((input, _)), Some(w)) = (stream, wanted) {
        let available = outputs.iter().any(|o| o.raw == w);
        if available && current.as_deref() != Some(w) {
            let ok = std::process::Command::new("pactl")
                .args(["move-sink-input", &input.to_string(), w])
                .status().is_ok_and(|s| s.success());
            // `current` stays what pactl listed: PipeWire answers a move with
            // success before it happened, and sometimes without doing it. The
            // next pass reads where the stream really is and asks again.
            if ok { eprintln!("audio out: asked PipeWire to move the stream to {w}"); }
        }
    }
    let current_channels = current.as_deref().and_then(|c| sink_channel_count(&sinks_json, c));
    OutputState { outputs, current, current_channels, capturable }
}

/// What the self-tests against a real PipeWire share (`audio-out-test`,
/// `capture-test`).
pub(crate) mod selftest {
    pub(crate) use super::pactl;
    use serde_json::Value;
    use std::time::{Duration, Instant};

    pub(crate) const CONFIGURED_SINK_KEY: &str = "default.configured.audio.sink";

    type Runner = Box<dyn FnMut(&str, &[&str]) -> Option<String>>;

    fn live_run(program: &str, args: &[&str]) -> Option<String> {
        let o = std::process::Command::new(program).args(args).output().ok()?;
        o.status.success().then(|| String::from_utf8_lossy(&o.stdout).into_owned())
    }

    fn non_empty_sink(s: &str) -> Option<String> {
        let t = s.trim();
        (!t.is_empty() && t != "@DEFAULT_SINK@" && t != "@NONE@").then(|| t.to_string())
    }

    /// Parses the sink name from `pw-metadata -n default 0 <key>` output.
    pub(crate) fn parse_pw_metadata_sink(output: &str, key: &str) -> Option<String> {
        let needle = format!("key:'{key}'");
        let line = output.lines().rev().find(|l| l.contains(&needle))?;
        let rest = line.split_once("value:'")?.1.trim_end();
        let json_str = rest
            .rsplit_once("' type:")
            .map(|(v, _)| v)
            .or_else(|| rest.strip_suffix('\''))?;
        let val: Value = serde_json::from_str(json_str).ok()?;
        val.get("name").and_then(Value::as_str).and_then(non_empty_sink)
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub(crate) enum SavedDefault {
        Configured { name: String, fallback: Option<String> },
        Unset { fallback: Option<String> },
        PactlOnly(Option<String>),
    }

    pub(crate) fn classify_saved_default(meta_output: Option<&str>, fallback: Option<String>) -> SavedDefault {
        match meta_output {
            Some(meta) if meta.contains("Found \"default\" metadata") => {
                if let Some(name) = parse_pw_metadata_sink(meta, CONFIGURED_SINK_KEY) {
                    SavedDefault::Configured { name, fallback }
                } else {
                    SavedDefault::Unset { fallback }
                }
            }
            _ => SavedDefault::PactlOnly(fallback),
        }
    }

    /// Unloads the test's null sinks, restores the user's default sink, and
    /// ends the tone, also on a failed check or panic.
    pub(crate) struct Cleanup {
        pub(crate) modules: Vec<String>,
        pub(crate) app: Option<ToneApp>,
        saved_default: SavedDefault,
        default_changed: bool,
        run: Runner,
    }
    impl Cleanup {
        /// Remembers the configured and active default sink, to put it back at the end.
        pub(crate) fn new() -> Self {
            Self::with_runner(Box::new(live_run))
        }
        pub(crate) fn with_runner(mut run: Runner) -> Self {
            let fallback = run("pactl", &["get-default-sink"]).as_deref().and_then(non_empty_sink);
            let meta = run("pw-metadata", &["-n", "default", "0", CONFIGURED_SINK_KEY]);
            let saved_default = classify_saved_default(meta.as_deref(), fallback);
            Self { modules: Vec::new(), app: None, saved_default, default_changed: false, run }
        }
        pub(crate) fn null_sink(&mut self, name: &str, label: &str) -> anyhow::Result<String> {
            self.null_sink_with(name, label, &[])
        }
        /// A null sink with extra module arguments (`channels=4`,
        /// `channel_map=…`, #399).
        pub(crate) fn null_sink_with(&mut self, name: &str, label: &str, extra: &[&str]) -> anyhow::Result<String> {
            let mut args = vec![
                "load-module".to_string(),
                "module-null-sink".to_string(),
                format!("sink_name={name}"),
                format!("sink_properties='device.description={label} state.restore-props=false'"),
            ];
            args.extend(extra.iter().map(|e| e.to_string()));
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            let id = (self.run)("pactl", &args)
            .ok_or_else(|| anyhow::anyhow!("could not load a null sink"))?;
            let id = id.trim().to_string();
            anyhow::ensure!(!id.is_empty(), "empty module id from load-module for {name}");
            // Track before setting properties so Drop still unloads if volume/mute fails.
            self.modules.push(id.clone());
            anyhow::ensure!(
                (self.run)("pactl", &["set-sink-volume", name, "100%"]).is_some(),
                "set-sink-volume 100% failed for {name}"
            );
            anyhow::ensure!(
                (self.run)("pactl", &["set-sink-mute", name, "0"]).is_some(),
                "set-sink-mute 0 failed for {name}"
            );
            Ok(id)
        }
        pub(crate) fn unload_module(&mut self, module_id: &str) -> anyhow::Result<()> {
            anyhow::ensure!(
                (self.run)("pactl", &["unload-module", module_id]).is_some(),
                "unload-module failed for {module_id}"
            );
            self.modules.retain(|m| m != module_id);
            Ok(())
        }
        pub(crate) fn set_default_sink(&mut self, sink: &str) -> anyhow::Result<()> {
            self.default_changed = true;
            anyhow::ensure!(
                (self.run)("pactl", &["set-default-sink", sink]).is_some(),
                "set-default-sink failed"
            );
            Ok(())
        }
        fn restore_default(&mut self) {
            match &self.saved_default {
                SavedDefault::Configured { name, fallback } => {
                    let json = serde_json::json!({ "name": name }).to_string();
                    if (self.run)(
                        "pw-metadata",
                        &["-n", "default", "0", CONFIGURED_SINK_KEY, &json, "Spa:String:JSON"],
                    )
                    .is_none()
                    {
                        if let Some(fb) = fallback {
                            let _ = (self.run)("pactl", &["set-default-sink", fb]);
                        }
                    }
                }
                SavedDefault::Unset { fallback } => {
                    if (self.run)("pw-metadata", &["-n", "default", "-d", "0", CONFIGURED_SINK_KEY]).is_none() {
                        if let Some(fb) = fallback {
                            let _ = (self.run)("pactl", &["set-default-sink", fb]);
                        }
                    }
                }
                SavedDefault::PactlOnly(Some(name)) => {
                    let _ = (self.run)("pactl", &["set-default-sink", name]);
                }
                SavedDefault::PactlOnly(None) => {}
            }
        }
    }
    impl Drop for Cleanup {
        fn drop(&mut self) {
            self.app.take();
            if self.default_changed {
                self.restore_default();
            }
            let modules = std::mem::take(&mut self.modules);
            for m in &modules {
                let _ = (self.run)("pactl", &["unload-module", m]);
            }
        }
    }

    pub(crate) fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> anyhow::Result<T> {
        let end = Instant::now() + Duration::from_secs(8);
        loop {
            if let Some(v) = f() { return Ok(v); }
            anyhow::ensure!(Instant::now() < end, "timed out waiting for: {what}");
            std::thread::sleep(Duration::from_millis(150));
        }
    }

    /// "Another app": a process playing a sine of 0.5 peak to `sink`. It is
    /// started through a shell that exits, so it is not a child of this
    /// process: what we start ourselves counts as our own output.
    pub(crate) struct ToneApp { pid: String, file: std::path::PathBuf }

    impl ToneApp {
        pub(crate) fn stop(self) {}
    }
    impl Drop for ToneApp {
        fn drop(&mut self) {
            let _ = std::process::Command::new("kill").args(["-9", &self.pid]).status();
            let _ = std::fs::remove_file(&self.file);
        }
    }

    pub(crate) fn tone_app(sink: &str, app: &str, title: &str, freq: f32) -> anyhow::Result<ToneApp> {
        // Two minutes of tone, a whole number of cycles per second.
        let second: Vec<u8> = (0..48000).flat_map(|i| {
            let v = (i as f32 * freq / 48000.0).fract();
            (((v * std::f32::consts::TAU).sin() * 0.5 * 32767.0) as i16).to_le_bytes()
        }).collect();
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
        let dir = std::path::PathBuf::from(home).join(".cache");
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join(format!("ksalat-tone-{}-{freq}.raw", std::process::id()));
        std::fs::write(&file, second.repeat(120))?;
        let out = std::process::Command::new("sh")
            .args(["-c", r#"pacat --playback --device="$1" --raw --format=s16le --rate=48000 --channels=1 --client-name="$2" --stream-name="$3" --latency-msec=50 "$4" >/dev/null 2>&1 & echo $!"#,
                "sh", sink, app, title])
            .arg(&file)
            .stdin(std::process::Stdio::null())
            .output().map_err(|e| anyhow::anyhow!("pacat: {e}"))?;
        let pid = String::from_utf8_lossy(&out.stdout).trim().to_string();
        anyhow::ensure!(pid.parse::<u32>().is_ok(), "pacat did not start: {}", String::from_utf8_lossy(&out.stderr));
        Ok(ToneApp { pid, file })
    }
}

// -- buses on their own output (#147) -----------------------------------

/// `kabelsalat audio-out-test`: the whole of this module against the
/// machine's real PipeWire. It opens a real output stream (silence), starts a
/// second process that plays a tone as "another app", and checks through
/// `pactl` that the stream is found, moved to a chosen output, moved back to
/// the default, left alone for an output that is not there, and that the
/// other app is listed, metered, turned down and muted. Two null sinks are
/// loaded for it and unloaded at the end, so nothing is heard.
pub fn run_test() -> anyhow::Result<()> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use selftest::{tone_app, until, Cleanup};

    fn sink_of_input(input: u64) -> Option<String> {
        let inputs: Value = serde_json::from_str(&pactl(&["-f", "json", "list", "sink-inputs"])?).ok()?;
        let sink = inputs.as_array()?.iter().find(|i| i.get("index").and_then(Value::as_u64) == Some(input))?
            .get("sink")?.as_u64()?;
        let sinks: Value = serde_json::from_str(&pactl(&["-f", "json", "list", "sinks"])?).ok()?;
        sinks.as_array()?.iter().find(|s| s.get("index").and_then(Value::as_u64) == Some(sink))?
            .get("name")?.as_str().map(str::to_string)
    }

    let info = pactl(&["info"]).ok_or_else(|| anyhow::anyhow!("pactl info failed: no PipeWire/PulseAudio server"))?;
    println!("server: {}", info.lines().find(|l| l.starts_with("Server Name")).unwrap_or("?"));
    let mut cleanup = Cleanup::new();
    let pid = std::process::id();
    let home_s = format!("kabelsalat_test_home_{pid}");
    let other_s = format!("kabelsalat_test_other_{pid}");
    let app_s = format!("Test Browser {pid}");
    let (home, other, app) = (home_s.as_str(), other_s.as_str(), app_s.as_str());
    cleanup.null_sink(home, "Test-Home")?;
    cleanup.null_sink(other, "Test-Other")?;
    cleanup.set_default_sink(home)?;

    // Our own output stream, the way the engine opens it (cpal, default device).
    let device = cpal::default_host().default_output_device()
        .ok_or_else(|| anyhow::anyhow!("no default output device"))?;
    let config: cpal::StreamConfig = device.default_output_config()?.into();
    let stream = device.build_output_stream(
        config,
        |data: &mut [f32], _: &cpal::OutputCallbackInfo| data.fill(0.0),
        |_err: cpal::Error| {},
        None,
    )?;
    stream.play()?;

    // "Another app": a second process playing a 440 Hz tone.
    cleanup.app = Some(tone_app(home, app, "(2) Backing track - Video", 440.0)?);

    // 1. No choice: our stream is found where PipeWire put it, both outputs are listed.
    let st = until("our stream in the scan", || Some(scan_and_apply(Target::Follow)).filter(|s| s.current.is_some()))?;
    println!("outputs: {:?}", st.outputs.iter().map(|o| (&o.raw, &o.name, o.default)).collect::<Vec<_>>());
    // Not necessarily the default: the session manager restores the sink a
    // stream of this name was last moved to.
    let start = st.current.clone().unwrap_or_default();
    anyhow::ensure!(st.outputs.iter().any(|o| o.raw == start), "our stream plays to a listed sink, got {start:?}");
    anyhow::ensure!(st.outputs.first().is_some_and(|o| o.raw == home && o.default), "the default sink is listed first");
    anyhow::ensure!(st.outputs.iter().any(|o| o.raw == other && o.name == "Test-Other"), "the other sink is listed by its description");
    let clients = pactl(&["-f", "json", "list", "clients"]).unwrap_or_default();
    let (ours, _) = find_our_stream(&pactl(&["-f", "json", "list", "sink-inputs"]).unwrap_or_default(), &clients, std::process::id())
        .ok_or_else(|| anyhow::anyhow!("our stream is not in pactl's list"))?;
    println!("ok: our stream is sink-input {ours} on {start}");

    // The scan thread's loop: one pass per call, with its memory of the choice.
    let mut previous: Option<String> = None;
    let mut pass = |wanted: Option<&str>| {
        let st = scan_and_apply(target_for(wanted, previous.as_deref()));
        previous = remember(wanted.map(str::to_string), previous.take(), &st);
        st
    };

    // 2. A chosen output: the stream moves there, and pactl agrees.
    let mut passes = 0;
    until("pactl showing the stream on the chosen sink", || { passes += 1; pass(Some(other)); (sink_of_input(ours).as_deref() == Some(other)).then_some(()) })?;
    anyhow::ensure!(pass(Some(other)).current.as_deref() == Some(other), "the next pass finds it there");
    println!("ok: chosen output {other}: stream moved after {passes} pass(es) (pactl: {:?})", sink_of_input(ours));

    // 3. An output that is not there: the stream stays.
    let st = pass(Some("kabelsalat_test_unplugged"));
    anyhow::ensure!(st.current.as_deref() == Some(other) && sink_of_input(ours).as_deref() == Some(other),
        "a missing output leaves the stream alone, got {:?}", st.current);
    println!("ok: a missing output leaves the stream on {other}");
    pass(Some(other));

    // 4. Back to "System default": asked for until the stream is there, then left alone.
    let mut passes = 0;
    until("pactl showing the stream back on the default sink", || { passes += 1; pass(None); (sink_of_input(ours).as_deref() == Some(home)).then_some(()) })?;
    pass(None);
    anyhow::ensure!(previous.is_none(), "once it is back, the dropped choice is forgotten");
    anyhow::ensure!(target_for(None, previous.as_deref()) == Target::Follow, "and the stream is left alone from then on");
    println!("ok: back to the system default {home} after {passes} pass(es)");

    // 5. Foreign stream capture eligibility: another process's stream is capturable, never our own.
    let sink_input_of = |app_name: &str| -> Option<u64> {
        let json = pactl(&["-f", "json", "list", "sink-inputs"])?;
        let v: Value = serde_json::from_str(&json).ok()?;
        v.as_array()?.iter().find_map(|i| {
            let props = i.get("properties")?;
            (props.get("application.name")?.as_str()? == app_name)
                .then(|| i.get("index")?.as_u64())?
        })
    };
    let theirs = until("the other app's stream", || sink_input_of(app))?;
    let st = scan_and_apply(Target::Follow);
    anyhow::ensure!(st.capturable.contains(&theirs) && !st.capturable.contains(&ours),
        "the capture may record the other app and never our own stream, got {:?}", st.capturable);

    drop(stream);
    println!("audio-out-test: PASS");
    Ok(())
}

/// Amplitude of the `hz` component of mono 48 kHz samples (Goertzel).
pub(crate) fn tone_amp(buf: &[f32], hz: f32) -> f32 {
    let w = std::f32::consts::TAU * hz / 48000.0;
    let (mut re, mut im) = (0.0f64, 0.0f64);
    for (i, x) in buf.iter().enumerate() {
        let p = (w * i as f32) as f64;
        re += *x as f64 * p.cos();
        im += *x as f64 * p.sin();
    }
    (2.0 * (re * re + im * im).sqrt() / buf.len().max(1) as f64) as f32
}

/// One second of what a sink plays, read from its monitor (mono, 48 kHz).
pub(crate) fn capture_sink(sink: &str, secs: f32) -> anyhow::Result<Vec<f32>> {
    use std::io::Read;
    let mut child = std::process::Command::new("parec")
        .args([&format!("--device={sink}.monitor"), "--format=float32le", "--rate=48000", "--channels=1",
            "--latency-msec=20", "--client-name=kabelsalat-test-probe"])
        .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null())
        .spawn().map_err(|e| anyhow::anyhow!("parec: {e}"))?;
    let mut out = child.stdout.take().expect("piped stdout");
    // The first 0.3 s are the probe starting up.
    let (skip, want) = (14400usize, (secs * 48000.0) as usize);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = vec![0u8; (skip + want) * 4];
        let _ = tx.send(out.read_exact(&mut bytes).map(|_| bytes));
    });
    let got = rx.recv_timeout(std::time::Duration::from_secs(12));
    let _ = child.kill();
    let _ = child.wait();
    let bytes = got.map_err(|_| anyhow::anyhow!("no audio from {sink}.monitor within 12 s"))??;
    Ok(bytes[skip * 4..].chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_the_chosen_output_goes_back_to_the_default_once() {
        assert_eq!(target_for(Some("m2"), None), Target::Sink("m2"));
        assert_eq!(target_for(Some("m2"), Some("speakers")), Target::Sink("m2"));
        assert_eq!(target_for(None, Some("m2")), Target::Default, "System default after a choice moves the stream back");
        assert_eq!(target_for(None, None), Target::Follow, "no choice ever made: never move the stream");
        // The dropped choice is kept until the stream is seen on the default.
        let seen = |current: &str| OutputState {
            outputs: vec![
                OutputDevice { raw: "speakers".into(), name: "Speakers".into(), default: true },
                OutputDevice { raw: "m2".into(), name: "M2".into(), default: false },
            ],
            current: Some(current.into()),
            current_channels: None,
            capturable: Vec::new(),
        };
        let m2 = || Some("m2".to_string());
        assert_eq!(remember(None, m2(), &seen("m2")), m2(), "still on the old card: ask again next pass");
        assert_eq!(remember(None, m2(), &OutputState::default()), m2(), "stream not found yet: keep asking");
        assert_eq!(remember(None, m2(), &seen("speakers")), None, "arrived: done");
        assert_eq!(remember(m2(), None, &seen("speakers")), m2());
    }

    #[test]
    fn sinks_parse_default_first() {
        let json = r#"[
          {"index":64,"name":"alsa_output.platform-sound.HiFi__Headphones__sink","description":"Headphones"},
          {"index":25144,"name":"alsa_output.usb-MOTU_M2_M2MA03B7IC-00.HiFi__Line__sink","description":"M Series Headphone + Monitor Out"},
          {"index":85,"name":"audio_effect.j293-convolver","description":"MacBook Speakers"}
        ]"#;
        let outs = parse_sinks(json, "alsa_output.usb-MOTU_M2_M2MA03B7IC-00.HiFi__Line__sink");
        assert_eq!(outs[0].name, "M Series Headphone + Monitor Out");
        assert!(outs[0].default && !outs[1].default);
        assert_eq!(outs.len(), 3);
        assert!(parse_sinks("nope", "").is_empty());
    }

    #[test]
    fn our_stream_is_found_through_its_clients_process_id() {
        // Real field names: the stream carries client.id, the client the pid.
        let clients = r#"[
          {"index":26711,"properties":{"object.id":"160","application.process.id":"1868741","application.name":"PipeWire ALSA [kabelsalat]"}},
          {"index":26800,"properties":{"object.id":"171","application.process.id":"999","application.name":"PipeWire ALSA [kabelsalat]"}}
        ]"#;
        let inputs = r#"[
          {"index":26700,"client":"26800","sink":25144,"properties":{"client.id":"171","media.class":"Stream/Output/Audio"}},
          {"index":26713,"client":"26711","sink":25144,"properties":{"client.id":"160","media.class":"Stream/Output/Audio"}}
        ]"#;
        assert_eq!(find_our_stream(inputs, clients, 1868741), Some((26713, 25144)), "the other kabelsalat process is not us");
        assert_eq!(find_our_stream(inputs, clients, 4242), None);
        assert_eq!(find_our_stream("x", clients, 1868741), None);
    }

    #[test]
    fn only_streams_known_to_be_another_process_are_capture_targets() {
        // Real output of `pactl -f json list clients` and `list sink-inputs`
        // during a `capture-test` run (PipeWire 1.6.2, trimmed to the fields
        // read): the cpal output stream of process 312057 and a `pacat` of
        // process 312100. The last client and the last two streams are added
        // by hand: what nobody can place.
        let clients = r#"[
          {"index":33,"driver":"PipeWire","properties":{"application.name":"WirePlumber","application.process.binary":"wireplumber","application.process.id":"1881593"}},
          {"index":39,"driver":"PipeWire","properties":{"application.name":"pipewire","application.process.binary":"pipewire","application.process.id":"1881626"}},
          {"index":6533,"driver":"PipeWire","properties":{"application.name":"PipeWire ALSA [kabelsalat]","application.process.binary":"kabelsalat","application.process.id":"312057"}},
          {"index":6539,"driver":"PipeWire","properties":{"application.name":"Test Browser 312057","application.process.binary":"pacat","application.process.id":"312100"}},
          {"index":6573,"driver":"PipeWire","properties":{"application.name":"kabelsalat-capture","application.process.binary":"pacat","application.process.id":"312291"}},
          {"index":7000,"driver":"PipeWire","properties":{"application.name":"No pid"}}
        ]"#;
        let inputs = r#"[
          {"index":6534,"sink":6526,"client":"6533","corked":false,"properties":{"application.name":"PipeWire ALSA [kabelsalat]","media.class":"Stream/Output/Audio","media.name":"ALSA Playback"}},
          {"index":6540,"sink":6519,"client":"6539","corked":false,"properties":{"application.name":"Test Browser 312057","media.class":"Stream/Output/Audio","media.name":"(2) Backing track - Video"}},
          {"index":7001,"sink":6519,"client":"7000","corked":false,"properties":{"application.name":"No pid"}},
          {"index":7002,"sink":6519,"properties":{"media.name":"no client"}}
        ]"#;
        assert_eq!(foreign_streams(inputs, clients, |p| p == 312057), vec![6540], "not ours, and not what nobody can place");
        assert_eq!(foreign_streams(inputs, clients, |p| p == 312100), vec![6534], "seen from the other process");
        assert!(foreign_streams(inputs, "", |p| p == 312057).is_empty(), "no client list: nothing is known to be foreign");
        assert!(foreign_streams("x", clients, |p| p == 312057).is_empty());
    }

    #[test]
    fn a_process_we_started_is_ours_and_others_are_not() {
        assert!(is_own_process(std::process::id()));
        let mut child = std::process::Command::new("sleep").arg("5").spawn().unwrap();
        assert!(is_own_process(child.id()), "a helper process plays our sound");
        let _ = child.kill();
        let _ = child.wait();
        assert!(!is_own_process(1), "init is not ours");
        assert!(!is_own_process(std::os::unix::process::parent_id()), "nor is our parent");
        assert!(is_own_process(u32::MAX), "a process that cannot be read is not captured");
    }

    #[test]
    fn parse_pw_metadata_sink_reads_configured_default_and_handles_unset() {
        use selftest::{classify_saved_default, parse_pw_metadata_sink, SavedDefault, CONFIGURED_SINK_KEY};

        let spaced = "Found \"default\" metadata 41\nupdate: id:0 key:'default.configured.audio.sink' value:'{ \"name\": \"alsa_output.usb-MOTU_M2_M2MA03B7IC-00.HiFi__Line__sink\" }' type:'Spa:String:JSON'\n";
        assert_eq!(
            parse_pw_metadata_sink(spaced, CONFIGURED_SINK_KEY).as_deref(),
            Some("alsa_output.usb-MOTU_M2_M2MA03B7IC-00.HiFi__Line__sink")
        );
        assert_eq!(
            classify_saved_default(Some(spaced), Some("audio_effect.j293-convolver".into())),
            SavedDefault::Configured {
                name: "alsa_output.usb-MOTU_M2_M2MA03B7IC-00.HiFi__Line__sink".into(),
                fallback: Some("audio_effect.j293-convolver".into()),
            }
        );

        let compact = "Found \"default\" metadata 41\nupdate: id:0 key:'default.configured.audio.sink' value:'{\"name\":\"speakers\"}'\n";
        assert_eq!(parse_pw_metadata_sink(compact, CONFIGURED_SINK_KEY).as_deref(), Some("speakers"));

        let multi = "Found \"default\" metadata 41\nupdate: id:0 key:'default.configured.audio.sink' value:'{\"name\":\"old\"}' type:'Spa:String:JSON'\nupdate: id:0 key:'default.configured.audio.sink' value:'{\"name\":\"latest\"}' type:'Spa:String:JSON'\n";
        assert_eq!(parse_pw_metadata_sink(multi, CONFIGURED_SINK_KEY).as_deref(), Some("latest"));

        let unset = "Found \"default\" metadata 41\n";
        assert_eq!(parse_pw_metadata_sink(unset, CONFIGURED_SINK_KEY), None);
        assert_eq!(
            classify_saved_default(Some(unset), Some("speakers".into())),
            SavedDefault::Unset { fallback: Some("speakers".into()) }
        );

        for placeholder in ["", "@DEFAULT_SINK@", "@NONE@"] {
            let line = format!("Found \"default\" metadata 41\nupdate: id:0 key:'{CONFIGURED_SINK_KEY}' value:'{{\"name\":\"{placeholder}\"}}' type:'Spa:String:JSON'\n");
            assert_eq!(parse_pw_metadata_sink(&line, CONFIGURED_SINK_KEY), None);
            assert_eq!(
                classify_saved_default(Some(&line), None),
                SavedDefault::Unset { fallback: None }
            );
        }

        assert_eq!(
            classify_saved_default(None, Some("speakers".into())),
            SavedDefault::PactlOnly(Some("speakers".into()))
        );
        assert_eq!(classify_saved_default(None, None), SavedDefault::PactlOnly(None));
    }

    #[test]
    fn selftest_null_sink_sets_full_volume_unmuted_and_cleanup_restores_default_on_drop() {
        use selftest::Cleanup;
        use std::cell::RefCell;
        use std::rc::Rc;

        type Log = Rc<RefCell<Vec<(String, Vec<String>)>>>;

        let make_runner = |log: Log,
                           meta: Option<&'static str>,
                           default_sink: Option<&'static str>,
                           fail_vol: bool,
                           fail_pw_restore: bool| {
            let mut next_id = 10u32;
            Box::new(move |prog: &str, args: &[&str]| -> Option<String> {
                let owned: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
                log.borrow_mut().push((prog.to_string(), owned));
                match (prog, args.first().copied()) {
                    ("pactl", Some("get-default-sink")) => default_sink.map(str::to_string),
                    ("pw-metadata", Some("-n")) if args.contains(&"-d") => (!fail_pw_restore).then(String::new),
                    ("pw-metadata", Some("-n")) if args.len() == 4 => meta.map(str::to_string),
                    ("pw-metadata", Some("-n")) => (!fail_pw_restore).then(String::new),
                    ("pactl", Some("load-module")) => {
                        let id = next_id;
                        next_id += 1;
                        Some(format!("{id}\n"))
                    }
                    ("pactl", Some("set-sink-volume")) if fail_vol => None,
                    ("pactl", _) => Some(String::new()),
                    _ => Some(String::new()),
                }
            })
        };

        // 1. Normal path: null_sink sets state.restore-props=false, 100%, unmuted;
        //    unload_module removes ID; Drop restores pw-metadata default BEFORE unloading.
        let log: Log = Rc::new(RefCell::new(Vec::new()));
        {
            let mut c = Cleanup::with_runner(make_runner(
                log.clone(),
                Some("Found \"default\" metadata 41\nupdate: id:0 key:'default.configured.audio.sink' value:'{ \"name\": \"motu_m2\" }' type:'Spa:String:JSON'\n"),
                Some("speakers"),
                false,
                false,
            ));
            let m1 = c.null_sink("home_1", "Test-Home").unwrap();
            let m2 = c.null_sink("other_1", "Test-Other").unwrap();
            assert_eq!(m1, "10");
            assert_eq!(m2, "11");
            c.set_default_sink("home_1").unwrap();
            c.unload_module(&m2).unwrap();
        }
        let calls = log.borrow();
        let load_call = calls.iter().find(|(p, a)| p == "pactl" && a[0] == "load-module").unwrap();
        assert!(
            load_call.1.iter().any(|a| a == "sink_properties='device.description=Test-Home state.restore-props=false'"),
            "load-module must disable WirePlumber prop restore: {:?}", load_call
        );
        assert!(calls.iter().any(|(p, a)| p == "pactl" && a == &["set-sink-volume", "home_1", "100%"]));
        assert!(calls.iter().any(|(p, a)| p == "pactl" && a == &["set-sink-mute", "home_1", "0"]));
        let restore_pos = calls.iter().position(|(p, a)| {
            p == "pw-metadata" && a == &["-n", "default", "0", "default.configured.audio.sink", "{\"name\":\"motu_m2\"}", "Spa:String:JSON"]
        }).expect("configured default sink restored via pw-metadata");
        let unload_10_pos = calls.iter().position(|(p, a)| p == "pactl" && a == &["unload-module", "10"])
            .expect("remaining module 10 unloaded on drop");
        assert!(restore_pos < unload_10_pos, "default sink restored before unloading modules");
        assert_eq!(
            calls.iter().filter(|(p, a)| p == "pactl" && a == &["unload-module", "11"]).count(),
            1,
            "explicitly unloaded module 11 is not unloaded a second time on drop"
        );
        drop(calls);

        // 2. Error path when set-sink-volume fails: module is still unloaded on drop,
        //    and default restore is skipped because set_default_sink was not called.
        let log: Log = Rc::new(RefCell::new(Vec::new()));
        {
            let mut c = Cleanup::with_runner(make_runner(
                log.clone(),
                Some("Found \"default\" metadata 41\n"),
                Some("speakers"),
                true,
                false,
            ));
            let err = c.null_sink("home_err", "Test-Home").unwrap_err();
            assert!(err.to_string().contains("set-sink-volume 100% failed"));
        }
        let calls = log.borrow();
        assert!(calls.iter().any(|(p, a)| p == "pactl" && a == &["unload-module", "10"]));
        assert!(!calls.iter().any(|(p, a)| p == "pw-metadata" && a.contains(&"-d".to_string())));
        drop(calls);

        // 3. Panic path after set_default_sink: Drop still restores default & unloads.
        let log: Log = Rc::new(RefCell::new(Vec::new()));
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut c = Cleanup::with_runner(make_runner(
                log.clone(),
                Some("Found \"default\" metadata 41\nupdate: id:0 key:'default.configured.audio.sink' value:'{\"name\":\"motu_m2\"}' type:'Spa:String:JSON'\n"),
                Some("speakers"),
                false,
                false,
            ));
            c.null_sink("home_panic", "Test-Home").unwrap();
            c.set_default_sink("home_panic").unwrap();
            panic!("boom");
        }));
        assert!(res.is_err());
        let calls = log.borrow();
        assert!(calls.iter().any(|(p, a)| p == "pw-metadata" && a.contains(&"{\"name\":\"motu_m2\"}".to_string())));
        assert!(calls.iter().any(|(p, a)| p == "pactl" && a == &["unload-module", "10"]));
        drop(calls);

        // 4. Unset configured default: deletes default.configured.audio.sink on drop.
        let log: Log = Rc::new(RefCell::new(Vec::new()));
        {
            let mut c = Cleanup::with_runner(make_runner(
                log.clone(),
                Some("Found \"default\" metadata 41\n"),
                Some("speakers"),
                false,
                false,
            ));
            c.set_default_sink("home_unset").unwrap();
        }
        assert!(log.borrow().iter().any(|(p, a)| {
            p == "pw-metadata" && a == &["-n", "default", "-d", "0", "default.configured.audio.sink"]
        }));

        // 5. PactlOnly(Some(...)) vs PactlOnly(None): restores via pactl or skips gracefully.
        let log: Log = Rc::new(RefCell::new(Vec::new()));
        {
            let mut c = Cleanup::with_runner(make_runner(log.clone(), None, Some("speakers"), false, false));
            c.set_default_sink("home_pa").unwrap();
        }
        assert!(log.borrow().iter().any(|(p, a)| p == "pactl" && a == &["set-default-sink", "speakers"]));

        let log: Log = Rc::new(RefCell::new(Vec::new()));
        {
            let mut c = Cleanup::with_runner(make_runner(log.clone(), None, Some("@DEFAULT_SINK@"), false, false));
            c.set_default_sink("home_none").unwrap();
        }
        assert_eq!(
            log.borrow().iter().filter(|(p, a)| p == "pactl" && a[0] == "set-default-sink").count(),
            1,
            "no meaningful prior default: only the test's own set-default-sink ran"
        );
    }
}
