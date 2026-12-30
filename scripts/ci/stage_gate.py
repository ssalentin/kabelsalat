#!/usr/bin/env python3
"""Record a four-hour live run or validate the evidence for releases from 1.0."""
import argparse
import datetime
import hashlib
import json
import math
import os
from pathlib import Path
import re
import runpy
import subprocess as sp
import sys
import tempfile
import time
import tomllib
from types import SimpleNamespace

ROOT = Path(__file__).resolve().parents[2]
REPORT = "docs/stage-soak.json"
BLOCKERS = ("bug", "bench", "bench-failed", "nightly-failed")
SECONDS = 4 * 3600
bench = SimpleNamespace(**runpy.run_path(str(ROOT / "scripts/stage-bench.py")))
require = bench.require


def git(*args):
    return sp.check_output(["git", *args], text=True).strip()


def integer(v, minimum=0):
    return type(v) is int and v >= minimum


def validate(report, *, public=False):
    """Check the measurements themselves. A passed short or offline run is insufficient."""
    m, s, b = report["machine"], report["measurements"], report["bench"]
    require(report["format"] == 1 and report["state"] == "passed" and report["error"] is None,
            "need a completed stage-soak report")
    require(re.fullmatch("[0-9a-f]{40}", b["commit"]) and m["source_commit"] == b["commit"]
            and re.fullmatch("[0-9a-f]{64}", b["binary_sha256"]), "missing or mismatched build identity")
    model = "model" if public else "hostname"
    require(m["os"] == "linux" and m["arch"] in ("x86_64", "aarch64")
            and all(isinstance(m.get(k), str) and m[k].strip() for k in (model, "cpu", "application_version")),
            "missing machine details")
    sink = b["sink"]
    if public:
        require("hostname" not in m and set(sink) == {"label", "card", "name"}
                and isinstance(sink["label"], str) and sink["label"].strip()
                and re.fullmatch(r"alsa_output\.sha256:[0-9a-f]{64}", sink["name"]),
                "submit the public hardware report, without host, USB or port identifiers")
    require(m["requested_backend"] == m["backend"] == "pipewire"
            and m["requested_device"] == m["device"] == sink["name"]
            and sink["name"].startswith("alsa_output.") and sink["card"].isdigit()
            and not re.search("virtual|loopback|snd_aloop|dummy|null_sink", str(sink), re.I)
            and integer(b["active_route_samples"], (SECONDS // 60) * 95 // 100),
            "no sustained PipeWire route to a named physical interface")
    bench.require_clock(s)
    require(report["sample_rate"] == 48000 and integer(m["quantum"], 1) and integer(s["last_quantum"], 1),
            "missing audio configuration")
    require(report["songs"] == 20 and report["effect"] == "org.surge-synth-team.surge-xt-fx"
            and len(m["worker_pids"]) == 2 and all(integer(p, 1) for p in m["worker_pids"])
            and len(set(m["worker_pids"])) == 2, "need the prepared show and two sandboxed effects")
    seconds, elapsed = m["requested_seconds"], s["elapsed_seconds"]
    require(integer(seconds, SECONDS) and math.isfinite(elapsed) and elapsed >= seconds
            and integer(s["frames"]) and 0.99 <= s["frames"] / (elapsed * 48000) <= 1.01,
            "need four hours of continuous audio")
    cycles = seconds // (20 * 30)  # stage-soak schedules 30 seconds per song
    require(s["songs_checked"] == 20 * cycles and integer(s["pedal_changes"], 19 * cycles)
            and all(integer(s[k], 20 * cycles) for k in ("chart_changes", "timed_changes", "layered_attacks"))
            and integer(s["peak_held_notes"], 2), "incomplete song, pedal, chart or layer coverage")
    for key in ("xruns", "budget_overruns", "worker_crashes", "plugin_late_blocks",
                "observations_lost", "final_held_notes", "stuck_notes"):
        require(integer(s[key]) and s[key] == 0, f"{key} must be a measured zero")
    hist = s["render_histogram"]
    require(integer(s["blocks"], 1) and integer(s["render_max_us"], 1)
            and len(hist) == 16 and all(integer(n) for n in hist) and sum(hist) == s["blocks"],
            "incomplete render budget measurements")
    start, end = s["memory_start_kib"], s["memory_end_kib"]
    require(integer(start, 1) and integer(end, 1) and integer(s["memory_peak_kib"], max(start, end))
            and report["rss_growth_kib"] == end - start <= 16 * 1024,
            "missing RSS measurements or more than 16 MiB growth after warmup")


def public_report(report, model, interface):
    """Validate the original route before removing hostnames and USB identifiers."""
    validate(report)
    machine, evidence = report["machine"].copy(), report["bench"].copy()
    del machine["hostname"]
    machine["model"] = model
    sink = evidence["sink"]
    # Preserve the endpoint identity for comparison with the local evidence.
    name = "alsa_output.sha256:" + hashlib.sha256(sink["name"].encode()).hexdigest()
    evidence["sink"] = dict(label=interface, card=sink["card"], name=name)
    machine["device"] = machine["requested_device"] = name
    result = dict(report, machine=machine, bench=evidence)
    validate(result, public=True)
    return result


def hardware_label(*paths, default):
    for path in paths:
        try:
            label = Path(path).read_text().strip("\x00 \r\n\t")
            if label:
                return label
        except (OSError, UnicodeError):
            pass
    return default


def check_source(machine):
    """Allow the release writer's version bump, but no library, asset or source changes."""
    rev = machine["source_commit"]
    git("merge-base", "--is-ancestor", rev, "HEAD")
    changed = git("diff", "--name-only", rev, "--", "src", "assets", "instruments", "build.rs",
                  ".cargo", "rust-toolchain*", "docs/examples")
    require(not changed, f"source changed since the hardware run, repeat it for this revision\n{changed}")
    for path in ("Cargo.toml", "Cargo.lock"):
        before = tomllib.loads(git("show", f"{rev}:{path}"))
        after = tomllib.loads(Path(path).read_text())

        def package(doc):
            if path == "Cargo.toml":
                return doc["package"]
            return next(p for p in doc["package"] if p["name"] == "kabelsalat")

        require(package(before)["version"] == machine["application_version"], "incorrect tested version")
        package(before)["version"] = package(after)["version"]
        require(before == after, f"{path} changed beyond the release version, repeat the soak")


def record(out, sink_name=None, model=None, interface=None):
    hw = bench.inventory(sink=sink_name)
    require(hw.get("pipewire") and hw.get("sink"), "need an audio bench with the selected physical PipeWire output")
    require(not git("branch", "--show-current") and not git("status", "--porcelain"),
            "use a clean detached bench worktree")
    rev, sink = git("rev-parse", "HEAD"), hw["sink"]
    require(sink["name"].startswith("alsa_output.") and bench.probe("pw-dump"),
            "need pw-dump and an ALSA output node")
    if out.is_relative_to(ROOT):
        require(sp.run(["git", "check-ignore", "-q", out / "bench.json"]).returncode == 0,
                "write evidence under target/ or outside the worktree")
    out.mkdir(parents=True, mode=0o700)
    env = dict(os.environ, KABELSALAT_COMMIT=rev)
    env.setdefault("CARGO_TARGET_DIR", str(Path.home() / ".cache/ksalat-stage-target"))
    with (out / "build.log").open("w") as log:
        sp.run(["cargo", "build", "--locked", "--bin", "kabelsalat"], env=env, check=True,
               stdout=log, stderr=sp.STDOUT, timeout=3600)
    binary = Path(env["CARGO_TARGET_DIR"]) / "debug/kabelsalat"
    evidence = dict(commit=rev, binary_sha256=bench.file_digest(binary), sink=sink, active_route_samples=0,
                    started=datetime.datetime.now(datetime.timezone.utc).isoformat())
    (out / "bench.json").write_text(json.dumps(evidence, indent=2))
    cmd = [binary, "stage-soak", out / "soak", "--backend", "pipewire", "--device", sink["name"]]
    require(not bench.hardware_changed("stage-soak", hw), "output changed during build")
    with tempfile.TemporaryDirectory(prefix="ksalat-soak-") as home, (out / "soak.log").open("w") as log:
        with sp.Popen(cmd, stdin=sp.DEVNULL, env=bench.isolated_env(Path(home)), start_new_session=True,
                      stdout=log, stderr=sp.STDOUT) as p:
            finish = time.monotonic() + SECONDS
            try:
                while True:
                    try:
                        require(p.wait(timeout=60) == 0, f"stage-soak failed, see {out}/soak.log")
                        break
                    except sp.TimeoutExpired:
                        now = time.monotonic()
                        require(now < finish + 180, "stage-soak timed out")
                        if now >= finish:
                            # The stream may have closed while its report is being written.
                            continue
                        require(bench.active_route(json.loads(bench.probe("pw-dump")), p.pid, sink),
                                "no active route from stage-soak to the selected ALSA output")
                        evidence["active_route_samples"] += 1
            finally:
                if p.poll() is None:
                    bench.stop_group(p)
                (out / "bench.json").write_text(json.dumps(evidence, indent=2))
    require(not bench.hardware_changed("stage-soak", hw), "output changed during run")
    require(bench.file_digest(binary) == evidence["binary_sha256"] and git("rev-parse", "HEAD") == rev
            and not git("status", "--porcelain"), "binary or worktree changed during run")
    report = json.loads((out / "soak/report.json").read_text())
    report["bench"] = evidence
    # Retain exact identifiers only in the two private input files.
    model = model or hardware_label("/proc/device-tree/model", "/sys/class/dmi/id/product_name",
                                    default=report["machine"]["cpu"])
    interface = interface or hardware_label(f"/proc/asound/card{sink['card']}/id",
                                             default=f"ALSA card {sink['card']}")
    report = public_report(report, model, interface)
    path = out / "stage-soak.json"
    path.write_text(json.dumps(report, indent=2) + "\n")
    print(f"Validated {path} for review as {REPORT}")


def check_blockers():
    for label in BLOCKERS:
        rows = json.loads(sp.check_output(["gh", "issue", "list", "--state", "open", "--label", label,
                                           "--limit", "1", "--json", "number"]))
        require(rows == [], f"open {label} issue blocks release: {rows}")


def links(version, source):
    repo = "https://github.com/" + os.environ.get("GITHUB_REPOSITORY", "ssalentin/kabelsalat")
    ref = git("log", "-1", "--format=%H", "--", REPORT, "tests/sessions", "docs/perf-budgets.json")
    require(ref, "commit the reviewed report before preparing a release")
    return {
        "Four-hour live set": f"{repo}/blob/{ref}/{REPORT}",
        "Tested code": f"{repo}/commit/{source}",
        "Session compatibility corpus": f"{repo}/tree/{ref}/tests/sessions",
        "Performance budgets": f"{repo}/blob/{ref}/docs/perf-budgets.json",
        "x86_64 and aarch64 release CI": f"{repo}/actions/workflows/ci.yml?query=branch%3Arelease-{version}",
        "Release bench check": f"{repo}/actions/workflows/bench.yml?query=branch%3Arelease-{version}",
        "Open blockers": f"{repo}/issues?q=is%3Aissue+is%3Aopen+label%3A" + "%2C".join(BLOCKERS),
    }


def check(notes=None, pr=False):
    version = tomllib.loads(Path("Cargo.toml").read_text())["package"]["version"]
    if version.startswith("0."):
        require(not pr or not re.match(r"release-[1-9]", os.environ["GITHUB_HEAD_REF"]), "release version mismatch")
        return
    require(Path(REPORT).is_file(), f"missing {REPORT}, see docs/STAGE-BENCH.md")
    report = json.loads(Path(REPORT).read_text())
    validate(report, public=True)
    check_source(report["machine"])
    sp.run([sys.executable, "scripts/compat/save-0x.py", "--check"], check=True)
    for path in Path("tests/sessions").glob("*.ksalat/session.json"):
        graph = json.loads(path.read_text())["graph"]
        require(all(isinstance(graph[k], list) and graph[k] for k in ("nodes", "edges")),
                f"empty compatibility fixture {path}")
    check_blockers()
    urls = links(version, report["machine"]["source_commit"])
    if pr:
        require(os.environ["GITHUB_HEAD_REF"] == f"release-{version}", "release version mismatch")
        body = json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text())["pull_request"]["body"]
        for title, url in urls.items():
            require(f"]({url})" in body, f"release PR must link {title} ({url})")
    if notes:
        notes.write_text("## Release checks\n\n" + "".join(f"- [{k}]({v})\n" for k, v in urls.items()) + "\n")
    print(f"Stage evidence verified for {version}. Both release CI architectures must pass before merge.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    recorder = commands.add_parser("record")
    recorder.add_argument("out", type=Path)
    recorder.add_argument("--sink", help="exact physical PipeWire output name (otherwise the current default)")
    recorder.add_argument("--model", help="computer model for the public report (otherwise read Linux hardware info)")
    recorder.add_argument("--interface", help="interface model for the report (otherwise read the ALSA card ID)")
    options = commands.add_parser("check").add_mutually_exclusive_group()
    options.add_argument("--pr", action="store_true", help="verify the release PR links")
    options.add_argument("--notes", type=Path, help="write the PR section")
    args = parser.parse_args()
    os.chdir(ROOT)
    if args.command == "record":
        record(args.out.resolve(), args.sink, args.model, args.interface)
    else:
        check(args.notes, args.pr)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, TypeError, KeyError, StopIteration, sp.SubprocessError) as error:
        sys.exit(f"stage_gate.py: {error}")
