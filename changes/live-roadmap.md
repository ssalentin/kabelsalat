### Added

- Press R in Show to change backing speed and key independently. The chart, loop and section cues stay in sync.
- Use Ctrl+K to navigate the rack, patch cables and edit controls from the keyboard. Rack controls expose labels and values to screen readers.
- Add a CLAP note effect as a MIDI strip. Control its main parameters from the rack, a MIDI controller or MCP.
- Choose Toggle for a momentary pedal mapped to a rack switch. Delay now exposes its ping-pong switch on the front.
- Export the versioned MCP reference with `kabelsalat mcp --reference` or read `kabelsalat://api`.
- Check a captured MIDI performance or a 20-song set with the unattended `live-input-test` and `stage-soak` commands.

### Changed

- Show macro feedback reconnects to a uniquely named MIDI output and resends current values after a song or target change.
- MIDI cables have transverse bands. Keyboard labels, control outlines and small text have stronger contrast.
- Opening older sessions reports repairs and missing content. Newer unsupported formats explain which version is needed.

### Fixed

- Undo a live knob gesture without reloading the rack, interrupting held notes or moving the playhead.
- Preserve the MIDI channel and breath data through mapped wind-controller input and release held notes on strip overflow.
- Measure monitoring latency through the intended PipeWire sink and count missed graph cycles. Brief scheduling stalls no longer force a healthy plugin to reload.
- Find CLAP note effects and LV2 controls through MCP when running headless or connected to the app.
- Start LV2 plugins with their saved patches, avoiding a second set of workers competing for realtime priority.
- Keep the same engine when switching audio devices and avoid reporting an intentional shutdown as a lost connection.
- Request realtime priority when a driver leaves the render thread at normal priority. Keep CPU discovery and driver selection out of the audio callback.
- Open sessions saved with the old loudness settings. Buses that used separate audio devices stay muted until reassigned.
- Redraw stationary rack dials and sockets faster while keeping their controls and meters live.
