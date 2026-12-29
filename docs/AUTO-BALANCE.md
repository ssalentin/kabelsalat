# Auto Balance checks

[Stage controls and setup](GUIDE.md#auto-balance-in-show)

## Repeatable checks

```sh
cargo test --bin kabelsalat balance
cargo test --bin kabelsalat every_action_is_learned_from_raw_midi_bytes_and_triggered_by_them
```

The signal tests cover a lead sharing an input with another layer, multiple leads, unnamed inputs, loud and quiet backing, missing playback, soft attacks, releases and held notes. They check that a quiet source cannot set the mix, that cuts stop deepening during pauses, and that switching roles, solo or manual mode restores the intended level smoothly. The Show tests cover rack and instrument names, sound selection, the on-screen toggle, song changes, serialisation and a MIDI press counter. The raw MIDI test learns and dispatches the actions.

## Optional local reference

Use an existing, trusted Dreamline song package with the four named instruments, its audio and the corresponding plugins installed. No session or audio is written by the test.

```sh
KS_BALANCE_SONG="/path/to/Dreamline.ksalat-song" \
  cargo test --bin kabelsalat dreamline_balance -- --ignored --nocapture
```

The isolated engine loads the saved plugin states and uses virtual input indices from the package. Two independent 16-second runs use 48 kHz, stereo, 256-frame blocks and a backing fader of 0.8. Each 800 ms cycle plays test notes for 720 ms. Velocity cycles through 0.55, 0.80, 0.95 and 0.70. Peak and maximum cut measurements cover all 16 seconds. Power measurements compare the last eight seconds immediately before and after the temporary trims, upstream of master processing. The comparison uses stereo power with bass rejection near 80 Hz and a presence shelf near 1.6 kHz, expressed as relative dB. It excludes released live notes. These figures are neither integrated LUFS nor a listening test. Synthesizer variation can change the last decimals.

### Dreamline reference render on Linux ARM64

| Pair | Source | Before trim (dB) | After trim (dB) | Largest cut (dB) |
| --- | --- | ---: | ---: | ---: |
| 1 | N100 Neo Soul Mk I | −20.1 | −22.0 | 2.0 |
| 1 | Nord Amber Lead | −22.4 | −22.4 | 0.0 |
| 1 | Backing | −30.4 | −30.4 | 0.0 |
| 2 | N100 Jazz Trio B3 | −27.0 | −27.0 | 0.0 |
| 2 | Nord Round Fusion Lead | −16.7 | −16.7 | 0.0 |
| 2 | Backing | −30.4 | −30.4 | 0.0 |

The previous controller cut both Neo Soul Mk I and Round Fusion Lead by up to 7 dB in these checks. With the new controller only Neo Soul Mk I needed a correction. The 10.4 dB lead over the organ in pair 2 was preserved. Output sample peaks were 0.584 and 0.580 relative to full scale. The generated signal checks also exercise the 1.5 dB backing limit.

## Limits and timing

The controller measures each rack after the fader and before the automatic trim. Racks on the same identifiable input contribute summed power to a common detector and receive the same gain. Sounds already mixed inside a rack stay together. The detector ignores windows below −48 dB and drops more than 15 dB below the recent phrase level. It updates roughly every 100 ms after at least 550 ms of activity. Its reference follows rising levels over about 0.8 s and falling levels over about 9 s.

Only live groups with a phrase level of at least −40 dB can set the threshold. Playback never sets it.

- **With a lead**, the threshold is 2 dB below the strongest playing lead. Every marked input stays at its set level. If all marked leads pause, corrections ease off.
- **Without a lead**, the threshold is 3 dB above the upper median of eligible live levels. For two inputs this uses the louder one, so a quiet part cannot pull the other down.
- **Above the threshold**, competing sources lose half the excess, up to 2 dB per live group or 1.5 dB for backing. At equal levels a marked lead stays unchanged and the other instrument loses 1 dB. There is no makeup gain.

The callback uses fixed arrays, sample ramps and atomic meter publication. Cuts build at up to 1 dB/s. When overlap ends, a correction holds for about a quarter second and then releases at 2 dB/s. Manual mode, solo, rack focus and fresh configurations release at 12 dB/s. Stored faders stay unchanged.

Some plugin workers reported that they could not acquire realtime priority during the offline render. The measurements verify levels. They cannot certify dropout-free playback, breath-controller response or physical MIDI latency on stage hardware.
