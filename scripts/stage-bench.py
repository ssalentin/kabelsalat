#!/usr/bin/env python3
"""Run the automated stage bench queue. See docs/STAGE-BENCH.md.

With no --run, inspect prerequisites only. Never change tickets or route
feedback to an external MIDI port. A missing measurement is not a pass.
"""
from __future__ import annotations

import argparse
import datetime
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import signal
import subprocess as sp
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
# The two halves of #525 are also the retests for #486 and #488.
PATCH = "2a8f2f1a638ee11e8aae646821d968a760c6068a"
ANCESTOR = {
    486: PATCH, 488: PATCH, 525: PATCH,
    498: "878dfde3a7cda615b3c2b958633ef436e6733e95",
    511: "0e9ad37c36a9bc57855ddd7e335336d2bd5019b0",
}
CHECKS = {
    486: ("audio-in-test", "monitor-latency-test"),
    488: ("short-writes", "clock-test"),
    498: ("sandbox-test", "dexed"),
    511: ("rack-layout", "gallery"),
    218: ("show-feedback", "port-feedback"),
    264: ("breath",),
    297: ("audio-test", "audio-in-test", "monitor-latency-test", "midi-test", "editor-test",
          "stage-soak", "transport-test", "setlist-test", "setlist-switch-test"),
}
CHECKS[525] = CHECKS[486] + CHECKS[488]
FILTERS = {
    "short-writes": (["alsaseq::"], ["short_writes_resume_at_the_first_unsent_event"]),
    "show-feedback": (["show_feedback::", "show_pad_cycles_only_one_keyboard"],
                      ["replug_resends_latest_values_and_drops_only_one_exact_echo",
                       "only_a_unique_named_port_is_eligible_even_after_renumbering",
                       "show_pad_cycles_only_one_keyboard_and_absolute_cc_picks_up_the_active_macro"]),
    "port-feedback": (["private_show_port_reconnects_without_duplicate_feedback", "--ignored"],
                      ["private_show_port_reconnects_without_duplicate_feedback"]),
    "rack-layout": (["rack_file_tests::"], ["the_rack_view_saves_the_rack_in_view_and_loads_a_saved_rack_over_it",
                                           "the_gallery_lists_saved_racks_newest_first_with_their_units"]),
}
DEVICES = {
    "audio-test": ("sink",), "audio-in-test": ("pipewire", "sink", "source"),
    "monitor-latency-test": ("pipewire",),
    "clock-test": ("outputs",), "midi-test": ("inputs",),
    "dexed": ("pipewire", "sink", "rtkit"), "sandbox-test": ("rtkit",),
    "port-feedback": ("sequencer",),
    "breath": ("inputs", "pipewire", "sink"), "gallery": ("wayland",),
    "editor-test": ("wayland", "x11"), "stage-soak": ("pipewire", "sink"),
}
ROUTED = {"audio-in-test", "dexed", "breath", "stage-soak"}
MOTU = re.compile(r"\bMOTU[\s_-]+M2\b", re.I)


def probe(*cmd):
    """Read-only probes. Never include a bus status, environment or local config in a report."""
    try:
        p = sp.run(cmd, text=True, capture_output=True, timeout=8, env=dict(os.environ, LC_ALL="C"))
    except (OSError, sp.TimeoutExpired):
        return ""
    return p.stdout.strip() if p.returncode == 0 else ""


def capabilities(path):
    if not path.is_file():
        return []
    match = re.search(r"^\s*[-*]?\s*bench:[ \t]*([^\n]*)", path.read_text(), re.M | re.I)
    return sorted(set(re.findall(r"\b(audio|midi|display)\b", match[1].lower().split("#")[0]))) if match else []


def ports(listing):
    """aconnect -i enumerates MIDI sources, -o enumerates destinations."""
    current, result = None, {}
    for line in listing.splitlines():
        if line.startswith("client "):
            m = re.match(r"client (\d+): '(.*)' \[type=kernel,card=(\d+)\b", line)
            current = m if m and not re.search(r"virtual|virmidi|through|loopback", m[2], re.I) else None
        elif current and (port := re.match(r"\s+(\d+)\s+'(.+)'", line)):
            addr = f"{current[1]}:{port[1]}"
            result[addr] = f"{current[2].strip()}:{port[2].strip()} {addr}"
    return list(result.values())


def alsa_card(props):
    return str(props.get("alsa.card", props.get("api.alsa.pcm.card", props.get("api.alsa.card", ""))))


def sound_device(devices, name):
    """Resolve one exact Pulse node. Never substitute another device."""
    matches = [d for d in devices if d.get("name") == name]
    if not name or name.endswith(".monitor") or len(matches) != 1:
        return None
    d = matches[0]
    props = d.get("properties", {})
    label = f"{name} {d.get('description', '')} {props.get('alsa.card_name', '')}"
    if (re.search("virtual|loopback|snd_aloop|dummy|null_sink", label, re.I)
            or props.get("device.class") in ("monitor", "filter", "abstract")
            or str(props.get("node.virtual")).lower() in ("true", "1") or not alsa_card(props).isdigit()):
        return None
    active = d.get("active_port")
    if any(p.get("name") == active and p.get("availability") in ("not available", "unavailable", "no")
           for p in d.get("ports", [])):
        return None
    device = dict(name=name, description=d.get("description"), port=active, card=alsa_card(props))
    if props.get("object.serial") is not None:
        device["serial"] = str(props["object.serial"])
    return device


