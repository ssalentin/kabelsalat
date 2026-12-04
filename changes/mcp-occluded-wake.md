### Fixed
- **MCP works while kabelsalat is covered or on another workspace:** implemented `eframe::App::logic` and a bridge repaint waker so attached MCP tools, hardware MIDI feeds, Show foot-switches, and plugin main-thread pumps keep running when Wayland withholds frame callbacks from an occluded window.
