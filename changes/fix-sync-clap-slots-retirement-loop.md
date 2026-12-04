### Fixed
- **CLAP voices no longer loop in spawn/retire after hosting (#516):**
  `DemoApp::sync_clap_slots` left newly hosted CLAP voices unbound (`None`) in
  its local slot table, causing them to be immediately retired and respawned on
  every engine update and skipping plugin state restoration on session load.
