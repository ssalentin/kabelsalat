### Added
- **Reopen last rack on startup:** saving or loading a rack preset now remembers
  it in `config.json` (`last_rig`) and automatically loads it into the first
  rack on launch (unless a saved session was reopened). Toggleable under
  **Settings → Session → Reopen last rack** (enabled by default) and via MCP
  `audio_settings` (`reopen_last_rig`).
