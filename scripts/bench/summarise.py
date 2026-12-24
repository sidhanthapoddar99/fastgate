#!/usr/bin/env python3
"""fastgate against the own command, one table per language, and a verdict on every sample.

Usage:
  python3 -I summarise.py --results <results dir> --plan <plan.json> [--out <dir>] [--own-from <summary.json>]...
                                     prints the tables, and writes summary.md and summary.json to --out
                                     (default: the results folder's parent). --own-from takes the own
                                     commands' samples of an earlier run on the same kind of machine, for a
                                     project whose own command this plan does not run
  python3 -I summarise.py --canary <sample dir> --plan <plan.json> [--max-crates N]
                                     judges one cold sample before the rest of a run

The plan is the one runner.py ran. A block may tell this script three things:
  "expect": {"cold": [passed, skipped], ...}   the case counts a fastgate sample of the cell must have
  "first_apart": ["leaf-edit"]                 cells whose first sample does work the later ones reuse,
                                               so it gets a table of its own
  "test_times": ["<target>", ...]              targets whose test time gets a table, over the cold samples

A sample fails when it did not exit 0, when it or its warm-up was ended or failed, when fastgate gave no
single report, when its case counts are not the expected ones, or when a fresh cell reused a pass. A failed
sample is listed and never counted: the numbers are medians over the passing ones. Build and test ms are the
report's phases summed over targets, so targets that run side by side can sum to more than the wall.
The run as a whole also fails on a broken edit that a tool did not see, and on a count of cases that differs
from the own command's or that nothing could check. A cell that is slower is listed, and is no failure.
Exit status: 0 when every sample passed and none is missing, 1 otherwise, 2 on bad input.
"""
import argparse
import json
import statistics
import sys
import tomllib
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import compare  # noqa: E402  (-I leaves the folder of this file out of the path)
from jobs import SAMPLES  # noqa: E402
import samples  # noqa: E402
from samples import CHECK  # noqa: E402

NOT_GREEN = ("failed", "not_run", "unjudged")


def stat(text, key):
    """One number of a cgroup stat file's text, or None."""
    return next((int(line.split()[1]) for line in (text or "").splitlines() if line.startswith(f"{key} ")), None)


def slice_peak(sample):
    """The most memory the user slice's processes held, from the sampler's one-second rows."""
    lines = [line.split(",") for line in CHECK.read(sample / "samples.csv").splitlines()]
    if not lines or "user_slice_mem_bytes" not in lines[0]:
        return None
    at = lines[0].index("user_slice_mem_bytes")
    return max((int(cells[at]) for cells in lines[1:] if len(cells) > at and cells[at]), default=None)


def why_failed(row, found, expected):
    why = list(row["flags"])
    if row["timed_out"]:
        why.append(row["timed_out"])
    if row["warm_up_exit"]:
        why.append(f"its warm-up failed with exit {row['warm_up_exit']}")
    if row["exit"] != 0:
        why.append(f"exit {row['exit']}")
    if row["wall_s"] is None:
        why.append("no wall time")
    if row["tool"].startswith("fastgate") and row["scenario"] not in CHECK.LANES:
        counts = (row["cases"]["passed"], row["cases"]["skipped"])
        if len(found) != 1:
            why.append(f"{len(found)} reports")
        elif any(row["cases"][key] for key in NOT_GREEN) or (expected and counts != tuple(expected)):
            why.append(f"cases {row['cases']}" + (f", not {expected[0]} passed and {expected[1]} skipped" if expected else ""))
    if "CACHE" in row["flags"] and row["scenario"] in CHECK.FRESH:
        why.append(f"a fresh cell reused a pass: {row['cache_state']}")
    return why


