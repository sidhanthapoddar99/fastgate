#!/usr/bin/env python3
"""Draw the README's five charts, each in a dark and a light version.

    python3 scripts/dev/speed-chart.py        writes assets/{ruff,seconds,pull-requests,commits,disk-writes}-*.svg

- ruff: its test times as bars, and which bad tests each tool catches.
- seconds: every project in every situation, on one logarithmic scale.
- pull-requests: a ruff pull request from an empty build folder, as CI checks one, for each tool.
- commits: twenty ruff commits one after another on a warm machine, for each tool and each commit.
- disk-writes: what forty Rust edits in four worktrees write to the SSD, with the RAM cache off and at 8 GiB.

The seconds are averages of scripts/bench/ on EC2 m7a.2xlarge servers. The disk writes are single runs
on EC2 i4i.8xlarge servers. Change them here and in the README's tables together.
"""
from math import log10
from pathlib import Path

SITUATIONS = ["Nothing changed", "Small edit", "Shared code edited", "New worktree", "Four worktrees at once", "First run"]
# For each situation: seconds of the project's own command, then of fastgate. None was not measured;
# a string says why a measured cell is left out.
FAILED = "own tests failed"
SECONDS = {
    "ruff": [(46.1, 0.31), (46.2, 1.7), (96.2, 75.1), (298, 8), None, (292, 275)],
    "15+ private crates": [(54.5, 0.27), (56.3, 2), (64.6, 26.1), (211, 17.1), (779, 33.5), (211, 138)],
    "prometheus": [(3.6, 0.64), (7.5, 8.8), (103, 98.1), (97.9, 56), (274, 171), (175, 174)],
    "pydantic": [(74.1, 0.14), (74.3, 21), (74.1, 20.8), (90, 23.5), (95.3, 67.2), (84, 24.4)],
    "elysia": [(3.5, 0.09), (3.5, 1.4), (3.5, 1.3), (3.4, 1.4), FAILED, (3.6, 1.4)],
    "vite": [(3.3, 0.22), (3.3, 3.8), (3.3, 3.9), (3.9, 4.4), None, (3.9, 4.4)],
    "metro": [(12.7, 0.09), (12.8, 12.8), (12.7, 13), (19.8, 20.1), (58.3, 65.5), (19.7, 19.9)],
    "mbedtls": [(13.6, 0.12), (13.6, 0.98), (26.2, 21.2), (27, 19.9), (71.9, 61.5), (27.2, 28.5)],
    "abseil": [(21.7, 0.1), (24.5, 6.5), (223, 209), (236, 35.8), (950, 100), (232, 214)],
}
# ruff pull requests, each in an empty build folder as CI checks one: the average seconds of five.
PULL_REQUESTS = [("cargo test", 292.6), ("cargo test, no debug info", 268.2), ("cargo nextest", 318.6), ("fastgate", 214.5)]
# Twenty ruff commits one after another on a warm machine: what each changed, then the seconds of
# cargo test, cargo test without debug info, cargo nextest and fastgate.
COMMITS = [
    ("dependency", 54.46, 52.55, 76.99, 43.15), ("dependency", 49.97, 48.35, 76.1, 42.8), ("ty", 196.51, 170.48, 211.15, 157.25),
    ("ty", 135.44, 115.58, 158.16, 93.35), ("ty", 155.46, 133.01, 179.5, 118.45), ("ty", 103.15, 89.19, 126.48, 69.2),
    ("linter", 66.61, 60.11, 88.35, 53.3), ("ty", 49.82, 48.49, 75.99, 43.25), ("ty", 155.58, 126.9, 171.67, 110.85),
    ("ty", 200.86, 182.04, 227.05, 160.85), ("linter", 189, 152.01, 215, 123.75), ("ty", 111.83, 97.94, 151.6, 82.45),
    ("ty", 160.9, 120.43, 161.95, 105.3), ("ty", 51.16, 48.61, 91.73, 56.75), ("docs", 49.53, 50.19, 76.02, 42.95),
    ("ty", 133.39, 110.44, 161.24, 99.4), ("ty", 159.81, 137.22, 183.07, 116.35), ("ty", 156.47, 126.27, 175.48, 112.2),
    ("linter", 71.84, 63.33, 93.77, 58.75), ("ty", 163.58, 133.93, 197.87, 114.3),
]
# Gigabytes that forty edits in four worktrees wrote to the SSD: the RAM cache off, then at 8 GiB.
DISK_WRITES = [("fastgate itself", 92.8, 22.4), ("ruff", 61.0, 25.2), ("3 private crates", 13.9, 0.25)]
# The rows of ruff's own chart: the words, and which situation.
SPEED = [(words, *SECONDS["ruff"][SITUATIONS.index(name)]) for words, name in (
    ("Nothing changed", "Nothing changed"), ("One small edit", "Small edit"),
    ("New worktree", "New worktree"), ("First run, nothing built", "First run"))]
