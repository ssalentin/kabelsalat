### Fixed
- **Crackle with sandboxed plugins at a low DSP load:** every CLAP, VST3 and
  LV2 plugin runs in its own helper process, and that process rendered at
  normal priority while the audio thread waited for it. Any desktop load
  delayed it past the block deadline, and the strip played silence for that
  block: Dexed crackled with two notes, and Unsampled Piano was unplayable.
  The helper's audio thread now gets realtime priority like the engine's.
  A plugin that only answers late is no longer killed and restarted as
  "hung", and `get_status` counts late plugin blocks (`plugin_late_blocks`).
