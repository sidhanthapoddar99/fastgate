"""Run one job of a plan: a set-up, a warm-up or a timed sample, each in a scope of its own with a time limit.

`BLOCK` is the plan block that runs now. runner.py puts it here and holds the order of the jobs.
"""

import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import time

from adapter import (LAB, RESULTS, SCRIPTS, adapter_call, adapter_value, config_state, is_fastgate, sample_env,
                     tool_home, with_adapter)
import counts
import samples
import sweep

MEASURE = SCRIPTS / "measure.py"
ACCOUNTING = ["-p", "IOAccounting=yes", "-p", "MemoryAccounting=yes", "-p", "CPUAccounting=yes"]
SAMPLES = {"cold": 3, "unchanged": 5, "leaf-edit": 5, "shared-edit": 5, "shared-edit-code": 5,
           "docs-edit": 5,            "fresh-worktree": 3, "fresh-worktree-full": 3, "four-worktrees": 3, "broken-edit": 1}
# Well above the longest healthy run of any project so far, so that reaching one means "stuck".
LIMITS = {"setup": 3600, "warm-up": 1800, "cold": 1200, "canary": 1200, "unchanged": 600, "leaf-edit": 900,
          "shared-edit": 1200, "shared-edit-code": 1200, "docs-edit": 900, "fresh-worktree": 1200, "fresh-worktree-full": 1200,
          "four-worktrees": 2700, "broken-edit": 1200}
BATCH_MEMORY = "28G"


class Block:
    """The settings of the plan block that runs now, and how its tools have done."""

    def __init__(self, entry, dry=False):
        self.entry, self.repo = entry, entry["repo"]
        self.as_user = bool(entry.get("as_user"))
        self.counts = {**SAMPLES, **({} if dry else entry.get("samples", {}))}
        if dry:
            self.counts = dict.fromkeys(self.counts, 1)
        self.failures, self.dropped, self.warm = {}, {}, {}

    def limit(self, what):
        given = self.entry.get("limit_s", {})
        return given if isinstance(given, (int, float)) else given.get(what, LIMITS[what])

    def drop(self, tool, reason):
        self.dropped[tool] = reason
        log("tool-dropped", repo=self.repo, tool=tool, reason=reason)

    def ended(self, tool, exit_code):
        """Note how a run ended. Two failures in a row mean the tool does not work here, so the hours go
        to the others; one may be a flaky test."""
        self.failures[tool] = self.failures.get(tool, 0) + 1 if exit_code else 0
        if self.failures[tool] >= 2 and tool not in self.dropped:
            self.drop(tool, f"it failed twice in a row, last with exit {exit_code}")


BLOCK = Block({"repo": "none"})     # runner.py puts the running block here


def log(event, **fields):
    RESULTS.mkdir(parents=True, exist_ok=True)
    line = {"t": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()), "event": event, **fields}
    with (RESULTS / "progress.jsonl").open("a") as out:
        out.write(json.dumps(line) + "\n")
    print(json.dumps(line), flush=True)


def limited(command, limit, **popen):
    """Run a command in a scope of its own, and end it with everything it started after `limit` seconds.
    Returns its exit code, or 124 when it was ended."""
    unit = f"{sweep.SAMPLE}{os.getpid()}-{time.monotonic_ns()}.scope"
    run = subprocess.Popen(["systemd-run", "--user", "--scope", "--quiet", f"--unit={unit}", *ACCOUNTING, *command],
                           **popen)
    try:
        return run.wait(limit)
    except subprocess.TimeoutExpired:
        ended, left = sweep.end(LAB, [unit])
        log("ended", unit=unit, limit_s=limit, ended=ended, would_not_end=left)
        run.wait()
        return 124


def limited_adapter(repo, body, what, name, cwd=None, env=None):
    """Untimed adapter work with a time limit, its output kept in results/<repo>/_logs/<name>.log."""
    path = RESULTS / repo / "_logs" / f"{name}.log"
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("ab") as out:
        return limited(["bash", "-c", with_adapter(repo, body)], BLOCK.limit(what), cwd=cwd, env=env,
                       stdout=out, stderr=subprocess.STDOUT)


