# kabelsalat — architecture and decisions

**A live performance rack & multi-format plugin host for Linux, in Rust — where the cables are the show.**

This document explains how kabelsalat is built and why. Product scope and
non-goals live in [VISION.md](../VISION.md), planned work and bugs in
[GitHub issues](https://github.com/ssalentin/kabelsalat/issues), released
changes in [CHANGELOG.md](../CHANGELOG.md), CI and release packaging in
[PACKAGING.md](PACKAGING.md), plugin compatibility in [PLUGINS.md](PLUGINS.md),
and contributor/agent rules in [AGENTS.md](../AGENTS.md).

## Module map (`src/`)

### Control plane, bridge & MCP

- `control.rs` — typed control plane: `Command` (shared by UI, CLI, and MCP),
  `Graph` / `Node` / `Edge` (nodes carry `rig`), `Rig`, `RigSnapshot`,
  `RigZone` (`Command::SetRigZones`), `merge_rigs` / `split_rigs`, and the
  lock-free `rtrb` `command_bus()`.
- `bridge.rs` — Unix-socket bridge (`$XDG_RUNTIME_DIR/kabelsalat.sock`)
  connecting the running GUI app with `kabelsalat mcp --attach` and
  `kabelsalat send`, serving bounded concurrent connections (up to 16) so
  streaming `capture_master` / `play_and_capture` never blocks concurrent
  commands or queries, managing `UI_INBOX`, `REMOTE_CMDS`, `Remote::paused`
  (`refused_while_paused`), and the `#515` `UI_WAKER` (`set_ui_waker` /
  `wake_ui`) that wakes occluded Wayland windows in `PassMode::LogicOnly`.
- `master_tap.rs` — lock-free, allocation-free `MasterTap` / `MasterCapture`
  ring buffer tapping Master Out post-inserts, post-limiter, post-volume, and
  pre-stage-output matrix, plus PipeWire/PulseAudio `<sink>.monitor` capture
  (`capture_system_monitor`, `source: "system"`) feeding the same
  threshold-triggered pre-roll capture, 4th-order Butterworth anti-aliased
  resampling, full-rate stereo audio analysis, pure-Rust RFC 4648 base64 codec,
  and rolling temp WAV saving.
- `mcp.rs` — built-in `rmcp` MCP server (`kabelsalat mcp` headless or
  `kabelsalat mcp --attach` remote) exposing **13 coarse workflow tools**
  (`inspect`, `patch`, `manage_racks`, `manage_session`, `mix`, `route_midi`,
  `manage_setlist`, `transport`, `play_notes`, `macros`, `audio_settings`,
  `audio_doctor`, `listen_master`), **6 live JSON resources**
  (`kabelsalat://status`, `graph`, `rigs`, `matrix`, `setlist`, `mixer`),
  the [versioned workflow contract](MCP.md) at `kabelsalat://api`, **6 starter
  prompts** (`build-rig`, `setup-keyboard-split`, `mix-check`, `setup-setlist`,
  `troubleshoot-audio`, `listen-and-improve`), native MCP `audio/wav`
  `AudioContent`, tool annotations, and server instructions.
- `mcp/reference.rs` combines argument schemas, workflow metadata and
  dispatch policy. `scripts/check-mcp-reference.py` compares the binary’s
  export with [the public API snapshot](mcp.json) and the generated reference.
- `main.rs` — CLI dispatcher (`app`, `mcp [--attach]`, `send`,
  `plugin-worker`, `scan-clap`, `scan-vst3`, `audio-doctor`, benchmarks, and
  headless self-tests).

### Audio engine, DSP & routing

- `engine.rs` — `GraphEngine`: voices → DSP → LV2 → per-rig mix → sends/aux
  buses → master limiter → master saturation. Moves rig faders and voice levels
  through `engine/gain_ramp.rs` (`GainRamp`, 5 ms ramp across block sizes),
  sleeps inactive non-live rigs allocation-free after ring-out, publishes
  lock-free `GraphPub` and edge-level snapshots, and binds CLAP/VST3 voices
  without allocating or freeing on the audio thread.
- `engine/pdc.rs` — parallel delay compensation (`Planner::plan`, `Pdc`):
  aligns parallel branches sharing a source at summing points and bus taps
  without delaying unrelated rigs or reallocating on latent knob changes.
- `engine/held_notes.rs` — exhaustive held-note release verifier checking that
  routing, split, matrix, removal, and setlist edits never strand hanging notes.
- `engine_info.rs` — lock-free `EngineCounters`, `NodeTimes` render timing per
  unit, and `EngineStats` snapshots backing the DSP readout and `inspect`
  `engine_info`.
- `dsp.rs` & `dsp/` — built-in allocation-free processors (gain, pan, EQ3,
  filter, limiter, saturation, delay, reverb, metronome, aux bus, crossfader,
  band/M-S/L-R splitter).
- `factory.rs` — built-in CC0 FreePats sample instruments (`Factory Piano`,
  `Factory Electric Piano`, `Factory Drum Kit`), decoded off-thread and exposed
  as `NodeKind::Clap` units (`kabelsalat.factory.*`).
- `arp.rs` — fixed-size `ArpState` arpeggiator / chord unit synced to song-clock
  beats and Keys scale snap (`snap_note`).
- `macros.rs` — multi-target `MacroTarget` curves (`Linear`, `Slow`, `Fast`,
  `Smooth`, `Switch`) and A/B scene morphing applied in-block by the engine.
- `out_routes.rs` — multi-channel **Stage outputs** matrix (`OutSource` →
  `OutChannels`, up to 32 interface channels) routing Master, Click, Track, and
  rack/aux buses independently on PipeWire interfaces with 2-channel fallback.
- `analysis.rs`, `engine/probe.rs`, `engine/analysis_test.rs` — FFT/spectrum,
  waveform aliasing/saturation checks, deterministic noise, cross-correlation,
  and `kabelsalat analysis-test`.

### Audio/MIDI I/O, backends & transport

- `audio.rs` & `audio_backend.rs` — `dlopen`-loaded native PipeWire
  (`libpipewire-0.3.so.0`), JACK (`libjack.so.0` / `pipewire-jack`), and ALSA
  (`cpal`) backends with live switching (`Auto`, `PipeWire`, `Jack`, `Alsa`).
- `audio_backend/clock.rs` samples the native PipeWire graph clock at each
  process callback. It counts gaps only across comparable clock readings.
  The live probes record coverage so missing samples cannot certify a run.
- `audio_out.rs` & `audio_recover.rs` — PipeWire sink enumeration/selection for
  Master out and background `Supervisor` auto-reopening dropped output streams
  and restoring JACK connections.
- `audio_in.rs` — per-node `pw-record` PipeWire capture for `AudioIn` units
  feeding lock-free engine and pitch-tuner `rtrb` rings with drift trim.
- `capture.rs` — `CaptureFeed` / `SystemCapture` capturing external PipeWire
  playback streams for `SystemAudio` rack nodes (honoring the strip's Mixer
  mute and equal-power pan in `engine.rs`, and resetting capture gain to `0.0`
  when removed) while excluding kabelsalat's own stream.
- `player.rs`, `player/formats.rs` — a background worker decodes WAV or
  uses Symphonia for MP3, FLAC, Ogg Vorbis, M4A, AAC and AIFF. A request
  ID invalidates older decodes and scopes transport commands to one file.
  The worker passes stereo samples to the engine over a lock-free ring.
  `engine/player_transport.rs` handles pauses, seeks and fractional A/B
  boundaries on the source clock. A/B overrides whole-file looping until
  cleared. Both loops support varispeed playback and quantized starts.
  Practice requests are scoped to a file and revision. The decoder renders
  Signalsmith Stretch off the audio thread, then hands off the newest result.
  The engine keeps cues and loop points in original media seconds.
- `midi.rs`, `matrix.rs`, `instruments.rs` — `midir` ALSA-seq hot-plug I/O,
  deterministic allocation-free `Matrix` routing (`route_into`: channels,
  key splits, transpose, velocity filters, CC bindings with `CcScale`), and
  MIDI Guide CSV instrument profiles (`instruments/*.csv`).
- `transport.rs`, `alsaseq.rs`, `clocksend.rs`, `clockin.rs` — song clock,
  time signatures (`TimeSig`), count-in, tap tempo, kernel-timed 24 ppqn ALSA
  sequencer MIDI Clock Send, and phase-locked MIDI Clock In (`kabelsalat:
  Clock In`).

### Multi-format plugin hosting & sandboxing

- `host.rs` & `host/sandbox.rs` — CLAP hosting via `clack-host`, main-thread
  request servicing, generic CLAP preset/parameter metadata, and out-of-process
  `kabelsalat plugin-worker <shm_fd> <ctrl_fd>` sandboxing over `memfd_create`
  shared memory, cross-process futexes, and Unix control sockets (with
  realtime worker priority and automatic `SIGSEGV`/hang recovery).
  An insert can transfer two 256-frame blocks together when it has no
  queued events or scheduled edits. The worker processes each block
  separately. This halves the wakeups for a 512-frame buffer while
  preserving the combined wait budget and plugin processing size.
- `host/sandbox/model.rs` queries the optional `org.kabelsalat.model-display/1`
  extension on the worker main thread. A size probe distinguishes the
  6,588-byte and 6,912-byte layouts. Visible models request frames at about
  30 Hz over a separate nonblocking Unix datagram pair. The UI checks the
  generation, packet length, segment count, ink and line widths. Hiding
  the model ends the subscription. A 250 ms timeout covers an occluded
  Wayland window. Audio shared memory and processing stay independent.
- `host/note_fx.rs` and `host/sandbox/notes.rs` handle CLAP note events and
  MIDI 1.0 in a sandbox worker. The handshake returns main controls with
  their original 32-bit parameter IDs. Note and control queues are bounded.
  An overflow releases the strip’s output notes before processing resumes.
- `vst3/` (`mod.rs`, `scan.rs`, `com.rs`) — out-of-process scanner (`scan-vst3`)
  and COM host for Linux-native and yabridge-bridged Windows `.vst3` plugins,
  routed through the same sandbox worker with monotonic `param_seq` sync.
- `lv2.rs` & `lv2_ui.rs` — hand-written `lilv` FFI and background loader thread
  for LV2 instruments, effects, MIDI FX, and native `ui:X11UI` /
  `ui:showInterface` GUIs. A session load pairs the canonical graph with
  saved LV2 patches. The loader starts each worker with its patch in one
  request. A rejected patch raises a strip notice. An existing instance
  stays live during an independent patch change.
- `plugin_window.rs` — separate floating `_NET_WM_WINDOW_TYPE_DIALOG` XWayland
  window host for CLAP, VST3, and LV2 plugin GUIs, keeping the main app native
  Wayland (`EGL_PLATFORM=x11` asserted for editors).
- `plugins.rs`, `plugin_dirs.rs`, `main_controls.rs` — unified taxonomy
  (`PluginType` / `PluginSubtype`), custom folder discovery (`plugin_dirs`),
  and curated main-control parameter selection (`MainControls`).

### Sessions, setlist, config & UI

- `session.rs` — atomic `.ksalat/` session packages (with embedded `Setlist`),
  `.ksalat-song` packages, `.ksalat-rig` presets, `.ksalat-fxchain` chains,
  undo/redo `History`, and
  starter templates (`FactoryPiano`, `FactoryEpiano`, `AmbientPad`,
  `SynthLead`, `AudioInput`). `session/backings.rs` resolves package audio
  relative to the session that supplied it. The staging directory holds
  media, state and JSON before the swap. Embedded files, chart timing or
  sound groups require at least format 2. Song start policy, playback gain and
  part cues require format 3. Instrument layouts and free-play variants
  require format 4. Pedal toggles and CLAP MIDI strips require format 5.
  Each save uses the lowest applicable format. The compatibility tests load
  [sessions from the published writers](../tests/sessions) and check their
  meaning after another save and load.
- `ui/accessibility.rs` exposes custom rack controls to AccessKit and
  routes focus, value changes and cable patching to the regular edit paths.
  [Keyboard navigation](ACCESSIBILITY.md) yields Tab back to performance
  shortcuts on exit. Knob gestures retain their starting and ending values
  so undo can update a live node without a session reload.
- `ui/workspace.rs` and `ui/workspace/` project the current song or free play
  into the existing front, back and hit-test geometry. The projection groups
  sources by real input filters, follows audio downstream and MIDI upstream,
  and separates shared processing. `setlist/groups.rs` keeps named stacks
  keyed by source and member node IDs across graph rebasing and song import.
  Layout edits and their undo steps leave the running plugins alone. Only
  sound choices change gates. A `.ksalat-group` preset transports its
  dependencies in a one-part package and merges them into the destination
  without adding a setlist entry.
- `song_file.rs` compiles a typed description from the CLI or MCP into a
  one-song package. It resolves named rack and group presets, reuses them
  across parts, maps chord occurrences to file
  seconds and decodes the recording before committing the package. Attached
  builds run on a worker and never mutate the current set or the undo stack.
- `song_file/groups.rs` stores library group memberships by exact top-level
  song name. Until the first edit, direct relative shortcuts under
  `Groups/<name>/` supply the initial groups. The UI and headless MCP
  re-read this data under a nonblocking library lock and atomically replace
  `.kabelsalat-song-groups.json` on edit. Browsing is read-only. Dropped
  shortcuts resolve to the original package before preview or import.
- `ui/songs.rs` and `ui/songs/` own the library, running order, checks and
  read-only views. The reader shares the Show chart renderer and keeps its
  own scroll position. Selecting a file or part leaves the live gates alone.
  Export starts from the song’s parts and alternate sounds, follows sends,
  MIDI effects and macro references, then projects the graph via `remap_session`.
  Open creates an independent working copy. Add resolves device names, reuses
  matching independent racks, and remaps rack, node and macro IDs before
  applying any change. Appending songs keeps the destination’s controls and
  output assignments. Embedded audio is collected from its source package
  when the destination is saved.
- `setlist.rs`, `setlist/{controls,groups,instances,sounds,timing}.rs`, `show.rs` — gapless setlists
  with songs, parts, per-rig key ranges/transpose/levels/pan/knobs,
  `ShowInstances` matching-instrument reuse across songs, song notes / ChordPro
  charts, and engine-intercepted MIDI `ShowControl` bindings (`NextSong`,
  `PrevSong`, `NextPart`, `PrevPart`, `Panic`, `TapTempo`, `Tuner`,
  `MasterMute`, `BackingTrack`, `ShowMode`, `SongOfProgram`).
  `Song::zones_for` applies the song's sound choices to each part's key ranges.
  `SetShowSounds` swaps the precomputed table at a block boundary and uses the
  engine's current part, even if a pedal moved it since the last frame.
  `ShowSent` holds the old table until the UI can reclaim it. Sound selection
  leaves plugin instances, MIDI filters, mix, controllers and player untouched.
  Timed charts follow the matching player snapshot independently of the pedal
  cursor. TSV and JSON v1 both resolve to `Song.chart_timing`. A separate
  index maps printed tags to events so a rest needs no ChordPro edit.
  Show mode scopes click permission to one song and file. Seeking a chord
  checks the file ID again on the audio thread. With `follow_parts` enabled,
  `ShowParts` stores a second, time-sorted index built off the audio thread.
  `SetShowTrack` binds the active song and file generation. Each block finds
  the last applicable marker at the file position. Marker crossings, seeks
  and wraps use the same release-safe gates as a pedal. Mix and knob recall
  follow in the UI. Space and the Backing track pedal toggle the player in
  the engine, independent of the master clock.
- `config.rs` — permanent user settings in `~/.config/kabelsalat/config.json`
  (`ShowModeConfig`, port-keyed `ShowControlsConfig`, `audio_backend`,
  `plugin_sandbox`, `midi_through`, `reopen_last_session`, `reopen_last_rig`,
  `ui_scale`, `system_ime`, `plugin_dirs`, `plugin_favorites`, `plugin_recents`).
  `config/libraries.rs` resolves the four machine-local library folders.
  The open session retains its own save directory across library changes.
- `audio_doctor.rs` & `ui/audio_doctor.rs` — non-blocking Linux audio health
  probes (PipeWire quantum/rate, `rtkit`/`RLIMIT_RTPRIO`, CPU governor, USB
  autosuspend, xruns), one-click fixes, round-trip latency test, and live
  xrun check.
- `keyboard.rs` — docked on-screen keyboard model (`Keys` / `Pads` surfaces,
  instrument classification for plugin filtering and auto pad selection, chord
  readout, and scale fold).
- `rope.rs`, `theme.rs`, `ui.rs`, `ui/*.rs` — 120 Hz Verlet cable physics,
  Hurricane all-dark editorial palette (`#151412` base, `#1C1C1C` hero rack,
  `#EF4825` accent), native Wayland `eframe`/`egui` 0.37 app implementing
  `App::logic` + `App::ui`, `UI_BRIDGE_TOOLS` dispatcher, and modular UI panels
  (`audio_doctor`, `bench`, `fx_chain`, `headless`, `hotplug`, `macros_ui`,
  `plugin_folders`, `quick_add`, `shared`, `show_controls`, `show_mode`,
  `stage_outputs`).

## Core architecture

### Frontends are siblings over one control plane

The egui UI, the CLI (`kabelsalat send`), and the MCP server (`kabelsalat mcp`
and `mcp --attach`) are sibling frontends to `control.rs`:

- Structural and audio edits go onto `rtrb` command rings and apply only at
  audio block boundaries (`GraphEngine::apply`), releasing affected held notes
  before changing a note-off path.
- Reads come from lock-free snapshots (`GraphPub`, `RigSnapshot`, `NodeTimes`,
  per-edge audio levels, event rings) without blocking the audio thread.
- In `--attach` mode, UI-owned state (plugin GUIs, sessions, rig presets, FX
  chains, UI mirror sync) routes through `bridge::UI_INBOX` and wakes occluded
  Wayland windows via `bridge::wake_ui()` into `DemoApp::logic`.

### Two-sided rack & Hurricane UI

The graph renders as a two-sided hardware rack (Reason-inspired) using the
all-dark Hurricane editorial theme (`docs/design-reference-analysis.md`,
`src/theme.rs`):

- **Front:** unit faceplates, main controls, toggles, macros, meters, arranged
  in per-instrument stacks plus an optional shared joint row.
- **Back (`Tab`):** physics-simulated patch cables (`src/rope.rs`) with family
  palettes (warm audio cables with round terminals, cool MIDI cables with square
  terminals), live signal glow/pulses, hover path tracing, and dBFS/MIDI port
  tooltips.
- **Native Wayland + XWayland plugin windows:** the host UI stays native
  Wayland at compositor fractional scale, while third-party plugin editors open
  on request inside separate floating `PluginWindow` XWayland dialogs.

### Threading & realtime safety

- **Audio callback thread.** The driver publishes its rendering thread ID on
  the first callback. A helper checks the scheduler, requests realtime
  priority through RTKit for a normal thread and finds the fastest cores
  within the existing affinity. `KABELSALAT_NO_RT` disables the request.
  The active driver owns the live engine and its callbacks. Switching
  devices or recovering a lost stream returns the same engine through
  a single-slot ring before another driver can use it. Only opening and
  closing touch the ring. PipeWire’s control loop handles shutdown
  separately from rendering. Each sandbox worker requests realtime
  priority for its own audio thread. RTKit can refuse requests. The render
  path uses bounded waits and counts missed plugin deadlines separately
  from device xruns. The [live input probe](STAGE-BENCH.md#captured-ewi-input)
  records the scheduling policy of the workers after patch restoration.
- **MIDI I/O & Clock threads:** `midir` / `alsaseq` threads handle hardware
  MIDI input, hot-plug detection, kernel-scheduled MIDI Clock Send, and phase
  tracking without waiting on UI frames.
- **Background worker threads:** plugin scanning, LV2 instantiation, backing audio
  decoding (`player.rs`), `AudioIn`/`CaptureFeed` readers, stream recovery
  (`audio_recover.rs`), and Audio Doctor checks run off the UI and audio
  threads and communicate over `rtrb` rings or `mpsc` channels.

### Delay compensation (`engine/pdc.rs`) & Analysis harness

A latent processor (such as `Limiter`'s 5 ms lookahead) or latent hosted plugin
(`lv2:reportsLatency` or CLAP latency extension) delays its signal path.
`Planner::plan` tracks latency per `(node, source)` and inserts `(source,
destination, frames)` delay lines only where paths sharing a source re-converge
(effect inputs, rig masters, and bus send taps). Unrelated rigs gain zero
latency, bypassed latent units keep their delay so bypasses stay phase-locked,
and candidate lines are preallocated when dynamic-latency plugins are present so
live latency updates never allocate on the audio thread.

`analysis.rs` + `engine/probe.rs` + `kabelsalat analysis-test` verify spectra,
aliasing, saturation, routing tables, and cross-correlated latency alignment
without hardware audio I/O.

## Automated show verification

`ui/live_input.rs` replays captured events through the live MIDI path.
`engine/soak.rs` saves and reopens a portable 20-song set. The control
thread verifies the pedal destination before requesting the backing file.
The render callback publishes a fixed-size observation, then mutes the
device output. Only the control thread writes reports and samples RSS.
[Stage checks](STAGE-BENCH.md) separate local regression coverage from a
four-hour run on an identified physical output.

## Performance budgets

Headless CI performance budgets live in [perf-budgets.json](perf-budgets.json)
and are enforced on release runs (`release-*` PRs, `v*` tags, manual runs) on
both `x86_64` (`ubuntu-24.04`) and `aarch64` (`ubuntu-24.04-arm`) via
`scripts/ci/perf-budget.py`:

1. **Audio block render time:** `engine-bench render session routing --reps 5 --json`
   (256-frame demo rack, 4-rig live rack, plain-gain routing skeleton, plus
   deterministic FNV output hashes).
2. **UI frame time & vertex counts:** `ui-bench 200 --json` across headless
   stages (`rack-front`, `rack-back`, `big-front`, `big-back`, `mixer`,
   `big-mixer`, `matrix`).
3. **Session load time:** `session-load-bench --builtin --rounds 5 --json`.
4. **Cold startup & default-rack RSS:** `startup-bench --json`.

| Area | Tolerance | `aarch64` budget | `x86_64` budget |
|---|---|---|---|
| Render time (`render_256` / `session` / `routing`) | +35% | 38.0 / 290.0 / 180.0 µs | 42.0 / 320.0 / 195.0 µs |
| UI frame median (`rack-front` .. `matrix`) | +35% | 340–960 µs | 380–1050 µs |
| UI vertex count (7 scenes) | +10% | 7,200–44,000 | 7,200–44,000 |
| Session load (`total` / `apply` / `slowest_frame`) | +40% | 1.5 / 0.8 / 8.0 ms | 2.0 / 1.0 / 10.0 ms |
| Start-up to first frame | +40% | 55.0 ms | 65.0 ms |
| Default-rack RSS | +20% | 38.0 MiB | 42.0 MiB |

## Decision log (key architectural pivots)

- **2026-12-04 — Prune non-core bloat & consolidate MCP to 12 workflow tools:**
  Refocused the codebase strictly on the live performance rack mission
  ([VISION.md](../VISION.md)). Removed recording, retrospective buffer, Virtual
  Soundcheck, lighting/OSC cues, LUFS loudness metering/target, demo phrase
  player, process watchdog/crash reporters, plugin catalog package installer,
  per-plugin console/guitar/sound-library hacks, expanded full-window keyboard
  consoles, pre-show checks, first-run wizard, `pw-cat` per-bus outputs,
  app-stream mixer strips, and standalone setlist files/folders, sets/levels,
  load-ahead windows, per-part send scenes, velocity layers/floating splits,
  and backing-track markers; consolidated MCP from the granular ~150-tool
  surface to 12 coarse workflow tools plus 5 resources and 5 prompts.
- **2026-12-04 — Occluded Wayland MCP waker (#515) & MCP-only external agent control (#514):**
  Removed the built-in LLM client and audio judge; external agents drive
  kabelsalat over MCP (`mcp` / `mcp --attach`), with `DemoApp::logic` +
  `bridge::wake_ui()` serving requests even when occluded under Wayland.
- **2026-11-23 — Stage output matrix (`out_routes`, #399):**
  One multi-channel PipeWire stream (up to 32 channels with `stream.dont-remix`)
  so FOH, in-ears, click, backing track, and buses share a single hardware clock.
- **2026-11-19 — Sends and aux buses (#5) & Out-of-process plugin sandboxing (#209, #285):**
  Two-pass render path for non-cyclic aux buses and per-plugin shared-memory
  `plugin-worker` isolation across CLAP, VST3 (incl. yabridge), and LV2.
- **2026-11-17 — Separate XWayland `PluginWindow` editors & generic instrument profiles:**
  Main window remains native Wayland; plugin X11 GUIs open in floating
  `_NET_WM_WINDOW_TYPE_DIALOG` windows. MIDI Guide CSV profiles map controllers
  via matrix CC bindings.
- **2026-11-15 — Hurricane all-dark theme, Rack flip, Multi-rig & One-window views:**
  Warm near-black chrome, hero dark rack with Verlet cables on the back,
  per-rig MIDI routing up to 32 rigs, and main-stage Mixer/Matrix/Plugins/Setlist
  views.
- **2026-11-14 — Pivot from DAW to AUM-style live rack:**
  No timeline or arranger; multiple simultaneous racks and gapless live switching
  are the product.