# The rows of the README's safety table: what the bad test does, and whether each tool ends by itself and is not green.
SAFETY = [
    ("needs another test first", False, True),
    ("crashes", True, True),
    ("never ends", False, True),
    ("leaves a program running", False, True),
    ("name is misspelled", False, True),
]
THEMES = {
    "dark": dict(back="#0a0a0a", ink="#efefef", soft="#9c9c9c", other="#6b6b6b", ours="#338ced", line="#2b2b2b"),
    "light": dict(back="#ffffff", ink="#191919", soft="#666666", other="#b9b9b9", ours="#257de0", line="#e4e4e4"),
}
LEFT, RIGHT, WIDTH, BAR = 211, 852, 880, 18
SCALE = 400 / max(max(a, b) for _, a, b in SPEED)
FONT = "-apple-system,BlinkMacSystemFont,Segoe UI,Helvetica,Arial,sans-serif"


def seconds(value):
    return f"{value:.0f} s" if value >= 10 else f"{value:g} s"


def verdict(other, ours):
    if other / ours >= 2:
        return f"{other / ours:.0f}× faster"
    change = round(abs(ours - other) / other * 100)
    return "about the same" if change <= 3 else f"{change}% {'slower' if ours > other else 'faster'}"


def text(x, y, size, fill, words, anchor="start", weight=400):
    return (f'<text x="{x:g}" y="{y:g}" font-size="{size}" font-weight="{weight}" '
            f'text-anchor="{anchor}" fill="{fill}">{words}</text>')


def box(x, y, width, height, fill, stroke="none"):
    return f'<rect x="{x:g}" y="{y:g}" width="{width:g}" height="{height}" rx="3" fill="{fill}" stroke="{stroke}"/>'


def describe():
    speed = "; ".join(f"{name} {seconds(a)} against {seconds(b)}" for name, a, b in SPEED)
    return (f"Seconds to test ruff, cargo test against fastgate: {speed}. Bad tests caught: "
            f"{sum(a for _, a, _ in SAFETY)} of {len(SAFETY)} against {sum(b for _, _, b in SAFETY)} of {len(SAFETY)}.")