def run_line(repo, tool, checkout, cell, full=False):
    """The Bash that runs one tool once in one checkout. `cell` is the scenario, which picks the
    reuse flag (_common.sh). `full` asks the adapter, when it selects by change, to run
    everything this once, as a warm seed needs."""
    home = tool_home(repo, tool)
    seed = "if declare -F want_full_run >/dev/null; then want_full_run; fi; " if full else ""
    return (f"CELL={shlex.quote(cell)}; AS_USER={'1' if BLOCK.as_user else ''}; "
            f"export FASTGATE_HOME={shlex.quote(str(home / 'fastgate'))}; "
            f"tool_env {tool} {shlex.quote(str(home))}; {seed}cd {shlex.quote(str(checkout))}; "
            f"run_tool {tool} {shlex.quote(str(checkout))}")


def disk_kept(repo, tool, checkout):
    paths = adapter_call(repo, f"disk_paths {tool} {shlex.quote(str(checkout))} "
                               f"{shlex.quote(str(tool_home(repo, tool)))}",
                         capture=True).stdout.split()
    existing = [p for p in paths if Path(p).exists()]
    if not existing:
        return {}
    out = subprocess.run(["du", "-sb", "--", *existing], text=True, capture_output=True).stdout
    return {path: int(size) for size, path in (line.split("\t", 1) for line in out.splitlines())}


def after_sample(repo, tool, checkout):
    """The adapter's optional clean-up after every run, such as leftover test containers."""
    adapter_call(repo, f"if declare -F after_sample >/dev/null; then "
                       f"after_sample {tool} {shlex.quote(str(checkout))}; fi")


def keep_fastgate_run(out):
    """Copy each fastgate run's own folder (its report and target logs) beside the sample. The
    four-worktree lanes print their reports into NN.lanes-<k>.log beside the sample folder."""
    for report in samples.fastgate_reports(out):
        run_dir = report.get("run_dir")
        if run_dir and Path(run_dir).is_dir():
            shutil.copytree(run_dir, out / "fastgate-run" / Path(run_dir).name, dirs_exist_ok=True)


def own_facts(out, tool):
    """The case counts and the phases of a project's own command, which prints no report of fastgate's."""
    if is_fastgate(tool):
        return {}
    text = "".join((out / name).read_text(errors="replace") for name in ("stdout.log", "stderr.log")
                   if (out / name).exists())
    timed = (out / "phases.txt").read_text() if (out / "phases.txt").exists() else None
    return {"own_cases": counts.cases(text), "own_phases": counts.phases(text, timed)}


def quarantine(out):
    """Keep the evidence but remove a contaminated sample from numbered results."""
    prefix = f"{out.name}.void-cleanup-{time.time_ns()}"
    for item in [out, out.with_suffix(".sampler"), *out.parent.glob(f"{out.name}.lanes*")]:
        if item.exists():
            item.rename(out.with_name(prefix + item.name[len(out.name):]))


