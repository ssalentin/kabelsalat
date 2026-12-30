<p align="center">
  <img src="assets/logo.svg" width="120" alt="kabelsalat logo — two crossed patch cables with a signal pulse at the crossing"/>
</p>

<h1 align="center">kabelsalat</h1>

<p align="center"><strong>A live performance rack &amp; multi-format plugin host for Linux: plug in instruments, wire them up, play.</strong></p>

<p align="center">
  <a href="https://github.com/ssalentin/kabelsalat/releases"><img alt="Release" src="https://img.shields.io/github/v/release/ssalentin/kabelsalat?sort=semver"></a>
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-blue.svg"></a>
  <a href="CONTRIBUTING.md"><img alt="PRs welcome" src="https://img.shields.io/badge/PRs-welcome-brightgreen.svg"></a>
  <img alt="Platform: Linux x86_64 and ARM64" src="https://img.shields.io/badge/platform-Linux%20x86__64%20%7C%20ARM64-lightgrey.svg">
</p>

<p align="center">
  <a href="#quick-start">Quick start</a> ·
  <a href="#what-you-can-do">What you can do</a> ·
  <a href="VISION.md">Vision</a> ·
  <a href="docs/GUIDE.md">User guide</a> ·
  <a href="docs/ARCHITECTURE.md">Architecture</a> ·
  <a href="#install">Install</a>
</p>

<p align="center">
  <img src="docs/shots/front.png" width="100%" alt="Rack with held notes on the keyboard, two instrument histories, delay timing displays and a stereo master meter"/>
</p>

kabelsalat is a live performance host for Linux. Synths, audio inputs, and effects sit in a two-sided rack connected by physics-simulated patch cables, multiple independent racks run together from separate keyboards, and a gapless setlist switches songs and parts without cutting held notes or reverb tails. It hosts CLAP, VST3 (native Linux and yabridge-bridged Windows), and LV2 plugins in isolated per-plugin sandboxes. See [VISION.md](VISION.md) for product scope and deliberate non-goals.

## Quick start

**1. Install.** Download the AppImage for your machine and run it:

```sh
# x86_64 PCs and laptops; for ARM64 (Raspberry Pi 4/5, Asahi) use kabelsalat-aarch64.AppImage
curl -LO https://github.com/ssalentin/kabelsalat/releases/latest/download/kabelsalat-x86_64.AppImage
chmod +x kabelsalat-x86_64.AppImage
./kabelsalat-x86_64.AppImage
```

**2. Play immediately.** Built-in factory instruments (upright piano, electric piano, drum kit) play even before you install third-party plugins. Install CLAP, VST3, or LV2 plugins (such as `surge-xt`) from your distribution or add custom folders under **Settings → Plugins**.

Your laptop keyboard works as a piano (**A S D F G H J K L** white keys, **W E T Y U O P** black keys, **Z / X** octaves), USB MIDI controllers hot-plug automatically, and **V** toggles the on-screen keyboard.

**3. Look around.**

| Key | What happens |
|---|---|
| **Enter** | Find a plugin or saved FX chain and choose where it goes |
| **Tab** | Flip the rack between front controls and back patch cables |
| **Ctrl+K** | Switch to [keyboard navigation](docs/ACCESSIBILITY.md). Tab moves focus, Ctrl+Tab flips the rack |
| **F4 / F8** | Load the multi-rack demo (`F4`) or two-stack demo patch (`F8`) |
| **V** | Toggle the docked on-screen keyboard |
| **M / F10** | Open the mixer |
| **N / F11** | Open the MIDI matrix |
| **Ctrl+F12** | Browse prepared songs, read chord charts and review racks |
| **Space** | Start or stop song playback, or the master transport when there is no backing track |
| **F12 / F2** | Open the setlist (`F12`) or locked stage Show mode (`F2`) |
| **Q** | Open the left rail (racks, saved sessions, templates) |
| **?** | Show every shortcut |

