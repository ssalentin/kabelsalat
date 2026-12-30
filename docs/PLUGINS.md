# Plugin compatibility and test status

Kabelsalat hosts installed plugins. Add custom folders in **Settings → Plugins**.
To see the external plugins a saved show needs, [check the copied set](GUIDE.md#check-a-copied-set).
Use **Check setlist** in the app to compare the live set with the plugins it found.

## Current verification

- The [aarch64 Arch/Hyprland editor run](https://github.com/ssalentin/kabelsalat/issues/447)
  passed all ten CLAP and four VST3 editors, including Unsampled Piano,
  Six Sines and Surge XT. It passed 74 LV2 editors before failing on
  Carla's direct-access UI ([#487](https://github.com/ssalentin/kabelsalat/issues/487)).
- `editor-test` and `lv2-ui-test` now open LV2 editors requiring instance
  or data access in the same sandbox worker as the DSP. On aarch64 under
  Xvfb, `editor-test` opened all nine Carla 2.5.10 LV2 editors, including
  Big Meter and MIDI Pattern. This verifies the editor lifecycle only.
  Input-only meters still cannot be used as audio inserts.
- On Linux aarch64, `midifx-test --clap` hosted the real
  [MIDI Transposer](https://github.com/stfufane/midi_transpose_rs/tree/58361202e60b55656fae4b2ebf78340338596180)
  (`com.stfefane.midi-transposer`). Its octave control uses ID 1985924970.
  `midifx-test --lv2` exercised Carla 2.5.10 MIDI Transpose. Both changed
  notes, produced a measurable piano signal, released notes and survived
  bypass and removal. The CLAP test uses the plugin’s published numeric
  range, which is offset from the octaves shown in its own UI.
- In the running Wayland app, the MIDI Transposer octave parameter changed
  from 1 to 2, returned to 1 with undo and reached 2 on redo. The worker
  process stayed the same. Reopening the saved rack restored 2.

## Stage hardware checks

The [automated checks](STAGE-BENCH.md) keep software loopbacks separate
from device evidence. A short set checks navigation and playback. The
[four-hour release gate](https://github.com/ssalentin/kabelsalat/issues/298)
also checks memory growth, timing and worker survival.

- **MacBook Pro M1, Arch Linux aarch64.** On
  [b6cbd08](https://github.com/ssalentin/kabelsalat/commit/b6cbd0874163a3281c57cce9a7dc9e3c92860d97),
  PipeWire 1.6.12 and WirePlumber 0.5.19 linked the probe directly to the
  MOTU M2 input and output at 48 kHz and 256 frames. Six seconds delivered
  288,000 frames per direction with no drops or starvation. The private
  monitoring loop returned 31 passes with a median of 16 ms. The MIDI bench
  included ESI MIDIMATE eX and CME U6MIDI Pro, with six hardware outputs.
  Start, Stop, Continue and song position passed with zero dropped events.
  See [#525](https://github.com/ssalentin/kabelsalat/issues/525).
- **Dexed 1.0.1 CLAP.** On the same build and interface the active worker
  ran at round-robin priority 10 for 60 seconds. All 120 events reached
  the test path with 11,250 graph clock readings, zero late blocks and
  zero xruns. The separate CPU load test met all 1,500 plugin deadlines.
- **Surge XT Effects 1.3.4 CLAP.** The
  [537f2ea test](https://github.com/ssalentin/kabelsalat/issues/298) on the
  M1 exercised two sandboxed effects at 512 frames for three minutes.
  All 20 songs ran with 19 pedal changes, 120 chart changes and no crashes,
  stuck notes, late blocks or xruns.
- **Starbreath CLAP with Surge XT.** The
  [79210a6 diagnostic](https://github.com/ssalentin/kabelsalat/issues/264)
  on the M1 restored the original session. All five instruments responded
  before any editor opened. With a controlled channel 8 input at 256 frames,
  the mapped 12 seconds had two late blocks and three xruns. The unmapped
  run had one xrun. Three of eight workers lacked realtime priority. The
  timing check failed.
- **Wind-controller startup on the M1.** With
  [36eac3e](https://github.com/ssalentin/kabelsalat/commit/36eac3e1407b30fa2cc0d700ae8c48d026c193c0)
  loading saved patches on the first attempt, all eight workers stayed
  at realtime priority in all four passes. The two 512-frame passes had
  zero xruns, late blocks or render overruns. At 256 frames, the mapped
  pass was clean. The unmapped pass had one xrun and two render overruns.
  Both settings used the same controlled events. The physical EWI input
  still needs verification on [#264](https://github.com/ssalentin/kabelsalat/issues/264).
- **x86_64 inventory.** The Dell OptiPlex had Realtek audio and a Wayland
  desktop. The ThinkPad T480 had HDA and USB audio. Neither had hardware
  MIDI or a bench declaration. The full audio, MIDI, setlist and editor
  run is pending on [#297](https://github.com/ssalentin/kabelsalat/issues/297).

## How to verify plugins locally

Build once with `cargo build`. Use the relevant command with installed
plugins. Omit IDs for a full editor sweep on a desktop. The LV2 command
without a URI runs the headless fixture.

```sh
./target/debug/kabelsalat editor-test [plugin_id...]
./target/debug/kabelsalat lv2-ui-test [plugin_uri...]
./target/debug/kabelsalat vst3-test
./target/debug/kabelsalat sandbox-test
./target/debug/kabelsalat host-test
./target/debug/kabelsalat midifx-test
./target/debug/kabelsalat lv2-instrument-engine-test
./target/debug/kabelsalat analysis-test
```

Record the plugin version, architecture, command and result when a run
changes compatibility status. A skipped plugin still needs verification.

## Historical compatibility matrix

These results predate the removal of the installer, dedicated plugin
panels and built-in assistant in [#516](https://github.com/ssalentin/kabelsalat/pull/516).
The old catalog names, install routes and test commands below identify
what was tested at the time. Use the commands above for current builds.

<details>
<summary>Earlier test results by plugin and format</summary>

## Legend

| Symbol | Meaning |
|---|---|
| **Works** | Verified with the real plugin binary (automated self-test, unit test, or live app). |
| **Headless** | Verified headlessly (`catalog-install-test`, `analysis-test`, or unit test) — interactive app/hardware play still untested. |
| **Partial** | Loads or works in part; see Notes for what is missing or blocked. |
| **Untested** | Not yet run against the real plugin binary (install plan / SHA-256 may still be unit-tested). |
| **N/A** | Does not apply (e.g. sound library for an effect, or custom-face instrument without generic editor). |

Most plugin runs to date were on **aarch64 (Arch Linux / Asahi)**. Unless noted
otherwise, **x86_64** prebuilt release and Arch package runs are still untested
(CI runs `setbfree` on Ubuntu x86_64 and aarch64).

---

## Catalog instruments (19)

| Card (`id`) | Format | Install | Audio / Engine | Sound library | State / Session | Plugin GUI | Notes & untested gaps |
|---|---|---|---|---|---|---|---|
| **setBfree** (`setbfree`) | LV2 | **Works** (`aarch64` Arch; CI Ubuntu `x86_64`+`aarch64`) | **Works** (`organ-test`, `lv2-instrument-engine-test`, CI `setbfree_plays_a_note`) | **Works** (MIDNAM programs) | **Works** (control ports) | **N/A** (custom organ face) | Custom drawbar/Leslie/percussion face. Arch `x86_64` package untested. |
| **Surge XT** (`surge-xt`) | CLAP | **Works** (`aarch64` Arch) | **Works** (reference plugin; `host-test`, `many-voices-test`, `state-race-test`, `analysis-test`, `agent-eval`) | **Works** (~3000 `.fxp` patches) | **Works** (`session-test`, `state-race-test`) | **Works** (`editor-test` + live XWayland) | Reference instrument. Macro names follow loaded patch. `x86_64` untested. |
| **Dexed** (`dexed`) | CLAP | **Works** (`aarch64` Arch) | **Works** (`dexed_load_patch_changes_state_and_renders`) | **Works** (DX7 `.syx` cartridges) | **Works** (CLAP state + `.syx` write) | **Works** (`editor-test`) | In `CLAP_NEVER_FREE` (#52): parked and reused because its destructor segfaults while other plugins render. `x86_64` untested. |
| **Vitalium** (`vitalium`) | LV2 | **Works** (`aarch64` source) | **Works** (`lv2-instrument-engine-test`, `midifx-test`, `vital-test` w/ aftertouch) | **Works** (`.vital` + `.vitalbank` drop + LV2 presets) | **Works** (`urn:juce:stateBinary` JSON) | **Untested** (LV2 native GUI untested) | In LV2 `NEVER_FREE` (rule 56). `vital::check_patch` guards against modal-alert hangs (rule 118). Open test issue #174; `x86_64` source build untested. |
| **YANES** (`yanes`) | CLAP | **Works** (`aarch64` source) | **Works** (`sound-library-test`, `agent-eval` `yanes_bass`) | **Works** (146 built-in presets via `PresetParameter`) | **Partial** (standard CLAP path; not stress-tested) | **Works** (`editor-test`) | `x86_64` source build untested. |
| **Odin 2** (`odin2`) | CLAP | **Works** (`aarch64` Arch + GitHub `Factory Presets` data) | **Works** (`catalog-install-test`, `sound-library-test`) | **Works** (260 `.odin` `ValueTree` patches) | **Works** (`.odin` → CLAP state) | **Works** (`editor-test`) | Returns `false` from `gui.show` while still showing its editor (handled by host). `x86_64` untested. |
| **OB-Xf** (`ob-xf`) | CLAP | **Headless** (`aarch64` Arch via `catalog-install-test`) | **Headless** (probe chord peak 0.331) | **Untested** | **Untested** | **Untested** | Interactive install/play in open bench test #186. State, GUI window, `x86_64` untested. |
| **Ultramaster KR-106** (`kr106`) | CLAP | **Headless** (`aarch64` Arch via `catalog-install-test`) | **Headless** (probe chord peak 2.963) | **Untested** | **Untested** | **Untested** | Hot raw output (2.963 peak) — master limiter listening check in open bench test #186. State, GUI window, `x86_64` untested. |
| **Six Sines** (`six-sines`) | CLAP | **Headless** (`aarch64` source); **Untested** (`x86_64` release `v1.2.1`) | **Headless** (`aarch64` probe chord peak 0.385) | **Untested** | **Untested** | **Untested** | `x86_64` prebuilt release is SHA-256/plan-tested only. Interactive play, state, GUI window untested. |
| **JC303** (`jc303`) | CLAP | **Headless** (`aarch64` Arch via `catalog-install-test`) | **Headless** (probe chord peak 0.279) | **Untested** | **Untested** | **Untested** | Interactive play, state, GUI window, `x86_64` untested. |
| **Cardinal** (`cardinal`) | CLAP | **Partial** (`aarch64` Arch `cardinal-clap` loads; needs `cardinal-data`) | **Untested** (silent without `cardinal-data`) | **N/A** (modular patch) | **Untested** | **Untested** | Full 32-byte `ClapId` (`studio.kx.distrho.cardinal#synth`) loads cleanly. Playback with `cardinal-data` installed is open bench test #186; GUI window needed for patching. |
| **OneTrick KEYS** (`ot-keys`) | CLAP | **Headless** (`aarch64` Arch via `catalog-install-test`) | **Headless** (probe chord peak 0.338) | **Untested** | **Untested** | **Untested** | Interactive install/play in open bench test #186. State, GUI window, `x86_64` untested. |
| **Unsampled Piano** (`unsampled-piano`) | CLAP | **Works** (`aarch64` source + GitHub `presets` data); **Untested** (`x86_64` release `v0.2.1`; plan/SHA-256 unit-tested) | **Works** (`aarch64` live + headless; single-threaded plugin) | **Works** (5 CPU/room profiles: Full, Balanced, Light, Dry, Light Dry via CLAP state) | **Works** (length-prefixed JSON CLAP state; `sound-library-test`) | **Works** (`aarch64` live Wayland w/ `EGL_PLATFORM=x11` #391) | Physically modelled grand with half-pedal, sostenuto and una corda; no sample download. Catalog install copies `presets/` into `~/.local/share/unsampled-piano/presets` for the plugin editor (upstream `main` currently ships `Concert grand/concert_grand.toml` while older presets are in `archive/presets/` being redone). Passed live bench test #253 on `aarch64`. **DSP load:** the upstream plugin runs single-threaded at `Full` quality (because `nice-plug` lacks CLAP `thread-pool`), using ~7% idle, ~40% for 1 note, and ~76% avg / 112% peak for a 10-note chord + sustain on Apple M1 P-cores at 48 kHz / 256 frames (sustain pedal alone wakes all 88 sympathetic strings to ~42%). Selecting **CPU / Light** or **CPU / Light Dry** in Sounds cuts this to ~25–28% avg (~46–49% peak) and ~0.4% idle (`Light Dry`); raising the buffer to 512 frames also absorbs onset spikes. `x86_64` prebuilt release untested at runtime. |
| **OneTrick CHONK** (`ot-chonk`) | CLAP | **Headless** (`aarch64` Arch via `catalog-install-test`) | **Headless** (probe chord peak 0.281) | **Untested** | **Untested** | **Untested** | Interactive play, state, GUI window, `x86_64` untested. |
| **OneTrick CRYPTID** (`ot-cryptid`) | CLAP | **Headless** (`aarch64` Arch via `catalog-install-test`) | **Headless** (probe chord peak 0.812; 12 output ports) | **Untested** | **Untested** | **Untested** | Plays GM drum notes (36/38). Interactive install/play in open bench test #186. State, GUI window, `x86_64` untested. |
| **AVL Drumkits** (`avldrums`) | LV2 | **Headless** (`aarch64` source via `catalog-install-test`) | **Headless** (all 5 kits sound, peaks 0.516–0.685) | **N/A** (5 kit URIs) | **Untested** | **Untested** (LV2 native GUI untested) | Async SF2 sample load handled with wall-clock wait (rule 178). Interactive play, state, `x86_64` untested. |
| **Starbreath** (`starbreath`) | CLAP | **Untested** (`x86_64` release `v0.9.0`; no `aarch64` release) | **Partial** (hand-installed `aarch64` beta passes `catalog-install-test` w/ CC2 breath) | **Untested** | **Untested** | **Untested** | Proprietary freeware for wind controllers (breath on CC2/CC11/aftertouch). Public `x86_64` release download & playback is open bench test #186. |
| **Floe** (`floe`) | CLAP | **Untested** (`x86_64` release `v2.0.5` only; plan/SHA-256 unit-tested) | **Untested** | **Untested** | **Untested** | **Untested** | Requires external sample libraries from floe.audio. No `aarch64` build; never run on `x86_64` yet. |
| **Aeolus** (`aeolus`) | CLAP | **Works** (`aarch64` source); **Untested** (`x86_64` release `v0.3.0`) | **Works** (`aarch64` `catalog-install-test` peak 0.281, `sound-library-test`) | **Works** (12 built-in registrations) | **Works** (initial principal chorus JSON + stop toggle readback) | **Works** (`editor-test`) | Custom stop-jamb panel on rack face verified in real app (#66). `x86_64` prebuilt release untested at runtime. |

---

## Catalog effects (3)

| Card (`id`) | Format | Install | Audio / Engine | State / Session | Plugin GUI | Notes & untested gaps |
|---|---|---|---|---|---|---|
| **Guitarix** (`guitarix`) | LV2 | **Works** (`aarch64` Arch) | **Works** (`guitar-rig-test`, `guitarix_amps_process_from_the_first_block`); **no sound library** (effect suite: `sound-library-test` skips it, #132) | **Works** (control ports) | **Untested** (LV2 native GUI untested) | Powers the `⇧F5` Guitar rig (`Audio In → Scream → Delay → Reverb → Amp → Cabinet → Master`). Browser add-to-rig flow in open bench test #177; `x86_64` untested. |
| **Dragonfly Reverb** (`dragonfly-reverb`) | CLAP | **Headless** (`aarch64` Arch via `catalog-install-test`) | **Headless** (Hall reverb: `catalog-install-test` peak 0.564, `analysis-test` `clap_effect`) | **Untested** | **Untested** | Hall tested; Room, Plate and Early Reflections bundles not individually tested. Interactive rig/aux/master use, state, GUI window, `x86_64` untested. |
| **Airwindows Consolidated** (`airwindows`) | CLAP | **Untested** (`x86_64` release + source; plan/SHA-256 unit-tested) | **Untested** | **Untested** | **Untested** | Added in #197; neither the `x86_64` prebuilt release nor the `aarch64` source build has been installed or run yet. |

---

## Catalog MIDI FX (1)

| Card (`id`) | Format | Install | MIDI / Engine | State / Session | Plugin GUI | Notes & untested gaps |
|---|---|---|---|---|---|---|
| **x42 MIDI filters** (`x42-midifilter`) | LV2 | **Headless** (`aarch64` Arch via `catalog-install-test`) | **Headless** (all 6 catalog URIs pass notes out) | **Untested** | **Untested** (LV2 native GUI untested) | Bundle ships 36 MIDI tools; the 6 catalog URIs (`midichord`, `miditranspose`, `monolegato`, `velocityscale`, `mapcc`, `midistrum`) passed `catalog-install-test`. Remaining 30 tools, live controller use, and `x86_64` untested. |

---

## Other tested plugins (not in catalog)

| Plugin | Format | What works | What is untested |
|---|---|---|---|
| **Surge XT Effects** (`org.surge-synth-team.surge-xt-fx`) | CLAP | **Headless** audio processing with stereo input + sidechain (`real_clap_effects_stereo_mono_and_sidechain_pass_test_tone_when_installed`, peak 0.471 in #197). | Interactive rig/aux/master use, state round-trip, GUI window. |
| **LSP Plugins** (`in.lsp-plug.comp_delay_mono`, `in.lsp-plug.sc_compressor_stereo`, LV2 effects) | CLAP & LV2 | **Headless** CLAP mono-in/mono-out and stereo+sidechain effects (peak 0.500 in #197); LV2 effects (`lv2-engine-test`, `lv2-test`). | Mixer `+ insert` picker flow (open bench test #177), CLAP GUI windows, `x86_64`. |
| **Carla MIDI Transpose** | LV2 | **Headless** MIDI strip routing into real Vitalium (`midifx-test` in #114), including knob changes while holding notes with no hung notes. | Interactive UI use, `x86_64`. |

</details>