def measure(repo, scenario, tool, index, checkout, bash_body, disk_checkouts=None, **facts):
    out = RESULTS / repo / scenario / tool / f"{index:02}"
    if out.exists():
        shutil.move(str(out), str(out) + f".void-{int(time.time())}")
    out.parent.mkdir(parents=True, exist_ok=True)
    places = disk_checkouts or [checkout]
    configs = [config_state(repo, tool, place) for place in places]     # raises when one is not the plan's own
    if any(config.get("config_reinstalled") for config in configs):
        log("config-reinstalled", repo=repo, scenario=scenario, tool=tool, sample=index)
    # A plain shell variable, not exported, because a pass key may hold the whole environment.
    command = ["bash", "-c", with_adapter(repo, f"BENCH_PHASES={shlex.quote(str(out / 'phases.txt'))}; {bash_body}")]
    if scenario == "four-worktrees":
        command = ["systemd-run", "--user", "--scope", "--quiet", "-p", f"MemoryMax={BATCH_MEMORY}",
                   "-p", "MemorySwapMax=0", *command]
    sampled = out.parent / f"{index:02}.sampler"
    shutil.rmtree(sampled, ignore_errors=True)
    limit = BLOCK.limit(scenario)
    sampler = subprocess.Popen(["/usr/bin/python3", str(SCRIPTS / "sampler.py"), str(sampled)])
    started = time.monotonic()
    try:    # measure.py ends the sample at its limit and still writes the metrics; limited() is the net under it
        code = limited(["/usr/bin/python3", str(MEASURE), "--limit", str(limit), "--lab", str(LAB), str(out), *command],
                       limit + 180, cwd=checkout, env=sample_env(repo, tool))
    finally:
        sampler.terminate()
        sampler.wait()
    seconds = round(time.monotonic() - started, 1)
    cleanup_failure = None
    for place in places:
        try:
            after_sample(repo, tool, place)
        except subprocess.CalledProcessError as error:
            cleanup_failure = error
    if cleanup_failure:
        quarantine(out)
        BLOCK.drop(tool, "sample cleanup failed")
        raise cleanup_failure
    out.mkdir(parents=True, exist_ok=True)
    if (sampled / "samples.csv").exists():
        shutil.move(str(sampled / "samples.csv"), str(out / "samples.csv"))
    shutil.rmtree(sampled, ignore_errors=True)
    if is_fastgate(tool):
        keep_fastgate_run(out)
    add_facts(out, repo, scenario, tool, index, places, exit=code, **configs[0], **own_facts(out, tool), **facts)
    log("sample", repo=repo, scenario=scenario, tool=tool, sample=index, exit=code, seconds=seconds, **facts)
    if scenario != "broken-edit":       # there, a failing run is the aim
        BLOCK.ended(tool, code)
    return code


def add_facts(out, repo, scenario, tool, index, places, **facts):
    """Put what only the runner knows into the sample's metrics. A sample whose metrics could not be written
    still gets a file, so it counts as a failure and not as a sample that never was."""
    path = out / "metrics.json"
    try:
        metrics = json.loads(path.read_text())
        del facts["exit"]
    except (OSError, ValueError):
        metrics = {"wall_s": None, "timed_out": "no metrics were written" if facts["exit"] == 124 else None}
        log("metrics-unreadable", repo=repo, scenario=scenario, tool=tool, sample=index)
    sizes = {}
    for place in places:
        sizes.update(disk_kept(repo, tool, place))
    language, own = adapter_value(repo, '"${LANGUAGE:-}" "${TOOLS[0]}"')
    left = {pid: sweep.command_of(pid) for pid in sweep.find(LAB)}
    metrics.update(facts, cores=len(os.sched_getaffinity(0)), disk_kept_paths=sizes, disk_kept_bytes=sum(sizes.values()), left_running=left,
                   repo=repo, language=language or repo, own_tool=own, scenario=scenario, tool=tool, sample=index,
                   as_user=BLOCK.as_user, warm_up_exit=BLOCK.warm.get(tool),
                   instance=os.environ.get("FG_INSTANCE", "unknown"))
    path.write_text(json.dumps(metrics, indent=2) + "\n")


def warm_up(repo, tool, checkout, label):
    started = time.monotonic()
    config_state(repo, tool, checkout)
    # An adapter may prepare a tool's tree first, untimed (abseil-cpp: fastgate's old config cannot finish
    # the first build itself, so CMake builds the tree and fastgate's warm runs start from it).
    body = (f"tool_env {tool} {shlex.quote(str(tool_home(repo, tool)))}; "
            f"if declare -F before_warm >/dev/null; then before_warm {tool} {shlex.quote(str(checkout))}; fi; "
            + run_line(repo, tool, checkout, label, full=True))
    code = limited_adapter(repo, body, "warm-up", f"warm-{tool}-{label}", checkout, sample_env(repo, tool))
    try:
        after_sample(repo, tool, checkout)
    except subprocess.CalledProcessError:
        BLOCK.drop(tool, "warm-up cleanup failed")
        raise
    log("warm-up", repo=repo, tool=tool, before=label, exit=code, seconds=round(time.monotonic() - started, 1))
    BLOCK.warm[tool] = code
    BLOCK.ended(tool, code)
    return code
