#!/usr/bin/env python3
"""Draw the README's two charts, each in a dark and a light version.

    python3 scripts/dev/speed-chart.py        writes assets/ruff-*.svg and assets/seconds-*.svg

- ruff: its test times as bars, and which bad tests each tool catches.
- seconds: every project in every situation, on one logarithmic scale.

The numbers are the medians of scripts/bench/ on one EC2 m7a.2xlarge. Change them here and in the
README's table together.
"""
from math import log10
from pathlib import Path

SITUATIONS = ["Nothing changed", "Small edit", "Shared code edited", "New worktree", "Four worktrees at once", "First run"]
# For each situation: seconds of the project's own command, then of fastgate. None was not measured.
SECONDS = {
    "ruff": [(46.1, 0.25), (46.2, 2.1), (96.2, 130), (298, 10.0), None, (292, 324)],
    "private app": [(54.5, 0.29), (56.3, 2.4), (64.6, 27.0), (211, 9.0), (779, 34.7), (211, 135)],
    "prometheus": [(3.6, 0.56), (7.5, 9.4), (103, 101), (97.9, 56.8), (274, 232), (175, 176)],
    "pydantic": [(74.1, 0.18), (74.3, 21.6), (74.1, 22.2), (90.0, 28.9), (95.3, 125), (89.5, 39.6)],
    "elysia": [(3.5, 0.10), (3.5, 1.6), (3.5, 1.6), (3.4, 1.9), None, (3.6, 1.6)],
    "vite": [(3.3, 0.20), (3.3, 4.0), (3.3, 4.2), (3.9, 4.9), None, (3.9, 4.4)],
    "metro": [(12.7, 0.09), (12.8, 13.2), (12.7, 13.2), (19.8, 20.7), (58.3, 81.9), (19.7, 20.0)],
    "Polly": [(37.5, 0.07), (39.9, 41.6), (102, 108), (107, 106), (288, 437), (115, 110)],
    "mbedtls": [(13.6, 0.11), (13.6, 14.1), (26.2, 24.7), (27.0, 26.9), (71.9, 108), (27.2, 27.5)],
    "abseil": [(21.7, 0.10), (24.5, 25.0), (223, 207), (236, 212), None, (232, 212)],
}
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
        known = [(project, row[index]) for project, row in SECONDS.items() if row[index]]
        parts.append(f"{name}: " + ", ".join(f"{project} {a:g} and {b:g}" for project, (a, b) in known))
    return "Seconds of each project's own test command, then of fastgate. " + ". ".join(parts) + "."


def draw_seconds(c):
    out = [text(28, 38, 19, c["ink"], "Seconds for each project and situation", weight=600),
           text(28, 61, 14, c["soft"], "Further left is better. Each line to the right is ten times longer. 8-core server."),
           f'<circle cx="618" cy="33" r="5.5" fill="{c["other"]}"/>', text(630, 38, 14, c["soft"], "own command"),
           f'<circle cx="752" cy="33" r="5.5" fill="{c["ours"]}"/>', text(764, 38, 14, c["soft"], "fastgate")]
    row_height, panel, names, plot = 21, 290, 88, 196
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
            if row[index] is None:
                out.append(text(x0 + 400, y + 4, 12, c["soft"], "not measured", "end"))
                continue
            other, ours = row[index]
            out.append(f'<path d="M{at(other):.1f} {y}H{at(ours):.1f}" stroke="{c["other"]}" stroke-width="2"/>')
            for value, fill in ((other, c["other"]), (ours, c["ours"])):
                out.append(f'<circle cx="{at(value):.1f}" cy="{y}" r="5.5" fill="{fill}" stroke="{c["back"]}" stroke-width="2"/>')
            out.append(text(x0 + 400, y + 4, 12, c["ink"], f"{other:g} → {ours:g}", "end"))
    return picture(c, 98 + 3 * panel - 14, describe_seconds(), out)


if __name__ == "__main__":
    assets = Path(__file__).resolve().parents[2] / "assets"
    for theme, colours in THEMES.items():
        (assets / f"ruff-{theme}.svg").write_text(draw_ruff(colours), encoding="utf-8")
        (assets / f"seconds-{theme}.svg").write_text(draw_seconds(colours), encoding="utf-8")
    print(describe(), describe_seconds(), sep="\n")
