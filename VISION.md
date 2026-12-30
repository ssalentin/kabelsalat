# kabelsalat — Vision

**A live performance rack & multi-format plugin host for Linux — CLAP/LV2/VST3, sandboxed, animated cables, multi-rig, gapless setlist, stage outputs, MCP.**

kabelsalat is built for keyboardists, synth players, and live performers who want an immediate, reliable stage rack on Linux (laptop, desktop, or ARM64 board). Think AUM's live routing and mixer combined with Reason's two-sided rack — minus DAW timelines and desktop clutter.

## What kabelsalat IS

- **Play along with a prepared song.** Open a song with its recording, chart and instrument racks ready to play. Start it with Space or a pedal. Change sounds by hand or let the recording cue each part.
- **A tactile, two-sided live rack:** Play on the front (knobs, switches, macros, scene morph, meters) and press **Tab** to flip to the back and patch audio and MIDI with physics-simulated cables that sag, swing, and pulse with live signal.
- **Multi-format, crash-isolated plugin hosting:** Host **CLAP**, **LV2**, and **VST3** (native Linux and yabridge-bridged Windows `.vst3`) instruments, effects, and MIDI FX. Every hosted plugin runs in its own shared-memory `plugin-worker` sandbox so a crash or hang silences only that strip and restarts cleanly without interrupting the show. Built-in factory instruments (piano, electric piano, drums) and built-in DSP utilities work with zero external plugins.
- **Multi-rack performance & MIDI matrix:** Run up to 32 independent racks simultaneously — or switch to *Only the shown rack plays* for silent ring-out sleep — fed from hardware controllers, instrument profiles, or the docked on-screen keyboard through a MIDI matrix with splits, channels, transpose, velocity ranges, MIDI FX strips, CC learn, and MIDI clock in/out.
- **Live mixer & stage output matrix:** Per-source and per-rack channel strips with perceptual faders, inserts, pre/post aux sends, automatic parallel delay compensation (PDC), and multi-channel **Stage outputs** (`1–2` FOH, `3–4` click/in-ears, mono wedges) on one audio interface, backed by PipeWire, JACK, or ALSA, with `Audio Doctor` to diagnose latency and xruns.
- **Gapless setlist & Show mode:** Organize songs and parts (tempo, time signature, key ranges, transpose, levels, bypassed inserts, stored knobs, song notes/ChordPro charts) and switch at audio block boundaries without cutting held notes or reverb tails. Bind foot pedals to permanent **Show controls** and lock the stage screen with **Show mode** (`F2`).
- **Agent-native over MCP:** Expose the live control plane cleanly to external AI clients (Claude Code, Claude Desktop, Cursor, scripts) via `kabelsalat mcp --attach` or headless `kabelsalat mcp` with 13 focused workflow tools, 6 live JSON resources, a versioned API reference, 6 starter prompts, live Master Out audio monitoring (`listen_master`), live rack highlights, and single-step undo.
- **Hurricane design language:** All-dark warm editorial surfaces (`#151412`), a near-black hero rack panel (`#1C1C1C`), family-safe audio (warm) vs. MIDI (cool) cable palettes, and a single tomato accent (`#EF4825`) reserved for selection and primary actions.

## What kabelsalat is NOT

- **Not a DAW, multitrack recorder, or virtual soundcheck suite:** There is no timeline, piano roll, arranger, multitrack WAV recording, retrospective ring-buffer capture, or gig-take replay/stem export. Use Ardour or Reaper when you want to record or edit tracks.
- **Not a plugin package manager or installer:** kabelsalat scans and hosts the CLAP, LV2, and VST3 plugins already installed on your system (plus custom search folders). It does not download, compile, or manage distro packages or upstream plugin archives.
- **Not a mastering LUFS suite:** The master bus provides gentle limiting, optional warmth, and clean peak metering — not ITU-R BS.1770 integrated loudness targeting or automated mix-grading diagnostics.
- **Not a system audio mixer or multi-card PipeWire patchbay:** kabelsalat mixes its own racks, aux buses, and stage outputs on the active audio interface (with an optional `SystemAudio` rack source node). It does not replace the desktop mixer with per-app volume strips or spawn `pw-cat` per-bus outputs to separate sound cards; use `qpwgraph` or `Helvum` for system-wide PipeWire routing.
- **Not a skeuomorphic hardware console emulator or built-in AI client:** There are no full-window photorealistic piano/organ/amp rooms, no per-plugin UI workarounds, and no bundled LLM API client or audio-judge loop. External agents connect over MCP.
