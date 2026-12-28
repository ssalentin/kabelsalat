# Auto Balance checks

[Stage controls and setup](GUIDE.md#auto-balance-in-show)

## Repeatable checks

```sh
cargo test --bin kabelsalat balance
cargo test --bin kabelsalat every_action_is_learned_from_raw_midi_bytes_and_triggered_by_them
```

The generated signal tests exercise three live groups, two layers on one input, a louder backing, missing playback, quiet attacks, releases, held notes, solo and manual takeover. They check equal gain for layers, bounded cuts, smooth transitions, silence and return to unity. The Show test covers a click, song changes, serialisation and an engine press counter. The separate raw MIDI test learns and dispatches the actions.

## Optional local reference

Use an existing, trusted Dreamline song package with the four named instruments, its audio and the corresponding plugins installed. No session or audio is written by the test.

```sh
KS_BALANCE_SONG="/path/to/Dreamline.ksalat-song" \
  cargo test --bin kabelsalat dreamline_balance -- --ignored --nocapture
```

The isolated engine loads the saved plugin states and uses virtual input indices from the package. Two independent 16-second runs use 48 kHz, stereo, 256-frame blocks and a backing fader of 0.8. Each 800 ms cycle plays test notes for 720 ms. Velocity cycles through 0.55, 0.80, 0.95 and 0.70. Measurements cover the last eight seconds. They compare the same performance immediately before and after the temporary trims, upstream of master processing. The comparison uses stereo power with bass rejection near 80 Hz and a presence shelf near 1.6 kHz, expressed as relative dB. It excludes released live notes. These figures are neither integrated LUFS nor a listening test. Synthesizer variation can change the last decimals.

### Dreamline reference render on Linux ARM64

| Pair | Source | Before (dB) | After (dB) |
| --- | --- | ---: | ---: |
| 1 | N100 Neo Soul Mk I | −20.1 | −27.0 |
| 1 | Nord Amber Lead | −22.2 | −23.0 |
| 1 | Backing | −30.4 | −30.4 |
| 2 | N100 Jazz Trio B3 | −27.0 | −27.6 |
| 2 | Nord Round Fusion Lead | −16.7 | −23.3 |
| 2 | Backing | −30.4 | −30.4 |

Lead minus comping moved from −2.0 to +4.0 dB and from +10.4 to +4.3 dB respectively. Output sample peaks were 0.482 and 0.518 relative to full scale. The backing was already the quietest source. The generated signal checks also exercise a louder backing and the 6 dB cut limit. An earlier offline run reported that plugin workers could not acquire realtime priority. The final run logged no such warning.

## Limits and timing

The controller works on the summed output of each rack. Distinct instruments mixed into one rack cannot be separated downstream. Racks on the same input contribute summed power to a common detector. Automatic gain is independent of the stored faders. The detector ignores windows below −48 dB and drops more than 15 dB below the recent phrase reference. It updates roughly every 100 ms after at least 550 ms of activity. Its reference follows rising levels over about 0.8 s and falling levels over about 9 s. The control allows 0.7 dB tolerance around the role target, aims for the lead about 4 dB above accompaniment and the backing about 1.5 dB below accompaniment, and limits the influence of a quiet outlier.

The callback uses fixed arrays, sample ramps and atomic meter publication. Cuts build at up to 2 dB/s and normally relax at up to 1 dB/s. Switching to manual or solo releases at 12 dB/s. There is no makeup gain. A very large imbalance can remain audible. The reference render exercises the actual plugins offline. It cannot certify dropouts, breath-controller response or physical MIDI latency on stage hardware.
