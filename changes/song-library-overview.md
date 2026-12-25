### Added
- Header-only audio metadata probe (`probe_backing_info`) for WAV and Symphonia-supported backing tracks, displaying duration, format, sample rate, bit depth and file size in song previews and playback cards without decoding on the UI thread.
- Lossless FLAC compression (`flac-codec`) when collecting 16- and 24-bit integer PCM WAV backing tracks into session and `.ksalat-song` packages (32-bit float WAVs and existing compressed files stay untouched).
- `kabelsalat song-compress [--dry-run] [<package.ksalat-song>...]` CLI command to losslessly convert existing song packages containing embedded PCM WAVs to FLAC with bit-exact decoded PCM verification before atomic package swap.

### Changed
- Redesigned the shared **Songs** (`Ctrl+F12`) and **Setlist** (`F12`) overview: replaced the bare percentage grid with a proportional **Structure** timeline (durations, bars, time ruler, live playhead, orchestration markers, expandable index for dense songs, and `‹ / ›` inspection bar) and responsive **Racks** overview cards showing instruments/FX, MIDI inputs, key-range bars, explicitly labeled `Level` / `Transpose` / `Pan`, sound variant groups, and section presence strips.
