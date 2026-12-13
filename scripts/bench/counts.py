"""How many cases a project's own command ran, and how long it built, read from what it printed.

A tool that runs fewer cases wins every speed cell, so a sample's count is compared with the own command's.
cases() knows the closing lines of pytest, Vitest, Jest, Bun, nextest, CTest, `dotnet test` and the stream of
`go test -json`. It gives {"passed", "skipped", "failed"}, or None when it knows none of them: no count at
all is never taken for an equal one.
"""

import json
import re

ANSI = re.compile(r"\x1b\[[0-9;]*m")
WORD = r"(\d+) {}\b"


def number(text, word):
    """The count before a word, such as the 12 of "12 passed"; 0 when the word is not there."""
    match = re.search(WORD.format(word), text)
    return int(match[1]) if match else 0


def last(pattern, text):
    found = re.findall(pattern, text, re.M)
    return found[-1] if found else None


def pytest(text):
    line = last(r"^=+ (.*(?:passed|failed|errors?|skipped).*) in [\d.]+s.*$", text)
    if line is None and (at := text.rfind("\nResults (")) >= 0:     # the pytest-pretty plugin's block
        line = " ".join(re.findall(r"^\s+(\d+ [a-z]+)", text[at:], re.M))
    if not line:
        return None
    return (number(line, "passed") + number(line, "xpassed"), number(line, "skipped") + number(line, "xfailed"),
            number(line, "failed") + number(line, "errors?"))


def vitest(text):
    line = last(r"^\s+Tests {2,}(.*\(\d+\))\s*$", text)
    return line and (number(line, "passed"), number(line, "skipped") + number(line, "todo"), number(line, "failed"))


def jest(text):
    line = last(r"^Tests: +(.*\d+ total)$", text)
    return line and (number(line, "passed"), number(line, "skipped") + number(line, "todo"), number(line, "failed"))


def bun(text):
    if not re.search(r"^Ran \d+ tests? across \d+ files?", text, re.M):
        return None
    count = lambda word: int(last(rf"^\s*(\d+) {word}$", text) or 0)
    return count("pass"), count("skip") + count("todo"), count("fail")


def nextest(text):
    line = last(r"^\s*Summary \[.*?\] +(.*)$", text)
    return line and (number(line, "passed"), number(line, "skipped"), number(line, "failed") + number(line, "timed out"))


def ctest(text):
    if not re.search(r"\d+% tests passed, \d+ tests? failed out of \d+", text):
        return None
    ends = re.findall(r"^\s*\d+/\d+ +Test +#\d+: .*?(\*{3}\S.*?|Passed) +[\d.]+ sec", text, re.M)
    passed = ends.count("Passed")
    skipped = sum(end.startswith(("***Skipped", "***Not Run (Disabled)")) for end in ends)
    return passed, skipped, len(ends) - passed - skipped


def dotnet(text):
    """The closing block of the Microsoft testing platform, or VSTest's line per test project, summed."""
    if at := text.rfind("Test run summary:") + 1:
        count = lambda word: int(last(rf"^\s+{word}: (\d+)", text[at:]) or 0)
        return count("succeeded"), count("skipped"), count("failed")
    rows = re.findall(r"Failed: +(\d+), Passed: +(\d+), Skipped: +(\d+), Total:", text)
    return rows and (sum(int(r[1]) for r in rows), sum(int(r[2]) for r in rows), sum(int(r[0]) for r in rows))


def go_json(text):
    """Top-level tests only, because a subtest is part of its test."""
    ends = {}
    for line in text.splitlines():
        if not line.startswith('{"') or '"Test":' not in line:
            continue
        try:
            event = json.loads(line)
        except ValueError:
            continue
        if event.get("Action") in ("pass", "skip", "fail") and "/" not in event["Test"]:
            ends[(event.get("Package"), event["Test"])] = event["Action"]
    actions = list(ends.values())
    return ends and (actions.count("pass"), actions.count("skip"), actions.count("fail"))


READERS = (go_json, nextest, vitest, jest, bun, ctest, dotnet, pytest)


def cases(text):
    text = ANSI.sub("", text)
    for reader in READERS:
        if found := reader(text):
            return dict(zip(("passed", "skipped", "failed"), found, strict=True), reader=reader.__name__)
    return None


def phases(sample_text, timed):
    """Build and test milliseconds of an own command, each None when nothing separates them. `timed` is what
    the adapter's phase() helper wrote; Cargo's own closing line gives the build otherwise."""
    out = {"build_ms": None, "test_ms": None}
    for line in (timed or "").splitlines():
        name, milliseconds = line.split()
        out[f"{name}_ms"] = (out.get(f"{name}_ms") or 0) + int(milliseconds)
    if out["build_ms"] is None:
        text = ANSI.sub("", sample_text)
        if match := re.search(r"Finished `[^`]+` profile \[[^\]]+\] target\(s\) in (?:(\d+)m )?([\d.]+)s", text):
            out["build_ms"] = round((int(match[1] or 0) * 60 + float(match[2])) * 1000)
        if match := re.search(r"^\s*Summary \[ *([\d.]+)s\]", text, re.M):
            out["test_ms"] = round(float(match[1]) * 1000)
    return out
