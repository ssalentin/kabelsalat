# Play and edit from the keyboard

Press **Ctrl+K** to switch between playing and keyboard navigation. A strip
above the workspace shows the active commands. The cream ring follows focus,
including inside a scrollable panel. Press **Ctrl+K** again to restore the
performance shortcuts. Tab then flips the rack.

| In keyboard navigation | Action |
| --- | --- |
| Tab, Shift+Tab | Move forward or backward through controls |
| Enter, Space | Activate a focused control |
| Arrows, Home, End | Adjust a focused value or move to the end of its range |
| Shift+F10 | Open the focused control’s context menu |
| Alt+arrows | Reorder a focused rack unit, mixer strip or insert |
| Ctrl+1 through Ctrl+4 | Songs, Setlist, Instruments, Mixer |
| Ctrl+5 through Ctrl+8 | Matrix, Plugins, Settings, Sessions |
| Ctrl+9 | Rack |
| Ctrl+Enter | Find a plugin or saved chain in the rack |
| Ctrl+Tab | Flip the rack while Tab is moving focus |
| Ctrl+Shift+S, Ctrl+Shift+O | Save or load a rack from the rack view |
| Escape | Cancel a pending connection or close a menu |

To make a connection, press **Ctrl+9**, then **Ctrl+Tab** to show the back.
Move to the first jack with **Tab**, press **Enter**, move to a compatible
jack and press **Enter** again. The same routing and edit-lock rules apply
when using a pointer. Smooth cables carry audio. Short dark bands identify
MIDI even while a cable is selected. Each jack also has a name and direction.

![Keyboard focus on the rack back, with banded MIDI cables and smooth audio cables](shots/keyboard-patching.png)

Use **Settings → Display** to set UI scale up to 200%. This scales the whole
workspace. [Rack zoom](GUIDE.md#zoom-the-rack) changes only the rack.

## Screen readers

The Linux build enables the egui AccessKit bridge to AT-SPI. The app supplies
names, roles, selection and numeric values for custom controls, including
rack knobs and switches. A screen reader can focus controls and request
value changes. Native plugin editors are separate windows managed by each
plugin. Their accessibility depends on the plugin and its toolkit.

On aarch64 Linux, an AT-SPI client on an isolated desktop found the Delay A
MIX slider by name, read 0.50, changed it to 0.68 and restored 0.50.
The application reported both updates. This covers the platform bridge.
Spoken output depends on the active screen reader.

## Contrast audit

[WCAG 2.2 text contrast](https://www.w3.org/WAI/WCAG22/Understanding/contrast-minimum.html)
sets a 4.5:1 minimum for normal text. The audit uses 3:1 for
[essential control and graphic details](https://www.w3.org/WAI/WCAG22/Understanding/non-text-contrast.html).
Cable markings address [use of color](https://www.w3.org/WAI/WCAG22/Understanding/use-of-color.html).

The test reads the actual [Hurricane palette](../src/theme.rs), converts
sRGB channels to linear light and compares relative luminance. It checks
nine surfaces including both rack face states and all three mixer strip
types. The table shows the lowest ratios in each group, rounded for
display. The assertions use unrounded values.

| Element | Palette sample | Minimum measured | Required |
| --- | --- | ---: | ---: |
| Main text and focus ring | Cream on the hovered face | 13.36:1 | 4.5:1 |
| Secondary text | INK_2 | 7.46:1 | 4.5:1 |
| Small metadata | MUTED and CREAM_DIM | 5.43:1 | 4.5:1 |
| MIDI, playback and agent labels | MIDI_BLUE, LIVE_TEAL and AGENT_TEXT | 4.65:1 | 4.5:1 |
| Warning and error text | ACCENT_BRIGHT and CLIP_BRIGHT | 5.29:1 | 4.5:1 |
| Filled action and danger buttons | ON_ACCENT including hover | 4.51:1 | 4.5:1 |
| Key labels | KEY_INK on ivory | 10.26:1 | 4.5:1 |
| Dimmed white keys | PAPER_SINK on dimmed ivory | 5.62:1 | 4.5:1 |
| Interactive outlines and rails | CONTROL_EDGE | 3.96:1 | 3:1 |
| Slider handle | Cream on CONTROL_EDGE | 3.38:1 | 3:1 |
| Selection and clip indicators | ACCENT and CLIP_RED | 3.13:1 | 3:1 |
| Audio and MIDI cables | All seven jacket colours | 4.65:1 | 3:1 |

The previous metadata colour reached only 2.89:1 on a hovered face. The
new text shades clear 4.5:1 and light keys use dark lettering. Decorative
dividers and unlit meter segments have separate colours. This audit covers
the tested palette combinations and application controls. It does not
certify third-party editors or every pixel of a rendered screen.

## Regression checks

The keyboard suite exercises the views at normal and double scale, rack
edits, connections, menus, locked Show mode and AccessKit actions in headless
egui frames. The [stage runner](STAGE-BENCH.md) also saves and reopens rack
presets in the real Wayland app using only keyboard input.

```sh
cargo test --locked --bin kabelsalat ui::accessibility::
cargo test --locked --bin kabelsalat hurricane_contrast
```