def draw_ruff(c):
    out = [text(28, 38, 19, c["ink"], "Testing ruff, about 10,000 tests", weight=600),
           text(28, 61, 14, c["soft"], "Seconds, shorter is better. 8-core server."),
           box(612, 27, 12, 12, c["other"]), text(630, 38, 14, c["soft"], "cargo test"),
           box(728, 27, 12, 12, c["ours"]), text(746, 38, 14, c["soft"], "fastgate")]
    y = 94
    top = y - 8
    for name, other, ours in SPEED:
        out.append(text(194, y + 25, 15, c["ink"], name, "end"))
        for value, fill, ink, at in ((other, c["other"], c["soft"], y), (ours, c["ours"], c["ink"], y + BAR + 2)):
            width = max(value * SCALE, 3)
            out += [box(LEFT, at, width, BAR, fill), text(LEFT + width + 9, at + 14, 13, ink, seconds(value))]
        out.append(text(RIGHT, y + 25, 17, c["ink"], verdict(other, ours), "end", 600))
        y += 62
    out.append(f'<path d="M210 {top}V{y - 14}" stroke="{c["line"]}"/>')

    y += 4
    out += [f'<path d="M28 {y}H{RIGHT}" stroke="{c["line"]}"/>',
            text(28, y + 34, 19, c["ink"], "Safety: bad tests caught", weight=600),
            text(28, y + 56, 14, c["soft"], "Five kinds of bad Rust test. A box is filled when the tool ends by itself and is not green.")]
    y += 76
    step = (RIGHT - 70 - LEFT) / len(SAFETY)
    for label, column, fill, ink in (("cargo test", 1, c["other"], c["soft"]), ("fastgate", 2, c["ours"], c["ink"])):
        out.append(text(194, y + 14, 15, c["ink"], label, "end"))
        for index, row in enumerate(SAFETY):
            out.append(box(LEFT + index * step, y, step - 6, BAR, fill if row[column] else "none",
                           fill if row[column] else c["line"]))
        caught = sum(row[column] for row in SAFETY)
        out.append(text(RIGHT, y + 15, 17, ink, f"{caught} of {len(SAFETY)}", "end", 600))
        y += BAR + 8
    for index, (name, _, _) in enumerate(SAFETY):
        words = name.split()
        half = (len(words) + 1) // 2
        for line, part in enumerate((words[:half], words[half:])):
            out.append(text(LEFT + index * step + (step - 6) / 2, y + 12 + line * 15, 12, c["soft"], " ".join(part), "middle"))
    return picture(c, y + 46, describe(), out)


def picture(c, height, label, out):
    head = (f'<svg xmlns="http://www.w3.org/2000/svg" width="{WIDTH}" height="{height}" viewBox="0 0 {WIDTH} {height}" '
            f'role="img" aria-label="{label}" font-family="{FONT}">')
    return "\n".join([head, f'<rect width="{WIDTH}" height="{height}" rx="12" fill="{c["back"]}"/>', *out, "</svg>", ""])


def describe_seconds():
    parts = []
    for index, name in enumerate(SITUATIONS):
        known = [(project, row[index]) for project, row in SECONDS.items() if isinstance(row[index], tuple)]
        parts.append(f"{name}: " + ", ".join(f"{project} {a:g} and {b:g}" for project, (a, b) in known))
    return "Seconds of each project's own test command, then of fastgate. " + ". ".join(parts) + "."


