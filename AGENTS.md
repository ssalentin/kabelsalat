# AGENTS.md — kabelsalat

## Ground rules

- **One worktree and branch per session:** never edit on `main`. Create a worktree (`git worktree add ../kabelsalat-<topic> -b <topic> main`) and run every edit, build, and git command inside it (`git branch --show-current` and `pwd` before editing). Never use `git stash` across worktrees.
- **Rebase before every push via `scripts/sync-branch.sh --push`:** run `scripts/sync-branch.sh` before gate tests and `--push` after. On exit 2, resolve conflicts, rerun gate tests, and continue; on exit 3, rerun affected test modules and push again. Never merge `main` into a feature branch or force-push without `--force-with-lease`.
- **Open a PR by default:** commit finished work with evidence, open a PR (`gh pr create`) referencing its issue and `## Bench test`, and queue auto-merge (`gh pr merge --auto --squash`). `main` requires `ci` (hygiene, build and the whole unit suite in three shards per arch: `test (x86_64, I/3)` gates every PR, `test (aarch64, I/3)` gates `release-*` PRs and is advisory elsewhere); never merge around red/pending checks or without `--auto`.
- **Least expensive model for the job:** pick the lowest-tier model capable of the slice (cheap for docs/tests/well-scoped bugs, middle for features, top only for RT audio/routing/cross-cutting engine work). Subagents build with `CARGO_TARGET_DIR=$HOME/.cache/ksalat-*-target` (never `/tmp` tmpfs). The lead owns git commits and `Cargo.toml`.
- **Hurricane design language:** `docs/design-reference-analysis.md` is the spec and `src/theme.rs` is the single palette source — all-dark warm chrome (`#151412`), near-black hero rack (`#1C1C1C`), warm audio vs. cool MIDI cable palettes, tomato accent (`#EF4825`) for CTA/selection only.
- **Separate plugin GUI windows:** main window is native Wayland; plugin editors open in separate XWayland `PluginWindow` dialogs (`kabelsalat editor-test`).
- **egui 0.37 deadlock:** never call `Painter::add` or `galley` inside `ctx.fonts_mut` / `ui.fonts_mut` — lay out under the lock, paint after release.
- **RT discipline:** the audio render callback is lock-free and allocation-free; UI state updates read lock-free snapshots only. Keep the running app on the old binary until verified.

## Evidence & screenshots

- Read `~/.config/kabelsalat/agents.local.md` if present (display env, compositor commands, `bench:` capabilities, review key — never print or commit keys).
- **Every visual change requires screenshots** (`scripts/shot.sh out.png [pid]` or `scripts/capture.sh <outdir> [binary]`) using `grim -T` (window buffer only, never `grim -o`/`-g`), reviewed by a vision model and embedded by absolute path. Inject keys via `wtype` (`wtype -k F4`), click via `scripts/click.sh <pid> <x> <y>`.
- **Non-visual changes** require filtered `cargo test --bin kabelsalat <filter>` plus the relevant CLI self-tests.

## Testing (local vs CI)

- **Never run locally:** unfiltered `cargo test --bin kabelsalat`, `scripts/ci/test.sh`, `cargo build --release`, or packaging builds (unless reproducing a CI failure of that exact step). CI runs the full cross-arch suite (`scripts/ci/test.sh --shard I/3`) on every PR and every push to `main`; `scripts/ci/perf-budget.py` and packages run on `release-*` PRs, `v*` tags, manual dispatches and the nightly. A failed nightly opens a `nightly-failed` issue (`scripts/ci/nightly-alert.py`), and `prepare-release.yml` refuses while it is open.
- **Run locally:** `cargo build` (debug) + targeted `cargo test --bin kabelsalat <filter>` for touched modules/rules + CLI self-tests (`--help` lists modes; run plugin/hardware tests CI cannot run). On red CI, read `gh run view --log-failed` and fix that failure.

## Bench tests

