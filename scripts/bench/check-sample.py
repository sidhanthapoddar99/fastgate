#!/usr/bin/env python3
"""Check benchmark samples before trusting them, and count Cargo's `Compiling` lines.

Usage:
  python3 -I check-sample.py <sample dir>...            one block per sample, for a first-sample check
  python3 -I check-sample.py --results <results dir> [--csv out.csv]
                                                        every sample under results/<repo>/<scenario>/<tool>/<NN>/

A sample folder is the runner's results/<repo>/<scenario>/<tool>/<NN>/. For a fastgate tool it reads the
--json report in stdout.log (worktrees that run at once: NN.lanes-<k>.log beside it) and the target logs
the runner copied to fastgate-run/; for any other tool it reads stdout.log and stderr.log.

Printed per sample: exit, wall seconds, width and effective_width, each target's cache.state and
build_placement, Cargo's `Finished` profile line, and the `Compiling` lines: all of them, the distinct
packages, and the repeats (a package compiled more than once in one sample). A build that several
targets share counts once.

Flags, each a reason not to roll a config out to the fleet:
  NARROW   in a cold cell, effective_width (the cores a run kept busy, on average) under half the
           measured capacity (capped at the reported width): the one-core trap's mark. Not width, which is only the
           most test processes that one target ran at once, and 1 is common in a healthy run
  WIDTH    effective_width under a quarter of width (idle cores, a lock, or the width accounting)
  PROFILE  a tool whose profile turns debug info off (*-profile, or an arm whose home config, kept in
           results/configs/<tool>/, sets debug = 0) and whose Cargo built with it, or another tool whose
           Cargo built without it
  CACHE    a target whose cache.state is missing, or, in a fresh sample (a cold cell or a *-nocache
           tool), a target that was reused; a --no-cache run reports no state at all
  REPORT   missing or failed target evidence, or an incomplete worktree lane
  SETUP    timeout, failed warm-up or failed cleanup
  TIME     missing wall time
  EXIT     the sample did not exit 0
  NO-LOGS  a fastgate sample with no copied target logs, so nothing could be counted
Exit status: 0 when no sample is flagged, 1 when any is, 2 on bad input.
"""
import argparse
import csv
import json
import re
import sys
import tomllib
from collections import Counter
from pathlib import Path

COMPILING = re.compile(r"^\s*Compiling (\S+ v\S+)")
# fastgate writes a shared build's whole output into each target's log, below this line in all but one.
REPLAY = "fastgate: reused this run's Cargo build"
FRESH = ("cold", "canary")
# The cells whose worktrees all run at once, and how many there are.
LANES = {"two-worktrees": 2, "four-worktrees": 4}
FINISHED = re.compile(r"Finished `([^`]+)` profile \[([^\]]+)\]")


def reports(text):
    """Every fastgate --json report in text, in order."""
    decoder, found, at = json.JSONDecoder(), [], 0
    while (at := text.find('{\n  "schema_version"', at)) >= 0:
        try:
            report, end = decoder.raw_decode(text, at)
        except ValueError:
            at += 1
            continue
        found.append(report)
        at = end
    return found


def read(path):
    try:
        return path.read_text(errors="replace")
    except OSError:
        return ""


def build_lines(text):
    """What identifies one Cargo build: the crates it compiled, in order, and when it finished."""
    return tuple(line for line in text.splitlines() if COMPILING.match(line) or FINISHED.search(line))


def cargo_text(sample, fastgate):
    """Cargo's output for one sample: the copied target logs for fastgate, else the tool's own logs."""
    if fastgate:
        logs = sorted(sample.glob("fastgate-run/*/*.log"))
        texts = [(log.parent, read(log)) for log in logs]
        # A replay is left out only when its run's own build is in another log, so a build that no log
        # owns is still counted.
        built = {(run, build_lines(text)) for run, text in texts if REPLAY not in text}
        return "".join(text for run, text in texts
                       if REPLAY not in text or (run, build_lines(text)) not in built), len(logs)
    return read(sample / "stderr.log") + read(sample / "stdout.log"), None


def debug_off(sample, tool, targets):
    """Use the measured setting. A project-defined profile makes no promise about debug info."""
    if not tool.startswith("fastgate"):
        return None
    debug = {t["settings"]["build"]["profile"]["debug"] for t in targets
             if "debug" in (((t.get("settings") or {}).get("build") or {}).get("profile") or {})}
    if not debug:
        home = sample.resolve().parents[3] / "configs" / tool / "home.fastgate.toml"
        rust = tomllib.loads(home.read_text()).get("rust", {}) if home.is_file() else {}
        profile = rust.get("test", {}).get("profile") or rust.get("test-profile", {})
        debug.add(profile.get("debug", 0))
    if len(debug) != 1 or "project" in debug or None in debug:
        return None
    return debug.pop() in (0, False, "none", "0")


def passed(report):
    """Success requires positive evidence from the report and every selected target."""
    cases = report.get("cases") or {}
    targets = report.get("targets") or []
    return (report.get("ok") is True and report.get("exit_code") == 0 and targets
            and all(t.get("status") == "passed" for t in targets)
            and all(cases.get(k) == 0 for k in ("failed", "not_run", "unjudged")))


