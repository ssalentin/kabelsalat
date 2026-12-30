# Automated stage checks

Run the [bench session](../.agents/skills/bench-session/SKILL.md) on the
machine that has the equipment. Use a clean, detached worktree at the
revision under test. The runner reads the local `bench:` capabilities,
checks connected devices and merge ancestry, and builds one debug binary
for the selected tickets. A machine without a declaration runs no tests.

```sh
# Inspect eligibility without building, starting the app or changing devices.
python3 scripts/stage-bench.py

# Run just the monitoring and clock checks. Shared checks execute once.
python3 scripts/stage-bench.py --run --issues 486 488 525 --out target/monitor-clock \
  --source "$M2_INPUT" --sink "$M2_OUTPUT"

# Exercise an x86_64 stage desktop with the installed plugins.
python3 scripts/stage-bench.py --run --issues 297 498 --out target/desktop-stage
```

The runner requires Python 3.11 or newer. Use a new output directory
for each run. Omit `--issues` for the whole
supported set, including regression checks for closed tickets. Set
`CLAP_PATH`, `LV2_PATH` or `VST3_PATH` for installations outside the standard
plugin folders. The app runs with a temporary home, sandboxed plugins and
Show output disabled. Its control socket is private. Run on an idle test
machine. The sandbox test loads all CPUs and the editor checks open windows.

Use the exact PipeWire names from `available_sources` and `available_sinks`.
Each omitted option uses the current default for that direction. The runner
never changes system defaults or substitutes another device for a named one.
It rechecks the equipment before and after each probe. Independent checks
still run when a device is missing. Each ticket lists its blocked checks.

## What counts as evidence

