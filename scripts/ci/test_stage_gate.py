#!/usr/bin/env python3
"""Exercise the 1.0 release rules without devices, GitHub or a Rust build."""
import contextlib
import io
import json
import os
from pathlib import Path
import runpy
import subprocess as sp
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

gate = SimpleNamespace(**runpy.run_path(str(Path(__file__).with_name("stage_gate.py"))))
GLOBALS = gate.check.__globals__
SHA = "a" * 40
SINK = dict(name="alsa_output.test", card="3")


def sample():
    # Test data exists only inside this suite. Never a release fixture.
    return dict(format=1, state="passed", error=None, songs=20, sample_rate=48000, rss_growth_kib=1024,
                effect="org.surge-synth-team.surge-xt-fx",
                bench=dict(commit=SHA, binary_sha256="b" * 64, sink=SINK.copy(), active_route_samples=239),
                machine=dict(os="linux", arch="aarch64", source_commit=SHA, application_version="0.4.0",
                             cpu="test CPU", hostname="test host", requested_backend="pipewire", backend="pipewire",
                             requested_device=SINK["name"], device=SINK["name"], requested_seconds=14400,
                             quantum=512, worker_pids=[123, 124]),
                measurements=dict(elapsed_seconds=14400.01, frames=691200000, blocks=1350000,
                                  songs_checked=480, pedal_changes=456, layered_attacks=480, chart_changes=480,
                                  timed_changes=480, peak_held_notes=2, pipewire_clock_samples=1350000, last_quantum=512,
                                  xruns=0, budget_overruns=0, worker_crashes=0, plugin_late_blocks=0,
                                  observations_lost=0, final_held_notes=0, stuck_notes=0, render_max_us=2010,
                                  render_histogram=[0] * 10 + [1350000] + [0] * 5, memory_start_kib=65536,
                                  memory_end_kib=66560, memory_peak_kib=66816))


