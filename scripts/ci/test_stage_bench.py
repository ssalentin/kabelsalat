#!/usr/bin/env python3
"""Exercise the stage-bench gates without a desktop, devices or a Rust build."""
import contextlib
import io
import json
import os
from pathlib import Path
import runpy
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

bench = SimpleNamespace(**runpy.run_path(str(Path(__file__).resolve().parents[1] / "stage-bench.py")))
GLOBALS = bench.main.__globals__
AUDIO = """audio-in-test: OK — input capture + loopback stable
input stream latency (callback − capture):  10.87 ms (576 callbacks)
output stream latency (playback − callback): 18.53 ms (565 callbacks)
ring: 0 dropped (full), 0 starved (empty), 565 drift corrections, fill 5068"""
MONITOR = """monitor-latency-test: attempt 1: only 1 arrival(s) (ring: 95 dropped, 2 starved) — retrying
monitor-latency-test: input→output round trip 19.23 ms (median of 16 passes, 48000 Hz, 512-frame buffer, attempt 2)
  passes min/median/max: 18.3 / 19.23 / 21.76 ms · ring: 2 dropped, 9 starved
monitor-latency-test: OK — MON carries the input to the master at 19.23 ms round trip"""
CLOCK = """clock-test: 57 ticks ... p95 0.50 ms, worst 2.00 ms (Start + Stop seen)
clock-test: resume at beat 2.40 → Continue=true SPP=10 (want 10)
clock-test: OK — stats: ticks 85 starts 2 dropped 0 alsa ok"""
SANDBOX = """sandbox-test: under full CPU load: 0 of 1500 plugin blocks late (4 s, 256 frames); host thread realtime: true, worker audio thread policy: Some(2) (realtime: true)
sandbox-test: PASS"""
MIDI = """client 14: 'Midi Through' [type=kernel]
  0 'Midi Through Port-0'
client 28: 'ESI MIDIMATE eX' [type=kernel,card=3]
    0 'ESI MIDIMATE eX MIDI 1'
    1 'ESI MIDIMATE eX MIDI 2'
client 30: 'Virtual Raw MIDI 1-0' [type=kernel,card=4]
   0 'VirMIDI'
client 128: 'PipeWire' [type=user,pid=123]
    0 'extra'
"""
MOTU = dict(name="alsa_output.usb-MOTU_M2_test.HiFi__Line__sink", properties={"alsa.card": "3"})
MIC = dict(MOTU, name="alsa_input.usb-MOTU_M2_test.HiFi__Mic1__source")
NATIVE = """audio-in-test: capture pid 987
input batches: 520
output callbacks: 522
sample rate: 48000 Hz, quantum: 512 frames
input frames: 288000, output frames: 288000, seconds: 6.000
ring: 0 dropped (full), 0 starved (empty), 6 drift corrections, fill 1554
audio-in-test: OK"""
LIVE = dict(host_realtime=True, host_policy=os.SCHED_RR, seconds=60, plugin_late_blocks=0, xruns=0, passed=True, frames=2_880_000, events=22, quantum=256,
            pipewire_clock_samples=11250, blocks=11250, device=MOTU["name"], budget_overruns=0, render_max_us=1263,
            backend="pipewire", worker_failed=False, disconnected=False, sample_rate=48_000)
CAPTURE = [{"ms": 0, "bytes": [0xb7, 2, 91]}, {"ms": 2, "bytes": [0x97, 64, 80]},
           {"ms": 24, "bytes": [0xd7, 8]}, {"ms": 55, "bytes": [0x97, 64, 0]}]


def machine():
    return dict(bench=["audio", "midi", "display"], arch="x86_64", wayland=True, x11=True,
                source=bench.sound_device([MIC], MIC["name"]), sink=bench.sound_device([MOTU], MOTU["name"]),
                pipewire=True, pw_dump=True, pw_record=True, inputs=bench.ports(MIDI), outputs=bench.ports(MIDI), rtkit=True)


def graph():
    """Direct PID on playback. Capture uses the PID of the owning native client."""
    def obj(kind, number, **props):
        return dict(id=number, type="PipeWire:Interface:" + kind, info={"props": props})

    def link(number, sender, receiver):
        return dict(id=number, type="PipeWire:Interface:Link",
                    info={"state": "active", "output-node-id": sender, "input-node-id": receiver})

    return [
        obj("Node", 10, **{"node.name": "kabelsalat", "application.process.id": 123}),
        obj("Node", 11, **{"node.name": MOTU["name"], "api.alsa.pcm.card": 3, "object.serial": 111}),
        obj("Node", 12, **{"node.name": MIC["name"], "device.id": "23", "object.serial": 112}),
        obj("Node", 13, **{"node.name": "kabelsalat-audio-in", "client.id": 32}),
        obj("Client", 32, **{"application.process.id": "987"}),
        obj("Device", 23, **{"api.alsa.card": 3}),
        link(44, 10, 11),
        link(45, 12, 13),
    ]


class BenchTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)

    def test_replug_uses_only_the_opt_in_virtual_port_test(self):
        args = SimpleNamespace(issues=[218], sink=None)
        hw = dict(bench=["audio"])
        tickets, checks = bench.schedule(args, hw)
        self.assertEqual(checks, ["show-feedback"])
        self.assertIn("port-feedback", tickets[218]["blocked"])
        hw.update(bench=["midi"], sequencer=True)
        _, checks = bench.schedule(args, hw)
        self.assertEqual(checks, ["show-feedback", "port-feedback"])
        case = "private_show_port_reconnects_without_duplicate_feedback"
        self.assertEqual(bench.command("port-feedback", "ks", args, hw)[-4:],
                         [case, "--", "--ignored", "--test-threads=1"])
        with self.assertRaises(ValueError):
            bench.evaluate("port-feedback", f"test {case} ... ignored\ntest result: ok.", 0)
        bench.evaluate("port-feedback", f"test {case} ... ok\ntest result: ok.", 0)

    def test_no_declaration_no_devices_no_build(self):
        with patch.object(Path, "home", return_value=self.root), patch.dict(GLOBALS, probe=lambda *args: ""):
            self.assertEqual(bench.inventory()["bench"], [])
        out = self.root / "no-machine"
        with patch.dict(GLOBALS, inventory=lambda **kw: {"bench": []}, execute=lambda *_: self.fail("build")):
            with patch.object(sys, "argv", ["stage-bench.py", "--run", "--out", str(out), "--issues", "525"]):
                with contextlib.redirect_stdout(io.StringIO()):
                    self.assertEqual(bench.main(), 2)
        report = json.loads((out / "report.json").read_text())
        self.assertEqual(report["checks"], {})
        self.assertEqual(report["tickets"]["525"]["state"], "skipped")

    def test_only_declarations_and_hardware_count(self):
        cfg = self.root / "agents.local.md"
        cfg.write_text("test instructions\n- bench: midi, audio # display pending\nreview key redacted\n")
        self.assertEqual(bench.capabilities(cfg), ["audio", "midi"])
        self.assertEqual(bench.ports(MIDI), ["ESI MIDIMATE eX:ESI MIDIMATE eX MIDI 1 28:0",
                                            "ESI MIDIMATE eX:ESI MIDIMATE eX MIDI 2 28:1"])
        self.assertTrue(bench.sound_device([MOTU], MOTU["name"]))
        for wrong in ("Monitor.monitor", "Dummy Output", "Loopback", "snd_aloop"):
            self.assertIsNone(bench.sound_device([dict(MOTU, name=wrong)], wrong))
        self.assertIsNone(bench.sound_device([dict(MOTU, properties={})], MOTU["name"]))
        self.assertIsNone(bench.sound_device([MOTU, MOTU], MOTU["name"]))
        for extra in ({"node.virtual": "true"}, {"device.class": "monitor"}):
            self.assertIsNone(bench.sound_device([dict(MOTU, properties={"alsa.card": 3, **extra})], MOTU["name"]))

    def test_selected_devices_are_resolved_again_without_reading_or_changing_defaults(self):
        sink = dict(MOTU, properties={"alsa.card": 3, "object.serial": 111})
        devices = {"sinks": [sink, dict(MOTU, name="alsa_output.speakers")], "sources": [MIC]}
        calls = []

        def probe(*args):
            calls.append(args)
            if args[0] == "busctl":
                return "available"
            if args == ("pactl", "info"):
                return "PipeWire"
            if args == ("pactl", "get-default-sink"):
                return "alsa_output.speakers"
            self.assertEqual(args[:4], ("pactl", "-f", "json", "list"))
            return json.dumps(devices[args[4]])

        with patch.dict(GLOBALS, capabilities=lambda path: ["audio"], probe=probe):
            hw = bench.inventory(sink=MOTU["name"], source=MIC["name"])
            self.assertEqual(hw["sink"]["name"], MOTU["name"])
            self.assertEqual(hw["source"]["name"], MIC["name"])
            self.assertFalse(bench.hardware_changed("audio-in-test", hw))
            self.assertIsNone(bench.inventory(sink="unknown", source=MIC["name"])["sink"])
            sink["properties"]["object.serial"] = 112
            self.assertTrue(bench.hardware_changed("audio-in-test", hw))
            self.assertFalse(any("get-default-sink" in c for c in calls))
            self.assertEqual(bench.inventory(source=MIC["name"])["sink"]["name"], "alsa_output.speakers")

    def test_routes_reject_stale_wrong_direction_wrong_pid_and_parallel_fallback(self):
        hw, dump = machine(), graph()
        sink = dict(hw["sink"], serial="111")
        self.assertTrue(bench.active_route(dump, 123, sink))
        self.assertTrue(bench.active_route(dump, 987, hw["source"], capture=True))
        self.assertFalse(bench.active_route(dump, 123, dict(sink, serial="110")))
        self.assertFalse(bench.active_route(dump, 987, hw["source"]))
        self.assertFalse(bench.active_route(dump, 654, hw["source"], capture=True))
        dump[3]["info"]["props"]["application.process.id"] = 999
        self.assertFalse(bench.active_route(dump, 987, hw["source"], capture=True))
        dump.append(dict(type="PipeWire:Interface:Link", info={"state": "active", "output-node-id": 10, "input-node-id": 75}))
        self.assertIs(bench.active_route(dump, 123, sink), False)
        dump = graph()
        dump[1]["info"]["props"]["node.virtual"] = True
        self.assertIs(bench.active_route(dump, 123, sink), False)

    def test_duplex_samples_both_directions_together_and_requires_real_input_batches(self):
        hw, dump = machine(), graph()
        with patch.dict(GLOBALS, probe=lambda *args: json.dumps(dump)):
            with patch.object(bench.sp, "Popen") as start:
                app = start.return_value.__enter__.return_value
                app.pid, app.returncode = 123, 0
                app.communicate.side_effect = [
                    bench.sp.TimeoutExpired("ks", 1, output=b"audio-in-test: capture pid 987\n"),
                    bench.sp.TimeoutExpired("ks", 1, output=b"audio-in-test: capture pid 987\n"), (NATIVE.encode(), None)]
                record = bench.run_check("audio-in-test", "ks", None, self.root, self.root, hw)
            self.assertEqual(record["state"], "passed", record)
            self.assertEqual(record["routes"]["samples"], {"1": 2})
            self.assertEqual(record["routes"]["capture_pid"], 987)
            self.assertEqual(record["measurements"]["input"], dict(batches=520, frames=288000))
            self.assertEqual(record["measurements"]["quantum"], 512)
            dump[-1]["info"]["state"] = "paused"
            bench.sample_routes(record["routes"], 123, NATIVE.encode())
            self.assertEqual(record["routes"]["samples"], {"1": 2})
            dump[-1]["info"].update({"state": "active", "output-node-id": 77})
            with self.assertRaisesRegex(ValueError, "stale input"):
                bench.sample_routes(record["routes"], 123, NATIVE.encode())
        for key in ["520", "522", "48000", "512"]:
            with self.assertRaises(ValueError):
                bench.evaluate("audio-in-test", NATIVE.replace(key, "0"), 0)

    def test_listener_tracks_each_live_pass_and_rejects_mismatched_playback(self):
        hw = machine()
        routes = dict(sink=hw["sink"], samples={"1": 0, "2": 0})
        with patch.dict(GLOBALS, probe=lambda *args: json.dumps(graph())):
            bench.sample_routes(routes, 123, b"")
            bench.sample_routes(routes, 123, b"live-input-test: pass 1\n")
            bench.sample_routes(routes, 123, b"live-input-test: pass 1\nlive-input-test: pass 2\n")
            self.assertEqual(routes["samples"], {"1": 1, "2": 1})
        voice = dict(plugin_id="com.digital-suburban.dexed", node=4, peak=0.1, worker_pid=143)

        def run(cmd, env, timeout, policies, evidence):
            self.assertEqual(cmd[-2:], ["--device", MOTU["name"]])
            policies[143] = {"class": "RR"}
            evidence["samples"]["1"] = count
            return 0, json.dumps(dict(LIVE, voices=[voice], device=device))

        with patch.dict(GLOBALS, execute=run):
            for count, device, expected in [(1, MOTU["name"], "failed"), (3, "default", "failed"), (3, MOTU["name"], "passed")]:
                result = bench.run_check("dexed", "ks", None, self.root, self.root, hw)
                self.assertEqual(result["state"], expected, result)

    def test_eligibility_checks_ancestry_default_interface_and_both_halves(self):
        with patch.object(bench.sp, "run", return_value=SimpleNamespace(returncode=0)) as run:
            self.assertFalse(bench.prerequisites(525, machine(), None))
            self.assertIn(bench.PATCH, run.call_args.args[0])
            self.assertTrue(bench.prerequisites(525, dict(machine(), outputs=["one"]), None))
            self.assertTrue(bench.prerequisites(486, dict(machine(), sink={"name": "MOTU M20"}), None))
            self.assertTrue(bench.prerequisites(486, dict(machine(), sink=dict(MOTU, card="4")), None))
            self.assertFalse(bench.prerequisites(488, dict(machine(), sink=None), None))
            self.assertTrue(bench.prerequisites(297, dict(machine(), arch="aarch64"), None))
            self.assertTrue(bench.prerequisites(498, dict(machine(), rtkit=False), None))
            run.return_value.returncode = 1
            self.assertTrue(bench.prerequisites(498, machine(), None))

    def test_partial_runs_collect_available_evidence_without_certifying_a_missing_pair(self):
        args = SimpleNamespace(issues=[525], sink=MOTU["name"])
        with patch.object(bench.sp, "run", return_value=SimpleNamespace(returncode=0)):
            tickets, todo = bench.schedule(args, dict(machine(), source=None))
            self.assertEqual(todo, ["monitor-latency-test", "short-writes", "clock-test"])
            self.assertIn("audio-in-test", tickets[525]["blocked"])
            tickets, todo = bench.schedule(args, dict(machine(), outputs=[]))
            self.assertIn("audio-in-test", todo)
            self.assertNotIn("clock-test", todo)
            args.issues = [525, 297]
            hw = machine()
            hw["source"]["name"] = "alsa_input.other"
            tickets, todo = bench.schedule(args, hw)
            self.assertNotIn("audio-test", todo)
            self.assertEqual(todo.count("audio-in-test"), 1)
            report = dict(tickets=tickets, checks={name: dict(state="passed") for name in todo})
            bench.publish(self.root, report)
            self.assertEqual(tickets[297]["state"], "passed")
            self.assertEqual(tickets[525]["state"], "skipped")
            self.assertEqual(report["state"], "skipped")
            args.sink = None
            self.assertIn("audio-test", bench.schedule(args, machine())[1])

    def test_ewi_port_matches_saved_identity_across_renumbering(self):
        session = self.root / "wind.ksalat"
        session.mkdir()
        rule = dict(source={"Hardware": 3}, enabled=True, channel=7, cc_map=[{"cc": 2}])
        (session / "session.json").write_text(json.dumps({"hw_ports": {"3": "EWI:USB 12:0"}, "matrix": [rule]}))
        midi = self.root / "raw.json"
        midi.write_text("[]")
        args = SimpleNamespace(session=session, midi=midi, device_id=3, ewi_port="EWI:USB 20:0", capture_seconds=None)
        hw = dict(machine(), inputs=[args.ewi_port])
        self.assertFalse(bench.prerequisites(264, hw, args))
        self.assertTrue(bench.prerequisites(264, dict(hw, inputs=[args.ewi_port, "EWI:USB 21:0"]), args))
        args.ewi_port = "Other:USB 22:0"
        self.assertTrue(bench.prerequisites(264, dict(hw, inputs=[args.ewi_port]), args))
        self.assertIn("--compare-breath", bench.command("breath", "ks", args, hw))
        (session / "session.json").write_text("{")
        self.assertTrue(bench.prerequisites(264, dict(hw, inputs=[args.ewi_port]), args))

    def test_recording_is_explicit_bounded_and_only_for_264(self):
        opts = ["--session", "ewi.ksalat", "--device-id", "3", "--ewi-port", "EWI:USB 20:0"]
        valid = ["--run", "--out", str(self.root / "private"), "--issues", "264", *opts]
        for flags in [valid + ["--capture-seconds", "1"], valid + ["--capture-seconds", "56"],
                      valid + ["--capture-seconds", "2", "--midi", "some.json"],
                      valid[1:] + ["--capture-seconds", "2"], valid[:5] + ["--capture-seconds", "2"],
                      valid + ["--issues", "264", "297", "--capture-seconds", "2"],
                      valid[:3] + opts + ["--capture-seconds", "2"]]:
            with patch.object(sys, "argv", ["stage-bench.py", *flags]), contextlib.redirect_stderr(io.StringIO()):
                with patch.dict(GLOBALS, inventory=lambda: self.fail("unexpected hardware probe")), self.assertRaises(SystemExit):
                    bench.main()

    def test_raw_capture_requires_matching_notes_breath_channels_and_complete_events(self):
        self.assertEqual(bench.validate_capture(CAPTURE, 2, {7}), 1 << 7)
        press, release = CAPTURE[1], CAPTURE[-1]
        for events in [[], CAPTURE[:-1], CAPTURE[1:], [*CAPTURE, release], [*CAPTURE[:2], press, release],
                       [dict(CAPTURE[0], bytes=[0xb6, 2, 91]), *CAPTURE[1:]], [*CAPTURE, dict(release, ms=2000)],
                       [*CAPTURE, dict(press, ms=3)], [*CAPTURE, dict(release, bytes=[0xb6, 1, 0])],
                       *([*CAPTURE, dict(release, bytes=data)] for data in
                         ([], [0xf8], [0xf0, 0, 0xf7], [0xb7, 2], [0x97, 65, 128], [0xd7, -1], [0xd7, True]))]:
            with self.assertRaises(ValueError):
                bench.validate_capture(events, 2, range(16))
        with self.assertRaisesRegex(ValueError, "saved breath"):
            bench.validate_capture(CAPTURE, 2, {0})

    def ewi_setup(self):
        args = SimpleNamespace(session=self.root, device_id=3, ewi_port="EWI:USB 20:0", midi=None, capture_seconds=2)
        rule = dict(source={"Hardware": 3}, enabled=True, channel=7, cc_map=[{"cc": 2}])
        manifest = dict(hw_ports={"3": "EWI:USB 12:0"}, matrix=[rule])
        (self.root / "session.json").write_text(json.dumps(manifest))
        return args, dict(machine(), inputs=[args.ewi_port]), manifest

    def test_capture_requires_exact_unique_input_and_matching_enabled_binding(self):
        args, hw, manifest = self.ewi_setup()
        self.assertFalse(bench.prerequisites(264, hw, args))
        for ports in ([], ["EWI:USB 12:0"], [args.ewi_port, "EWI:USB 21:0"]):
            self.assertTrue(bench.prerequisites(264, dict(hw, inputs=ports), args))
        rule = manifest["matrix"][0]
        for data in [dict(manifest, hw_ports={}), dict(manifest, hw_ports={"3": "Other:USB 12:0"}),
                     *(dict(manifest, matrix=[dict(rule, **change)]) for change in
                       [dict(enabled=False), dict(source={"Hardware": 0}), dict(cc_map=[{"cc": 2, "target": "Knob"}])])]:
            (self.root / "session.json").write_text(json.dumps(data))
            self.assertTrue(bench.prerequisites(264, hw, args))

    def test_private_capture_is_the_only_file_containing_messages(self):
        args, hw, _ = self.ewi_setup()
        voice = dict(plugin_id="starbreath", node=1, peak=0.3)
        run = dict(LIVE, voices=[voice], events=len(CAPTURE), source_device_id=3)
        report = dict(run, unmapped=run, breath_targets=[1], channel_mask=1 << 7)
        result = SimpleNamespace(returncode=0, stdout=json.dumps(CAPTURE).encode())
        out = self.root / "private"
        out.mkdir(mode=0o700)

        def replay(cmd, env, timeout, policies, routes):
            self.assertEqual(cmd[-2:], ["--device", MOTU["name"]])
            routes["samples"] = {"1": 3, "2": 3}
            return 0, "raw device output\n" + json.dumps(report)

        with patch.object(bench.sp, "run", return_value=result) as capture, patch.dict(
                GLOBALS, inventory=lambda: hw, execute=replay):
            check = bench.run_check("breath", "ks", args, self.root, out, hw)
        self.assertEqual(check["state"], "passed", check)
        self.assertEqual(capture.call_args.args[0], ["ks", "capture-midi", "--port", args.ewi_port, "--seconds", "2"])
        self.assertEqual(capture.call_args.kwargs["stderr"], bench.sp.DEVNULL)
        self.assertEqual(capture.call_args.kwargs["timeout"], 12)
        path = out / "ewi-midi.json"
        self.assertEqual(list(out.iterdir()), [path])
        self.assertEqual(path.stat().st_mode & 0o777, 0o600)
        self.assertEqual(json.loads(path.read_text()), CAPTURE)
        self.assertEqual(check["capture_sha256"], bench.file_digest(path))
        self.assertIn(str(path), check["command"])
        self.assertNotIn("bytes", json.dumps(check))

    def test_ewi_buffer_only_applies_to_the_compared_session(self):
        args, hw, _ = self.ewi_setup()
        args.midi = self.root / "prior.json"
        args.ewi_buffer = 512
        cmd = bench.command("breath", "ks", args, hw)
        self.assertIn("--compare-breath", cmd)
        self.assertEqual(cmd[cmd.index("--buffer") + 1], "512")
        self.assertNotIn("--buffer", bench.command("dexed", "ks", args, hw))
        for opts in (["--issues", "264", "--ewi-buffer", "511"], ["--issues", "498", "--ewi-buffer", "512"]):
            with patch.object(sys, "argv", ["stage-bench.py", *opts]), contextlib.redirect_stderr(io.StringIO()):
                with self.assertRaises(SystemExit):
                    bench.main()

    def test_existing_capture_is_checked_against_port_and_both_replays_before_reporting(self):
        args, hw, manifest = self.ewi_setup()
        args.capture_seconds = None
        args.midi = self.root / "prior.json"
        args.midi.write_text(json.dumps(CAPTURE))
        self.assertFalse(bench.prerequisites(264, hw, args))
        for bad in (dict(manifest, hw_ports={}), dict(manifest, matrix=[])):
            (self.root / "session.json").write_text(json.dumps(bad))
            self.assertTrue(bench.prerequisites(264, hw, args))
        (self.root / "session.json").write_text(json.dumps(manifest))
        settings = dict(LIVE, voices=[dict(plugin_id="starbreath", node=1, peak=0.3)],
                        source_device_id=3, events=len(CAPTURE))
        for claimed in (1, 3):
            def replay(cmd, env, timeout, policies, routes):
                routes["samples"] = {"1": 3, "2": 3}
                result = dict(settings, unmapped=dict(settings, source_device_id=claimed),
                              breath_targets=[1], channel_mask=1 << 7)
                return 0, json.dumps(result)

            with patch.dict(GLOBALS, execute=replay):
                record = bench.run_check("breath", "ks", args, self.root, self.root, hw)
            self.assertEqual(record["state"], "passed" if claimed == 3 else "failed")
            self.assertFalse((self.root / "breath.log").exists())
            self.assertNotIn("bytes", json.dumps(record))
        args.midi.write_text(json.dumps(CAPTURE[:-1]))
        with patch.dict(GLOBALS, execute=lambda *a: self.fail("unexpected replay")):
            record = bench.run_check("breath", "ks", args, self.root, self.root, hw)
        self.assertEqual(record["state"], "failed")

    def test_capture_loss_or_bad_output_never_saves_replays_or_logs_messages(self):
        args, hw, _ = self.ewi_setup()
        for rc, data, unplug in [(1, CAPTURE, False), (0, CAPTURE[:-1], False), (0, CAPTURE, True), (0, [], False)]:
            updates = iter([hw, dict(hw, inputs=[]) if unplug else hw])
            result = SimpleNamespace(returncode=rc, stdout=json.dumps(data).encode())
            with patch.object(bench.sp, "run", return_value=result), patch.dict(
                    GLOBALS, inventory=lambda: next(updates), execute=lambda *a: self.fail("unexpected replay")):
                check = bench.run_check("breath", "ks", args, self.root, self.root, hw)
            self.assertEqual(check["state"], "failed")
            self.assertNotIn("bytes", json.dumps(check))
            self.assertFalse((self.root / "ewi-midi.json").exists())
            self.assertFalse((self.root / "breath.log").exists())

    def test_capture_requires_both_streams_and_real_monitor_returns(self):
        bench.evaluate("audio-in-test", AUDIO, 0)
        with self.assertRaises(ValueError):
            bench.evaluate("audio-in-test", AUDIO.replace("576", "0"), 0)
        info = bench.evaluate("monitor-latency-test", MONITOR, 0)
        self.assertEqual(info, dict(median_ms=19.23, returns=16, rate_hz=48000, quantum=512,
                                    attempt=2, dropped=2, starved=9))
        for bad in (MONITOR.replace("19.23", "40.00"), MONITOR.replace("16 passes", "15 passes"),
                    MONITOR.replace("ring:", "absent:"), MONITOR.replace("512-frame", "0-frame")):
            with self.assertRaises(ValueError):
                bench.evaluate("monitor-latency-test", bad, 0)

    def test_clock_and_failed_short_write_regression(self):
        info = bench.evaluate("clock-test", CLOCK, 0)
        self.assertEqual((info["spp"], info["jitter_p95_ms"]), (10, 0.50))
        for marker in ("Start + Stop seen", "Continue=true", "dropped 0", "ticks 85", "alsa ok", "want 10"):
            with self.assertRaises(ValueError):
                bench.evaluate("clock-test", CLOCK.replace(marker, "absent"), 0)
        text = "test alsaseq::tests::short_writes_resume_at_the_first_unsent_event ... ok\ntest result: ok."
        bench.evaluate("short-writes", text, 0)
        with self.assertRaises(ValueError):
            bench.evaluate("short-writes", "test result: ok. 0 passed", 0)

    def test_realtime_is_a_measurement_and_must_match_the_active_worker(self):
        bench.evaluate("sandbox-test", SANDBOX, 0)
        for bad in (SANDBOX.replace("0 of", "10 of"), SANDBOX.replace("true", "false")):
            with self.assertRaises(ValueError):
                bench.evaluate("sandbox-test", bad, 0)
        voice = dict(plugin_id="com.digital-suburban.dexed", node=4, peak=0.1, worker_pid=143)
        result = dict(LIVE, voices=[voice])
        for policy in ({143: {"class": "TS"}}, {142: {"class": "RR"}}):
            with self.assertRaises(ValueError):
                bench.evaluate("dexed", json.dumps(result), 0, policy)
        bench.evaluate("dexed", json.dumps(result), 0, {143: {"class": "RR"}})
        for rt, policy in [(False, os.SCHED_OTHER), (None, None), (True, os.SCHED_OTHER)]:
            data = dict(result, host_realtime=rt, host_policy=policy)
            with self.assertRaisesRegex(ValueError, "render thread"):
                bench.evaluate("dexed", json.dumps(data), 0, {143: {"class": "RR"}})
        for samples in (None, 0, 1, 200):
            with self.assertRaisesRegex(ValueError, "clock"):
                bench.evaluate("dexed", json.dumps(dict(result, pipewire_clock_samples=samples)), 0, {143: {"class": "RR"}})
        with patch.dict(GLOBALS, probe=lambda *args: "143 141 RR 10 kabelsalat-work"):
            self.assertIsNone(bench.worker_policy(143, 142))
            self.assertEqual(bench.worker_policy(143, 141)["class"], "RR")

    def test_breath_requires_both_paths_and_reports_overload(self):
        voice = dict(plugin_id="starbreath", node=1, peak=0.3)
        data = dict(LIVE, voices=[voice], unmapped=dict(LIVE, voices=[voice]), breath_targets=[1], channel_mask=2)
        bench.evaluate("breath", json.dumps(data), 0)
        for invalid in (dict(data, unmapped=dict(LIVE, voices=[])), dict(data, xruns=1), dict(data, seconds=4),
                        dict(data, channel_mask=0), dict(data, breath_targets=[41]), dict(data, frames=10),
                        dict(data, unmapped=dict(LIVE, voices=[voice], pipewire_clock_samples=None)),
                        dict(data, budget_overruns=1), dict(data, render_max_us=0),
                        dict(data, unmapped=dict(LIVE, voices=[voice], budget_overruns=2)),
                        dict(data, unmapped=dict(LIVE, voices=[voice], plugin_late_blocks=1))):
            with self.assertRaises(ValueError):
                bench.evaluate("breath", json.dumps(invalid), 0)

    def test_recorded_playback_runs_on_the_x86_device(self):
        hw = dict(arch="x86_64", device="M2", quantum=512, backend="pipewire")
        stats = dict(elapsed_seconds=45.01, songs_checked=20, pedal_changes=19, xruns=0,
                     last_quantum=512, pipewire_clock_samples=4218, blocks=4218,
                     stuck_notes=0, worker_crashes=0, plugin_late_blocks=0)
        data = dict(state="passed", machine=hw, measurements=stats, effect="installed")
        self.assertEqual(bench.playback(data)["songs"], 20)
        for incomplete in (dict(data, machine=dict(hw, backend="offline")), dict(data, machine=dict(hw, arch="aarch64")),
                           dict(data, measurements=dict(stats, pipewire_clock_samples=12)),
                           dict(data, measurements=dict(stats, xruns=None)), dict(data, measurements=dict(stats, songs_checked=19))):
            with self.assertRaises(ValueError):
                bench.playback(incomplete)

    def test_editor_summary_alone_or_fixture_only_is_not_a_pass(self):
        summary = "=== editor-test PASS ==="
        for text in (summary, "lv2-ui-test urn:kabelsalat:fixture:ui_gain: PASS (X11=false)\n" + summary,
                     "editor-test x: SKIP (does not load)\n" + summary):
            with self.assertRaises(bench.Missing):
                bench.evaluate("editor-test", text, 0)
        text = "editor-test dexed: PASS (1 child window, closes and reopens)\n" + summary
        self.assertEqual(list(bench.editors(text)), ["dexed"])
        bench.evaluate("editor-test", text, 0)
        with self.assertRaises(ValueError):
            bench.evaluate("editor-test", text, 101)

    def test_closed_output_and_private_socket(self):
        with patch.dict(os.environ, KABELSALAT_SHOW_OUTPUT="Do not send", KABELSALAT_SANDBOX="0",
                        XDG_RUNTIME_DIR="/run/user/1000", WAYLAND_DISPLAY="wayland-7"):
            env = bench.isolated_env(self.root, app=True)
            self.assertNotIn("KABELSALAT_SHOW_OUTPUT", env)
            self.assertEqual(env["KABELSALAT_SANDBOX"], "1")
            self.assertEqual(env["WAYLAND_DISPLAY"], "/run/user/1000/wayland-7")
            self.assertEqual(env["XDG_RUNTIME_DIR"], str(self.root / "runtime"))
            self.assertEqual(env["HOME"], str(self.root))

    def test_combined_run_builds_once_and_detects_changes(self):
        binary = self.root / "debug/kabelsalat"
        binary.parent.mkdir()
        commands = []
        hw = machine()

        def run(cmd, env, timeout, policies=None, routes=None):
            commands.append(cmd[1])
            if cmd[1] == "build":
                binary.write_text("compiled")
                return 0, "built"
            if cmd[1] == "test":
                return 0, "test alsaseq::tests::short_writes_resume_at_the_first_unsent_event ... ok\ntest result: ok."
            if cmd[1] == "clock-test" and replace:
                binary.write_text("different binary")
            if cmd[1] == "audio-in-test":
                self.assertEqual(cmd[2:], ["--source", MIC["name"], "--sink", MOTU["name"]])
                routes["samples"]["1"] = 3
                if unplug:
                    hw["source"] = None
            return 0, {"clock-test": CLOCK, "audio-in-test": NATIVE, "monitor-latency-test": MONITOR}[cmd[1]]

        def probe(*args):
            return json.dumps({"target_directory": str(self.root)}) if args[0] == "cargo" else "known SHA"

        for replace, unplug, result in [(False, False, 0), (False, True, 2), (True, False, 1)]:
            hw = machine()
            out = self.root / str(result)
            argv = ["stage-bench.py", "--issues", "525", "486", "488", "--run", "--out", str(out)]
            commands.clear()
            with patch.object(sys, "argv", argv), patch.dict(GLOBALS, inventory=lambda **kw: hw.copy(), execute=run, probe=probe):
                with patch.object(bench.sp, "run", return_value=SimpleNamespace(returncode=0)), \
                        patch.object(bench.sp, "check_output", return_value=b""), contextlib.redirect_stdout(io.StringIO()):
                    self.assertEqual(bench.main(), result)
            report = json.loads((out / "report.json").read_text())
            self.assertEqual(len(commands), 5)
            self.assertEqual(len(set(commands)), 5)
            self.assertEqual(report["tickets"]["525"]["state"], {0: "passed", 1: "failed", 2: "skipped"}[result])
            if unplug:
                self.assertEqual(report["tickets"]["488"]["state"], "passed")

    def test_gallery_focus_guard_prevents_input_to_other_windows(self):
        env = dict(XDG_RUNTIME_DIR="/run/user/1000", WAYLAND_DISPLAY="wayland-7")
        app = SimpleNamespace(pid=876, poll=lambda: None)
        with patch.dict(os.environ, env), patch.dict(GLOBALS, has_focus=lambda pid: False, stop_group=lambda p: None):
            with patch.object(bench.sp, "Popen") as start, patch.object(bench.sp, "run") as action, \
                    patch.object(bench.time, "monotonic", side_effect=[0, 100]), patch.object(bench.time, "sleep"):
                start.return_value.__enter__.return_value = app
                with self.assertRaises(bench.Missing):
                    bench.gallery("kabelsalat", self.root, self.root, {})
                action.assert_not_called()

    def test_shared_results_and_partial_reports_never_certify_the_whole_ticket(self):
        report = dict(tickets={i: dict(checks=bench.CHECKS[i]) for i in [525, 486, 488, 511]}, checks={})
        for check in bench.CHECKS[486]:
            report["checks"][check] = {"state": "passed"}
        bench.publish(self.root, report)
        self.assertEqual(report["tickets"][525]["state"], "pending")
        self.assertEqual(report["state"], "pending")
        self.assertEqual(report["tickets"][486]["state"], "passed")
        report["checks"]["clock-test"] = {"state": "failed"}
        report["checks"]["gallery"] = {"state": "review"}
        bench.publish(self.root, report)
        self.assertEqual(report["tickets"][525]["state"], "failed")
        self.assertEqual(report["state"], "failed")
        self.assertEqual(report["tickets"][488]["state"], "failed")
        self.assertEqual(report["tickets"][511]["state"], "review")


if __name__ == "__main__":
    unittest.main()
