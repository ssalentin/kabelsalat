### Added
- **Buttons beside the knobs:** a plugin parameter that is only on or off
  (a unison or ping-pong switch, an LV2 toggle) shows on the unit's face as a
  button with a light instead of a knob. A click toggles it; MIDI learn binds
  it on the first press of a controller button and the face follows the
  hardware (on from CC 64). Type "on" or "off" to set it, and agents see it as
  a switch in `list_params`.