class Evidence(unittest.TestCase):
    def test_device_and_run_must_be_named_and_complete(self):
        gate.validate(sample())
        for section, key, value in [
            ("machine", "hostname", ""), ("machine", "cpu", None), ("machine", "source_commit", "f" * 40),
            ("machine", "worker_pids", [332, 332]), ("machine", "requested_seconds", 45),
            ("machine", "backend", "offline"), ("machine", "device", "PipeWire default"),
            ("bench", "active_route_samples", 0), ("bench", "active_route_samples", 2), ("bench", "binary_sha256", "abc"),
            ("measurements", "elapsed_seconds", 14399), ("measurements", "elapsed_seconds", float("nan")),
            ("measurements", "frames", 2222), ("measurements", "pipewire_clock_samples", 1),
            ("measurements", "pipewire_clock_samples", 1336499), ("measurements", "last_quantum", None),
            ("measurements", "peak_held_notes", 1), ("measurements", "render_histogram", []),
            ("measurements", "memory_start_kib", None), ("measurements", "memory_peak_kib", 1),
            *(("measurements", k, 19) for k in ("songs_checked", "pedal_changes", "chart_changes",
                                              "timed_changes", "layered_attacks")),
        ]:
            with self.subTest(key=key), self.assertRaises(ValueError):
                data = sample()
                data[section][key] = value
                gate.validate(data)
        data = sample()
        data["machine"]["requested_device"] = data["machine"]["device"] = data["bench"]["sink"]["name"] = "alsa_output.dummy"
        with self.assertRaises(ValueError):
            gate.validate(data)

    def test_passed_status_cannot_mask_failures_or_missing_observations(self):
        for key in ("xruns", "budget_overruns", "worker_crashes", "plugin_late_blocks",
                    "observations_lost", "final_held_notes", "stuck_notes"):
            for value in (1, None, False, -1):
                with self.subTest(key=key, value=value), self.assertRaisesRegex(ValueError, key):
                    data = sample()
                    data["measurements"][key] = value
                    gate.validate(data)

    def test_public_report_validates_original_route_and_keeps_raw_identifiers_private(self):
        raw = sample()
        hardware = raw["bench"]["sink"]
        hardware.update(serial="secret-serial", port="secret-port", description="private-alias")
        device = "alsa_output.usb-MOTU_M2_private-usb-id.HiFi__Line__sink"
        hardware["name"] = raw["machine"]["device"] = raw["machine"]["requested_device"] = device
        public = gate.public_report(raw, "MacBook Pro M1", "MOTU M2")
        gate.validate(public, public=True)
        self.assertEqual(public["measurements"], raw["measurements"])
        self.assertEqual(public["bench"]["sink"]["label"], "MOTU M2")
        self.assertEqual(public["machine"]["model"], "MacBook Pro M1")
        self.assertEqual(raw["machine"]["device"], device)
        for private in ("test host", "private-usb-id", "secret-serial", "secret-port", "private-alias"):
            self.assertNotIn(private, json.dumps(public))
        with self.assertRaises(ValueError):
            gate.validate(raw, public=True)
        public["machine"]["hostname"] = "test host"
        with self.assertRaises(ValueError):
            gate.validate(public, public=True)
        for wrong in ("alsa_output.dummy", "alsa_output.another-device"):
            hardware["name"] = wrong
            with self.assertRaises(ValueError):
                gate.public_report(raw, "Stage machine", "ALSA")

    def test_growth_is_measured_after_the_first_complete_set(self):
        data = sample()
        stats = data["measurements"]
        for delta in (0, 1):
            data["rss_growth_kib"] = 16 * 1024 + delta
            stats["memory_end_kib"] = stats["memory_peak_kib"] = stats["memory_start_kib"] + data["rss_growth_kib"]
            if delta == 0:
                gate.validate(data)
            else:
                with self.assertRaisesRegex(ValueError, "RSS"):
                    gate.validate(data)
        data["rss_growth_kib"] = 0
        with self.assertRaisesRegex(ValueError, "RSS"):
            gate.validate(data)

    def test_active_route_must_come_from_the_running_probe_and_reach_the_real_card(self):
        dump = [
            dict(id=1, type="PipeWire:Interface:Client", info=dict(props={"application.process.id": 123})),
            dict(id=2, type="PipeWire:Interface:Node", info=dict(props={"client.id": 1, "node.name": "kabelsalat"})),
            dict(id=3, type="PipeWire:Interface:Node", info=dict(props={"api.alsa.pcm.card": 3, "node.name": SINK["name"]})),
            dict(id=4, type="PipeWire:Interface:Link", info={"state": "active", "input-node-id": 3, "output-node-id": 2}),
        ]
        self.assertTrue(gate.bench.active_route(dump, 123, SINK))
        self.assertFalse(gate.bench.active_route(dump, 124, SINK))
        self.assertFalse(gate.bench.active_route(dump, 123, dict(SINK, card="4")))
        dump[-1]["info"]["state"] = "paused"
        self.assertFalse(gate.bench.active_route(dump, 123, SINK))

    def test_no_audio_bench_never_builds_or_records(self):
        with patch.object(gate.bench, "inventory", return_value={"bench": []}), patch.object(sp, "run") as build:
            with self.assertRaisesRegex(ValueError, "audio bench"):
                gate.record(None)
            build.assert_not_called()

    def test_device_loss_preserves_logs_but_never_certifies_the_run(self):
        bench = gate.bench
        setup = dict(pipewire=True, sink=SINK)
        git = lambda cmd, *_: SHA if cmd == "rev-parse" else ""
        with (tempfile.TemporaryDirectory() as tmp, patch.dict(GLOBALS, git=git),
              patch.object(bench, "inventory", return_value=setup) as inventory, patch.object(bench, "probe", return_value="[]"),
              patch.object(bench, "hardware_changed", return_value=False),
              patch.object(bench, "file_digest", return_value="b" * 64), patch.object(bench, "stop_group") as stop,
              patch.object(sp, "run") as build, patch.object(sp, "Popen") as start):
            app = start.return_value.__enter__.return_value
            app.wait.side_effect = sp.TimeoutExpired("stage-soak", 60)
            app.poll.return_value = None
            out = Path(tmp) / "attempt"
            with self.assertRaisesRegex(ValueError, "no active route"):
                gate.record(out, SINK["name"])
            inventory.assert_called_once_with(sink=SINK["name"])
            self.assertEqual(build.call_args.kwargs["env"]["KABELSALAT_COMMIT"], SHA)
            self.assertEqual(start.call_args.args[0][-2:], ["--device", SINK["name"]])
            self.assertNotEqual(start.call_args.kwargs["env"]["HOME"], os.environ.get("HOME"))
            stop.assert_called_once_with(app)
            self.assertEqual(json.loads((out / "bench.json").read_text())["active_route_samples"], 0)
            self.assertTrue((out / "soak.log").is_file())
            self.assertFalse((out / "stage-soak.json").exists())