- **Fully automated only:** never write manual steps (listening, unplugging, playing keys, or `human` as a need). Write `none: <reason>` when covered locally or headless; otherwise list `Needs:` (`audio`, `midi`, `display`), unattended `kabelsalat` / `scripts/shot.sh` / loopback commands, and `Expect:` assertions.
- `bench.yml` opens `bench` issues from merged PRs automatically; `bench-check` gates releases (`prepare-release.yml`) while `bench`/`bench-failed` issues are open. Work the queue on hardware machines via `.agents/skills/bench-session/SKILL.md`.

## Working on kabelsalat

- **One source of truth:** product scope in `VISION.md`; roadmap/bugs in [GitHub issues](https://github.com/ssalentin/kabelsalat/issues); architecture in `docs/ARCHITECTURE.md`; user docs in `docs/GUIDE.md`; plugin matrix in `docs/PLUGINS.md`; CI/releases in `docs/PACKAGING.md`.
- **Changelog fragments:** add `changes/<branch>.md` using Keep a Changelog `###` headings (`Added`, `Changed`, `Removed`, `Fixed`) — never edit `CHANGELOG.md` in feature PRs. Validate with `python3 scripts/release.py check`.
- **Feature PRs (`enhancement`):** update `README.md` (short link under "What you can do") and `docs/GUIDE.md` in the same PR, plus fresh `docs/shots/*.png` when UI changes (`readme-check.yml`).
- **Releases:** `gh workflow run prepare-release.yml -f bump=minor` (or `patch`/`major`).
- **MCP & CLI:** `kabelsalat mcp` (headless) or `kabelsalat mcp --attach` (`$XDG_RUNTIME_DIR/kabelsalat.sock`), one-shot `kabelsalat send '<json>'`. Check MCP edits with `cargo test --bin kabelsalat mcp::` and `bridge::`.

## Load-bearing invariants

1. **Held-note safety:** any routing, split, matrix, node-removal, or setlist edit altering a note-off path must release held notes first (`verify-held-notes` skill / `held_notes` tests); note-off never re-lights key LEDs.
2. **Audio RT & worker priority:** no allocation, locks, or voice drops on the audio callback; `plugin-worker` audio threads must also promote to realtime (`audio_thread_priority`).
3. **Plugin sandboxing & clean exit:** CLAP/VST3/LV2 run in `plugin-worker` shared memory (`PR_SET_DUMPABLE=0`, `RLIMIT_RTTIME`-safe); processes that loaded plugin code exit via `_exit` (`host::exit::leave`).
4. **XWayland plugin windows:** re-assert `EGL_PLATFORM=x11` before opening X11 editors, keep them floating (`_NET_WM_WINDOW_TYPE_DIALOG`), and pump plugin timers only while open.
5. **Occluded Wayland MCP wakeup:** implement `eframe::App::logic` to pump engine/bridge state and call `bridge::wake_ui()` on bridge arrival so `PassMode::LogicOnly` serves `mcp --attach` when occluded.
6. **MCP/UI parity & schema:** app-forwarded MCP tools must be registered in `UI_BRIDGE_TOOLS` / `exec_tool_with_origin` (`src/ui.rs`), match `tool_action_is_read_only`, `tool_action_changes_only_system`, and `bridge::refused_while_paused`, and deserialize cleanly via `schemars::JsonSchema` `*Args` structs in `src/mcp.rs`.
7. **Users see "rack", tools keep `rig`:** user-facing UI/docs say "rack" (`display_rack_name`), while engine internals and tool APIs keep `rig`; visual keys use rig-relative ids (`merge_rigs`-safe) and node-id metadata passes through `remap_session`.
8. **Single tables & test isolation:** `engine::knob_specs` owns knob specs, `plugins::entries` owns classification, and `FADER_TAPER` owns fader/meter scaling; tests never scan plugins on UI/test threads or touch real `~/.config` / user session dirs.
9. **egui 0.37 & input discipline:** set explicit `RichText::color` per button state (`override_text_color` overrides stroke), call `out.textures_delta.clear()` after `ctx.run_ui` in tests, and yield rack shortcuts only to `text_edit_focused()`.
10. **Reviewed screenshots only:** capture with `scripts/shot.sh` (zero non-app pixels) and record exact hashes in `docs/images.sha256` (`scripts/check-images.sh`).
