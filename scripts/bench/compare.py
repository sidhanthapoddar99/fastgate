"""fastgate against each project's own command, one table per language, and the checks that make it fair.

It works on the rows that summarise.py's judge() makes. A tool is fastgate, or a labelled variant of it such
as fastgate-nocache; the own command is the first of the adapter's TOOLS. Only samples that passed count.
"""

from functools import partial
import statistics

from adapter import is_fastgate
import broken

# Cells in which every case must have an answer, run or reused, so the counts must be equal.
WHOLE = ("canary", "cold", "unchanged", "fresh-worktree-full")
ORDER = ("cold", "unchanged", "leaf-edit", "shared-edit", "shared-edit-code", "docs-edit", "fresh-worktree",
         "fresh-worktree-full", "two-worktrees", "four-worktrees")


def good(rows, **want):
    return [row for row in rows if not row["failed_because"] and all(row.get(k) == v for k, v in want.items())]


def values(rows, key):
    return [row[key] for row in rows if row.get(key) is not None]


def middle(rows, key, scale=1, digits=1):
    found = values(rows, key)
    return f"{statistics.median(found) / scale:,.{digits}f}" if found else "-"


def pair(own, mine, key, scale=1, digits=1):
    return f"{middle(own, key, scale, digits)} / {middle(mine, key, scale, digits)}"


def spread(rows):
    """The median wall time, and the fastest and slowest sample behind it."""
    walls = values(rows, "wall_s")
    if not walls:
        return "-"
    text = f"{statistics.median(walls):.1f}"
    return text if len(walls) == 1 else f"{text} ({min(walls):.1f}–{max(walls):.1f})"


def verdict(own, mine):
    """(ratio, word) of one cell. SLOWER: fastgate's median is above the slowest sample of the own command.
    One own sample has no spread, so the word then says so and any later sample may change it."""
    theirs, ours = values(own, "wall_s"), values(mine, "wall_s")
    if not theirs or not ours:
        return "-", "no own sample" if ours else "no fastgate sample"
    median, base = statistics.median(ours), statistics.median(theirs)
    word = "SLOWER" if median > max(theirs) else "faster" if median < min(theirs) else "same"
    return f"{base / median:.2f}x" if median else "-", word + (" (1 own sample)" if len(theirs) == 1 else "")