def inventory(sink=None, source=None):
    needs = capabilities(Path.home() / ".config/kabelsalat/agents.local.md")
    selected = {k: v for k, v in (("sink", sink), ("source", source)) if v is not None}
    found = dict(bench=needs, arch=platform.machine(), host=platform.node(), kernel=platform.release(), selected=selected)
    if "audio" in needs:
        found["pipewire"] = "pipewire" in probe("pactl", "info").lower()
        found["rtkit"] = bool(probe("busctl", "--no-pager", "status", "org.freedesktop.RealtimeKit1"))
        found["pw_dump"] = bool(shutil.which("pw-dump"))
        found["pw_record"] = bool(shutil.which("pw-record"))
        for kind in ("sink", "source"):
            raw = probe("pactl", "-f", "json", "list", kind + "s")
            try:
                devices = json.loads(raw or "[]")
                name = selected[kind] if kind in selected else probe("pactl", "get-default-" + kind)
                found[kind] = sound_device(devices, name)
                found["available_" + kind + "s"] = [d["name"] for d in devices if sound_device(devices, d.get("name"))]
            except (ValueError, TypeError, AttributeError):
                # Old pactl builds may lack JSON output. Other checks remain eligible.
                found[kind] = None
    if "midi" in needs:
        found["sequencer"] = os.access("/dev/snd/seq", os.R_OK | os.W_OK)
        found["inputs"] = ports(probe("aconnect", "-i"))
        found["outputs"] = ports(probe("aconnect", "-o"))
    if "display" in needs:
        display = os.environ.get("WAYLAND_DISPLAY")
        found["wayland"] = bool(display and (Path(os.environ.get("XDG_RUNTIME_DIR", "")) / display).is_socket())
        found["x11"] = bool(os.environ.get("DISPLAY"))
    return found


def hardware_changed(name, planned):
    if fields := DEVICES.get(name):
        now = inventory(**planned.get("selected", {}))
        return any(planned.get(k) != now.get(k) for k in fields)
    return False


def active_route(dump, pid, device, capture=False):
    """True for an active, exclusive link to the selected card. None while the stream is absent."""
    clients, cards, streams, endpoints = {}, {}, set(), set()
    for obj in dump:
        props = (obj.get("info") or {}).get("props", {})
        if obj["type"].endswith(":Client"):
            clients[str(obj["id"])] = props.get("application.process.id")
        if obj["type"].endswith(":Device"):
            cards[str(obj["id"])] = alsa_card(props)
    stream_name = "kabelsalat-audio-in" if capture else "kabelsalat"
    for obj in dump:
        if not obj["type"].endswith(":Node"):
            continue
        props = (obj.get("info") or {}).get("props", {})
        owner = clients.get(str(props.get("client.id")))
        owners = {str(p) for p in (owner, props.get("application.process.id")) if p is not None}
        if props.get("node.name") == stream_name and owners == {str(pid)}:
            streams.add(str(obj["id"]))
        card = alsa_card(props) or cards.get(str(props.get("device.id")))
        if (props.get("node.name") == device["name"] and card == device["card"]
                and ("serial" not in device or str(props.get("object.serial")) == device["serial"])
                and str(props.get("node.virtual")).lower() not in ("true", "1")):
            endpoints.add(str(obj["id"]))
    local, peer = ("input-node-id", "output-node-id") if capture else ("output-node-id", "input-node-id")
    peers = {str(o["info"][peer]) for o in dump if o["type"].endswith(":Link")
             and o["info"]["state"] == "active" and str(o["info"][local]) in streams}
    return len(endpoints) == 1 and peers == endpoints if peers else None


def port_key(port):
    """Match the app's normalisation of ALSA's transient client numbers."""
    return re.sub(r" \d+:\d+$", "", port)


def breath_channels(manifest, device):
    """Only active breath-to-parameter mappings on this saved hardware input."""
    channels = set()
    for rule in manifest.get("matrix", []):
        if rule.get("source") != {"Hardware": device} or rule.get("enabled") is not True:
            continue
        if any(m.get("cc") in (2, 34) and m.get("target", "PluginParam") in ("PluginParam", "plugin", "plugin_param")
               for m in rule.get("cc_map", [])):
            channel = rule.get("channel")
            if channel is None:
                return set(range(16))
            if type(channel) is int and 0 <= channel < 16:
                channels.add(channel)
    return channels


