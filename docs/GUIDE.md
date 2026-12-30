# kabelsalat user guide

Everything kabelsalat can do, one feature per section. New here? Start with the
[quick start in the README](../README.md#quick-start) or read [VISION.md](../VISION.md)
for scope and design principles. Press **?** in the app for every keyboard shortcut.

## Contents

- [Find your way around](#find-your-way-around)
  - [Navigate racks, sessions and plugins](#navigate-racks-sessions-and-plugins)
- [Play](#play)
  - [Factory sounds and the on-screen keyboard](#factory-sounds-and-the-on-screen-keyboard)
  - [Audio inputs and the tuner](#audio-inputs-and-the-tuner)
- [Build racks](#build-racks)
  - [One rack for the song](#one-rack-for-the-song)
  - [Watch the instrument model](#watch-the-instrument-model)
  - [Patch with real cables](#patch-with-real-cables)
  - [Zoom the rack](#zoom-the-rack)
  - [Arrange a rack in stacks](#arrange-a-rack-in-stacks)
  - [Run several racks at once](#run-several-racks-at-once)
  - [Route MIDI anywhere](#route-midi-anywhere)
  - [Put MIDI effects in front of an instrument](#put-midi-effects-in-front-of-an-instrument)
  - [Switch, blend and split audio](#switch-blend-and-split-audio)
- [Plugins](#plugins)
  - [Browse plugins by type](#browse-plugins-by-type)
  - [Search your own plugin folders](#search-your-own-plugin-folders)
  - [Favorites, recents and quick-add](#favorites-recents-and-quick-add)
  - [FX chains](#fx-chains)
  - [VST3 plugins and native plugin GUIs](#vst3-plugins-and-native-plugin-guis)
  - [Plugin crash isolation](#plugin-crash-isolation)
- [Mix](#mix)
  - [Mix](#mix-1)
  - [Share an effect with sends](#share-an-effect-with-sends)
  - [Audio backends, sound cards and system audio](#audio-backends-sound-cards-and-system-audio)
  - [Stage outputs: FOH, in-ears and click on one interface](#stage-outputs-foh-in-ears-and-click-on-one-interface)
- [Controllers and tempo](#controllers-and-tempo)
  - [Control knobs and the mixer from your controller](#control-knobs-and-the-mixer-from-your-controller)
  - [Count in any metre](#count-in-any-metre)
  - [One control for several parameters: macros and scene morph](#one-control-for-several-parameters-macros-and-scene-morph)
  - [Be the clock](#be-the-clock)
  - [Follow another clock](#follow-another-clock)
  - [Ableton Link](#ableton-link)
- [Play live](#play-live)
  - [Play a three-song set with one pedal](#play-a-three-song-set-with-one-pedal)
  - [Check a copied set](#check-a-copied-set)
  - [Open a prepared song](#open-a-prepared-song)
  - [Open and save setlists in Songs](#open-and-save-setlists-in-songs)
  - [Organize songs in groups](#organize-songs-in-groups)
  - [Play a setlist without a gap](#play-a-setlist-without-a-gap)
  - [Choose sounds for each keyboard](#choose-sounds-for-each-keyboard)
  - [Go on stage with Show mode](#go-on-stage-with-show-mode)
  - [Song notes and chord charts](#song-notes-and-chord-charts)
  - [Follow the backing track on a chord chart](#follow-the-backing-track-on-a-chord-chart)
  - [Run the show from a pedal](#run-the-show-from-a-pedal)
  - [Permanent settings and Show controls](#permanent-settings-and-show-controls)
  - [Play along with a backing track](#play-along-with-a-backing-track)
  - [Change speed and key in Show](#change-speed-and-key-in-show)
  - [Keep audio with a session](#keep-audio-with-a-session)
  - [Choose library folders](#choose-library-folders)
  - [Unplug and replug mid-show](#unplug-and-replug-mid-show)
- [Engine and audio](#engine-and-audio)
  - [Keep an eye on the engine](#keep-an-eye-on-the-engine)
  - [Diagnose latency and xruns with Audio Doctor](#diagnose-latency-and-xruns-with-audio-doctor)
  - [Raspberry Pi and headless racks (ARM64)](#raspberry-pi-and-headless-racks-arm64)
- [AI agents (MCP)](#ai-agents-mcp)
  - [Control kabelsalat from your AI agent (MCP)](#control-kabelsalat-from-your-ai-agent-mcp)

## Find your way around

Press **Ctrl+K** to navigate with the keyboard. Use **Tab** and **Shift+Tab**
to move the focus ring and **Enter** to operate the focused control.
**Ctrl+Tab** flips the rack in this mode. **Ctrl+K** restores the playing
shortcuts. See [keyboard commands and screen reader support](ACCESSIBILITY.md).

### Navigate racks, sessions and plugins

Open **Rack** to play the current song or use **Free play** without a
song. Every keyboard has its own area in the [same rack](#one-rack-for-the-song).
Turn a knob on the front or press **Tab** to patch on the back. A session
can still hold up to 32 individual patches with their own mixer channels.

The **session pill** on the left (`● Untitled ▾`, teal once saved) opens a
popover to save, load or delete sessions and start from a template (**Ctrl+O**).
For a single patch, choose **⋯ → Open individual patch** on its stack.
**Save rack…** and **Load rack…** there still work with your saved racks.
Choose **Replace** or **Add as a new rack** in the gallery. **Esc** returns
to the whole rack.

Press **Q** (or the rail button left of the session pill) to open the
**left rail**. Its **Racks** tab lists every rack with its MIDI input, level,
and a **⋯** menu (rename, save as or replace from a rack preset, MIDI input,
delete), its channels and plugin chains (**CLAP**, **VST3**, **LV2**, and
**built-in**); filter with **ALL**, **CHANNELS**, and **PLUGINS**. Clicking an
entry switches to that rack and selects the unit in the rack or scrolls and
flashes its strip in the mixer. The **Library** tab keeps sessions, rack presets,
and starter templates (`Factory Piano`, `Factory E-Piano`, `Ambient Pad`,
`Synth Lead`, `Audio Input`) in one place.

## Play

### Factory sounds and the on-screen keyboard

Open the app and play with your laptop keyboard, the on-screen keyboard (**V**),
or any USB MIDI keyboard — devices hot-plug while the app runs.

kabelsalat includes three built-in **factory instruments** that work with zero
external plugins installed: **Factory Piano** (`kabelsalat.factory.piano`),
**Factory Electric Piano** (`kabelsalat.factory.epiano`), and **Factory Drum
Kit** (`kabelsalat.factory.drums`). All three support the sustain pedal and
appear in the plugin browser alongside installed CLAP, VST3, and LV2 instruments
(`kabelsalat factory-test` checks them offline).

The docked on-screen keyboard (**V**) offers two play surfaces switched directly
from its header (`Keys | Pads`), automatically defaulting to **Pads** when the
active rack plays a drum kit and **Keys** for every tonal instrument:

- **Keys:** pitch-bend and modulation wheels (right-click **MOD** or **SUSTAIN**
  for MIDI learn), up to four plugin macro knobs with an X/Y morph pad,
  **SCALE** highlight and **FOLD**, **ARP** toggle, **GLISS/SLIDE** drag mode,
  sustain pedal (sustained keys marked in teal), and a velocity slider.
- **Pads:** sixteen pads mapped to General MIDI drum notes (`GM 36–56`) with
  center-to-edge **HIT-VEL** dynamics, a live velocity meter, a velocity slider,
  and the kit's main plugin knobs.

Held notes stay visible and sounding until released, with live chord detection
in the keyboard header. MCP clients read and control the keyboard dock via
`inspect` (`what: "keyboard"`) and `play_notes` (`action: "set_keyboard_mode"` /
`"set_octave"`).

<p align="center"><img src="shots/keyboard.png" width="85%" alt="The docked software keyboard in Keys mode (macro knobs, X/Y pad, scale/fold, sustain, pitch and mod wheels) and Pads mode (16 General MIDI drum pads with hit velocity)"/></p>

### Audio inputs and the tuner

Add an **Audio In** unit to bring a microphone, guitar, or line input into any
rack (or load the **Audio Input** starter template). On its face, pick any
PipeWire audio input by name, dial the input gain, watch the live meter, and
toggle **MON** to monitor through the rack's effects at low latency. Missing
inputs report themselves cleanly rather than falling back to the wrong source.

Press **Ctrl+T** (or click **TUNE** on the Audio In unit — also usable in Show
mode and bindable to a pedal) to toggle the built-in pitch tuner, which reads
note and cent offset from the input ring.

## Build racks

### One rack for the song

Open a [prepared song](#open-a-prepared-song), then choose **Rack**.
The header of each instrument shows its name, actual MIDI port, active
sounds and level. The part decides which instruments play and their key ranges.
Choose **Inputs** to reveal the Keys panels when several patches are loaded.

![Yamaha N100 playing Bounce Piano and Warm Strings beside Nord Electro on Musette, with a shared hall return and one master](shots/song-rack.png)

- **Switch one sound.** In this song the Yamaha plays both stacks marked
  **LAYER** together. Choose **Analog Lead** on the Nord to replace Musette.
  The Yamaha stays on its own input. The choice is the same one used by the
  song and Show mode. **⋯ → Sound choices…** sets up alternatives on a
  single MIDI input. Unchecked sounds follow the part independently.
- **Organize the devices.** Use **+ Group** on an instrument, name the stack
  and check the units it should contain. The stack’s **⋯** menu lets you
  rename it, change membership, move it earlier or later, or ungroup it.
  **Ctrl**-drag a unit into another stack on the same instrument. This moves
  the faceplate and leaves the cables and MIDI routing in place.
- **Fold a stack or keyboard** with its chevron. You can still read the
  active sound and switch variants on a [folded keyboard](shots/song-rack-folded.png).
  The remaining devices get more room. Expand it to edit the devices again.
  Save the session or song to keep the layout.
- **Trace the signal.** The shared effects area identifies the sends feeding
  a return. Hover over the heading for more connections. **Tab** exposes
  the jacks for every expanded stack and the separate inputs to the common
  master. Use the mixer for sends between independent patches.
- **Reuse a group.** Choose **⋯ → Save group preset…** on an instrument or
  a stack containing a sound. **Group presets** adds a copy with its input,
  inserts, returns and stack names to the current part or to free play.
  Group presets use `.ksalat-group` packages in the saved racks folder.

![Back of the same rack with MIDI and audio cables and labelled master inputs](shots/song-rack-back.png)

**Free play** leaves the song and opens the session’s sounds together.
You can organize them and choose variants separately. Reopen the song to
return to its layout.

### Read the rack

The Keys panel lights the notes you play and names chords using the same
recognition as the docked keyboard. A split tints the two ranges
independently. The instrument displays show recent signal levels. Master
shows left and right output levels, peak holds and limiter gain reduction.
The rack keeps the knobs accessible and switches to compact readouts when
there is too little space for a full display. In a [dense rack](shots/rack-dense.png),
drag the smaller curves beside the knobs the same way as the larger ones.

Delay marks show repeat spacing over two seconds. Reverb illustrates the
tail as you change the settings. Drag up or down on the left or right half
of the EQ curve to adjust the low or high shelf. The curve includes all
three bands. Drag on the filter curve to sweep the cutoff, or on the
saturation curve to change the drive.

<p align="center"><img src="shots/rack-curves.png" width="85%" alt="Playing an E minor chord through a low shelf boost, high shelf cut and a resonant low-pass filter"/></p>

### Watch the instrument model

Compatible CLAP instruments open in **Model** view. The rack gives the
animation room across the front of the module. Play a note to see the
instrument respond, for example a piano hammer striking its strings.
The model stays visible at rest. Choose **Frequency** for the signal
history and a more compact module. On short displays, the controls can
move to the left and **Frequency** can shorten to **Freq**.

When several narrow modules share a keyboard, a wide display above them
follows the active sound. If more than one layer is playing, click a layer
to see its model up there. Double-click the wide display or the module
to open the [plugin editor](#vst3-plugins-and-native-plugin-guis).

For keyboard control, press **Ctrl+K**, then **Tab** to the view you want
and press **Enter** or **Space**. Each instrument has its own choice, even
when the rack is locked. Switching views leaves the sound and saved rack
unchanged.

The switch appears when the sandboxed instrument supplies a rack model.
Other plugins keep their usual displays. You can leave the plugin editor
closed.

<p align="center"><img src="shots/rack-model.png" width="90%" alt="A recorder model filling the instrument display above the rack knobs"/></p>

### Patch with real cables

Press **Tab** or choose **Cables** to turn the rack around.
Click a unit to trace its inputs and outputs through the patch. Click the
background to clear the selection. On larger panels, the name above each
connected jack identifies the other end. A number after the name counts
additional connections. The line underneath shows activity. Press **Tab** again to return. Drag from jack to
jack to connect, drag a plug to move it, or pull it off to unplug. Cables sag,
swing under physics, and glow or pulse when audio or MIDI flows. Hover any jack
to trace connected cables (dimming unrelated routes) and view a live port tooltip
(dBFS for audio, recent/active notes for MIDI). Right-click any cable or occupied
jack to cycle its jacket color within its family palette (warm for audio, cool
for MIDI) or unplug all cables on that jack. Adjust **Cable opacity** and
**Cable tension** from the back panel or **Settings → Display**.

For keyboard patching, press **Ctrl+K**, then **Ctrl+9** and **Ctrl+Tab**.
Move to the output with **Tab**, press **Enter**, then select a compatible
input and press **Enter** again. The light outline shows keyboard focus.
MIDI cables have short dark bands. Audio cables are smooth.

![Keyboard navigation on the rack back with a focused unit and traced connections](shots/keyboard-patching.png)

Right-click any unit plate on the front or back for its context menu:
**Bypass / Enable** (**Ctrl+E**), **Duplicate unit** (**Ctrl+D**, including
parameters and plugin state), **Initialize parameters**, **Randomize
parameters** (**Ctrl+R**), **Copy / Paste settings** between compatible units,
**Unplug all cables**, **Open plugin GUI**, or **Remove unit**. Bypassed units
keep parallel delay compensation (PDC) intact and release held notes safely. MCP
agents perform the same operations through `patch`.

Click the **padlock** button next to the view tabs (or press **Ctrl+L**) to
**lock the rack for editing** once your patch is ready (saved with the session;
MCP: `manage_session` `action: "set_rack_locked"`). While locked, playing,
transport, rack switching, setlist stepping, and flipping front/back remain
enabled while patching, reordering, adding/removing units, knob edits, and
mutating MCP calls are blocked.

<p align="center"><img src="shots/rack-locked.png" width="85%" alt="The rack locked for editing: the top-bar padlock button is engaged, a LOCKED · CTRL+L TO UNLOCK badge sits above the rack, and the rack stays playable and inspectable without accidental edits"/></p>

<p align="center"><img src="shots/back.png" width="85%" alt="Rear panel with cool MIDI cables, warm audio cables and controls for opacity and tension"/></p>

### Zoom the rack

Zoom the rack on front and back; knobs, jacks, cables, and unit dragging work
at any zoom level:

| Keys | What it does |
|---|---|
| **Ctrl+scroll** (or pinch) | zoom about the pointer, 25 % to 300 % |
| **Ctrl+=** / **Ctrl+-** | step zoom: 25, 33, 50, 67, 80, 100, 125, 150, 200, 250, 300 % |
| **Ctrl+0** | reset to 100 % (or fit oversized racks) |
| **Ctrl+Shift+F** | zoom to fill the view with the selected/pointed unit; press again to return |

Scroll wheel pans a zoomed rack. **F4** loads the two-rack demo; **F8** loads
the two-stack demo patch.

### Arrange a rack in stacks

In **⋯ → Open individual patch**, Keys is on the left and Master on the
right. Each instrument has its own column with its effects below it.
The individual patch keeps its own arrangement.

- **Move a unit:** hold **Ctrl** and drag a unit plate into another stack, at
  another height in its stack, or over the side edges to open a new stack.
- **Joint row:** Ctrl-drag a shared effect (such as a shared reverb) to the
  bottom edge of the rack, or right-click → **Move to the joint row** (`JOINT ·
  ALL STACKS`). Use **Move into a stack of its own** to return it to a column.
- **Saved with the rack:** stack layouts persist in sessions and **Save rack…**
  presets as single undo steps. **Reset rack layout** in the right-click menu
  restores automatic layout.

<p align="center"><img src="shots/rack-stacks.png" width="85%" alt="A rack in two stacks with a shared delay placed in the joint row underneath, marked JOINT · ALL STACKS with a dashed rule"/></p>

### Run several racks at once

Use **+ Add → New sound** or pick a saved rack under **+ Add**. Each sound
has its own MIDI routing, instruments, effects and mixer bus. When a song is
active the new sound joins the current part. Press **Q** to find an individual
patch. In that view, **1–9** and **← / →** still switch patches.

#### Only the shown rack plays

Enable **Only the shown rack plays** at the top of the Left Rail's rack list
(shown when two or more racks exist) to route live notes exclusively to the
currently viewed rack. Switching racks with **1–9** or **← / →** releases notes
cleanly on outgoing racks, lets reverb and delay tails ring out, and sleeps
hidden racks at zero CPU until shown again. Setlists still control per-part key
ranges and active racks. Agents control this via `manage_racks` (`action:
"select", only: true/false`) and `inspect` (`what: "rigs"`).

### Route MIDI anywhere

Press **N** or **F11** to open the **MIDI matrix**: sources (on-screen/laptop
keyboard, hardware MIDI ports, virtual ports, MIDI FX strips) across
destinations. Each cell configures channel filtering, key-range splits,
semitone transpose, and velocity filtering.

Click **Rename** or double-click any individual hardware MIDI input port row
(or open **Settings → MIDI**) to give that port a permanent custom name across
all sessions — for example naming port 1 of a multi-port interface
*Nordklavier* and port 2 *Yamaha N100*. Names persist in `config.json`
(`midi_input_names`, keyed by stable ALSA port name without client numbers),
and MCP publishes them in `inspect` (`what: "matrix"`) and
`kabelsalat://matrix` so agents can route directly by custom name (e.g.
`route_midi(action="set_cell", source="Nordklavier", ...)`).

### Move a rack to another MIDI input

With MCP attached, use `inspect(what="rigs")` to find the zero-based rack
index. For example, `route_midi(action="set_rack_input", rig=1, device="M2")`
moves the second rack to the named input. The rack's note route, split ranges
and controller bindings move together. A conflicting mapping on the new port
stops the change. Layers pinned to another device keep their selection.
Use `set_rig_device` with a node ID for a single voice's filter.

Sessions and saved racks remember the port by name. A saved rack also keeps
macros whose home and targets all belong to that rack, including their CC
bindings. Save the full session to keep macros that span racks.

<p align="center"><img src="shots/matrix.png" width="85%" alt="Keyboard and hardware inputs in the MIDI Matrix with external clock settings collapsed"/></p>

### Put MIDI effects in front of an instrument

A **MIDI strip** processes notes between Keys and an instrument. In **Plugins**
choose **Add MIDI strip** on the built-in **MIDI transpose**, a compatible LV2
MIDI effect or a CLAP note effect. CLAP strips need one note input, one note
output, no audio ports and CLAP notes or MIDI 1 on each port. A plugin that
also processes audio belongs in an audio chain.

Adding a strip to a connected rack puts it between Keys and the instruments.
For a custom route, patch Keys to the strip and its output to your instrument.
The strip’s main controls appear on its face and accept MIDI learn. Changing the route, bypassing or
removing the strip releases the notes that travelled through it. Save the rack
to keep the plugin selection and settings. The destination machine needs the
same plugin installed.

![A CLAP MIDI strip between Keys and two pianos, with CC 80 on Delay A’s ping-pong switch](shots/clap-midi-strip.png)

For MCP, inspect `midi_fx` and pass the chosen `plugin_id` (CLAP) or `uri`
(LV2) to `patch` with `action="add_node"` and `kind="midi_fx"`. Use the
parameter IDs returned by `inspect` once the worker has loaded.

<p align="center"><img src="shots/midi-strip.png" width="85%" alt="The rack with a Transpose MIDI strip between Keys and the instruments"/></p>

### Switch, blend and split audio

Two zero-latency routing units live under **Plugins → Utilities** (*Add to rack*,
then cable on the back with **Tab**):

- **Crossfader:** stereo **IN A** (port 0) and **IN B** (port 1) to one output.
  **MIX** blends A to B using *power* (equal-power), *linear*, or *switch*
  (A/B threshold at midpoint). Smooth 5 ms ramps prevent clicks when switching
  under held chords, and PDC aligns latent paths.
- **Splitter:** one stereo input split into two outputs (**OUT 1** / **OUT 2**)
  using *band* (24 dB/oct Linkwitz-Riley crossover at **FREQ**, 60 Hz–8 kHz),
  *M/S* (mid/side), or *L/R* (left/right).

Agents add them with `patch` (`action: "add_node", kind: "dsp", dsp:
"crossfade" | "split"`) and connect secondary ports via `from_port` / `to_port`.

## Plugins

### Browse plugins by type

Press **F9** or **B** to open **Plugins**, grouped by musical role rather than
binary format: **Instruments**, **Effects** (filterable by **Delay & Reverb**,
**EQ & Filter**, **Dynamics**, **Drive & Amp**, **Modulation**, **Pitch &
Spatial**, **Multi-FX**), **MIDI FX**, and **Utilities**, plus format filters
(**Built-in**, **CLAP**, **VST3**, **LV2**). Add an instrument as a **New rack**
or layered into the active rack, or insert effects onto a rack or **Master FX**.
MCP uses `inspect` (`what: "plugins"`).

<p align="center"><img src="shots/plugins.png" width="85%" alt="The Plugins view with Surge XT, setBfree and effects grouped by type, plus format and shelf filters"/></p>

### Search your own plugin folders

kabelsalat scans standard locations (`~/.clap`, `~/.vst3`, `~/.lv2`,
`/usr/lib/{clap,vst3,lv2}`, `/usr/local/lib/{clap,vst3,lv2}`) and
`CLAP_PATH`, `VST3_PATH`, and `LV2_PATH`. Add custom directories in
**Settings → Plugins** (**Add folder** / **Edit** / **Remove**); missing paths
display **not found** without deleting the entry, and changes rescan in the
background without interrupting audio. Folders persist in `config.json`
(`plugin_dirs`). MCP uses `inspect` (`what: "plugin_folders"`) and
`audio_settings` (`add_plugin_folder` / `remove_plugin_folder`).

<p align="center"><img src="shots/plugin-folders.png" width="85%" alt="Settings → Plugins with custom CLAP, VST3 and LV2 search folders, one of them marked not found"/></p>

### Favorites, recents and quick-add

Choose **+ Add → Add unit…**, press **Enter** on the rack or right-click empty rack
space. Type a plugin name, vendor, format or saved FX chain. Use **↑ / ↓** to
highlight a result and **Tab / Shift+Tab** to cycle filters. **Home**, **End**
and **Page Up / Page Down** navigate the full list.

For example, load **Factory E-piano** with **F6** and press **Enter**.
Choose **EQ 3**. The preview shows the existing delay and reverb, then the
new EQ before the rack bus. Press **Ctrl+Enter** to insert the EQ and keep
searching. Type **Limiter** and press **Enter** to finish. **Ctrl+Z** removes
the limiter and keeps the EQ.

![Quick-add showing the selected effect and its position in the E-piano strip](shots/quick-add.png)

| To do this | Use |
|---|---|
| Choose a strip for an effect or chain | **Alt+← / →** or the arrow buttons beside the strip name |
| Add to the current rack | **Enter** or click a result |
| Start a new rack with an instrument or put an effect on the master bus | **Shift+Enter**, **New rack** or **Master FX** |
| Star or unstar the highlighted plugin | **Ctrl+D** or the star in the preview |
| Close without adding another unit | **Esc** |

Only strips with a single path to the rack bus appear as destinations.
When none qualify, quick-add leaves the effect or chain ready to patch on
the back (**Tab**). The rack lock (**Ctrl+L**) blocks additions.

In **Plugins** (**B**), press **Ctrl+F** to search and use **Reset filters** to
return to the full overview. Click **☆** on a card to keep it in **Favorites**.
**Recent** remembers the last twelve plugins added. Both lists are shared
with quick-add and saved in `config.json` (`plugin_favorites` and
`plugin_recents`). Agents star plugins with `patch` (`action: "set_plugin_favorite"`).

### FX chains

Save any mixer strip's linear chain of two or more effects (knobs, plugin
states, bypasses, and connecting cables) with **save chain** into
`~/kabelsalat-fx-chains`. Insert saved chains at the end of a strip's chain via
the strip's **+ insert** picker, quick-add (**Enter**), or **Plugins → FX
chains**. Agents use `patch` (`save_fx_chain` / `insert_fx_chain`) and
`inspect` (`what: "fx_chains"`).

### VST3 plugins and native plugin GUIs

kabelsalat discovers Linux-native and yabridge-bridged Windows `.vst3` plugins
out of process (`kabelsalat scan-vst3`), hosts CLAP, VST3, and LV2 units inside
per-plugin sandboxes, saves full plugin state inside sessions, and exposes plugin
parameters through `inspect` (`what: "params"` / `"plugin_details"`) and
`patch` (`action: "set_param"` / `"reset_params"` / `"randomize_params"`).

Double-click the title or display of an unlocked plugin module to open
its own editor. Knobs, switches and display tabs keep their usual gestures.
If no native editor is available, kabelsalat opens its parameter editor.
You can also right-click the module and choose **Parameters & presets…**
or **Open plugin GUI**.

Native editors open in separate floating XWayland windows while the main
app stays on Wayland. Moves in the plugin's native GUI stay synchronized live with rack
knobs, mixer quick knobs, setlist part recalls, and learned MIDI CCs.

### Plugin crash isolation

Every hosted CLAP, VST3, and LV2 plugin runs in its own isolated
`kabelsalat plugin-worker` process communicating with the audio engine via
shared memory (`memfd_create` + cross-process futex) and a control socket. If a
plugin segfaults, aborts, or misses its block deadline, the audio thread silences
only that strip without causing an xrun in other racks; the main thread
automatically respawns the worker with its last saved state and displays a
dismissible `RESTARTED` badge on the strip.

Toggle **Plugin sandboxing** under **Settings → Plugins** (or set
`KABELSALAT_SANDBOX=0`) to run plugins in-process. Verify crash recovery with
`kabelsalat sandbox-test`.

## Mix

### Mix

Press **M** or **F10** to open the **Mixer**: every source gets a channel strip
with a perceptual-taper dB fader (0 dB detent, double-click for unity), held
peak, clip light, pan, mute, solo, reorder/collapse/color, insert slots, and a
quick parameter knob per source and insert. Master out includes master inserts,
optional warmth, and a zero-latency limiter.

Read across the aligned faders to compare levels, even with different
insert chains. The numbered ticks follow the fader taper. Amber **M** marks
muted channels, teal **S** marks soloed channels and the line below a send
shows its level.

Parallel signal paths stay aligned via automatic **delay compensation (PDC)**:
latent built-in processors (such as Limiter lookahead) and latent hosted plugins
align parallel branches carrying the same source without delaying unrelated
rigs. Bypassed latent units retain their latency compensation so bypass toggles
stay phase-locked. Strip latency displays in milliseconds beneath each fader.

<p align="center"><img src="shots/mixer.png" width="85%" alt="Mixer with piano and electric piano, three sends to a reverb bus, aligned faders and a stereo output meter"/></p>

### Share an effect with sends

Click **+ Aux bus** under Master out to create a shared effect bus, then turn
the **SENDS** knob on any source strip or rack bus (toggle **PRE** for
pre-fader sends). Bus returns sum back past rack faders; soloing an aux bus
isolates its returns. Send knobs support MIDI learn and session persistence. MCP
controls buses and sends via `mix` (`add_bus`, `remove_bus`, `set_send`) and
`inspect` (`what: "sends"`).

<p align="center"><img src="shots/sends.png" width="85%" alt="The mixer with an aux bus called Verb carrying a reverb, and SENDS rows under the rack buses and source strips that feed it"/></p>

### Audio backends, sound cards and system audio

Under **Settings → Audio**, switch backends live between **Auto**, native
**PipeWire** (creates a routable `kabelsalat` PipeWire node without
`pipewire-alsa`), **JACK (`pipewire-jack`)**, and **ALSA** (`KABELSALAT_AUDIO_BACKEND`).
Under **Master out** in the mixer, pick your output audio interface (`System
default` or any detected sink).

To bring external desktop audio into a rack, click **+ System audio** under
**Master out** in the Mixer (or add **System audio** from Quick-Add / the
Plugins browser, `builtin.system_audio`, or MCP `patch` `kind: "system_audio"` /
`mix` `set_system_audio`). It creates a `SystemAudio` strip at 75% gain (`capture.rs`)
that captures other apps' PipeWire playback streams while excluding kabelsalat's
own output to prevent feedback. Its Mixer strip **Mute** and **Pan** controls
shape the captured feed directly, and removing the node resets capture gain to
`0.0`.

### Stage outputs: FOH, in-ears and click on one interface

On multi-channel PipeWire interfaces (up to 32 channels), the Mixer shows
**Stage outputs** (`out_routes`) beneath Master out. Assign **Master**,
**Click** (metronomes and count-in), **Track** (backing-track player), or any
rack or aux bus to stereo pairs (e.g. `Outputs 1–2` for FOH, `Outputs 3–4` for
click/in-ears) or mono outputs (`Output 5 (mono)` for a wedge) with independent
level and balance.

Routed signals leave the main master limiter and pass through a soft knee.
Assignments save with the session and fall back gracefully on 2-channel setups
(highlighting unmatched routes in amber until you reconnect the stage
interface). MCP manages them via `mix` (`set_output_route`) and `inspect`
(`what: "output_routes"`); test with `kabelsalat stage-out-test`.

## Controllers and tempo

### Control knobs and the mixer from your controller

Drag knobs vertically (**Shift** for 10× fine control, double-click to reset).
Hovering shows physical units (`Hz`, `ms`, `dB`, `%`, semitones); right-click a
knob to type an exact value (`440 Hz`, `250 ms`, `-6 dB`, `75%`) or press
**Learn** and move a hardware controller to bind a MIDI CC.

For a two-state control such as **PING** on Delay, open the mapped control’s
menu and choose **Switch mode**. **Latching** follows the sender, with 0–63
off and 64–127 on. **Toggle** suits a momentary footswitch. Press once to
change the current state and release below 64 to arm the next press. Holding
the pedal down or sending another high value leaves the switch alone. Use
the full CC range. The choice lives with the mapping in the saved session.
MCP clients can pass `toggle=true` to `route_midi` with `action="set_cc_map"`.

A continuous knob drag makes one undo step. **Ctrl+Z** restores the previous
value on the running sound. The backing track, held keys and effect tails
keep going. This applies to live parameter edits. Structural changes such as
replacing a rack can still reload instruments.

Binary parameters (two-state switches) render as **buttons** on unit faces and
can be bound to controller buttons or foot switches (`>= 64` = on, `< 64` = off).
Mixer faders, pan controls, mute/solo buttons, and send knobs learn CCs the
same way (`shots/mixer-midi-learn.png`).

For multi-control hardware, assign an **instrument profile** per port in the
MIDI matrix (built-in profiles include Nord Electro 2, Akai EWI 4000s, and Akai
EWI 5000; custom [MIDI Guide](https://midi.guide) CSV files with a `role`
column live in `~/.config/kabelsalat/instruments/`). MCP inspects and binds
profiles via `inspect` (`what: "instrument_profiles"`) and `route_midi`
(`set_device_instrument`).

<p align="center"><img src="shots/switch-buttons.png" width="85%" alt="Two delay units with face switch buttons learned to MIDI CCs"/></p>

<p align="center"><img src="shots/mixer-midi-learn.png" width="85%" alt="The mixer with MIDI-learned rack faders, mute buttons, and pan fields"/></p>

### Count in any metre

Set the session time signature (`4/4`, `3/4`, `6/8`, `5/4`, `7/8`, `2/4`, or custom
numerator/denominator) on the Metronome unit or under **Settings → Session**.
The first beat accents higher, count-in spans whole bars, and hosted plugins
receive the active signature. MCP uses `transport` (`set_time_signature`,
`set_count_in`).

<p align="center"><img src="shots/time-signature.png" width="85%" alt="The rack with a Metronome unit showing PLAY, tempo steppers, TAP, COUNT-IN and the 6/8 time-signature chip"/></p>

### One control for several parameters: macros and scene morph

A **macro** binds one knob on a unit's face to any number of parameters across
plugins, rack knobs, and mixer controls — each with its own heel/toe range
(`min`..`max`), response curve (`linear`, `slow`, `fast`, `smooth`, `switch`),
and optional inversion. Right-click a unit → **New macro on this unit**, and
MIDI-learn the macro knob like any control.

**Scene morph** snapshots a rack's knobs as **A** and **B** (right-click a unit
→ **Store rack as morph A** / **Store rack as morph B**) and adds a **MORPH**
knob on the rack's Master out unit so one pedal fades smoothly between A and B.
MCP configures both via `macros` (`set`, `delete`, `set_morph`) and `inspect`
(`what: "macros"`).

### Be the clock

In **Matrix → MIDI clock · external sync**, enable **MIDI Clock Send**
to transmit 24 ppqn clock plus
Start, Continue, Song Position Pointer, and Stop via kernel-timed ALSA sequencer
queues to chosen hardware MIDI outputs and a virtual port. Configure sync offset
and latency mode (`none`, `output`, `input`) under the matrix clock controls or
via `audio_settings` (`action: "set_midi_clock"`).

### Follow another clock

Under **Matrix → MIDI clock · external sync**, enable **FOLLOW** and select
an input port (or connect an app
to `kabelsalat: Clock In`) to slave tempo, Start/Continue/Stop, and song phase
to an external clock (`kabelsalat clock-test`). If the external clock stops
arriving, kabelsalat holds tempo and transport safely instead of stopping mid-set.

### Ableton Link

Not planned: Link's license (GPL-2.0-or-later or proprietary) is incompatible
with kabelsalat's MIT license. Use MIDI Clock In/Out to stay synchronized with
hardware and external apps.

## Play live

### Play a three-song set with one pedal

Start with three [prepared songs](#open-a-prepared-song) in your library.
Use the pedal to advance to the next song and **Space** to start its
recording. This leaves time to count in or speak between songs.

1. **Build the running order.** Save any work in progress. In **Songs**
   (**Ctrl+F12**), select the opener and choose **Open**. For the second
   song and then the closer, choose **+ Setlist**. Opening another song
   replaces the working set. Adding one keeps the earlier songs.
2. **Cue the opener.** Choose **Setlist** beside **Library** and check the
   order. Select the first title and choose **Prepare** if it isn't already
   active. During rehearsal, prepare each song with a recording and look
   for **Manual start** in
   Playback. **Auto-start on song change** means the track will start
   as soon as you advance. Prepare the opener again before saving.
3. **Take the set with you.** In **Songs**, choose **Save…**, enter a name and use
   [**Save with audio**](#keep-audio-with-a-session). Copy the entire
   `.ksalat` folder. [Check the copy](#check-a-copied-set) on the stage
   computer and open it there.
4. **Bind the pedal on that computer.** In **Settings → Show**, choose
   **Learn** beside **Next song**, then press and release a momentary MIDI
   pedal. Use a separate control from sustain. Run **Check setlist** in
   **F12** with the keyboards connected and resolve any missing inputs or
   plugins. [Show controls](#permanent-settings-and-show-controls) in
   Settings stay on this machine.
5. **Play the set.** Press **F2** and check the title. Press **Space** to
   start a manual backing. At the end, press and release the pedal once.
   Check the new title before starting the next track. Repeat for the closer.

Advanced too far? Press **J**, type the intended song number (1–3) and
check the highlighted title. **Esc** cancels the preview. **Enter** recalls
the first part of the selected song. It won't resume midway through a song.

### Check a copied set

Run this on the saved folder before opening it in the app. Quote paths
that contain spaces.

```sh
kabelsalat setlist-check "Friday set.ksalat" --portable
kabelsalat setlist-check "Opener.ksalat-song"
```

The command reads the manifest and saved plugin states, decodes each
distinct backing and checks each song's part and chart cues against the
recording. It leaves the files and any running show untouched.

- A successful check prints JSON with `"ok": true` and exits with status 0.
  On failure, look for a package-level `error` or the `issues` under each
  song. For example, a shorter replacement recording may put a later
  part outside the track. Correct the cue or relink the original recording
  and save again.
- **Use `--portable` before moving a set.** An external track can play on
  your laptop because its original path still exists. The flag rejects
  that reference even there. Without it, working external tracks pass
  and show `"external": true`. Songs without backing tracks are fine
  when they have no timed changes.
- **Check the stage setup separately.** `required_plugins` lists external
  plugin formats and IDs. Install those plugins and their sample libraries
  separately. The command doesn't load plugins or test hardware. Use
  **Check setlist** in the running app to verify detected plugins and MIDI
  connections.

### Open a prepared song

Open **Songs** (**Ctrl+F12**) and click a title to review the finished file.
On X11 you can also drop a `.ksalat-song` folder or its `session.json`
onto the app. Native Wayland windows currently do not receive file drops.
Use **Songs** to select a group and review a title there.

**Overview** shows a proportional **Structure** timeline with total length,
bars, section durations, orchestration markers and a live playhead. On dense
songs, **All N sections** expands a full clickable index. Click any section or
step with **‹ / ›** to inspect its **Racks** cards below — showing each MIDI
input, instrument/FX chain, keyboard split bar, explicitly labeled **Level**,
**Transpose**, **Pan**, sound variants and section presence strip — without
changing what you hear. [**Chart**](shots/songs-chart.png) shows the score. You
can read ahead while the current song plays.

<p align="center"><img src="shots/songs.png" width="95%" alt="Northern Lights ready to play with a proportional section timeline, time ruler, duration and bar metadata, and rack overview cards with keyboard ranges and labeled levels"/></p>

- **Open** or double-click the title to load a working copy with its racks,
  sounds, keyboard assignments, recording and chart. The first part is
  ready and the audio waits at the start. **Ctrl+Z** restores the previous
  set. Use **Reload** to pick up a newer version of the file.
- **Space** starts the loaded song. Press it again to stop and rewind to
  the start, or to A during an A/B loop. The same key works in **Show**
  (**F2**). A [Backing track pedal](#run-the-show-from-a-pedal) can do this
  hands-free. Use **Pause** in Show to hold your position.
- **Recall part** changes sounds without moving playback. When the song
  follows playback, markers also switch sounds automatically. The first
  part covers the lead-in. Chord jumps and A/B repeats use the same markers.
  A manual change lasts until the next marker.

**Build a set from finished files.** Use **+ Setlist** to append a song.
Matching independent racks can share an instance. Hold **Shift** while
adding to keep separate instances. Choose **Setlist** beside **Library**
to see the running order. The original song files stay independent of the set.

Run **Check setlist** before the show. It checks audio paths, chart timing,
rack assignments, MIDI connections and installed plugins. It also checks
decoding and marker bounds for the loaded recording. New songs wait for Play
by default. Older setlists keep their auto-start behavior.

#### Open and save setlists in Songs

Press **Ctrl+F12**. Above **Library** and **Setlist**, click **Open setlist…**
or the current setlist name to see [saved sets and their song counts](shots/songs-setlist-picker.png).
The selector stays available while you preview a song. It includes one-song
sets. For rack-only sessions and **Autosave** recovery, open the full session
menu with **Ctrl+O**.

1. Pick a set to review its numbered order. **Cancel** keeps your current
   set and preview. **Open setlist** replaces the working session, including
   its racks, and leaves the recording stopped. Save any changes first.
2. In **Setlist**, select a title to read ahead. The live song keeps
   playing. A dot marks the active song. **Prepare** cues the selected song
   at its first part. Press **Space** to start its recording.
3. Switch to **Library** to find another song. Your search and group folds
   are still there. **+ Setlist** appends the previewed song. **Open** asks
   before replacing an existing set with that one song.
4. Choose [**Save…**](shots/songs-setlist-save.png) to name the working
   set. **Save** stores all its songs and racks in an ordinary `.ksalat`
   session. A library preview stays out of the set until you add it.
   Choose [**Save with audio**](#keep-audio-with-a-session) to copy the
   backing tracks too. Confirm before replacing a saved set.

**Ctrl+S** asks for a name the first time and saves directly once the set
has a name. If you want to keep an existing set intact, save a copy under
a fresh name **before** editing. Autosave follows the open session.

<p align="center"><img src="shots/songs-setlist.png" width="95%" alt="Songs with a numbered setlist and a different song selected for review while the opener remains active"/></p>

In a [long set on a small screen](shots/songs-setlist-compact.png), opening
the set brings the active song into view. After appending a song, switch
back to **Setlist** to find it already selected. Scroll through the order
without changing the active song.

**F12** still opens the [standalone Setlist view](#play-a-setlist-without-a-gap)
with **Setup…** for editing the arrangement and show controls.

#### Organize songs in groups

Open **Songs** (**Ctrl+F12**). **All songs** shows each group with its
song count and the titles underneath. Click a heading to fold or expand
it. An orange dot on a folded group marks the selected song. Folding
keeps your preview open. With no groups, you get a single alphabetical list.

<p align="center"><img src="shots/song-groups.png" width="95%" alt="All songs with three titles in Acoustic, three in Piano and two in Studio, beside a song preview and rack overview"/></p>

**Search songs** reveals matches even in folded groups. Clear the search
to restore your folds. Pick a group above the search field to see just its
titles. Switch back to **All songs** to search the whole library with the
same query. **Refresh** keeps your search and the selected group if it
still exists.

Each title appears once in **All songs**, under its first group
alphabetically. **Also in** lists its other groups. Each group counts
all its members, including songs listed higher up. Choose **View group**
to see those titles together. Songs outside every group appear under
**Unassigned** at the bottom.

<p align="center"><img src="shots/song-group-memberships.png" width="95%" alt="Paper Map appears once under Acoustic and also belongs to Piano. Studio is folded and Winter Garden is unassigned."/></p>

1. Choose **New group**, enter a name, check the songs and choose
   **Create group**. From a named group, **New group…** is in the selector.
2. Select a group and choose [**Edit group**](shots/song-group-editor.png).
   Rename it or check and uncheck titles, then choose **Save changes**.
   The editor searches the full library and remembers checked songs while
   you search. Each song can belong to several groups.
3. To retire a group, choose **Edit group → Remove group…** and confirm.
   Every song stays available once in **All songs**, with its original
   chart, recording and racks.

Press **Ctrl+F** to focus search, then **Down** to enter the list.
Use **Up** and **Down** to move and **Enter** to toggle a heading or
preview a title. **Ctrl+G** cycles through groups and **All songs**.
**Ctrl+E** opens the group editor. In the editor use **Tab** to move
between controls, **Space** to toggle a checkbox and **Esc** to cancel.

Groups organize library titles independently of instrument groups and
the setlist. Browsing and reading a **Chart** leave playback, rack choices
and running order alone. **Open** loads a working copy. **+ Setlist**
appends the song to your set.

Keep the original `.ksalat-song` folders at the top level of the Songs
library. Kabelsalat also recognizes existing shortcuts like
`Groups/Studio/Daylight.ksalat-song` pointing to
`../../Daylight.ksalat-song`. The first group edit saves all recognized
groups in `.kabelsalat-song-groups.json` in that library. After that, edit
groups in Songs. Changes to shortcut folders no longer update the groups.
The shortcuts stay in place. On X11, dropping a recognized shortcut or
its `session.json` opens a preview of the original, even if the library
folder itself is a symbolic link.

#### How the agent delivers a song

The agent builds a `.ksalat-song` folder in `~/kabelsalat-songs` by default.
It contains the recording, chart, resolved timings and snapshots of the
required racks. Eligible 16- and 24-bit integer PCM WAV backings are packed
losslessly as FLAC (32-bit float WAVs and already-compressed formats stay
verbatim). Keep the whole folder together when moving it. Later preset
changes leave these sounds intact. Plugins and external sample libraries
must be installed on the stage machine.

The agent can use the **setup-setlist** MCP prompt or the CLI. This
example describes two parts with a shared piano and an extra layer at
the fifth printed chord. Each preset name refers to a saved rack.

```json
{
  "name": "Northern Lights",
  "backing": "Northern Lights.wav",
  "chart_file": "Northern Lights.cho",
  "timing_file": "Northern Lights.tsv",
  "bpm": 120,
  "backing_gain": 0.72,
  "parts": [
    {"name": "Intro", "rigs": [{"preset": "Glass Keys", "key_lo": 48}]},
    {"name": "Verse", "at_chord": 5, "rigs": [
      {"preset": "Glass Keys", "key_lo": 48},
      {"preset": "Warm Pad", "level": 0.45}
    ]}
  ]
}
```

A part can also use saved instrument groups. For example,
`{"name":"Verse","group_presets":["Yamaha layers","Nord patches"]}`
loads both saved groups with their subgroups and sound choices. Combine
`group_presets` with `rigs` for additional layers. Repeating the same
group name in another part reuses the loaded sounds.

- `kabelsalat song-build song.json --check` resolves the preset names,
  decodes the audio and validates the chart and cues. Paths are relative
  to the description file. Omit `--check` to write the package. Updating
  an existing file requires `--replace`.
- Both headless and attached MCP accept
  `manage_setlist(action="build_song", spec=…, check_only=true)`.
  Use absolute input paths. Omit `check_only` to publish the file to the
  local library. Use `replace=true` to update it. This leaves the running
  show untouched. List files with `inspect(what="songs")` and read one
  with `inspect(what="songs", query="Northern Lights")`.
- Both modes list groups with `inspect(what="songs")` and search with
  `inspect(what="songs", group="Studio", filter="light")`. Create a group with
  `manage_setlist(action="edit_song_group", group={"op":"create","name":"Studio","songs":["Daylight"]})`.
  Use `"op":"update"` with the current `name` and any of `rename_to`,
  `add` or `remove` (arrays of exact titles for membership changes).
  Use `{"op":"remove","name":"Studio"}` to remove only the group.
- The description accepts inline `notes` and `chart_timing` or the two
  files above. Timing accepts [TSV or JSON](#follow-the-backing-track-on-a-chord-chart).
  Each part can specify `at_seconds` or a one-based `at_chord` excluding
  unprinted rests. Markers enable automatic changes by default.
  `follow_parts=false` keeps them for reference. `manual_start=false`
  starts audio on a setlist change. An empty `rigs` array is valid for a
  playback-only part.
- `kabelsalat song-compress [--dry-run] [<package.ksalat-song>...]` converts
  embedded 16/24-bit integer PCM WAV files inside existing song packages
  losslessly to FLAC, verifying bit-exact decoded PCM before swapping each
  package directory atomically. Pass no paths to scan your configured song
  library.
- On the attached app, `open_song` and `add_song` take a library `name`.
  `prepare_song` takes a zero-based `song`. `save_song` snapshots an
  existing arrangement. `assign_rig` takes the preset `name`, `song`
  and zero-based `part`. Run `inspect(what="song_checks")` to check the set.

### Play a setlist without a gap

Use [**Setlist** in Songs](#open-and-save-setlists-in-songs) or press
**F12** for the standalone running order. There, **Song library**
opens your prepared files. **Setup…** opens the setlist editor for work on
an existing arrangement or show controls. It organizes a gig into
**songs** and **parts** (Intro, Verse, Chorus, Solo) over your loaded racks. Each part
specifies which racks take new notes alongside per-rack key ranges, semitone
transpose, mixer level, pan, and stored knob values; each song can set its own
tempo and time signature.

Switching parts applies at the next audio block boundary without cutting held
notes or reverb/delay tails: outgoing racks keep sounding until keys and
sustain pedals release, then automatically enter allocation-free CPU sleep once
their tails fall below −100 dBFS, while fader/level changes ramp smoothly over
5 ms (`kabelsalat setlist-switch-test`).

Use **Add song from session** to import saved sessions into the setlist while
automatically reusing matching hosted instrument instances (`setlist/instances.rs`)
so a piano shared across twenty songs hosts one instance without mid-show state
reloads. The setlist is saved directly inside your `.ksalat` session package.
Step with top-bar buttons, **PageUp / PageDown** (**Shift+PageUp /
Shift+PageDown** for songs), hardware pedals, or **Program change picks the
song**. MCP manages setlists through `manage_setlist` and `inspect` (`what:
"setlist"`).

<p align="center"><img src="shots/setlist.png" width="85%" alt="Setlist running order with a song selected for review, its section timeline and rack overview cards, and the current live part still indicated"/></p>

### Choose sounds for each keyboard

1. Load a separate rack for each sound before the show. Give each rack a
   clear name. In **Matrix**, set the racks for one keyboard to the same
   specific hardware input. Repeat for the other keyboard. Each instrument
   in a rack must use that input. Existing MIDI controller profiles stay as
   they are.
2. Open **Setlist** (**F12**), then **Setup…**.
   Select the song and expand **Sound choices**
   and click **Use 2 sounds** (or the number offered) for each input. Select
   a starting sound. **Include** lets you narrow a longer list. Remove a
   rack from the song's parts before excluding it from a group. **Ungroup**
   removes the choices from this song and leaves the racks loaded.
3. In each part, enable one rack from the group wherever the keyboard
   should play. Its key range and transpose apply to the selected sound.
   If a part lists several members, the selected rack uses its own split
   when available, otherwise the first listed group member in the part
   supplies it. With no member in a part, that keyboard is off there.
   The **Sounds** line on the part shows which of the alternatives will play.

<p align="center"><img src="shots/setlist-sounds.png" width="90%" alt="Two keyboards with separate sets of preloaded rack sounds in the Setlist editor"/></p>

In **Show mode** (**F2**), press a sound below the score. A bright button
with a check mark identifies the selected rack for each keyboard. Buttons
omit a shared prefix such as “Stage - ”. The meters keep full names. New notes
go to the selected rack at the next audio block. Held notes, sustain releases
and effect tails stay with the previous rack. Switching a sound leaves the
other keyboard, part, mix, transport and backing position alone. Step through
parts with the keyboard or a pedal and the choice follows. Save the session
to keep the last selection per song across launches.

If a group says **Check Matrix input**, check that all its racks share a
single input and the other groups use different inputs. Turn off **Only the
shown rack plays** to use the independent switches.

<p align="center"><img src="shots/show-sounds.png" width="95%" alt="Musician view with an independent row of selectable sounds for each keyboard and the next chord in view"/></p>

In [Split on a small display](shots/show-sounds-compact.png), the current
section and the countdown stay in view when you scroll ahead. **Follow**
returns to the playing chord and keeps both sound choices. On a
[short landscape display](shots/show-rolling-compact.png), Musician can
put chords inline with their lyrics to keep both columns in view.

The optional song field `sound_variants` uses absolute zero-based session rack
indices for both `rigs` and `selected`. Each group needs a distinct instrument
name and at least two racks. A rack can belong to one group in that song.
The label identifies the group. The racks retain their existing MIDI routes.

```json
{
  "sound_variants": [
    {"instrument": "Stage Organ", "rigs": [0, 2], "selected": 0},
    {"instrument": "Stage Piano", "rigs": [1, 3, 4], "selected": 3}
  ]
}
```

With MCP, pass the array to `manage_setlist` with `action="set_song"` or
send `[]` to remove it. Use `inspect(what="setlist")` to read back the song.
To change only the organ in the first song while it is active, send
`{"action":"select_sound","song":0,"instrument":"Stage Organ","rig":2}`
to `manage_setlist`.

### Go on stage with Show mode

Press **F2** or click **Show** on the active song (MCP:
`manage_setlist` `action: "set_show_mode"`) for a locked, two-metre-readable
stage view. The highlighted section shows where you are in the song. The
next part and next song stay visible alongside the meters, clock and Panic
button. [With a backing track](shots/show-playback.png), the file position
guides the performance.
For unaccompanied playing, the beat marks follow the engine clock and the
song’s time signature. Amber marks indicate a count-in. Check the
top row for a muted master or a missing audio output.

| Key | On stage |
| --- | --- |
| **← / →** or **PageUp / PageDown** | Step one part per press, crossing song boundaries |
| **Shift** + a step key | Jump to the previous or next song |
| **J** | Preview a song without changing what plays |
| **R** | [Rack](shots/show-rack.png) shows large front panels (knobs, signal history, and live physical-modeling displays) for the selected instruments |
| **N** | Musician enlarges the chart when notes are available |
| **C** | Controls shows live macro and morph positions, sources and output levels as space permits |
| **↑ / ↓** | Scroll notes, or browse songs while the preview is open |
| **Space** | Start or stop the song. Without a backing track, start or stop the master transport |
| **Shift+T** · **Ctrl+T** | Tap the tempo or toggle the tuner |
| **Esc** | Cancel an A/B selection or song preview, or close the tuner. Hold for one second by default and release to leave Show mode |

In **Setlist → Setup… → Show layout**, choose the view that should open for each
song. **Split** is the default. Press a layout key again to return to Split.
The on-stage choice lasts through part changes. Recalling a different song
or reopening Show mode restores the saved choice. The Controls panel shows
read-only macro, morph and meter values. The separate backing controls and
sound choices remain available in every layout.

<p align="center"><img src="shots/show-controls-layout.png" width="85%" alt="Controls layout with hardware macro positions, source meters and left and right master output levels"/></p>

With MCP, pass `stage_layout` to `manage_setlist` with `action: "set_song"`.
The options are `split`, `rack`, `musician` and `controls` (legacy `performance` still maps to `rack`).

<p align="center"><img src="shots/show-mode.png" width="85%" alt="Show mode with Verse highlighted in the song form, matching chord chart, upcoming chorus, next song and rack meters"/></p>

#### Change the running order on stage

Press **J**, then type the song number shown in the setlist (starting at 1)
or browse with **↑ / ↓**. The orange marker shows the proposed destination.
The current song stays live until you press **Enter** to recall the first
part of the previewed song. **Backspace** corrects a number. **Esc** or
**J** cancels. A foot switch can still advance the live part and dismisses
the preview. **Panic** remains available throughout.

<p align="center"><img src="shots/show-jump.png" width="85%" alt="Song preview distinguishes the live song from the selected destination and shows tempos"/></p>

### Song notes and chord charts

Each song in the Setlist editor includes a collapsible **Notes / Chords** field
supporting plain text or [ChordPro](https://www.chordpro.org/) markup (`[Am]`,
`{title:...}`, `{c:...}` / `{comment:...}`). When non-empty, Show mode displays
a scrollable chart beside the stage title. Give a section the same name as
a part, for example `{c: Chorus}` for **Chorus**. When you select that part
with a pedal, keyboard or remote control, the chart scrolls to the matching
section. Repeated part names use successive matching headings when available.
Scroll manually to read ahead. Your position stays put until another matching
part is selected. Press **N** to give the chart the full width of the window.
Chords sit above the words they accompany. Long lines wrap with inline
chords to keep each change next to its lyric. On wide displays the chart
continues down the right column when it fills the left.

<p align="center"><img src="shots/show-notes.png" width="85%" alt="Two-column chart with amber chords aligned over lyrics, the current section and the next song"/></p>

### Follow the backing track on a chord chart

Open a [prepared song](#open-a-prepared-song) and choose **Chart**.
Press **F2** and use Split or Musician (**N**) for the stage view.
Press **Space** to play. The highlighted chord follows the recording
through tempo changes, pauses, seeks and loops. The top panel shows your
place within the section. **Chart bar** gives the bar number in the
whole song.

The agent supplies the recording, ChordPro text and timing together.
To update an older session by hand, open **Setlist → Setup…**, select
the song and use **Pick audio…**, **Edit notes** and
[**Import timing…**](shots/setlist-timing.png). The editor also accepts
UTF-8 `.tsv` or `.json` timing files by drag and drop. Save the session to
keep the timing with the chart.

#### Read the beats in a bar

In **Songs → Chart** and **Show**, vertical lines separate bars. The
line beneath a chord shows how long to hold it. In 4/4, two chords on
**1** and **3** each last two beats. A chord on every beat gives you four
equal spaces. A change between beats sits between the numbers. Chords keep their
extensions and bass notes. The start of the line marks the exact entry
even when the name needs extra space.

<p align="center"><img src="shots/show-rhythm.png" width="95%" alt="Chorus 1 with four chord changes in bar 14, the third beat highlighted and the next block ready on the right"/></p>

The bright count and moving dot follow the recording, even while you
[hold a chord through beat two](shots/show-rhythm-held.png). Pause to
freeze them. The pulse uses the time between known beats and stops at
the last known beat. With only timed bar boundaries, the lines show
the recorded lengths without assuming a meter.
Where the timing is unclear, the chart keeps the written order and any
known counts. Compare [a change between beats](shots/show-rhythm-sync.png)
with [four changes on a small screen](shots/show-rhythm-compact.png).

#### Read ahead on stage

In **Musician** (**N**), read the highlighted chord in the left column.
**Next block** on the right shows the upcoming chords and lyrics, with
the section name and starting bar or time. When the first chord of that
block sounds, the same lines move to the left and a new preview appears.
Long sections can span several blocks. The lines stay still between turns.
**Split** also shows both columns when the chart has enough room. A narrow
chart keeps one block in view. Resizing refits the lines around the playing
chord.

<p align="center"><img src="shots/show-rolling-preview.png" width="95%" alt="Verse 2 is still playing on the left while the first lines of Chorus 2 are visible on the right"/></p>

The strip beneath the chart spans the recording. Wider sections last
longer. The dot follows the backing and the blue highlight identifies
the current section. Repeated headings appear as **Chorus 1**, **Chorus 2**
and so on. Narrow sections can show their number. The strip stays visible
when you pause, read ahead or switch layouts. It uses the timing labels
or ChordPro headings, falling back to timed song parts when the chart
has no section names. Viewing the strip never recalls a sound.

<p align="center"><img src="shots/show-rolling-turn.png" width="95%" alt="Chorus 2 is now on the left, its next block is on the right and its section is highlighted on the timeline"/></p>

Scroll or press **↑ / ↓** to read ahead. **Follow** brings the current
chord back into view. With **Jumps off**, tapping the score leaves the audio
alone. Press **Jumps off** once to enable **Jumps on** for this song.
Click a chord to go to that occurrence, or the space between bar lines to
go to the first timed chord there. The chart resumes following. Paused and
stopped tracks stay silent until you start them. Changing parts or layouts
keeps the permission. Changing songs, loading another file or leaving Show
mode resets it. When parts follow playback, jumping recalls the sounds for
the destination. With manual part changes the current sounds stay active.

#### Repeat a passage

Press **A/B loop** to pick two positions on the chart. The first click sets
A. Scroll if needed, then click the first bar or chord **after** the passage
to set B. For two bars starting at bar 9, choose bar 9 and bar 11. Choose
**B at end** to include the final chord and any trailing silence. This
selection works with **Jumps off**. Press **Esc** to cancel a selection.

The track returns to A and repeats up to B. Press **Play** or **Resume** if
the player was silent. An amber outline marks the repeated chords. **Back
to A** counts down to the return when the loop ends before the next section.
The amber line on the strip marks A to B. The last block in a loop
[previews the block containing A](shots/show-rolling-loop.png).
A loop inside one block keeps a single copy of it
on screen. **File loop** previews the opening block at the end of the file.
Press **A/B on** to release the loop at the current position. Jumping outside
the loop also releases it. **File loop** keeps its own setting throughout.

<p align="center"><img src="shots/show-ab-loop.png" width="82%" alt="A two-second loop over four changes in bar 14 with direct jumps locked"/></p>

#### Write or export an open time track

The same short example is available as [ChordPro](examples/upbeat.cho),
[TSV](examples/upbeat.tsv) and [JSON v1](examples/upbeat.json). At about
138 BPM it has a pickup, changes on beats 3 and 4, a short break, a slightly
late downbeat and a final rest. A timestamp always refers to the decoded
recording, so local tempo shifts need no tempo map.

```text
[G7]
{c: Theme}
| [C] @3 [Am] @4 [G] | [C] |
```

```tsv
seconds	bar	beat	chord	section	rest
0.000	0	4	G7	Pickup	false
0.435	1	1	C		false
1.304	1	3	Am		false
1.739	1	4	G		false
2.111					true
2.250	2	1	C		false
3.960	3	1			true
```

Use `|` for bar lines. Set the song's time signature, or supply it in
a ChordPro `{time: 4/4}` directive or subtitle. In the notes editor,
`| [C] [G]@3 |` and `| [C] @3 [G] |` both put G on beat three.
The reader hides the markup. An explicit `beat` in the time track takes
precedence. For a change within a beat, give each chord its own timestamp
and repeat the beat number or leave the later beat field blank. The
chart uses the timestamps between known beats to place the change.

- **TSV** requires `seconds` and `chord`. Use tabs between fields, a decimal
  point, and one row per bracketed chord in order, including duplicates.
  Copy the text inside the brackets. Optional columns are `bar`, `beat`,
  `section` and `rest`. German headers `sekunden`, `takt`, `schlag`, `akkord`,
  `abschnitt` and `pause` work in any order.
- **JSON v1** uses `{"version":1,"events":[...]}`. Each event has integer
  milliseconds and a one-based chord occurrence. For example,
  `{"ms":1304,"bar":1,"beat":3,"chord":3}` refers to the third printed
  chord, Am. Use `{"ms":2111,"rest":true}` for an unprinted rest. In TSV,
  leave the chord cell empty and mark `rest` true. A rest clears the
  highlight without consuming a tag or pausing the recording.
- Use strictly increasing, non-negative times. The first change may follow
  a count-in. Bar zero denotes a pickup. Beats start at one. Use section
  names or ChordPro headings to mark changes. A fresh heading starts a
  section even if its name repeats.
- **Export…** writes a new `.tsv` or `.json` file and refuses to replace
  an existing file. Use TSV for sub-millisecond timing. A failed import
  keeps the previous timing. If the matching audio is unavailable, the
  tags no longer match, or a time reaches or exceeds the file length,
  the ordinary chart stays available and seeking is disabled.
  **Clear timing** restores part-based following.

MCP `manage_setlist(action="set_song")` accepts TSV text, a JSON v1 object
or a session cue array in `chart_timing`. The array in `session.json` uses
seconds and names, for example `[{"seconds":0.25,"chord":"G7","bar":0,"beat":4}]`.
A rest has an empty chord string. Pass `null` or `[]` to clear the timing.

For a controller attached to the app, read `player.file_id` from
`inspect(what="status")`. In Show mode, use `manage_setlist` with
`action="set_jumps"`, the current zero-based `song`, that `file_id` and
`on=true`. Then use `action="seek_chord"` with the same song and file ID
and a zero-based `chord_index` into the **event array**, counting rests.
The app rejects a stale file ID. `player.jumps_enabled` reports the lock.

### Auto Balance in Show

Open **Show** (F2). **Auto Balance** starts on, including for older songs. Click the button beside the clock to switch to **Manual**. Click again to resume. Each song remembers its own choice when saved. Without an active song the choice lasts for the current app instance. Leaving Show smoothly removes all automatic cuts.

![Amber Lead at its set level, Dream Keys trimmed by 1.2 dB and backing trimmed by 0.8 dB](shots/auto-balance.png)

- **Read the mix.** A negative dB value next to a keyboard or rack meter is the current automatic cut. The music note on the button shows the backing cut. No number means approximately 0 dB. The volume and macro controls still show your settings.
- **Assign a pedal.** In **Settings → Show**, choose **Learn** beside **Auto Balance**. Use a momentary CC, note or program change. A CC triggers on crossing 64 upwards. Release it before the next press.
- **Protect the lead.** Include the word `Lead` or `Solo` in the active rack name, such as `Amber Lead`. To keep the role across sound changes, use **Rack → ⋯ → Rename instrument…** and name the keyboard `Lead keys`. The instrument label in **Sound choices** also counts. The whole input keeps its level, including any layers. An unselected sound called `Lead` has no effect.
- **Set the mix first.** Auto Balance measures after the faders. It can turn down competing inputs by at most **2 dB** and the backing by at most **1.5 dB**. A quiet backing track never pulls down the keyboards. Racks sharing one identifiable hardware input share a correction. Auto Balance never boosts a source or changes stored levels. Pre-fader sends stay independent and the master limiter stays active.
- **Play a phrase.** While a marked lead plays, only sounds close to its level or louder can receive a cut. A short breath holds the correction, then the mix returns smoothly to your settings. With no marked lead, Auto Balance only trims sources more than 3 dB above the typical live level. A solo button or rack focus returns the mix to manual levels.

For the measurement procedure and limitations see [Auto Balance checks](AUTO-BALANCE.md).

### Sound switches

Start a song and open **Settings → Show → Sound switches**. Both slots start empty. Choose **Learn** for one button, send its on and off states (127 then 0) and check the displayed input, channel and CC. For a latching button this can take two presses. Breath (CC2/34), bite (CC1), notes and pitch bend do not select a switch. Use **Cancel** and retry if another control registered. Repeat separately for the second button.

Choose a macro, its **On value** and the button mode, then confirm with **Assign** and save the session. **Latching** follows the transmitted state. **Hold** follows a momentary button while pressed. Both treat 64 and above as on. **Toggle** changes once per press and ignores repeated highs until release. **Edit** adjusts a mapping and **Clear** removes it for this song.

- For a synth layer, put a continuous gain macro on the synth and start it at zero. Keep the layer routed so notes and releases still arrive. Avoid a stepped mute for a smooth fade.
- For a solo delay, map a second macro to wet level and set its normal value first. Off returns to that value. Filter, growl and damping work the same way when exposed by a plugin.
- Use the same macro name across layers of one input to move them together. Up to eight matching macros can participate per button. Only live racks respond. The full macro travel takes 120 ms. A change of song resets the switches.

An assigned CC replaces the instrument’s normal function on that input and channel, including pedal functions. Check existing assignments before confirming. Show and Matrix conflicts, ignored CCs, duplicate switches and ambiguous ports prevent activation. In Show, **Inactive** means no matching rack is live. **Check MIDI** means the assignment could not be resolved. The example uses simulated inputs.

![Two learned sound switches in Show](shots/ewi-switches.png)

### Control a live rack

Click **Show** in the main bar or press **F2**. In the song's **Sound choices**, group preloaded racks by keyboard. For example, put N100 Comping first with Rhodes and Clav, then Nord. Tap **Clav** to change just that input. The check mark follows the active sound. A group that sits out the current part stays off.

Show uses the first two macros on each selected rack in their stored order. Drag the value bars beside the instrument name. For a consistent controller layout, map macro A to mixer level and B to a playable parameter such as filter cutoff on both racks. Use the same group order across songs. The controls reuse rack macros and their targets without copying instruments.

1. In **Settings → Show**, use **Learn** for Next/Previous song and part and for **Next sound · 1** through **4**. Use momentary pads or buttons. A Note On, a CC rising to 64 or above, or a specific Program Change advances the selection. Release before pressing again. The last sound wraps to the first.
2. Learn **1 · Macro A (CC)** with an absolute fader and **1 · Macro B (CC)** with a knob. Repeat for group 2. Move slowly through the displayed value until the control takes over (within 1.5 MIDI steps). A new target or an on-screen edit requires pickup again. Use distinct CCs. Show consumes these messages before instrument mappings. Settings saves bindings by port. Session bindings take precedence.
3. For optional feedback, set `KABELSALAT_SHOW_OUTPUT` to a unique MIDI output name before launching the app. Leave it unset to send nothing. A connected surface receives the current macro values on the mapped CC and channel (channel 1 for any-channel mappings). The app resends the values when the song or target changes and reconnects automatically, even if ALSA renumbers the port. Duplicate names suspend feedback. Disable MIDI thru on the controller. The app drops one exact returning message within 60 ms on the mapped input. Feedback consists of standard CC messages only.

![Show with separate keyboard sounds and active rack macro controls](shots/show-controller.png)

#### Choosing a controller for Linux ARM64

Start with [MIDI 1.0 channel messages](https://midi.org/summary-of-midi-1-0-messages). Use Note for pads, CC for continuous controls and Program Change for presets or song numbers. Check that ALSA lists the ports with `aconnect -l`. These recommendations depend on USB MIDI support and have not been verified on physical ARM64 hardware.

- **Novation Launch Control XL 3** is the first choice for multiple faders. Use a [Custom Mode](https://userguides.novationmusic.com/hc/en-gb/articles/26190535820562-Using-Custom-Modes-on-the-Launch-Control-XL-3) with absolute CC and momentary buttons. Ableton integration is unnecessary. Prepare the template on a machine supported by the vendor editor if needed.
- **[Behringer X-TOUCH MINI](https://behringer.com/en/products/0808-AAF)** is a compact alternative with eight push encoders, 16 buttons and one fader. Use standard MIDI mode and configure absolute output. Verify LED ring behaviour separately.
- **Mackie Control** is an established DAW surface protocol with [V-Pots and context-dependent assignments](https://support.apple.com/en-bn/guide/logicpro-css/ctls722275cd/mac). Its relative controls and device feedback need a dedicated driver. Leave MC mode off for this workflow.

### Run the show from a pedal

Bind hardware pedals, pads, or preset switches under **Setlist → Setup… → Show controls**
or **Settings → Show** to `next_song`, `prev_song`, `next_part`, `prev_part`,
`panic`, `tap_tempo`, `tuner`, `master_mute`, `backing_track`, `show_mode`, or
`song_of_program`. Controls are intercepted in the audio engine before reaching
instruments so bindings work in Show mode and at block latency.

<p align="center"><img src="shots/show-controls.png" width="85%" alt="Setlist → Show controls with learned MIDI pedal and program-change bindings"/></p>

<p align="center"><img src="shots/show-tuner.png" width="85%" alt="Show mode with the pitch tuner overlay open"/></p>

### Permanent settings and Show controls

Global preferences persist in `~/.config/kabelsalat/config.json` across
sessions and templates:

- **Settings → MIDI:** persistent custom names for individual hardware MIDI
  input ports across all sessions (even per port on multi-port interfaces and
  for offline ports), plus the **ALSA Midi Through** toggle.
- **Settings → Show:** Show mode exit hold duration, 12/24h clock format, song
  notes and rack meter visibility, **Start in Show mode**, and permanent
  port-keyed **Show controls** (**Learn** or inline **Edit** by
  CC/Note/Program, channel, and MIDI port name).
- **Settings → Session:** **Reopen last session**, **Reopen last rack** (enabled
  by default — reloads the last saved or opened rack at startup unless a session
  was reopened), and default time signature.
- **Settings → Display:** **UI scale** (**Auto** or `1.00×`–`2.50×`), **Rack CPU
  overlay** (`F3`), cable opacity/tension, and **System input method (IME)**.
- **Settings → Plugins:** **Plugin sandboxing** toggle and custom search
  folders.

Environment overrides (`KABELSALAT_UI_SCALE`, `KABELSALAT_IME`,
`KABELSALAT_SANDBOX`, `KABELSALAT_MIDI_THROUGH`, `KABELSALAT_AUDIO_BACKEND`)
take precedence when set. MCP reads/updates config via `inspect` (`what:
"config"`) and `audio_settings` (`set_config`).

<p align="center"><img src="shots/settings-midi.png" width="85%" alt="Settings → MIDI showing individually named hardware MIDI input ports, an offline saved port, and ALSA Midi Through"/></p>

<p align="center"><img src="shots/settings-show.png" width="85%" alt="Settings → Show: Show mode preferences, permanent MIDI Show controls with Edit and Learn, and program change song selection"/></p>

### Play along with a backing track

Opening a prepared song loads its recording. To attach audio to an older
session, use **Setlist → Setup… → Pick audio…** or drop the file into that
editor. The player reads WAV, MP3, FLAC, Ogg Vorbis (`.ogg`, `.oga`),
M4A (AAC or ALAC), AAC and AIFF (`.aif`, `.aiff`). Decoding runs in the
background. Use the same audio file when preparing and playing a timed
chart. Some AAC encoders leave extra samples at the start or end.

Opening a saved session prepares its active song silently and recalls its
tempo and metre when set. **Prepare** cues the first part. Stepping through
parts of the same song keeps the track running. On a song change, the new
track waits for Play unless the agent set `manual_start` to `false` or the
song predates this option.

All Show layouts, including Musician, keep the backing controls just below
the status line. Check position and duration, drag **Vol** to set the track
level and use **File loop** to repeat the recording. **Pause** holds the
position and **Resume** continues there. **Stop** returns silently to the
start of the file or A. **Restart** plays from there. **Space** starts or
stops the song in the editor and on stage. While the assigned audio loads
or if it fails, Space leaves the click alone. Without an assigned track,
Space controls the master transport. To run the click independently, use
**Settings → Session → Master transport**. **Stage outputs** can route the track to a
dedicated output pair. See [Repeat a passage](#repeat-a-passage) for A/B.

An attached MCP controller can read `player.position_seconds`, `duration`,
`paused`, `ab` and `file_id` using `inspect(what="status")`. Use `transport`
with that file ID and `pause_file`, `resume_file`, `stop_file`, `restart_file`
or `clear_ab_loop`. The `set_ab_loop` action takes `start_seconds` and
`end_seconds` in the original file. The end is exclusive. Choose an interval
of at least one source frame (`player.source_sample_rate`). The player also
supports `play_file` and `set_player` for direct playback, varispeed tempo
sync, loop length in beats, beat offset and next-bar starts.

### Change speed and key in Show

Load a song with a backing and turn off tempo sync. Open **Show** with **F2**
and press **P** or choose **Practice**. To work through a difficult section,
set an A/B loop on the chart, then try **80%** and **+2 semitones**.

![Practice in Show with the backing at 80 percent and the key raised two semitones](shots/practice.png)

- **Left / Right** change speed by five percentage points, from 50% to 150%.
  Drag the slider or edit the number for finer control.
- **Up / Down** shift the backing by a semitone, up to an octave either way.
  Chord symbols and slash basses follow the new key. The keyboard and rack
  transpositions stay as saved.
- **Enter** or **Apply** prepares the audio in the background. The old audio
  continues until the new version is ready. Cues, jumps, loop markers and
  the playhead keep their places in the original song.
- **Home** resets both controls in the dialog. **Original** restores normal
  playback immediately. **Escape** cancels an unapplied change.

The change lasts for this loaded track. Loading another file restores 100%
and the original key. The source recording and saved chart stay untouched.
An attached MCP client can use `transport` with `action="set_practice"`, the
current `file_id`, `speed_percent` and `semitones`.

### Keep audio with a session

Older releases can still read sessions that use their supported features.
A CLAP MIDI strip or a toggle mapping needs session format 5. If a session
comes from a newer format, update the app before opening it. Check any
reported missing audio, plugin state or repaired routing before playing a show.

Sessions from 0.2 through 0.4 can include older mixer settings. The app
reports any active loudness target or trim it can no longer apply. A bus
that used a separate sound card opens muted so it stays out of the main
mix. Assign its channel and level in **Stage outputs**. Opening the session
leaves the original files unchanged.

Ordinary saves keep external tracks at their original absolute paths.
To make a portable copy, open the session menu, enter a fresh name and click
[**Save with audio**](shots/session-audio.png). Use the open name to collect
audio in place. In **Setlist → Setup…**, each track now says **In session**.
Move or version the entire `.ksalat` folder, including `audio/`, `state/`
and `session.json`. Plugins and their own sample libraries still need to
be available on the destination machine.

- The package stores the original audio bytes under relative names such as
  `audio/Take.mp3`. Identical files can share a copy. Different recordings
  with the same name get distinct names. Originals stay where they were.
- Save, autosave and Save As preserve embedded tracks. Saving to a new name
  creates an independent copy. If collection fails, the previous package
  stays intact. Relink a missing track with **Pick audio…** and save again.
- Older sessions still open. Manual starts, per-song playback levels or
  part timing use format 3. Embedded audio, chart timing or keyboard sound
  choices alone need format 2. Simpler sessions still save as format 1.
- MCP can collect audio with
  `manage_session(action="save", name="Tour", collect_backings=true)`.

### Choose library folders

In **Settings → Session → Libraries**, choose **Change…** for **Sessions**,
**Songs**, **Rack presets** or **FX chains**. Enter an existing absolute folder
or a path starting with `~/`, then apply it. For example, point the four rows
at separate folders in a Git checkout. **Default** restores one library.
The paths are local to this machine. Changing them moves no files.
Keep the Git checkout around your packages. Each save replaces the whole
package folder, so Kabelsalat refuses to replace a package that is itself
a Git checkout, a directory link or a nonempty folder missing its manifest.

The open session keeps its original location for saves, autosaves and
reopening, even if the new folder contains a session with the same name.
Save under a fresh name to put a copy in the new sessions folder.

<p align="center"><img src="shots/settings-libraries.png" width="85%" alt="Settings with separate folders for sessions, songs, rack presets and FX chains"/></p>

Use MCP `audio_settings(action="set_config")` with `sessions_dir`,
`songs_dir`, `rig_presets_dir` or `fx_chains_dir`. Omit a field to leave it alone or pass
`null` to restore its default. Check the effective paths in the `session`
section of `inspect(what="config")`.

### Unplug and replug mid-show

- **Audio output recovery:** if an interface unplugs or PipeWire/JACK restarts,
  a background supervisor reopens the stream every ~2 s with the saved backend,
  device, sample rate, and buffer size; JACK playback connections restore if
  both ports drop.
- **MIDI & Audio In hot-plug:** disconnected MIDI controllers release held
  notes and sustain pedals immediately and rebind by port name upon return;
  dropped Audio In devices stay silent and reopen automatically when listed
  again (`kabelsalat hotplug-test`).

## Engine and audio

### Keep an eye on the engine

The **DSP** chip in the top bar shows buffer CPU usage (amber ≥ 70 %, red ≥
90 %) and xrun count. Click it for **Engine info**: sample rate, buffer size
(adjustable live from 64 to 2048 frames), I/O counts, late blocks, and sorted
per-unit render times. Toggle **Rack CPU · F3** to show per-unit load bars
directly on rack plates. MCP reads and adjusts these via `inspect` (`what:
"engine_info"`) and `audio_settings` (`action: "set_buffer_size"`).

### Diagnose latency and xruns with Audio Doctor

Open **Settings → Audio → Audio Doctor** (or run `kabelsalat audio-doctor
[--json]`) to inspect PipeWire quantum/sample rate matching, realtime thread
priority (`rtkit` / `RLIMIT_RTPRIO`), CPU frequency governor, USB audio
autosuspend, and buffer xruns — each with a one-click **Fix** button or exact
command when root privileges are required. Includes guided round-trip latency
measurement and a 60-second cancellable live xrun stress check. Agents run the
diagnostic via the `audio_doctor` MCP tool.

A plugin can miss its deadline while the device reports zero xruns. If
one sound cuts out, check the per-unit times and the late plugin count.
Realtime priority for the main audio thread does not guarantee it for
every plugin worker. The [automated input check](STAGE-BENCH.md#captured-ewi-input)
records the host and worker policies and render times after loading the saved sounds.
If the driver leaves its audio thread at normal priority, the app requests
realtime scheduling from RTKit at startup. When RTKit is unavailable, the
stream continues at its existing priority. Set `KABELSALAT_NO_RT=1` to skip
the app’s priority requests. The driver can still apply its own policy.

<p align="center"><img src="shots/audio-doctor.png" width="85%" alt="Settings → Audio → Audio Doctor showing PipeWire, realtime priority, CPU governor, USB autosuspend, buffer and xrun checks"/></p>

### Raspberry Pi and headless racks (ARM64)

Every release ships a native ARM64 AppImage (`kabelsalat-aarch64.AppImage`) for
Raspberry Pi 4/5, Asahi Linux, and ARM64 boards:

- Run headless over stdio with `kabelsalat mcp`, drive a running UI remotely via
  `kabelsalat mcp --attach` / `kabelsalat send '<json>'`, and check audio health
  over SSH with `kabelsalat audio-doctor --json`.
- Inactive racks sleep allocation-free once tails drop below −100 dBFS, so
  multi-rack gigs only spend DSP on active racks.

## AI agents (MCP)

### Control kabelsalat from your AI agent (MCP)

The [generated MCP reference](MCP.md) lists the available actions, argument
schemas and which calls require `--attach`. The client can read the same
[JSON contract](mcp.json) at `kabelsalat://api` or run
`kabelsalat mcp --reference` without starting audio. The contract has its
own version, independent of the app release.

kabelsalat includes a native [Model Context Protocol (MCP)](https://modelcontextprotocol.io)
server (`rmcp`) so external AI agents (**Claude Code**, **Claude Desktop**,
**Cursor**, or custom scripts) can inspect and build racks, patch cables, route
MIDI, mix, configure stage outputs, and manage setlists:

- **Attach to the running app:** `kabelsalat mcp --attach` connects over
  `$XDG_RUNTIME_DIR/kabelsalat.sock`. Open **Settings → MCP** to view live
  status, pause/resume external edits, or copy client config JSON / `claude mcp
  add` commands.
- **Headless engine:** `kabelsalat mcp` starts an offline/headless engine over
  stdio.

```json
{
  "mcpServers": {
    "kabelsalat": {
      "command": "kabelsalat",
      "args": ["mcp", "--attach"]
    }
  }
}
```

The MCP server exposes **13 focused workflow tools**, **6 live JSON resources**,
and **6 starter prompts**:

- **13 tools:**
  - `inspect` *(read-only)* — query `graph`, `status`, `engine_info`, `rigs`, `instruments`, `channels`, `plugins`, `midi_fx`, `plugin_details`, `params`, `sessions`, `songs`, `song_checks`, `rig_presets`, `fx_chains`, `sends`, `output_routes`, `strip_knobs`, `matrix`, `cc_maps`, `instrument_profiles`, `setlist`, `show_controls`, `keyboard`, `macros`, `audio_outputs`, `audio_devices`, `midi_clock`, `plugin_folders`, `config`
  - `patch` — `add_node`, `remove_node`, `duplicate_node`, `rename_node`, `set_bypass`, `connect`, `disconnect`, `add_insert`, `remove_insert`, `save_fx_chain`, `insert_fx_chain`, `set_param`, `reset_params`, `randomize_params`, `set_audio_in`, `set_plugin_favorite`, `flip_rack`
  - `manage_racks` — `add`, `clone`, `rename`, `delete` (`confirm: true`), `select` (`only` focus mode), `save_preset`, `load_preset`, `load_rigs`
    - With `--attach`, get `source`, node IDs, MIDI ports and candidate sounds
      from `inspect(what="instruments")`. Use `set_groups` with that `source`,
      an optional display `name`, `folded` and an ordered `groups` array of
      `{name, nodes, folded}`. Set `alternatives` and the selected `rig` with
      `set_variants`, or switch just the active `rig` with `select_sound`.
      `save_group` takes `source`, `name` and an optional zero-based
      `subgroup`. `load_group` adds the named preset to the open rack.
  - `manage_session` — `save`, `load`, `load_template`, `undo`, `redo`, `set_rack_locked`
  - `mix` — `set_rig_mix`, `set_strip_mix`, `add_bus`, `remove_bus`, `set_send`, `set_output_route`, `set_system_audio`, `set_master_mute`, `set_strip_color`, `move_strip`, `collapse_strip`, `set_strip_knob`
  - `route_midi` — `set_cell`, `set_rule`, `set_rig_source`, `set_rack_input`, `set_rig_device`, `set_cc_map`, `clear_cc_map`, `learn_cc`, `set_device_instrument`, `set_input_name` (accepts renamed port names for `source` and `device` when attached)
  - `manage_setlist` — `edit_song_group`, `build_song`, `save_song`, `open_song`, `add_song`, `prepare_song`, `assign_rig`, `set_song`, `select_part`, `select_sound`, `set_jumps`, `seek_chord`, `add_song_from_session`, `set_show_mode`, `set_show_control`
  - `transport` — `play`, `stop`, `set_node_playing`, `set_bpm`, `set_time_signature`, `set_count_in`, `play_file`, `stop_file`, `set_player`, `set_practice`
  - `play_notes` — `play_note` (single `note` or `notes` chord array 1..=12, optional `listen_secs` to capture Master Out from the attack), `note_on`, `note_off`, `panic`, `set_octave`, `set_keyboard_mode`, `set_split`, `set_scale`, `set_arp`
  - `macros` — `set`, `delete`, `set_morph`
  - `audio_settings` — `set_output`, `set_backend`, `set_buffer_size`, `set_midi_clock`, `reset_peaks`, `add_plugin_folder`, `remove_plugin_folder`, `set_config`
  - `audio_doctor` *(read-only)* — run Linux audio diagnostics
  - `listen_master` *(read-only)* — capture live Master Out audio (`source: "master"`, default: post-inserts, post-limiter, post-volume, pre-stage-output matrix) or unfiltered desktop/system output (`source: "system"` via PipeWire/PulseAudio `<sink>.monitor`, optional `device`) as native MCP `audio/wav` `AudioContent` plus objective measurements (`peak_dbfs`, `rms_dbfs`, `crest_db`, `clipped`, `near_ceiling_pct`, `stereo_correlation`, `lr_balance_db`, `spectral_centroid_hz`, `fundamental_hz`, and 4-band `bands_db`). Options: `source` (`"master"` or `"system"`), `device` (sink or `.monitor` name for `"system"`), `seconds` (`0.25..=15.0`, default `4.0`), `wait_for_signal` (`true` waits up to `wait_secs` for audio above `threshold_db` with a 150 ms pre-roll so attacks are preserved), `sample_rate` (default `24000`, min `8000`), `channels` (`"stereo"` or `"mono"`), `include_audio` (`false` returns metrics only), and `save_wav` (`true` keeps up to 5 rolling temp WAV files and returns `wav_path`).
- **6 live JSON resources** plus the static reference. The live resources are `kabelsalat://status`,
  `kabelsalat://graph`, `kabelsalat://rigs`, `kabelsalat://matrix`,
  `kabelsalat://setlist`, `kabelsalat://mixer`.
- **6 prompts:** `build-rig`, `setup-keyboard-split`, `mix-check`,
  `setup-setlist`, `troubleshoot-audio`, `listen-and-improve`.
- **Live feedback & safety:** units touched by an agent highlight in the rack,
  the top bar displays connection status with one-click pause (synced with
  **Settings → MCP**; read-only tools like `inspect`, `audio_doctor`, and
  `listen_master` still answer while paused), and **Ctrl+Z** undoes an agent's
  edit burst in one step.

<p align="center"><img src="shots/settings-mcp.png" width="85%" alt="Settings → MCP showing live MCP bridge status, Pause/Resume control, Unix socket path, and one-click Copy JSON and Copy command snippets"/></p>