def draw_seconds(c):
    out = [text(28, 38, 19, c["ink"], "Seconds for each project and situation", weight=600),
           text(28, 61, 14, c["soft"], "Further left is better. Each line to the right is ten times longer. 8-core server."),
           f'<circle cx="618" cy="33" r="5.5" fill="{c["other"]}"/>', text(630, 38, 14, c["soft"], "own command"),
           f'<circle cx="752" cy="33" r="5.5" fill="{c["ours"]}"/>', text(764, 38, 14, c["soft"], "fastgate")]
    row_height, names, plot = 21, 124, 184
    panel = 80 + row_height * len(SECONDS)  # the rows, then the axis and the gap to the next panel
    low, high = log10(0.05), log10(1000)
    for index, situation in enumerate(SITUATIONS):
        x0, y0 = 28 + (index % 2) * 424, 98 + (index // 2) * panel
        at = lambda value: x0 + names + (log10(value) - low) / (high - low) * plot
        out.append(text(x0, y0, 15, c["ink"], situation, weight=600))
        out.append(text(x0 + 400, y0, 12, c["soft"], "own → fastgate", "end"))
        bottom = y0 + 14 + row_height * len(SECONDS)
        for tick in (0.1, 1, 10, 100, 1000):
            out.append(f'<path d="M{at(tick):.1f} {y0 + 12}V{bottom}" stroke="{c["line"]}"/>')
            out.append(text(round(at(tick), 1), bottom + 15, 11, c["soft"], f"{tick:g} s", "middle"))
        for line, (project, row) in enumerate(SECONDS.items()):
            y = y0 + 26 + line * row_height
            out.append(text(x0, y + 4, 13, c["ink"], project))
            if not isinstance(row[index], tuple):
                out.append(text(x0 + 400, y + 4, 12, c["soft"], row[index] or "not measured", "end"))
                continue
            other, ours = row[index]
            out.append(f'<path d="M{at(other):.1f} {y}H{at(ours):.1f}" stroke="{c["other"]}" stroke-width="2"/>')
            for value, fill in ((other, c["other"]), (ours, c["ours"])):
                out.append(f'<circle cx="{at(value):.1f}" cy="{y}" r="5.5" fill="{fill}" stroke="{c["back"]}" stroke-width="2"/>')
            out.append(text(x0 + 400, y + 4, 12, c["ink"], f"{other:g} → {ours:g}", "end"))
    return picture(c, 98 + 3 * panel - 14, describe_seconds(), out)


TOOLS = ["cargo test", "cargo test, no debug info", "cargo nextest", "fastgate"]


def compared(other, ours):
    change = round(abs(ours - other) / other * 100)
    return "about the same" if change <= 3 else f"fastgate {change}% {'slower' if ours > other else 'faster'}"


def tool_bars(c, y, rows, scale):
    """One bar per tool, fastgate last, each with its seconds; the others also say how fastgate compares."""
    ours = rows[-1][1]
    out = []
    for name, value in rows:
        mine = name == "fastgate"
        fill, ink = (c["ours"], c["ink"]) if mine else (c["other"], c["soft"])
        width = max(value * scale, 3)
        out += [text(214, y + 14, 15, c["ink"], name, "end", 600 if mine else 400),
                box(230, y, width, BAR, fill), text(230 + width + 9, y + 14, 13, ink, seconds_one(value))]
        if not mine:
            out.append(text(RIGHT, y + 14, 14, c["ink"], compared(value, ours), "end"))
        y += BAR + 14
    return out, y


def seconds_one(value):
    return f"{value:.1f} s"


def describe_pull_requests():
    return ("Seconds to check a ruff pull request from an empty build folder, as CI does, the average of five: "
            + "; ".join(f"{name} {value:.1f}" for name, value in PULL_REQUESTS) + ".")


def draw_pull_requests(c):
    out = [text(28, 38, 19, c["ink"], "A ruff pull request, checked as CI does", weight=600),
           text(28, 61, 14, c["soft"], "An empty build folder, then build and test. Average of five, in seconds; shorter is better. 8-core server.")]
    bars, y = tool_bars(c, 90, PULL_REQUESTS, 430 / max(v for _, v in PULL_REQUESTS))
    out += bars + [f'<path d="M229 82V{y - 6}" stroke="{c["line"]}"/>']
    return picture(c, y + 18, describe_pull_requests(), out)


def describe_commits():
    means = [sum(row[i + 1] for row in COMMITS) / len(COMMITS) for i in range(len(TOOLS))]
    each = "; ".join(f"{index} {row[0]} {row[1]:.0f} and {row[4]:.0f}" for index, row in enumerate(COMMITS, 1))
    return ("Seconds per ruff commit, twenty commits one after another on a warm machine. Average: "
            + ", ".join(f"{name} {mean:.1f}" for name, mean in zip(TOOLS, means))
            + f". Each commit, cargo test and fastgate: {each}.")


def draw_commits(c):
    means = [sum(row[i + 1] for row in COMMITS) / len(COMMITS) for i in range(len(TOOLS))]
    out = [text(28, 38, 19, c["ink"], "Twenty ruff commits, one after another", weight=600),
           text(28, 61, 14, c["soft"], "Each built and tested after the one before. Average seconds per commit; shorter is better. 8-core server.")]
    bars, y = tool_bars(c, 90, list(zip(TOOLS, means)), 430 / max(means))
    out += bars + [f'<path d="M229 82V{y - 6}" stroke="{c["line"]}"/>']

    y += 14
    out += [f'<path d="M28 {y}H{RIGHT}" stroke="{c["line"]}"/>',
            text(28, y + 34, 17, c["ink"], "Each commit", weight=600),
            f'<circle cx="420" cy="{y + 29}" r="5.5" fill="{c["other"]}"/>', text(432, y + 34, 14, c["soft"], "cargo test"),
            f'<circle cx="530" cy="{y + 29}" r="5.5" fill="{c["ours"]}"/>', text(542, y + 34, 14, c["soft"], "fastgate"),
            text(RIGHT, y + 34, 12, c["soft"], "cargo test → fastgate", "end")]
    top, row_height, left, plot = y + 56, 21, 214, 500
    at = lambda value: 230 + value / 250 * plot
    bottom = top + row_height * len(COMMITS)
    for tick in (0, 50, 100, 150, 200, 250):
        out.append(f'<path d="M{at(tick):.1f} {top - 8}V{bottom - 8}" stroke="{c["line"]}"/>')
        out.append(text(round(at(tick), 1), bottom + 8, 11, c["soft"], f"{tick} s", "middle"))
    for index, (kind, other, _, _, ours) in enumerate(COMMITS, 1):
        y = top + (index - 1) * row_height
        out.append(text(left, y + 4, 13, c["ink"], f"{index}  {kind}", "end"))
        out.append(f'<path d="M{at(other):.1f} {y}H{at(ours):.1f}" stroke="{c["other"]}" stroke-width="2"/>')
        for value, fill in ((other, c["other"]), (ours, c["ours"])):
            out.append(f'<circle cx="{at(value):.1f}" cy="{y}" r="5.5" fill="{fill}" stroke="{c["back"]}" stroke-width="2"/>')
        out.append(text(RIGHT, y + 4, 12, c["ink"], f"{other:.0f} → {ours:.0f}", "end"))
    return picture(c, bottom + 30, describe_commits(), out)


def gigabytes(value):
    return f"{value:.1f} GB" if value >= 1 else f"{value:g} GB"


def describe_disk_writes():
    return ("Gigabytes written to the SSD during forty Rust edits in four worktrees, with fastgate's RAM cache off and at 8 GiB: "
            + "; ".join(f"{name} {gigabytes(off)} and {gigabytes(on)}" for name, off, on in DISK_WRITES) + ".")


def draw_disk_writes(c):
    out = [text(28, 38, 19, c["ink"], "Written to the SSD during 40 Rust edits", weight=600),
           text(28, 61, 14, c["soft"], "Gigabytes, shorter is better. Four worktrees, 16 cores."),
           box(560, 27, 12, 12, c["other"]), text(578, 38, 14, c["soft"], "RAM cache off"),
           box(700, 27, 12, 12, c["ours"]), text(718, 38, 14, c["soft"], "8 GiB RAM cache")]
    scale = 440 / max(off for _, off, _ in DISK_WRITES)
    y = 94
    for name, off, on in DISK_WRITES:
        out.append(text(194, y + 25, 15, c["ink"], name, "end"))
        for value, fill, ink, at in ((off, c["other"], c["soft"], y), (on, c["ours"], c["ink"], y + BAR + 2)):
            width = max(value * scale, 3)
            out += [box(LEFT, at, width, BAR, fill), text(LEFT + width + 9, at + 14, 13, ink, gigabytes(value))]
        out.append(text(RIGHT, y + 25, 17, c["ink"], f"{(off - on) / off * 100:.0f}% less", "end", 600))
        y += 62
    out.append(f'<path d="M210 86V{y - 14}" stroke="{c["line"]}"/>')
    return picture(c, y + 6, describe_disk_writes(), out)


if __name__ == "__main__":
    assets = Path(__file__).resolve().parents[2] / "assets"
    for theme, colours in THEMES.items():
        (assets / f"ruff-{theme}.svg").write_text(draw_ruff(colours), encoding="utf-8")
        (assets / f"seconds-{theme}.svg").write_text(draw_seconds(colours), encoding="utf-8")
        (assets / f"pull-requests-{theme}.svg").write_text(draw_pull_requests(colours), encoding="utf-8")
        (assets / f"commits-{theme}.svg").write_text(draw_commits(colours), encoding="utf-8")
        (assets / f"disk-writes-{theme}.svg").write_text(draw_disk_writes(colours), encoding="utf-8")
    print(describe(), describe_seconds(), describe_pull_requests(), describe_commits(), describe_disk_writes(), sep="\n")