def reused(found):
    """What fastgate's reports say was answered without a run, and the cases that have an answer at all."""
    targets = [target for report in found for target in report.get("targets") or []]
    narrowed = [target.get("narrowed") or {} for target in targets]
    passed = sum((report.get("cases") or {}).get("passed") or 0 for report in found)
    return {"targets_reused": sum(1 for target in targets if target.get("reused")),
            "pieces_kept": sum(one.get("kept") or 0 for one in narrowed),
            "pieces_ran": sum(one.get("ran") or 0 for one in narrowed),
            "answered": passed + sum(one.get("kept_cases") or 0 for one in narrowed)}


def phase_sums(found, own):
    """Build and test ms: summed over a sample's reports (each worktree of a sample gives one), or the own command's."""
    if not found:
        return {key: (own or {}).get(key) for key in ("build_ms", "test_ms")}
    parts = [report.get("phases") or {} for report in found]
    return {key: sum(numbers) if (numbers := [part[key] for part in parts if part.get(key) is not None]) else None
            for key in ("build_ms", "test_ms")}


def judge(sample, expect):
    """Every number of one sample, and why it failed, if it did."""
    row = CHECK.check(sample)
    metrics = json.loads(CHECK.read(sample / "metrics.json") or "{}")
    found = samples.fastgate_reports(sample)
    report = found[0] if len(found) == 1 else {}
    cases, wall = report.get("cases") or {}, metrics.get("wall_s")
    before, after = (stat(metrics.get(f"user_slice_cpu_{when}"), "usage_usec") for when in ("before", "after"))
    targets = [size for path, size in (metrics.get("disk_kept_paths") or {}).items() if Path(path).name == "target"]
    row.update(
        wall_s=wall, **phase_sums(found, metrics.get("own_phases")), **reused(found),
        test_ms_by_target={t["name"]: (t.get("phases") or {}).get("test_ms") for t in report.get("targets") or []},
        bytes_written=metrics.get("bytes_written"), target_bytes=sum(targets) if targets else None,
        cpu_s=(after - before) / 1e6 if None not in (before, after) else None, memory_peak_bytes=slice_peak(sample),
        cases={key: cases.get(key) for key in ("passed", "skipped", *NOT_GREEN)},
        disk_kept_bytes=metrics.get("disk_kept_bytes"), left_running=metrics.get("left_running") or {},
        **{key: metrics.get(key) for key in ("language", "own_tool", "own_cases", "config", "config_sha256", "as_user",
                                             "timed_out", "warm_up_exit", "limit_s")},
        instance=metrics.get("instance", "unknown"))
    row["cores_busy"] = round(row["cpu_s"] / wall, 2) if row["cpu_s"] is not None and wall else None
    row["failed_because"] = why_failed(row, found, expect.get("cold" if row["scenario"] == "canary" else row["scenario"]))
    return row


def label(results, tool):
    """An arm's name with the profile it ran, from the config kept with the results; else the tool's name."""
    try:
        home = tomllib.loads((results / "configs" / tool / "home.fastgate.toml").read_text())
    except OSError:
        return tool
    rust = home.get("rust", {})
    profile = rust.get("test", {}).get("profile") or rust.get("test-profile", {})
    return f"{tool}: " + (", ".join(f"{k} = {json.dumps(v)}" for k, v in profile.items()) or "stock")


def number(rows, key, scale=1, digits=0):
    values = [row[key] for row in rows if row.get(key) is not None]
    return f"{statistics.median(values) / scale:,.{digits}f}" if values else "-"


def cell_table(title, tools, want):
    """One cell's table. `tools` maps a tool's label to its samples in this table."""
    lines = [f"## {title}", "",
             "| Tool | Passed samples | Wall s, each | Wall s | Build ms | Test ms | Compiled crates | Compiled again | Written GB | "
             "Target GB | CPU-s | Peak GB | Cases passed / skipped |", "|---" * 13 + "|"]
    for tool, rows in tools.items():
        good = [row for row in rows if not row["failed_because"]]
        walls = ", ".join(f"{row['wall_s']:.1f}" for row in good) or "-"
        counts = "; ".join(sorted({f"{row['cases']['passed']} / {row['cases']['skipped']}" for row in rows})) or "-"
        numbers = [number(good, "wall_s", digits=1), number(good, "build_ms"), number(good, "test_ms"),
                   number(good, "compiling_distinct"), number(good, "compiling_repeats"), number(good, "bytes_written", 1e9, 2),
                   number(good, "target_bytes", 1e9, 2), number(good, "cpu_s"), number(good, "memory_peak_bytes", 1e9, 1)]
        lines.append(f"| {tool} | {len(good)} of {want} | {walls} | {' | '.join(numbers)} | {counts} |")
    return lines + [""]