| Ticket | Required setup and checks |
| --- | --- |
| [#486](https://github.com/ssalentin/kabelsalat/issues/486) | Both directions of the same MOTU M2. Verify input batches from `pw-record` and playback callbacks. The isolated monitor loop must return at least 16 passes with a median under 40 ms. The report records quantum, rate, attempt and ring counters. |
| [#488](https://github.com/ssalentin/kabelsalat/issues/488) | At least two hardware ALSA MIDI outputs. Run the seven-event short-write regression and observe Start, Stop and Continue with zero dropped events on the clock probe. |
| [#525](https://github.com/ssalentin/kabelsalat/issues/525) | Both preceding checks on the same setup. |
| [#498](https://github.com/ssalentin/kabelsalat/issues/498) | Physical PipeWire output, RealtimeKit and Dexed. Require realtime host and worker, zero late blocks out of 1,500 in the sandbox load test and 60 seconds of active Dexed with zero late blocks and xruns. The runner matches `ps` to the live probe's worker PID and parent PID and checks its audio thread for RR or FF. The actual Dexed render thread must also run at realtime priority. |
| [#511](https://github.com/ssalentin/kabelsalat/issues/511) | Wayland on Sway, Niri or Hyprland with `wtype` and `grim -T`. Run the rack layout regressions, save two presets by keyboard and open Saved racks. The script checks focus before each action and records both window buffers for vision review. |
| [#218](https://github.com/ssalentin/kabelsalat/issues/218) | Verify opt-in feedback, exact CC messages, echo handling and target changes. A private ALSA port disconnects and reconnects twice. It receives the latest value once per reconnect. No commands go to a physical controller. |
| [#264](https://github.com/ssalentin/kabelsalat/issues/264) | Saved Starbreath session, original MIDI capture, connected EWI input and physical PipeWire output. Compare the same input with and without its breath mapping before opening an editor. |
| [#297](https://github.com/ssalentin/kabelsalat/issues/297) | x86_64, physical audio input and output, enumerated hardware MIDI input, Wayland and XWayland. Exercises audio, monitor latency, MIDI, every installed plugin editor, backing playback, transport and setlist switching with Surge XT. |

For physical checks, `pw-dump` must show active links from the app PID to
the selected output at least twice per pass. The duplex probe also checks
the selected input feeds the correct recorder PID in those same snapshots.
Both passes of the EWI comparison require separate route evidence.

The audio monitoring probe recirculates through a private PipeWire null
sink. The MIDI and clock probes check software loopbacks alongside the
hardware inventory. These checks do not measure analog cable latency or
prove delivery to a keyboard's physical DIN jack. Without `--sink`, #297
also checks default CPAL timing with `KSALAT_FREQ=0` for silence.
The 45-second playback test runs a recorded
20-song set on PipeWire with sandboxed Surge XT Effects. Its report is in
`playback/report.json`. The four-hour release test remains separate.

A fixture-only editor run, a missing required plugin or a skipped check
cannot certify the setup.

## Four-hour release check

For [#298](https://github.com/ssalentin/kabelsalat/issues/298), use a clean
detached worktree of the release candidate on a declared Linux audio bench
with Surge XT Effects, `pactl`, `pw-dump` and a physical ALSA output
on PipeWire. The app meters playback, then silences the device buffers.
The [recorded runs](PLUGINS.md#four-hour-set) identify the source revision
and output used for each measurement. A clean short run, a virtual sink
or an older build cannot certify a new release candidate.

```sh
python3 scripts/ci/stage_gate.py record target/release-soak --sink "$M2_OUTPUT" \
  --model "MacBook Pro M1" --interface "MOTU M2"
```

The recorder builds the tested commit, checks the active audio route every
minute and keeps logs and checkpoints on failure. A pass requires 24 cycles
of the 20-song set, both sandbox workers, pedal, layer and chart changes,
and clock readings for at least 99% of render blocks. Xruns, late blocks,
budget overruns, lost observations, crashes and stuck notes must all be
zero. The host and workers together may grow by at most 16 MiB after the
first full set to allow for allocator churn.

Only a pass produces `target/release-soak/stage-soak.json`. Submit that
file as `docs/stage-soak.json` in an evidence PR. The recorder verifies
the exact node first. The public file contains the computer and interface
models, CPU, source commit, binary digest and a digest of the output name.
The optional model labels default to Linux hardware information. Keep
`bench.json`, `soak/report.json` and logs private as they include the
hostname and device identifiers.
Release preparation and `bench-check` verify ancestry and reject changed
build inputs except for the version bump. From 1.0, `skip_bench` cannot
bypass open `bug`, `bench`, `bench-failed` or `nightly-failed` issues.
The release PR links the report, compatibility corpus, blockers and CI.
Both x86_64 and aarch64 must pass the session tests and performance budgets
before merge.

## Captured EWI input

`--session` is the original saved package. Use the hardware index stored
in that session for `--device-id` and the complete current input string
from the inventory for `--ewi-port`. The two can differ after a reconnect.
`--midi` is a JSON array of captured events, each with a millisecond
timestamp `ms` and a list of raw MIDI bytes `bytes`. Input must contain
positive breath CC 2 and a complete key press and release on every captured
channel. Both a supplied capture and a new recording must match the saved
input and its enabled breath mapping. The runner compares the source index,
channel mask and event counts and checks that the MIDI file and session
manifest stayed unchanged. The comparison uses in-memory copies.

```sh
python3 scripts/stage-bench.py --run --issues 264 --out target/ewi-probe \
  --session "$SESSION" --midi "$CAPTURE" --device-id "$SAVED_INPUT_INDEX" \
  --ewi-port "$CONNECTED_INPUT"
```

To sample an already active EWI for 2–55 seconds, replace `--midi` with
`--capture-seconds`. Recording is opt-in and limited to `--run --issues 264`.
The saved input must have a matching port name and an enabled breath mapping.

```sh
python3 scripts/stage-bench.py --run --issues 264 --out target/ewi-live \
  --session "$SESSION" --capture-seconds 20 --device-id "$SAVED_INPUT_INDEX" \
  --ewi-port "$CONNECTED_INPUT"
```

Only the selected physical ALSA port is opened. Capture accepts up to
100,000 channel messages and excludes system messages and SysEx. A quiet
or disconnected source, ambiguous identity, incomplete notes, unmapped
channels or missing CC 2 prevent replay. The runner compares both passes
against the same validated `ewi-midi.json` in the private output directory.
Keep this owner-only file under `target/` or outside the checkout. Never
commit or attach it. The report records the digest and counts. Raw MIDI
stays out of reports and logs.

Both passes request the normal 256-frame buffer. To compare a different
stage setting, use a fresh output directory and add `--ewi-buffer 512`.
The equivalent direct probe accepts `live-input-test --buffer 512`.
Each report distinguishes the request from the negotiated quantum. The
render deadline follows the actual number of frames in each callback.
`host_policy` and `host_realtime` describe the driver thread that rendered
the audio. The live input probe and the four-hour set read its scheduler
directly. A missing measurement is shown as `null`.
A late block, a render overrun, an xrun or a worker restart fails the run.

For each sandbox worker the private report pairs the node number with its
scheduling policy and maximum and smoothed render times, including time
spent waiting for the worker. A missing measurement is shown as `null`.
The runner also samples the worker audio threads with `ps`. Compare the
two runs at the same quantum and keep failed measurements when increasing
the buffer. A larger buffer cannot certify the original setting.

## Recording results

`report.json` is updated atomically after each check. It includes the commit,
binary digest, machine, interfaces, ports, checks, durations and links to
local logs. Exit 0 means every requested check passed, 1 indicates a failure,
and 2 leaves a skip or pending visual review. The inventory-only command
exits 0 even when a machine is ineligible.

For #511 the vision review must find **Save rack…** and **Load rack…**,
no user-facing “rig”, the current rack selected for replacement, the option
to add a rack and both saved cards fully visible. The script never certifies
screenshots by itself.

Use only the relevant measurements and reviewed images in the ticket and
[plugin matrix](PLUGINS.md). Local logs can contain filesystem paths. The
runner does not modify GitHub. Follow the bench session workflow for passes,
failures and blocked tests, then run `python3 scripts/ci/bench.py gate`.

The harness tests need no hardware or Rust build.

```sh
python3 scripts/ci/test_stage_bench.py
python3 scripts/ci/test_stage_gate.py
```