def prerequisites(issue, hw, args, check=None):
    if not hw["bench"]:
        return ["no bench declaration"]
    if issue in ANCESTOR:
        if sp.run(["git", "merge-base", "--is-ancestor", ANCESTOR[issue], "HEAD"],
                  cwd=ROOT, capture_output=True).returncode:
            return [f"cannot verify ancestor {ANCESTOR[issue]}"]
    needed = []
    checks = {check} if check else set(CHECKS[issue])
    devices = {d for name in checks for d in DEVICES.get(name, ())}
    if "pipewire" in devices and not hw.get("pipewire"):
        needed.append("PipeWire audio bench")
    if checks & ROUTED and not hw.get("pw_dump"):
        needed.append("pw-dump")
    if "audio-in-test" in checks and not hw.get("pw_record"):
        needed.append("pw-record")
    for kind in ("sink", "source"):
        if kind in devices and not hw.get(kind):
            needed.append(f"physical ALSA {kind} matching {hw.get('selected', {}).get(kind, 'system default')}")
    if issue in (486, 525) and "audio-in-test" in checks:
        for kind in ("source", "sink"):
            device = hw.get(kind) or {}
            if not MOTU.search(" ".join(str(s).replace("_", " ") for s in device.values())):
                needed.append("MOTU M2 " + kind)
        if hw.get("source") and hw.get("sink") and hw["source"].get("card") != hw["sink"].get("card"):
            needed.append("input and output on the same M2")
    if "clock-test" in checks and len(hw.get("outputs", [])) < 2:
        needed.append("multiple hardware ALSA MIDI outputs")
    if "sequencer" in devices and not hw.get("sequencer"):
        needed.append("ALSA sequencer on a MIDI bench")
    if "rtkit" in devices and not hw.get("rtkit"):
        needed.append("running RealtimeKit")
    if "wayland" in devices and not hw.get("wayland"):
        needed.append("Wayland desktop")
    if "gallery" in checks:
        if not any(os.environ.get(k) for k in ("SWAYSOCK", "NIRI_SOCKET", "HYPRLAND_INSTANCE_SIGNATURE")):
            needed.append("compositor with a supported focus guard")
        for tool in ("wtype", "grim"):
            if not shutil.which(tool):
                needed.append(tool)
    if issue == 297:
        if hw["arch"] != "x86_64":
            needed.append("x86_64 machine")
        if "midi-test" in checks and not hw.get("inputs"):
            needed.append("hardware MIDI input")
        if "x11" in devices and not hw.get("x11"):
            needed.append("XWayland for plugin editors")
    if issue == 264:
        capture = args.capture_seconds is not None
        if not args.session or not (args.session / "session.json").is_file():
            needed.append("saved Starbreath session")
        if not capture and (not args.midi or not args.midi.is_file()):
            needed.append("captured breath MIDI or explicit --capture-seconds")
        if args.device_id is None or not 0 <= args.device_id < 16:
            needed.append("index of the saved EWI input")
        if not args.ewi_port or args.ewi_port not in hw.get("inputs", []):
            needed.append("exact connected EWI input from inventory")
        if not needed:
            try:
                manifest = json.loads((args.session / "session.json").read_text())
                saved = manifest.get("hw_ports", {}).get(str(args.device_id))
                if not saved or port_key(saved) != port_key(args.ewi_port):
                    needed.append("EWI port matching the saved input")
                if not breath_channels(manifest, args.device_id):
                    needed.append("enabled breath mapping on the saved input")
            except (OSError, ValueError, TypeError, AttributeError):
                needed.append("readable session manifest and port mapping")
            if sum(port_key(s) == port_key(args.ewi_port) for s in hw["inputs"]) > 1:
                needed.append("unambiguous EWI port name")
    return needed


def isolated_env(home, app=False):
    """Give apps fresh preferences, caches and sessions. Keep device access."""
    env = {k: v for k, v in os.environ.items() if not k.startswith(("KABELSALAT_", "KSALAT_"))}
    env.update(HOME=str(home), XDG_CONFIG_HOME=str(home / ".config"), XDG_CACHE_HOME=str(home / ".cache"),
               XDG_DATA_HOME=str(home / ".local/share"), XDG_STATE_HOME=str(home / ".local/state"),
               KABELSALAT_SANDBOX="1", KABELSALAT_WATCHDOG="0")
    # Standard home plugin directories would otherwise disappear with HOME.
    for key, sub in (("CLAP_PATH", ".clap"), ("VST3_PATH", ".vst3"), ("LV2_PATH", ".lv2")):
        path = Path.home() / sub
        if path.is_dir():
            default = "/usr/lib/lv2:/usr/local/lib/lv2" if key == "LV2_PATH" else ""
            env[key] = os.pathsep.join(filter(None, (env.get(key, default), str(path))))
    if (auth := Path.home() / ".Xauthority").is_file():
        env.setdefault("XAUTHORITY", str(auth))
    if app:
        # The app owns its own socket and cannot replace a running player's.
        runtime = Path(env["XDG_RUNTIME_DIR"])
        private = home / "runtime"
        private.mkdir(mode=0o700)
        env.update(XDG_RUNTIME_DIR=str(private), WAYLAND_DISPLAY=str(runtime / env["WAYLAND_DISPLAY"]))
        env.setdefault("PIPEWIRE_RUNTIME_DIR", str(runtime))
        env.setdefault("PULSE_SERVER", "unix:" + str(runtime / "pulse/native"))
    return env


class Missing(Exception):
    """The check has no eligible measurement."""


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def validate_capture(events, seconds, channels):
    """Reject partial notes, other channels and system messages before writing any bytes."""
    require(isinstance(events, list) and 0 < len(events) <= 100_000, "empty or oversized MIDI capture")
    held, played, breath, seen = set(), set(), set(), set()
    last = 0
    for event in events:
        require(isinstance(event, dict) and event.keys() == {"ms", "bytes"}, "malformed MIDI event")
        ms, data = event["ms"], event["bytes"]
        require(type(ms) is int and last <= ms < seconds * 1000, "MIDI timestamp outside capture window or unordered")
        last = ms
        require(isinstance(data, list) and data and all(type(b) is int for b in data)
                and 0x80 <= data[0] <= 0xef and all(0 <= b < 128 for b in data[1:]), "invalid MIDI channel message")
        kind, ch = data[0] & 0xf0, data[0] & 15
        require(len(data) == (2 if kind in (0xc0, 0xd0) else 3), "incomplete MIDI channel message")
        require(ch in channels, "no saved breath mapping on a captured channel")
        seen.add(ch)
        key = ch, data[1]
        if kind == 0x90 and data[2]:
            require(key not in held, "overlapping note-on without release")
            held.add(key)
            played.add(ch)
        elif kind in (0x80, 0x90):
            require(key in held, "note-off without matching note-on")
            held.remove(key)
        elif kind == 0xb0 and data[1] == 2 and data[2]:
            breath.add(ch)
    require(played and not held, "need a complete press and release")
    require(seen == played == breath, "need positive CC2 breath and notes on every captured channel")
    return sum(1 << ch for ch in played)