class Release(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.enterContext(contextlib.chdir(self.temp.name))
        self.enterContext(contextlib.redirect_stdout(io.StringIO()))
        self.enterContext(patch.dict(os.environ, GITHUB_HEAD_REF="release-1.0.0", GITHUB_EVENT_PATH="event.json"))
        self.manifest = '[package]\nname = "kabelsalat"\nversion = "0.4.0"\n'
        self.lock = '[[package]]\nname = "kabelsalat"\nversion = "0.4.0"\n'
        Path("Cargo.toml").write_text(self.manifest.replace("0.4.0", "1.0.0"))
        Path("Cargo.lock").write_text(self.lock.replace("0.4.0", "1.0.0"))

    def test_zero_series_needs_no_new_inputs_and_stable_cannot_use_zero_branch(self):
        Path("Cargo.toml").write_text(self.manifest)
        gate.check()
        with patch.dict(os.environ, GITHUB_HEAD_REF="release-0.4.0"):
            gate.check(pr=True)
        with self.assertRaisesRegex(ValueError, "version mismatch"):
            gate.check(pr=True)

    def test_version_bump_is_allowed_but_code_and_library_changes_invalidate_the_run(self):
        machine = sample()["machine"]
        with patch.dict(GLOBALS, git=self.git):
            gate.check_source(machine)
            Path("Cargo.lock").write_text(self.lock + 'checksum = "changed"\n')
            with self.assertRaisesRegex(ValueError, "Cargo.lock"):
                gate.check_source(machine)
        with patch.dict(GLOBALS, git=lambda cmd, *args: "assets/sample" if cmd == "diff" else ""):
            with self.assertRaisesRegex(ValueError, "source changed"):
                gate.check_source(machine)
        with patch.dict(GLOBALS, git=lambda *args: self.fail_ancestry(*args)):
            with self.assertRaises(sp.CalledProcessError):
                gate.check_source(machine)

    def fail_ancestry(self, *args):
        self.assertEqual(args, ("merge-base", "--is-ancestor", SHA, "HEAD"))
        raise sp.CalledProcessError(1, args)

    def git(self, cmd, *args):
        if cmd == "show":
            return {f"{SHA}:Cargo.toml": self.manifest, f"{SHA}:Cargo.lock": self.lock}[args[0]]
        return "c" * 40 if cmd == "log" else ""

    def test_every_label_blocks_and_api_errors_are_fatal(self):
        for label in ("bug", "bench", "bench-failed", "nightly-failed"):
            with self.subTest(label=label), patch.object(sp, "check_output",
                    side_effect=lambda cmd: '[{"number": 17}]' if label in cmd else "[]"):
                with self.assertRaisesRegex(ValueError, label):
                    gate.check_blockers()
        with patch.object(sp, "check_output", side_effect=sp.CalledProcessError(1, "gh")):
            with self.assertRaises(sp.CalledProcessError):
                gate.check_blockers()

    def test_preparation_links_all_checks_and_pr_revalidates_them(self):
        with self.assertRaisesRegex(ValueError, "missing docs/stage-soak"):
            gate.check()
        Path("docs").mkdir()
        Path(gate.REPORT).write_text(json.dumps(gate.public_report(sample(), "Example machine", "Example interface")))
        fixture = Path("tests/sessions/v0.4.0.ksalat/session.json")
        fixture.parent.mkdir(parents=True)
        fixture.write_text('{"graph":{"nodes":[1],"edges":[1]}}')
        with patch.dict(GLOBALS, git=self.git), patch.object(sp, "run") as run, patch.object(sp, "check_output", return_value="[]"):
            notes = Path("checks.md")
            gate.check(notes)
            run.assert_called_once_with([gate.sys.executable, "scripts/compat/save-0x.py", "--check"], check=True)
            body = notes.read_text()
            for item in (gate.REPORT, SHA, "tests/sessions", "perf-budgets.json", "/ci.yml", "/bench.yml", "nightly-failed"):
                self.assertIn(item, body)
            for text in (body, body.replace(gate.REPORT, "other")):
                Path("event.json").write_text(json.dumps({"pull_request": {"body": text}}))
                if text == body:
                    gate.check(pr=True)
                else:
                    with self.assertRaisesRegex(ValueError, "must link"):
                        gate.check(pr=True)
            fixture.write_text("{")
            with self.assertRaises(json.JSONDecodeError):
                gate.check()


if __name__ == "__main__":
    unittest.main()
