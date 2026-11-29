### Fixed
- **Plugin restart notices no longer stay forever:** "RESTARTED (…)" on a
  strip fades after 8 seconds, any notice (also "CRASHED") goes away with a
  click on it, and a long notice no longer covers the unit's name.

### Changed
- **Arch package depends on rtkit:** sandboxed plugins and the engine need
  it for realtime priority; without it they crackle under desktop load.