def test_time_table(title, names, tools):
    lines = [f"## {title}, test ms per target", "", f"| Tool | {' | '.join(names)} |", "|---" * (len(names) + 1) + "|"]
    for tool, rows in tools.items():
        good = [row["test_ms_by_target"] for row in rows if not row["failed_because"]]
        lines.append(f"| {tool} | {' | '.join(number(good, name) for name in names)} |")
    return lines + [""]


def block_tables(results, block):
    """The tables of one plan block, its judged samples, and the samples the plan asked for and lacks."""
    repo, lines, every, missing = block["repo"], [], [], []
    for cell in block["scenarios"]:
        if cell == "broken-edit":       # its runs fail on purpose; broken_cells() judges them
            continue
        want = block.get("samples", {}).get(cell, SAMPLES.get(cell, 1))
        folder = results / repo / cell
        ran = [path.name for path in sorted(folder.glob("*")) if path.is_dir()]
        asked = block.get("scenario_tools", {}).get(cell) or block.get("tools") or ran
        tools = {}
        for tool in dict.fromkeys([*asked, *ran]):
            rows = [judge(path, block.get("expect", {})) for path in sorted((folder / tool).glob("[0-9][0-9]"))]
            tools[label(results, tool)] = rows
            every += rows
            if len(rows) < want:
                missing.append(f"{repo}/{cell}/{tool}: {len(rows)} of {want} samples")
        title = f"{repo}, {cell}"
        if cell in block.get("first_apart", []):
            lines += cell_table(f"{title}, the first sample", {tool: rows[:1] for tool, rows in tools.items()}, 1)
            lines += cell_table(f"{title}, the later samples", {tool: rows[1:] for tool, rows in tools.items()}, want - 1)
        else:
            lines += cell_table(title, tools, want)
        if cell == "cold" and block.get("test_times"):
            lines += test_time_table(title, block["test_times"], tools)
    return lines, every, missing


def broken_cells(results, plan):
    """Every verdict on a broken edit, and the broken-edit cells that have none at all."""
    verdicts, missing = [], []
    for block in plan:
        if "broken-edit" in block["scenarios"]:
            folder = results / block["repo"] / "broken-edit"
            found = [(block["repo"], path.name, one) for path in sorted(folder.glob("*")) if path.is_dir()
                     for one in samples.broken_verdicts(path)]
            verdicts += found
            missing += [] if found else [f"{block['repo']}/broken-edit: no verdict"]
    return verdicts, missing


def earlier_own(files, machines):
    """The own commands' rows of earlier runs. Another kind of machine is refused: its times say nothing here."""
    rows = [row for file in files for row in json.loads(Path(file).read_text())
            if not compare.is_fastgate(row["tool"]) and row.get("language")]
    if other := {row["instance"] for row in rows} - machines:
        raise ValueError(f"--own-from holds samples of {', '.join(sorted(other))}, not {', '.join(sorted(machines))}")
    return rows