def check(sample, cores=None):
    parts = sample.resolve().parts
    repo, scenario, tool, index = parts[-4:]
    fastgate = tool.startswith("fastgate")
    metrics = json.loads(read(sample / "metrics.json") or "{}")
    logs = ([sample.parent / f"{sample.name}.lanes-{i}.log" for i in range(1, LANES[scenario] + 1)]
            if scenario in LANES else [sample / "stdout.log"])
    lanes = [reports(read(path)) for path in logs] if fastgate else []
    found = [report for lane in lanes for report in lane]
    cargo, logs = cargo_text(sample, fastgate)
    compiled = [m.group(1) for line in cargo.splitlines() if (m := COMPILING.match(line))]
    counts = Counter(compiled)
    profiles = sorted({f"{m.group(1)} [{m.group(2)}]" for m in FINISHED.finditer(cargo)})
    targets = [t for r in found for t in r.get("targets") or []]
    widths = [r.get("width") for r in found if r.get("width") is not None]
    effective = [r.get("effective_width") for r in found if r.get("effective_width") is not None]
    row = {
        "repo": repo, "scenario": scenario, "tool": tool, "sample": index,
        "exit": metrics.get("exit"), "wall_s": round(metrics["wall_s"], 1) if metrics.get("wall_s") else None,
        "runs": len(found), "width": max(widths) if widths else None,
        "effective_width": min(effective) if effective else None,
        "targets": len(targets),
        "cache_state": dict(Counter(str((t.get("cache") or {}).get("state")) for t in targets)),
        "build_placement": dict(Counter(str(t.get("build_placement")) for t in targets)),
        "finished": profiles, "compiling": len(compiled), "compiling_distinct": len(counts),
        "compiling_repeats": len(compiled) - len(counts),
        "most_repeated": ", ".join(f"{name} x{n}" for name, n in counts.most_common(3) if n > 1),
        "target_logs": logs,
    }
    flags = list(metrics.get("flags") or [])
    if metrics.get("timed_out") or metrics.get("warm_up_exit") or metrics.get("cleanup_failed"):
        flags.append("SETUP")
    if metrics.get("wall_s") is None:
        flags.append("TIME")
    if row["exit"] != 0:
        flags.append("EXIT")
    if fastgate and not found:
        flags.append("NO-REPORT")
    elif fastgate and (any(len(lane) != 1 for lane in lanes) or not all(map(passed, found))):
        flags.append("REPORT")
    if row["width"] and row["effective_width"] is not None and row["effective_width"] < row["width"] / 4:
        flags.append("WIDTH")
    capacity = metrics.get("cores") or cores
    if capacity and row["width"]:
        capacity = min(capacity, row["width"])
    if capacity and scenario in FRESH and row["effective_width"] is not None and row["effective_width"] < capacity / 2:
        flags.append("NARROW")
    fresh = scenario in FRESH or tool.endswith("-nocache")
    if fastgate and (set(row["cache_state"]) - {"None", "fresh"} if fresh else "None" in row["cache_state"]):
        flags.append("CACHE")
    if fastgate and scenario not in LANES and not logs:
        flags.append("NO-LOGS")
    if profiles:
        debug = any("debuginfo" in p for p in profiles)
        if debug_off(sample, tool, targets) == debug:
            flags.append("PROFILE")
    row["flags"] = flags
    return row


def show(row):
    print(f"{row['repo']}/{row['scenario']}/{row['tool']}/{row['sample']}: exit {row['exit']}, "
          f"wall {row['wall_s']} s, flags {', '.join(row['flags']) or 'none'}")
    print(f"  width {row['width']}, effective_width {row['effective_width']}, fastgate runs {row['runs']}, "
          f"targets {row['targets']}")
    print(f"  cache.state {row['cache_state']}")
    print(f"  build_placement {row['build_placement']}")
    print(f"  Finished: {'; '.join(row['finished']) or 'none'}")
    print(f"  Compiling lines {row['compiling']}, distinct {row['compiling_distinct']}, "
          f"repeats {row['compiling_repeats']}{' (' + row['most_repeated'] + ')' if row['most_repeated'] else ''}")


def samples_under(results):
    return sorted(p for p in results.glob("*/*/*/[0-9][0-9]") if p.is_dir())


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("samples", nargs="*", type=Path)
    parser.add_argument("--results", type=Path)
    parser.add_argument("--csv", type=Path)
    parser.add_argument("--cores", type=int, help="fallback core count for older samples")
    args = parser.parse_args()
    samples = list(args.samples)
    if args.results:
        samples += samples_under(args.results)
    missing = [s for s in samples if not (s / "metrics.json").is_file()]
    if not samples or missing:
        print(f"check-sample: no sample folder{': ' + ', '.join(map(str, missing)) if missing else ''}",
              file=sys.stderr)
        return 2
    rows = [check(s, args.cores) for s in samples]
    for row in rows:
        show(row)
    if args.csv:
        fields = [k for k in rows[0] if k not in ("finished", "cache_state", "build_placement", "flags")]
        with args.csv.open("w", newline="") as out:
            writer = csv.DictWriter(out, fieldnames=fields + ["finished", "cache_state", "build_placement", "flags"])
            writer.writeheader()
            for row in rows:
                writer.writerow({**row, "finished": "; ".join(row["finished"]),
                                 "cache_state": json.dumps(row["cache_state"]),
                                 "build_placement": json.dumps(row["build_placement"]),
                                 "flags": " ".join(row["flags"])})
        print(f"wrote {args.csv}")
    return 1 if any(row["flags"] for row in rows) else 0


if __name__ == "__main__":
    sys.exit(main())