def capture_midi(binary, args, home, out, hw, record):
    seconds = args.capture_seconds
    manifest = args.session / "session.json"
    require(not prerequisites(264, hw, args) and not hardware_changed("breath", hw), "EWI setup changed before capture")
    channels = breath_channels(json.loads(manifest.read_text()), args.device_id)
    cmd = [binary, "capture-midi", "--port", args.ewi_port, "--seconds", str(seconds)]
    record["capture_command"] = cmd
    # Never merge capture stdout into the ordinary command log, including on failure.
    result = sp.run(cmd, cwd=ROOT, stdin=sp.DEVNULL, stdout=sp.PIPE, stderr=sp.DEVNULL,
                    env=isolated_env(home), timeout=seconds + 10)
    require(result.returncode == 0, f"MIDI capture failed (exit {result.returncode})")
    require(not hardware_changed("breath", hw) and file_digest(manifest) == record["session_json_sha256"],
            "EWI input, audio output or session changed during capture")
    try:
        events = json.loads(result.stdout)
    except ValueError:
        raise ValueError("invalid capture response") from None
    record["capture_channel_mask"] = validate_capture(events, seconds, channels)
    path = out / "ewi-midi.json"
    with open(path, "x", opener=lambda name, flags: os.open(name, flags, 0o600)) as f:
        json.dump(events, f, separators=(",", ":"))
    record["capture_events"] = len(events)
    return path


def live_report(output):
    return json.loads(next((line for line in reversed(output.splitlines()) if line.startswith("{")), "{}"))


