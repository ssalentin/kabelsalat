### Added

- Show mode now previews songs with J. Browse or type a song number and confirm with Enter. The song form, live beat, count-in and muted master are visible while playing.
- Press N for large song notes. Matching ChordPro section headings follow part changes, including changes from a pedal.

### Changed

- Show mode lays out long charts once and paints the visible lines. Rack meters share one pass over the cables, and unchanged setlists no longer rebuild a routing table every frame.

### Fixed

- A held navigation key no longer skips through songs. Audio startup errors now appear in Settings and Show mode.
- Audio In keeps stereo frames together, avoids buffered capture delays where stdbuf is available and fades to silence on starvation. The PipeWire monitoring test rejects silence and measures the native output path.
- Short ALSA sequencer writes resume at the first unsent MIDI event without repeating earlier events.
