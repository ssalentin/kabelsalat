#!/usr/bin/env python3
"""Tell someone when the nightly build of main fails.

Run by release.yml's `nightly-alert` job on every scheduled run that built
something. `RESULTS` is the job's `toJSON(needs)`; `RUN_ID` the run. A red
nightly opens one issue labelled `nightly-failed` (or comments on the open
one) naming the failed jobs, their failed steps and the end of each log; a
green nightly closes it. prepare-release.yml refuses while it is open.

    nightly-alert.py              act on $RESULTS / $RUN_ID via `gh`
    nightly-alert.py --selftest   check the decisions without the network
"""
import json
import os
import re
import subprocess
import sys
import urllib.error
import urllib.request

LABEL = "nightly-failed"
LOG_LINES = 40


def gh(*args, stdin=None):
    return subprocess.run(["gh", *args], input=stdin, check=True, capture_output=True,
                          text=True).stdout


def verdict(results):
    """`green` when the nightly was published, else the jobs that broke it."""
    if results.get("nightly", {}).get("result") == "success":
        return "green", []
    broken = sorted(job for job, r in results.items()
                    if r.get("result") in ("failure", "cancelled"))
    # Nothing failed but nothing was published either (all skipped): a
    # condition upstream went wrong, which is a failure too.
    return "red", broken or ["nightly"]


def failed_jobs(jobs):
    """The run's failed jobs as (id, name, failed step names)."""
    out = []
    for job in jobs:
        if job.get("conclusion") not in ("failure", "cancelled"):
            continue
        steps = [s["name"] for s in job.get("steps", []) if s.get("conclusion") == "failure"]
        out.append((job["id"], job["name"], steps))
    return out


def report(run_url, sha, jobs, logs):
    lines = [f"The nightly build of `main` at {sha[:7]} failed: {run_url}", ""]
    for job_id, name, steps in jobs:
        lines.append(f"### {name}")
        if steps:
            lines.append("Failed step: " + ", ".join(f"`{s}`" for s in steps))
        tail = logs.get(job_id)
        if tail:
            lines += ["", "```", tail, "```"]
        lines.append("")
    lines.append("Fix it on `main`; the next green nightly closes this issue. "
                 "`prepare-release.yml` refuses to release while it is open.")
    return "\n".join(lines)


ANSI = re.compile(r"\x1b\[[0-9;]*[A-Za-z]")


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


def log_tail(repo, job_id):
    # Fetched directly: newer `gh api` refuses logs with escape sequences.
    # The API answers with a redirect to signed storage, which refuses the
    # token, so the redirect is followed without it.
    req = urllib.request.Request(
        f"https://api.github.com/repos/{repo}/actions/jobs/{job_id}/logs",
        headers={"Authorization": f"Bearer {os.environ['GH_TOKEN']}",
                 "Accept": "application/vnd.github+json"})
    try:
        try:
            urllib.request.build_opener(_NoRedirect).open(req, timeout=30)
            return ""
        except urllib.error.HTTPError as e:
            location = e.headers.get("Location") if e.code in (301, 302, 307) else None
            if not location:
                return ""
        with urllib.request.urlopen(location, timeout=30) as resp:
            text = resp.read().decode("utf-8", "replace")
    except (urllib.error.URLError, TimeoutError):
        return ""
    return error_context(text)


def error_context(text):
    """The LOG_LINES lines up to the last `##[error]`, else the log's end
    (after a failure a job still logs its cleanup, which explains nothing)."""
    # Lines are cut to 400 chars: a rustc command line runs to 10 k, and an
    # issue body holds 64 k.
    lines = [ANSI.sub("", line)[:400] for line in text.rstrip().splitlines()]
    end = max((i for i, line in enumerate(lines) if "##[error]" in line), default=len(lines) - 1)
    return "\n".join(lines[max(0, end - LOG_LINES + 1):end + 1]).replace("```", "'''")


def main():
    repo = os.environ["GH_REPO"]
    run_id = os.environ["RUN_ID"]
    sha = os.environ.get("GITHUB_SHA", "")
    run_url = f"https://github.com/{repo}/actions/runs/{run_id}"
    state, broken = verdict(json.loads(os.environ["RESULTS"]))
    open_issues = json.loads(gh("issue", "list", "--state", "open", "--label", LABEL,
                                "--json", "number", "--limit", "20"))
    if state == "green":
        for issue in open_issues:
            gh("issue", "close", str(issue["number"]), "--comment",
               f"The nightly at {sha[:7]} is green again: {run_url}")
            print(f"closed #{issue['number']}")
        print("nightly green")
        return 0
    jobs = json.loads(gh("api", f"repos/{repo}/actions/runs/{run_id}/jobs?per_page=100"))["jobs"]
    failed = failed_jobs(jobs)
    logs = {job_id: log_tail(repo, job_id) for job_id, _, _ in failed}
    body = report(run_url, sha, failed, logs) if failed else (
        f"The nightly build of `main` at {sha[:7]} was not published "
        f"(broken: {', '.join(broken)}): {run_url}")
    if open_issues:
        number = str(open_issues[0]["number"])
        gh("issue", "comment", number, "--body-file", "-", stdin=body)
        print(f"commented on #{number}")
    else:
        gh("label", "create", LABEL, "--color", "B60205", "--force",
           "--description", "The nightly build of main failed")
        url = gh("issue", "create", "--title", "Nightly build of main fails",
                 "--label", LABEL, "--body-file", "-", stdin=body)
        print(f"opened {url.strip()}")
    print(f"::error::nightly failed: {', '.join(broken)}")
    return 0


def selftest():
    ok = lambda r: {"result": r}
    checks = [
        ("a published nightly is green",
         verdict({"binaries": ok("success"), "nightly": ok("success")}) == ("green", [])),
        ("failed jobs are named, skipped ones are not",
         verdict({"binaries": ok("success"), "flatpak": ok("failure"),
                  "arch-package": ok("cancelled"), "nightly": ok("skipped")})
         == ("red", ["arch-package", "flatpak"])),
        ("an unpublished nightly with nothing failed is still red",
         verdict({"binaries": ok("success"), "nightly": ok("skipped")}) == ("red", ["nightly"])),
        ("only failed jobs and their failed steps are reported",
         failed_jobs([{"id": 1, "name": "Flatpak (aarch64)", "conclusion": "failure",
                       "steps": [{"name": "Build", "conclusion": "failure"},
                                 {"name": "Set up job", "conclusion": "success"}]},
                      {"id": 2, "name": "version", "conclusion": "success", "steps": []}])
         == [(1, "Flatpak (aarch64)", ["Build"])]),
        ("the report names the job, the step and the log tail",
         all(s in report("URL", "abcdef123", [(1, "Flatpak (aarch64)", ["Build"])],
                         {1: "error: oom"})
             for s in ("abcdef1", "### Flatpak (aarch64)", "`Build`", "error: oom", "URL"))),
        ("the log is quoted up to its last error, not its cleanup",
         error_context("a\n\x1b[31mb\n##[error]Process completed with exit code 4.\n"
                       "Cleaning up orphan processes\n").splitlines()
         == ["a", "b", "##[error]Process completed with exit code 4."]),
    ]
    bad = [name for name, passed in checks if not passed]
    for name, passed in checks:
        print(("ok   " if passed else "FAIL ") + name)
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(selftest() if sys.argv[1:] == ["--selftest"] else main())