def reuse(rows):
    """What the median run reused: whole targets, and pieces (test files, packages or programs) inside others."""
    if not rows:
        return "-"
    row = sorted(rows, key=lambda row: row["wall_s"])[(len(rows) - 1) // 2]
    text = f"{row['targets_reused']} of {row['targets']} targets"
    if row["pieces_kept"] or row["pieces_ran"]:
        text += f"; {row['pieces_kept']} pieces kept, {row['pieces_ran']} ran"
    return text


def cell_rows(rows, repo, tool, cell):
    """(own, fastgate's) good rows of one cell."""
    here = [row for row in rows if row["repo"] == repo and row["scenario"] == cell]
    own = [row for row in good(here) if row["tool"] == row.get("own_tool")]
    if not own:     # a canary may use another own command, such as one that also counts the cases
        own = [row for row in good(here) if not is_fastgate(row["tool"])]
        own = [row for row in own if row["tool"] == own[0]["tool"]]
    return own, good(here, tool=tool)


def pair_table(rows, repo, tool):
    """The two tables of one project and one fastgate tool: the time, then what it cost."""
    cells = [cell for cell in ORDER if any(row["repo"] == repo and row["scenario"] == cell for row in rows)]
    time = ["| Cell | Own command, s | fastgate, s | Own ÷ fastgate | Verdict | Build s, own / fastgate | Test s, own / fastgate | Reused |",
            "|---" * 8 + "|"]
    cost = ["| Cell | CPU-s, own / fastgate | Cores kept busy | Width by fastgate's own report | Peak GB | Written GB | Disk kept GB |",
            "|---" * 7 + "|"]
    slower = []
    for cell in cells:
        own, mine = cell_rows(rows, repo, tool, cell)
        ratio, word = verdict(own, mine)
        if word.startswith("SLOWER"):
            slower.append(f"{repo}, {cell}, {tool}: {spread(mine)} s against {spread(own)} s")
        both = partial(pair, own, mine)
        time.append(f"| {cell} | {spread(own)} | {spread(mine)} | {ratio} | {word} | {both('build_ms', 1000)} | "
                    f"{both('test_ms', 1000)} | {reuse(mine)} |")
        cost.append(f"| {cell} | {both('cpu_s', 1, 0)} | {both('cores_busy')} | {middle(mine, 'effective_width')} | "
                    f"{both('memory_peak_bytes', 1e9)} | {both('bytes_written', 1e9, 2)} | {both('disk_kept_bytes', 1e9, 2)} |")
    return [*time, "", *cost, ""], slower


def language_tables(rows):
    """Markdown lines, and one line for every cell in which fastgate is slower than the own command's spread."""
    lines, slower = [], []
    compared = [row for row in rows if row["scenario"] != "broken-edit" and row.get("language")]
    languages = list(dict.fromkeys(row["language"] for row in compared))
    for language in languages:
        lines += [f"## {language}", ""]
        for repo in dict.fromkeys(row["repo"] for row in compared if row["language"] == language):
            here = [row for row in compared if row["repo"] == repo]
            own = next((row["own_tool"] for row in here), "-")
            for tool in dict.fromkeys(row["tool"] for row in here if is_fastgate(row["tool"])):
                table, more = pair_table(compared, repo, tool)
                lines += [f"### {repo}: `{own}` against `{tool}`", "", *table]
                slower += more
    if languages:
        lines += ["Times are medians, with the fastest and slowest sample in brackets. fastgate had all the machine's "
                  "threads (`cpu: 0` below `reserve:`), `LC_ALL=C` and scratch space in RAM, as `_common.sh` sets. "
                  "A phase is summed over targets, so targets that ran side by side can exceed the wall time. "
                  "Cores kept busy is CPU-seconds over wall time, measured the same way for both sides.", ""]
    return lines, slower


def count_faults(rows, plan):
    """Every fastgate sample of a whole cell whose cases are not the own command's, and every project whose
    count nothing could check. A wrong count makes a fast time worthless, so both fail the run. Only an
    as_user plan must prove its counts: a series of fastgate alone has no own command to ask."""
    faults, unchecked = [], {}
    expected = {block["repo"]: block.get("expect", {}) for block in plan}
    for row in rows:
        if not is_fastgate(row["tool"]) or row["scenario"] not in WHOLE or row["failed_because"]:
            continue
        repo, mine = row["repo"], row["answered"]
        own = {tuple(other["own_cases"][key] for key in ("passed", "skipped")) for other in rows
               if other["repo"] == repo and other.get("own_cases") and not other["own_cases"]["failed"]}
        given = expected.get(repo, {}).get("cold" if row["scenario"] == "canary" else row["scenario"])
        own |= {tuple(given)} if given else set()
        if not own and row.get("as_user"):
            unchecked[repo] = f"{repo}: {mine} cases, and nothing to compare them with"
        elif own and mine not in {passed for passed, _ in own}:
            faults.append(f"{repo}/{row['scenario']}/{row['tool']}/{row['sample']}: {mine} cases passed, and the own "
                          f"command passed {' or '.join(str(passed) for passed, _ in sorted(own))}")
    return faults, sorted(unchecked.values())


def broken_tables(verdicts):
    """The broken-edit cells: one line per break and user run, and the lines of what is not good.
    `verdicts` holds (repo, tool, verdict of samples.broken_verdicts)."""
    if not verdicts:
        return [], []
    lines = ["## Broken edits", "",
             "After a warm pass one line breaks a file that the tests reach in an indirect way. fastgate runs as an agent "
             "does, then everything runs fresh. Both must name the same failures.", "",
             "| Project | Tool | Break | Run | Seconds | Verdict | Why |", "|---" * 7 + "|"]
    bad = []
    for repo, tool, one in verdicts:
        run = {"broken-edit": "`--changed HEAD`", "broken-plain": "plain"}.get(one["role"], one["role"])
        wall = "-" if one["wall_s"] is None else f"{one['wall_s']:.1f}"
        lines.append(f"| {repo} | {tool} | {one['name']} | {run} | {wall} | {one['state']} | {one['why']} |")
        if one["state"] != "ok":
            some = "; ".join(f"{target} {case}" for target, case in (one["missed"] or one["extra"])[:5])
            bad.append(f"{one['state']}: {repo}/{tool}, {one['name']}, {run}: {one['why']}" + (f" ({some})" if some else ""))
    seen = {one["name"].split("-")[0] for _, _, one in verdicts if one["state"] == "ok"}
    lines += ["", "Shapes proved here: " + (", ".join(shape for shape in broken.SHAPES if shape in seen) or "none") + "."]
    if missing := [f"{shape} ({what})" for shape, what in broken.SHAPES.items() if shape not in seen]:
        lines += ["Shapes not proved here: " + ", ".join(missing) + "."]
    return [*lines, ""], bad