def summarise(results, plan, own_from=()):
    lines, every, missing = [], [], []
    for block in plan:
        more, rows, gaps = block_tables(results, block)
        lines, every, missing = lines + more, every + rows, missing + gaps
    verdicts, gaps = broken_cells(results, plan)
    missing += gaps
    if not every and not verdicts:
        raise ValueError(f"no samples of the plan under {results}")
    # An earlier own sample fills a cell that this run has no own sample for, and never widens one it has.
    here = {(row["repo"], row["scenario"], row["tool"]) for row in every}
    rows = every + [row for row in earlier_own(own_from, {row["instance"] for row in every})
                    if (row["repo"], row["scenario"], row["tool"]) not in here]
    tables, slower = compare.language_tables(rows)
    wrong_counts, unchecked = compare.count_faults(rows, plan)
    broken_lines, unseen = compare.broken_tables(verdicts)
    unseen.sort(key=lambda line: not line.startswith("WRONG PASS"))
    name = lambda row: f"{row['repo']}/{row['scenario']}/{row['tool']}/{row['sample']}"
    failed = [f"{name(row)}: {'; '.join(row['failed_because'])}" for row in every if row["failed_because"]]
    flagged = [f"{name(row)}: {', '.join(row['flags'])}" for row in every if row["flags"]]
    left = [f"{name(row)}: {len(row['left_running'])} processes, such as {next(iter(row['left_running'].values()))[:80]}"
            for row in every if row["left_running"]]
    top = []
    for title, entries in (("Broken edits that were not seen", unseen), ("Slower than the own command", slower)):
        top += [f"## {title}", "", *([f"- {entry}" for entry in entries] or ["none"]), ""]
    for title, entries in (("Case counts that differ from the own command's", wrong_counts),
                           ("Case counts that nothing could check", unchecked), ("Failed samples", failed),
                           ("Missing samples", missing), ("Still running after a sample", left),
                           ("Flags from check-sample.py", flagged)):
        lines += [f"## {title}", "", *([f"- {entry}" for entry in entries] or ["none"]), ""]
    machines = ", ".join(sorted({row["instance"] for row in every}))
    lines = [f"Machine: {machines}", "", *top, *tables, *broken_lines, "# Every cell", "", *lines]
    return lines, every, bool(failed or missing or unseen or wrong_counts or unchecked)


def judge_canary(sample, plan, max_crates):
    expect = next((block.get("expect", {}) for block in plan if block["repo"] == sample.resolve().parts[-4]), {})
    row = judge(sample, expect)
    CHECK.show({**row, "wall_s": row["wall_s"] and round(row["wall_s"], 1)})
    why = row["failed_because"]
    # No count at all is as bad as too many: it means the logs were not read, not that nothing was built.
    # Every line counts, not every distinct crate: a split build compiles the same crates again, so its
    # distinct count is no higher than a single build's.
    if max_crates and not row["compiling"]:
        why.append("no Compiling line in the target logs")
    elif max_crates and row["compiling"] > max_crates:
        why.append(f"{row['compiling']} crates compiled, over {max_crates}, {row['compiling_repeats']} of them again: "
                   "the build is split")
    print(f"canary: {'; '.join(why) or 'accepted'}")
    return 1 if why else 0


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    what = parser.add_mutually_exclusive_group(required=True)
    what.add_argument("--results", type=Path)
    what.add_argument("--canary", type=Path)
    parser.add_argument("--plan", type=Path, required=True)
    parser.add_argument("--out", type=Path)
    parser.add_argument("--own-from", type=Path, action="append", default=[], metavar="SUMMARY_JSON")
    parser.add_argument("--max-crates", type=int, help="with --canary: more Compiling lines than this fail it")
    args = parser.parse_args()
    try:
        plan = json.loads(args.plan.read_text())
        if args.canary:
            return judge_canary(args.canary, plan, args.max_crates)
        lines, rows, bad = summarise(args.results, plan, args.own_from)
    except (OSError, ValueError) as error:
        print(f"summarise: {error}", file=sys.stderr)
        return 2
    out = args.out or args.results.resolve().parent
    out.mkdir(parents=True, exist_ok=True)
    (out / "summary.md").write_text("\n".join(lines))
    (out / "summary.json").write_text(json.dumps(rows, indent=2) + "\n")
    print("\n".join(lines))
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