def require_clock(run):
    samples = run.get("pipewire_clock_samples")
    blocks = run.get("blocks")
    require(type(blocks) is int and blocks > 0 and type(samples) is int and samples >= max(2, blocks * 99 // 100),
            "incomplete PipeWire clock measurements")


def live_result(name, output, policies):
    value = live_report(output)
    passes = [value] if name == "dexed" else [value, value["unmapped"]]
    for run in passes:
        require(run.get("passed") is True and run.get("seconds", 0) >= 60, "incomplete live-input run")
        require_clock(run)
        require(run.get("plugin_late_blocks") == 0 and run.get("xruns") == 0, "late blocks or xruns")
        require(run.get("budget_overruns") == 0 and run.get("render_max_us", 0) > 0, "missing or over-budget render")
        require(run["backend"] == "pipewire" and not run["worker_failed"] and not run["disconnected"],
                "unexpected backend or failed worker")
        require(run["events"] > 0 and run["frames"] >= 60 * run["sample_rate"] * 0.99 and run["quantum"] > 0,
                "missing MIDI or audio callbacks")
    if name == "dexed":
        require(value.get("host_realtime") is True and value.get("host_policy") in (os.SCHED_RR, os.SCHED_FIFO),
                "render thread not observed at RT priority during Dexed playback")
        active = [v for v in value["voices"] if v["plugin_id"] == "com.digital-suburban.dexed" and v["peak"] > 1e-5]
        require(active, "no active Dexed voice")
        for v in active:
            pid = v["worker_pid"]
            require(pid in policies and policies[pid]["class"] in ("RR", "FF"), "Dexed worker not observed at RT priority")
    else:
        active = set(value["breath_targets"])
        for run in passes:
            active &= {v["node"] for v in run["voices"] if "starbreath" in v["plugin_id"].lower() and v["peak"] > 1e-5}
        require(active and value["channel_mask"] and value["events"] == value["unmapped"]["events"],
                "missing mapped or unmapped Starbreath comparison")
    return value


def editors(text):
    rows = {}
    for plugin, result in re.findall(r"^(?:editor-test|lv2-ui-test) (.+?): (PASS .*|FAIL .*|SKIP .*|no X11 editor)$", text, re.M):
        if not plugin.startswith("urn:kabelsalat:fixture:"):
            rows[plugin] = result
    return rows


def evaluate(name, text, rc, policies=None):
    if rc:
        raise ValueError(f"exit {rc}")
    if re.search(r"\bSKIP(?:PED)?\b|: no X11 editor", text):
        raise Missing("CLI skipped at least one check")
    if name in FILTERS:
        for case in FILTERS[name][1]:
            require(f"{case} ... ok" in text, f"missing passing test {case}")
        require("test result: ok." in text, "missing test result")
    elif name == "monitor-latency-test":
        m = re.search(r"round trip ([\d.]+) ms \(median of (\d+) passes, (\d+) Hz, (\d+)-frame buffer, attempt (\d+)\)", text)
        # A previous attempt can also print its ring state while retrying.
        ring = m and re.search(r"ring: (\d+) dropped, (\d+) starved", text[m.end():])
        require(m and ring and "monitor-latency-test: OK" in text, "missing latency or ring measurements")
        require(0 < float(m[1]) < 40 and int(m[2]) >= 16 and int(m[3]) > 0 and int(m[4]) > 0,
                "monitoring return or timing budget")
        return dict(median_ms=float(m[1]), returns=int(m[2]), rate_hz=int(m[3]), quantum=int(m[4]),
                    attempt=int(m[5]), dropped=int(ring[1]), starved=int(ring[2]))
    elif name == "audio-in-test":
        streams = {}
        if "input batches:" in text:
            rate = re.search(r"sample rate: (48000) Hz, quantum: ([1-9]\d*) frames", text)
            require(rate, "missing rate or quantum")
            streams.update(rate_hz=int(rate[1]), quantum=int(rate[2]))
            for side, unit in (("input", "batches"), ("output", "callbacks")):
                count = re.search(rf"^{side} {unit}: ([1-9]\d*)$", text, re.M)
                require(count, f"missing {side} {unit}")
                streams[side] = {unit: int(count[1])}
            frames = re.search(r"input frames: (\d+), output frames: (\d+), seconds: ([\d.]+)", text)
            if frames:
                streams["input"]["frames"] = int(frames[1])
                streams["output"]["frames"] = int(frames[2])
                streams["seconds"] = float(frames[3])
        else:
            for side in ("input", "output"):
                m = re.search(rf"{side} stream latency .*: +([\d.]+) ms \(([1-9]\d*) callbacks\)", text)
                require(m, f"no {side} callback timings")
                streams[side] = dict(latency_ms=float(m[1]), callbacks=int(m[2]))
        ring = re.search(r"ring: (\d+) dropped \(full\), (\d+) starved \(empty\), (\d+) drift corrections, fill (\d+)", text)
        require("audio-in-test: OK" in text and ring, "missing stream evidence")
        streams["ring"] = dict(dropped=int(ring[1]), starved=int(ring[2]), drift=int(ring[3]), fill=int(ring[4]))
        return streams
    elif name == "audio-test":
        require("P0 audio path: OK (0 errors, 0 xruns)" in text, "audio stream errors")
    elif name == "stage-soak":
        require("stage-soak: PASS" in text, "missing backing playback check")
    elif name == "clock-test":
        transport = re.search(r"Continue=true SPP=(\d+) \(want (\d+)\)", text)
        jitter = re.search(r"p95 ([\d.]+) ms, worst ([\d.]+) ms \(Start \+ Stop seen\)", text)
        summary = re.search(r"clock-test: OK .*ticks ([1-9]\d*) starts ([1-9]\d*) dropped 0 alsa ok$", text, re.M)
        require(transport and transport[1] == transport[2] and jitter and summary, "clock transport or delivery failure")
        return dict(ticks=int(summary[1]), starts=int(summary[2]), spp=int(transport[1]), dropped=0,
                    jitter_p95_ms=float(jitter[1]), jitter_max_ms=float(jitter[2]))
    elif name == "sandbox-test":
        require(re.search(r"\b0 of 1500 plugin blocks late .*host thread realtime: true, worker audio thread policy: .*\(realtime: true\)", text)
                and "sandbox-test: PASS" in text, "realtime priority or deadline failure")
        return dict(host_realtime=True, worker_realtime=True, blocks=1500, late=0)
    elif name == "midi-test":
        m = re.search(r"received: ([1-9]\d*) events .* 0 dropped", text)
        require("midi-test: PASS" in text and m, "MIDI loopback failure")
        return dict(events=int(m[1]), dropped=0)
    elif name == "editor-test":
        rows = editors(text)
        if not rows:
            raise Missing("no installed plugin editor verified")
        require("=== editor-test PASS ===" in text and all(s.startswith("PASS") for s in rows.values()), "editor failure")
    elif name in ("dexed", "breath"):
        return live_result(name, text, policies or {})
    else:
        require(f"{name}: OK" in text, "missing success marker")
    return {}


def playback(report):
    """The short backing run is separate from the four-hour release gate."""
    hw, stats = report["machine"], report["measurements"]
    require(report["state"] == "passed" and hw["backend"] == "pipewire", "playback requires a live PipeWire run")
    require_clock(stats)
    require(hw["arch"] == "x86_64" and stats["elapsed_seconds"] >= 45, "incomplete x86_64 playback test")
    require(stats["songs_checked"] >= 20 and stats["pedal_changes"] >= 19, "not all songs played")
    require(stats["xruns"] == stats["stuck_notes"] == stats["worker_crashes"] == stats["plugin_late_blocks"] == 0,
            "backing worker, audio or note delivery failure")
    return dict(effect=report["effect"], device=hw["device"], quantum=stats["last_quantum"], songs=stats["songs_checked"],
                pipewire_clock_samples=stats["pipewire_clock_samples"],
                pedal_changes=stats["pedal_changes"], xruns=stats["xruns"], plugin_late_blocks=stats["plugin_late_blocks"])


def stop_group(p):
    """Only stop a process group created for this invocation."""
    for sig in (signal.SIGTERM, signal.SIGKILL):
        try:
            os.killpg(p.pid, sig)
            p.wait(timeout=3)
            return
        except ProcessLookupError:
            p.wait()
            return
        except sp.TimeoutExpired:
            continue


def worker_policy(pid, app_pid):
    table = probe("ps", "-L", "-o", "pid=,ppid=,cls=,rtprio=,comm=", "-p", str(pid))
    for line in table.splitlines():
        fields = line.split()
        if len(fields) == 5 and fields[:2] == [str(pid), str(app_pid)] and fields[-1] == "kabelsalat-work":
            return {"class": fields[2], "rtprio": fields[3], "thread": fields[4]}


def sample_routes(routes, pid, output):
    """Observe both directions in the same graph snapshot and count each comparison pass separately."""
    routes["app_pid"] = pid
    phase = "1"
    if "2" in routes["samples"]:
        passes = re.findall(rb"live-input-test: pass ([12])\b", output)
        if not passes:
            return
        phase = passes[-1].decode()
    if "source" in routes:
        match = re.search(rb"audio-in-test: capture pid ([1-9]\d*)", output)
        if not match:
            return
        routes["capture_pid"] = int(match[1])
    dump = json.loads(probe("pw-dump"))
    playback = active_route(dump, pid, routes["sink"])
    require(playback is not False, "unexpected link from app to a different or stale output")
    if "source" in routes:
        capture = active_route(dump, routes["capture_pid"], routes["source"], capture=True)
        require(capture is not False, "unexpected link from a different or stale input to pw-record")
        if not capture:
            return
    if playback:
        routes["samples"][phase] += 1


def execute(cmd, env, timeout, policies=None, routes=None):
    """Keep ps tied to the children of this probe, never the running stage app."""
    with sp.Popen(cmd, cwd=ROOT, stdin=sp.DEVNULL, stdout=sp.PIPE, stderr=sp.STDOUT,
                  start_new_session=True, env=env) as p:
        end = time.monotonic() + timeout
        try:
            while True:
                left = end - time.monotonic()
                if left <= 0:
                    raise ValueError(f"timeout after {timeout} seconds")
                try:
                    interval = (1 if "source" in routes else 5) if routes else left
                    output = p.communicate(timeout=min(left, interval))[0]
                    return p.returncode, output.decode(errors="replace")
                except sp.TimeoutExpired as e:
                    if routes is not None:
                        sample_routes(routes, p.pid, e.output or b"")
                    if policies is not None:
                        for worker in re.findall(rb"live-input-test: worker (\d+)", e.output or b""):
                            pid = int(worker)
                            if pid not in policies and (policy := worker_policy(pid, p.pid)):
                                policies[pid] = policy
        finally:
            if p.poll() is None:
                stop_group(p)
                # A timed-out process cannot run the Rust null sink destructor.
                if cmd[-1] == "monitor-latency-test":
                    for line in probe("pactl", "list", "short", "modules").splitlines():
                        fields = line.split()
                        if fields[1:3] == ["module-null-sink", f"sink_name=ksalat-lat-{p.pid}"]:
                            probe("pactl", "unload-module", fields[0])


def has_focus(pid):
    if os.environ.get("NIRI_SOCKET"):
        wins = json.loads(probe("niri", "msg", "-j", "windows") or "[]")
        return any(w["pid"] == pid and w["is_focused"] and w["app_id"] == "kabelsalat" for w in wins)
    if os.environ.get("SWAYSOCK"):
        tree = json.loads(probe("swaymsg", "-r", "-t", "get_tree") or "{}")

        def visit(w):
            if w.get("focused") and w.get("pid") == pid and w.get("app_id") == "kabelsalat":
                return True
            return any(visit(c) for c in w.get("nodes", []) + w.get("floating_nodes", []))
        return visit(tree)
    win = json.loads(probe("hyprctl", "activewindow", "-j") or "{}")
    return win.get("pid") == pid and win.get("class") == "kabelsalat"


def gallery(binary, home, out, record):
    """Collect both real window buffers. A vision review decides the layout assertions."""
    with sp.Popen([binary, "app"], cwd=ROOT, env=isolated_env(home, app=True), stdin=sp.DEVNULL,
                  stdout=sp.DEVNULL, stderr=sp.DEVNULL, start_new_session=True) as app:
        def interact(*cmd):
            if app.poll() is not None:
                raise ValueError("bench app exited")
            if not has_focus(app.pid):
                raise Missing("bench app lost focus, no input sent")
            record["actions"].append(list(cmd))
            sp.run(cmd, check=True, timeout=10, cwd=ROOT, capture_output=True)
            time.sleep(0.35)

        def chord(key, shift=False):
            modifiers = ["ctrl", "shift"] if shift else ["ctrl"]
            interact("wtype", *[s for m in modifiers for s in ("-M", m)], "-k", key,
                     *[s for m in reversed(modifiers) for s in ("-m", m)])

        record.update(actions=[], screenshots=[])
        try:
            end = time.monotonic() + 40
            while app.poll() is None and not has_focus(app.pid) and time.monotonic() < end:
                time.sleep(0.25)
            time.sleep(1)
            chord("k")
            chord("9")
            chord("k")
            for name in ("Layer one", "Layer two"):
                chord("s", shift=True)
                chord("a")
                interact("wtype", name)
                interact("wtype", "-k", "Return")
                manifest = home / "kabelsalat-rig-presets" / f"{name}.ksalat-rig/rig.json"
                deadline = time.monotonic() + 5
                while not manifest.is_file() and app.poll() is None and time.monotonic() < deadline:
                    time.sleep(0.1)
                require(manifest.is_file(), f"Save rack did not create {name}")
            for stem in ("rack-buttons", "saved-racks"):
                if stem == "saved-racks":
                    chord("o", shift=True)
                time.sleep(0.6)
                path = out / (stem + ".png")
                interact("scripts/shot.sh", str(path), str(app.pid))
                image = path.read_bytes()
                require(image.startswith(b"\x89PNG\r\n\x1a\n"), "capture was not a PNG")
                record["screenshots"].append({"path": str(path), "sha256": hashlib.sha256(image).hexdigest()})
            record.update(state="review", reason="vision review required for labels, selection, cards and clipping")
        finally:
            stop_group(app)


def command(name, binary, args, hw):
    if name in FILTERS:
        first, *extra = FILTERS[name][0]
        return ["cargo", "test", "--locked", "--bin", "kabelsalat", first, "--", *extra, "--test-threads=1"]
    if name in ("dexed", "breath"):
        mode = ["--dexed"] if name == "dexed" else [
            "--compare-breath", "--session", str(args.session.resolve()),
            "--midi", str(args.midi.resolve()), "--device-id", str(args.device_id)]
        if name == "breath" and getattr(args, "ewi_buffer", None) is not None:
            mode.extend(["--buffer", str(args.ewi_buffer)])
        return [binary, "live-input-test", *mode, "--seconds", "60", "--backend", "pipewire", "--device", hw["sink"]["name"]]
    if name == "audio-in-test":
        return [binary, name, "--source", hw["source"]["name"], "--sink", hw["sink"]["name"]]
    return [binary, "app" if name == "gallery" else name]


def run_check(name, binary, args, home, out, hw):
    start = time.monotonic()
    record = dict(state="failed")
    try:
        if name == "breath":
            record["input"] = args.ewi_port
            record["session_json_sha256"] = file_digest(args.session / "session.json")
            if args.capture_seconds is not None:
                args.midi = capture_midi(binary, args, home, out, hw, record)
                record["capture_sha256"] = file_digest(args.midi)
            else:
                manifest = json.loads((args.session / "session.json").read_text())
                channels = breath_channels(manifest, args.device_id)
                raw = args.midi.read_bytes()
                events = json.loads(raw)
                record["capture_channel_mask"] = validate_capture(events, 60, channels)
                record["capture_events"] = len(events)
                record["capture_sha256"] = hashlib.sha256(raw).hexdigest()
        cmd = command(name, binary, args, hw)
        if name == "stage-soak":
            cmd.extend([str(out / "playback"), "--seconds", "45", "--backend", "pipewire", "--device", hw["sink"]["name"]])
        record["command"] = cmd
        if name == "gallery":
            gallery(binary, home, out, record)
        else:
            policies = {} if name in ("dexed", "breath") else None
            env = dict(os.environ) if name in FILTERS else isolated_env(home)
            env.pop("KABELSALAT_SHOW_OUTPUT", None)
            if name == "audio-test":
                # This test measures callback timing. Keep its output silent.
                env["KSALAT_FREQ"] = "0"
                record["env"] = {"KSALAT_FREQ": "0"}
            timeout = 1800 if name in FILTERS or name == "editor-test" else 360
            routes = None
            if name in ROUTED:
                routes = record["routes"] = dict(sink=hw["sink"], samples={"1": 0})
                if name == "audio-in-test":
                    routes["source"] = hw["source"]
                if name == "breath":
                    routes["samples"]["2"] = 0
            rc, output = execute(cmd, env, timeout, policies, routes)
            if policies is not None:
                record["worker_ps"] = policies
            record["exit"] = rc
            # Keep full plugin and failure evidence locally, separate from the issue summary.
            if name != "breath":
                (out / f"{name}.log").write_text(output)
                record["log"] = f"{name}.log"
            if name in ("dexed", "breath") and rc:
                record["measurements"] = live_report(output)
            if name == "editor-test":
                record["editors"] = editors(output)
            if name == "midi-test" and not rc:
                inputs = output.partition("ALSA-seq output ports:")[0]
                record["inputs"] = [s for s in hw["inputs"] if s in inputs]
                if not record["inputs"]:
                    raise Missing("midir did not enumerate any of the physical ALSA inputs")
            record["measurements"] = evaluate(name, output, rc, policies)
            if name == "breath":
                result = record["measurements"]
                require(result["channel_mask"] == record["capture_channel_mask"]
                        and all(p["events"] == record["capture_events"] and p["source_device_id"] == args.device_id
                                for p in (result, result["unmapped"]))
                        and file_digest(args.midi) == record["capture_sha256"]
                        and file_digest(args.session / "session.json") == record["session_json_sha256"],
                        "EWI replay did not match the captured input and session")
            if name == "stage-soak":
                record["measurements"] = playback(json.loads((out / "playback/report.json").read_text()))
            if routes is not None:
                require(all(count >= 2 for count in routes["samples"].values()),
                        "fewer than two active PipeWire route observations in a pass")
                if name != "audio-in-test":
                    result = record["measurements"]
                    passes = [result, result["unmapped"]] if name == "breath" else [result]
                    require(all(run["device"] == routes["sink"]["name"] for run in passes),
                            "reported playback device does not match the selected output")
            record["state"] = "passed"
    except Missing as e:
        record.update(state="skipped", reason=str(e))
    except (OSError, ValueError, TypeError, KeyError, sp.SubprocessError) as e:
        record["reason"] = str(e)
    record["elapsed_seconds"] = round(time.monotonic() - start, 3)
    return record


def outcome(states):
    for state in ("failed", "skipped", "review", "pending"):
        if state in states:
            return state
    return "passed" if states and all(s == "passed" for s in states) else "pending"


def publish(out, report):
    for i, ticket in report["tickets"].items():
        if "reason" not in ticket:
            ticket["state"] = outcome([
                "skipped" if name in ticket.get("blocked", {}) else report["checks"].get(name, {}).get("state", "pending")
                for name in ticket["checks"]
            ])
    report["state"] = outcome([t["state"] for t in report["tickets"].values()])
    temp = out / "report.tmp"
    temp.write_text(json.dumps(report, indent=2, ensure_ascii=False) + "\n")
    temp.replace(out / "report.json")


def file_digest(path):
    with open(path, "rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def schedule(args, hw):
    """Run each eligible probe once. A shared result cannot clear another ticket's prerequisites."""
    tickets, todo = {}, {}
    for i in dict.fromkeys(args.issues):
        # The old CPAL timing test can only address the system default.
        # Explicit output checks use the named duplex probe and stage playback.
        checks = [n for n in CHECKS[i] if n != "audio-test" or args.sink is None]
        ticket = tickets[i] = dict(state="pending", checks=checks, blocked={})
        for name in checks:
            if reasons := prerequisites(i, hw, args, name):
                ticket["blocked"][name] = ", ".join(reasons)
            else:
                todo[name] = None
        if ticket["blocked"]:
            ticket["state"] = "skipped"
    return tickets, list(todo)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--issues", type=int, nargs="+", choices=list(CHECKS), default=list(CHECKS))
    parser.add_argument("--run", action="store_true", help="build once and run eligible checks")
    parser.add_argument("--out", type=Path, help="new directory for the evidence (required with --run)")
    parser.add_argument("--sink", help="exact physical PipeWire output name (otherwise the current default)")
    parser.add_argument("--source", help="exact physical PipeWire input name (otherwise the current default)")
    parser.add_argument("--session", type=Path, help="original .ksalat EWI session (#264)")
    midi = parser.add_mutually_exclusive_group()
    midi.add_argument("--midi", type=Path, help="captured raw MIDI JSON (#264)")
    midi.add_argument("--capture-seconds", type=int, help="capture the selected EWI for 2–55 seconds (#264 only)")
    parser.add_argument("--device-id", type=int, help="saved input index (#264)")
    parser.add_argument("--ewi-buffer", type=int, choices=[64, 128, 256, 512, 1024, 2048],
                        help="requested frames per callback for the two EWI passes (default 256)")
    parser.add_argument("--ewi-port", help="full connected ALSA input from the inventory (#264)")
    args = parser.parse_args()
    if args.ewi_buffer is not None and 264 not in args.issues:
        parser.error("--ewi-buffer only applies to issue 264")
    if args.run and not args.out:
        parser.error("--run requires --out")
    if args.capture_seconds is not None:
        if not 2 <= args.capture_seconds <= 55 or not args.run or args.issues != [264]:
            parser.error("--capture-seconds requires 2–55 seconds, --run and --issues 264 only")
        if not args.session or args.device_id is None or not args.ewi_port:
            parser.error("--capture-seconds requires --session, --device-id and --ewi-port")
        if args.out.resolve().is_relative_to(ROOT) and not args.out.resolve().is_relative_to(ROOT / "target"):
            parser.error("keep private captures under target/ or outside the checkout")
    for key in ("out", "session", "midi"):
        if path := getattr(args, key):
            setattr(args, key, path.resolve())
    os.chdir(ROOT)
    hw = inventory(sink=args.sink, source=args.source)
    commit = probe("git", "rev-parse", "HEAD")
    tickets, todo = schedule(args, hw)
    report = dict(format=1, commit=commit, machine=hw, started=datetime.datetime.now(datetime.timezone.utc).isoformat(),
                  tickets=tickets, checks={})
    if not args.run:
        print(json.dumps(report, indent=2, ensure_ascii=False))
        return 0
    if todo:
        require(commit and not sp.check_output(["git", "status", "--porcelain"]), "use a clean bench worktree")
        require(sp.check_output(["git", "branch", "--show-current"]).strip() != b"main", "use a detached bench worktree")
    out = args.out
    out.mkdir(mode=0o700, parents=True, exist_ok=False)
    publish(out, report)
    if todo:
        build = ["cargo", "build", "--locked", "--bin", "kabelsalat"]
        start = time.monotonic()
        rc, output = execute(build, None, 3600)
        (out / "build.log").write_text(output)
        report["build"] = dict(command=build, exit=rc, elapsed_seconds=round(time.monotonic() - start, 3))
        if rc:
            for t in report["tickets"].values():
                if any(n not in t["blocked"] for n in t["checks"]):
                    t.update(state="failed", reason="build failed, see build.log")
        publish(out, report)
        require(not rc, f"build failed, see {out / 'build.log'}")
        metadata = probe("cargo", "metadata", "--locked", "--no-deps", "--format-version", "1")
        binary = str(Path(json.loads(metadata)["target_directory"]) / "debug/kabelsalat")
        report["build"]["sha256"] = file_digest(binary)
        with tempfile.TemporaryDirectory(prefix="ksalat-bench-") as tmp:
            for name in todo:
                home = Path(tmp) / name
                home.mkdir()
                # A build can take minutes. Recheck before each device test
                # and reject evidence if the setup changed during it.
                if hardware_changed(name, hw):
                    check = dict(state="skipped", reason="hardware changed before test")
                else:
                    check = run_check(name, binary, args, home, out, hw)
                    if check["state"] == "passed" and hardware_changed(name, hw):
                        check.update(state="skipped", reason="hardware changed during test")
                report["checks"][name] = check
                print(name, check["state"], check.get("reason", ""), flush=True)
                publish(out, report)
        if file_digest(binary) != report["build"]["sha256"] or probe("git", "rev-parse", "HEAD") != commit:
            for ticket in report["tickets"].values():
                if ticket["state"] != "skipped":
                    ticket.update(state="failed", reason="binary or revision changed during bench run")
            publish(out, report)
    print(out / "report.json")
    return 0 if report["state"] == "passed" else 1 if report["state"] == "failed" else 2


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, KeyError, sp.SubprocessError) as error:
        sys.exit(f"stage-bench: {error}")
