### Added

- MCP `listen_master` accepts `source: "master" | "system"` and optional `device` to monitor unfiltered PipeWire/PulseAudio desktop output (`<sink>.monitor` via `parec`) through the same pre-roll, anti-aliased resampling, stereo analysis, and `audio/wav` pipeline, with `source` and `monitor_device` reported in metadata.
- Exposed **System audio** (`builtin.system_audio`) in Quick-Add and the Plugins browser, and added a **+ System audio** chip under **+ Aux bus** in the Mixer's **Master out** column (creates a single `SystemAudio` strip at 75% gain, honors rack lock, and supports **Ctrl+Z** undo).

### Fixed

- `SystemAudio` now honors its Mixer strip's **Mute** and equal-power **Pan** controls in `GraphEngine::render` (and dims its edge level LED when muted), and resets `system_gain` to `0.0` when the last `SystemAudio` node is removed or dropped by `LoadGraph`/`LoadRigs`.