Press **Ctrl+S** to save your session. Something silent or crackling? See [Troubleshooting](#troubleshooting).

## What you can do

Each line links to its section in the [user guide](docs/GUIDE.md).

<p align="center">
  <img src="docs/shots/songs.png" width="92%" alt="Songs with a backing track, a proportional section timeline showing duration and bar count, and rack overview cards with keyboard ranges and labeled levels"/>
</p>

**Play a prepared song**
- [Open and save setlists in Songs](docs/GUIDE.md#open-and-save-setlists-in-songs) with **Ctrl+F12**. Switch between your grouped library and the numbered running order, read ahead and prepare the next song.
- [Build a three-song set and run it with a pedal](docs/GUIDE.md#play-a-three-song-set-with-one-pedal). Before leaving for the gig, use [`setlist-check`](docs/GUIDE.md#check-a-copied-set) to verify every backing track and cue in the saved copy.
- [Browse songs by group](docs/GUIDE.md#organize-songs-in-groups) with **Ctrl+F12**. Fold groups in **All songs**, search across them and preview a chart while the current song keeps playing.
- [Open a song with its racks](docs/GUIDE.md#open-a-prepared-song), press **Space** to start the backing and play along. Review the song's section timeline (length, bars, live playhead) and rack overview cards below before you play. An agent prepares the files with saved sounds, timed changes and lossless FLAC audio. Read ahead, switch by pedal or follow the recording, and add songs to a setlist.

**Play & build racks**
- **Play the whole song from [one rack](docs/GUIDE.md#one-rack-for-the-song).** See both keyboards, their MIDI ports, active sounds and levels together. Name and fold stacks, switch one sound, save a group preset or flip the whole rack with **Tab**.
- **Build a chain without leaving the rack.** Press **Enter**, preview the signal path, choose a strip, and press **Ctrl+Enter** to add the next effect. → [Quick-add](docs/GUIDE.md#favorites-recents-and-quick-add)
- **Read the signal path while you play.** Monitor notes, levels and stereo output, shape the EQ curve, or flip the rack and select a unit to trace its cables. → [Read the rack](docs/GUIDE.md#read-the-rack)
- **Factory sounds & on-screen keyboard (`V`):** built-in piano, FM electric piano, and drum kit, plus a docked **Keys | Pads** on-screen surface with pitch/mod wheels, macros, X/Y pad, scale fold, sustain, and 16 General MIDI drum pads. → [Factory sounds and the on-screen keyboard](docs/GUIDE.md#factory-sounds-and-the-on-screen-keyboard)
- **Live audio inputs & tuner (`Ctrl+T`):** wire microphones or guitars through **Audio In** nodes with gain, monitoring, and a built-in pitch tuner. → [Audio inputs and the tuner](docs/GUIDE.md#audio-inputs-and-the-tuner)
- **Two-sided rack & physics cables (`Tab`):** patch audio and MIDI cables on the back, trace paths on hover, edit-lock the rack (`Ctrl+L`), zoom (`Ctrl+scroll`), and arrange units into stacks and a shared joint row. → [Patch with real cables](docs/GUIDE.md#patch-with-real-cables), [Arrange a rack in stacks](docs/GUIDE.md#arrange-a-rack-in-stacks)
- **Up to 32 simultaneous racks & saved racks:** run independent racks per keyboard, enable *Only the shown rack plays* so hidden racks ring out cleanly and sleep at zero CPU, save/load racks from the gallery, and automatically reopen your last opened rack on startup (**Settings → Session**). → [Run several racks at once](docs/GUIDE.md#run-several-racks-at-once), [Permanent settings](docs/GUIDE.md#permanent-settings-and-show-controls)
- **MIDI matrix, MIDI FX & routing units:** route any source to any destination with channel filters, key splits, velocity ranges, transpose, persistent per-port MIDI input names (shared with MCP), MIDI FX strips, and zero-latency Crossfader and Splitter units. → [Route MIDI anywhere](docs/GUIDE.md#route-midi-anywhere), [Move a rack to another MIDI input](docs/GUIDE.md#move-a-rack-to-another-midi-input), [Switch, blend and split audio](docs/GUIDE.md#switch-blend-and-split-audio)

**Plugins**
- [Watch the instrument model move](docs/GUIDE.md#watch-the-instrument-model) across the face of a compatible CLAP instrument. Double-click a plugin module to [open its own window](docs/GUIDE.md#vst3-plugins-and-native-plugin-guis).
- **CLAP, VST3 & LV2 with native GUI windows:** browse by musical role, add custom plugin folders under **Settings → Plugins**, quick-add with **Enter** using **Favorites** and **Recent**, save/insert **FX chains**, and open native XWayland plugin editor windows with live bidirectional parameter sync. → [Browse plugins by type](docs/GUIDE.md#browse-plugins-by-type), [VST3 plugins and native plugin GUIs](docs/GUIDE.md#vst3-plugins-and-native-plugin-guis)
- **Out-of-process crash isolation:** every hosted plugin runs in its own shared-memory `plugin-worker` process; a crash or hang silences only that strip and restarts it automatically with saved state while other racks stay live. → [Plugin crash isolation](docs/GUIDE.md#plugin-crash-isolation)

**Mix & stage outputs**
- **Mixer, aux sends & delay compensation:** channel strips with perceptual faders, inserts, pre/post aux sends, automatic parallel delay compensation (PDC), selectable PipeWire / JACK / ALSA backends, and a one-click **+ System audio** strip (`builtin.system_audio`) for external apps. → [Mix](docs/GUIDE.md#mix), [Share an effect with sends](docs/GUIDE.md#share-an-effect-with-sends)
- **Multi-channel stage outputs (`out_routes`):** route Master (1–2), Click (3–4), backing track, or any rack/aux bus to distinct channels on a multi-output interface with independent levels and balance. → [Stage outputs](docs/GUIDE.md#stage-outputs-foh-in-ears-and-click-on-one-interface)

**Controllers, tempo & live shows**
- **MIDI learn, profiles, macros & scene morph:** learn knobs, buttons, faders, mutes, and sends; load instrument CSV profiles; map macros and A/B scene morphs; send or follow MIDI clock; count in any time signature. → [Controllers](docs/GUIDE.md#control-knobs-and-the-mixer-from-your-controller), [Macros and scene morph](docs/GUIDE.md#one-control-for-several-parameters-macros-and-scene-morph)
- **[Auto Balance in Show](docs/GUIDE.md#auto-balance-in-show).** Keep the lead at your chosen level. Auto Balance can gently trim competing sounds and playback. Switch to manual mixing by MIDI or on screen.
- **[Sound switches](docs/GUIDE.md#sound-switches).** Learn two wind-controller buttons per song to bring in a layer or lift an effect.
- **[Control a live rack](docs/GUIDE.md#control-a-live-rack).** Open Show from the main bar, switch sounds with pads and pick up rack macros with physical faders.
- **Choose a sound for each keyboard.** Switch between preloaded racks in Show mode. The backing track keeps playing and each song remembers your choices across part changes. → [Sound choices](docs/GUIDE.md#choose-sounds-for-each-keyboard)
- [Rehearse at your own speed and key](docs/GUIDE.md#change-speed-and-key-in-show). Press **R** in Show to slow a passage or move it into a singer’s range. The chart and loop stay with the backing.
- [Toggle a rack switch with a pedal](docs/GUIDE.md#control-knobs-and-the-mixer-from-your-controller), undo a live adjustment without reloading the sound, or [put a CLAP or LV2 MIDI strip before an instrument](docs/GUIDE.md#put-midi-effects-in-front-of-an-instrument).
- **Practise from a ChordPro chart.** Import TSV or JSON timing to highlight each change as the backing plays. Enable **Jumps** for the current song or choose two chords or bars for an A/B loop. → [Timed chord charts](docs/GUIDE.md#follow-the-backing-track-on-a-chord-chart)
- **Read the rhythm of a chord chart.** See where each chord starts, how long to hold it and which beat is playing. → [Reading a bar](docs/GUIDE.md#read-the-beats-in-a-bar)
- **Read ahead in Show mode.** Play the highlighted block on the left while the next chords and lyrics wait on the right. A song timeline tracks your place through repeated sections. → [Reading ahead on stage](docs/GUIDE.md#read-ahead-on-stage)
- **Take the backing with you.** Play WAV, MP3, FLAC, Ogg Vorbis, M4A, AAC or AIFF. Collecting a 16/24-bit PCM WAV into a session or song package compresses it losslessly to FLAC (`kabelsalat song-compress` converts older song folders), and you can choose separate folders for sessions, songs, rack presets and FX chains. → [Backing tracks](docs/GUIDE.md#play-along-with-a-backing-track), [Library folders](docs/GUIDE.md#choose-library-folders)
- **Gapless setlist & Show mode (`F12` / `F2`).** Songs and parts switch at block boundaries without cutting held notes or tails and share matching plugin instances across songs. Use **J** to preview a song before jumping, save a preferred stage layout per song, or switch between **P**erformance, Musician (**N**) and **C**ontrols while playing. → [Play a setlist without a gap](docs/GUIDE.md#play-a-setlist-without-a-gap), [Show mode](docs/GUIDE.md#go-on-stage-with-show-mode)

**Engine & MCP**
- [Look up a tool, argument or resource](docs/MCP.md) and see which operations require a running app. Export the versioned schema with `kabelsalat mcp --reference`.
- **Per-unit CPU overlay (`F3`) & Audio Doctor:** inspect render times per unit and diagnose PipeWire quantum, realtime priority, CPU governor, and USB autosuspend under **Settings → Audio** or `kabelsalat audio-doctor`. → [Audio Doctor](docs/GUIDE.md#diagnose-latency-and-xruns-with-audio-doctor)
- **First-class MCP server:** control the running app (`kabelsalat mcp --attach`) or a headless engine (`kabelsalat mcp`) through 13 workflow tools — including live Master Out and desktop/system output audio monitoring (`listen_master`) — 6 live JSON resources, and 6 starter prompts, with **Settings → MCP** setup snippets, live rack highlights, top-bar pause, and single-step **Ctrl+Z** undo. → [Control kabelsalat from your AI agent (MCP)](docs/GUIDE.md#control-kabelsalat-from-your-ai-agent-mcp)

## Install

| Package | For | Notes |
|---|---|---|
| [AppImage x86_64](https://github.com/ssalentin/kabelsalat/releases/latest/download/kabelsalat-x86_64.AppImage) | most PCs and laptops | recommended; finds system plugins, supports realtime audio |
| [AppImage aarch64](https://github.com/ssalentin/kabelsalat/releases/latest/download/kabelsalat-aarch64.AppImage) | Raspberry Pi 4/5, Asahi, ARM64 | same as above; see [Raspberry Pi & headless racks](docs/GUIDE.md#raspberry-pi-and-headless-racks-arm64) |
| Arch / Omarchy | Arch-based systems | `git clone https://github.com/ssalentin/kabelsalat.git && cd kabelsalat/packaging && makepkg -si` |
| Flatpak, tarball | | on the [releases page](https://github.com/ssalentin/kabelsalat/releases); Flatpak is sandboxed (no realtime priority or `mcp --attach` socket) |

**Requirements:** Linux with PipeWire (recommended), JACK, or ALSA. **Plugins:** kabelsalat discovers CLAP, VST3, and LV2 plugins installed on your system (e.g. `surge-xt`, `dexed`, `lv2-plugins`). Nightly builds of `main` are on the [releases page](https://github.com/ssalentin/kabelsalat/releases/tag/nightly).

**From source** requires Rust via rustup, a C++14 compiler for Signalsmith Stretch, `pkg-config` and the development files for `alsa-lib`, `lilv` and D-Bus.

```sh
git clone https://github.com/ssalentin/kabelsalat.git
cd kabelsalat
cargo run --release
```

Packaging details: [docs/PACKAGING.md](docs/PACKAGING.md).

## Troubleshooting

- **No sound:** check the output device under **Master out** in the mixer (**M**). Ensure the rig's instrument plugin is installed or swap in a built-in factory instrument.
- **Crackles or late notes:** open **Settings → Audio → Audio Doctor** (or run `kabelsalat audio-doctor` in a terminal) to check buffer size, PipeWire quantum, realtime priority, CPU governor, and USB autosuspend.
- **Plugin missing from the browser:** kabelsalat scans `~/.clap`, `~/.vst3`, `~/.lv2`, `/usr/lib/{clap,vst3,lv2}`, `/usr/local/lib/{clap,vst3,lv2}`, and `CLAP_PATH` / `VST3_PATH` / `LV2_PATH`. Add custom folders under **Settings → Plugins**.
- **Typing CJK / composite text:** enable **System input method (IME)** under **Settings → Display** (or launch with `KABELSALAT_IME=1`).

Still stuck? [Open an issue](https://github.com/ssalentin/kabelsalat/issues/new/choose).

## Contributing & Architecture

Pull requests are welcome. Start with [CONTRIBUTING.md](CONTRIBUTING.md), [VISION.md](VISION.md), [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md), and [AGENTS.md](AGENTS.md). Released changes live in [CHANGELOG.md](CHANGELOG.md).

## License

[MIT](LICENSE) © Sebastian Salentin and contributors.
