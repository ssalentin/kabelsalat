### Added

- Check a saved song or set with `kabelsalat setlist-check` before a show. See which plugins it needs, test every backing and cue, and use `--portable` to catch recordings left behind on another machine (#222).
- Follow the guide from three prepared songs to a set controlled by one MIDI pedal (#295).

### Fixed

- `editor-test` and `lv2-ui-test` now open LV2 editors that require direct access to their plugin in the same sandbox worker as the audio processor (#487).
