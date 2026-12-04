### Added
- **Product vision (`VISION.md`):** documented kabelsalat's focus as a live performance rack and multi-format plugin host for Linux alongside explicit non-goals.

### Changed
- **Focused 12-tool MCP interface:** consolidated the granular MCP toolset (~150 tools) into 12 workflow tools (`inspect`, `patch`, `manage_racks`, `manage_session`, `mix`, `route_midi`, `manage_setlist`, `transport`, `play_notes`, `macros`, `audio_settings`, `audio_doctor`) while preserving the 5 live resources and 5 starter prompts.
- **Simplified gapless setlist:** focused on songs, parts (key ranges, transpose, level, pan, stored knobs), shared instrument reuse, song notes/ChordPro charts, WAV backing tracks, Show mode, and MIDI Show controls embedded inside `.ksalat` sessions.
- **Streamlined docs and contributor rules:** updated `README.md`, `docs/GUIDE.md`, and `docs/ARCHITECTURE.md` to reflect the focused architecture, and condensed `AGENTS.md` to active rules and load-bearing invariants.

### Removed
- **Recording, retrospective capture & Virtual Soundcheck:** removed multitrack WAV/stem recording, retrospective ring-buffer saves, take replay/export, and the Soundcheck view.
- **Non-core audio, plugin & setlist extras:** removed lighting/OSC cues, LUFS loudness metering/targeting, demo phrase playback, crash watchdog/reporter, plugin catalog installer, per-plugin consoles/hacks (and expanded full-window keyboard consoles), pre-show checker, first-run wizard, `pw-cat` per-bus sound-card outputs, per-app mixer strips, and standalone setlist files/folders, sets/levels, load-ahead windows, per-part send scenes, velocity layers/floating splits, and backing-track markers.
- **Obsolete historical docs:** deleted `docs/p0-*.md`, `docs/p1-*.md`, `docs/p2-*.md`, `docs/p3-*.md`, `docs/design-language.md`, `docs/research/bravo.md`, and `docs/vibez-notes.md`.
