#!/usr/bin/env python3
"""Count passing, failing and skipped test cases in test logs, by runner line format.

Usage: parity-cases.py LOG [LOG ...] > cases.json
Reads Bun (`(pass) name`), libtest (`test name ... ok`) and nextest (`PASS [ 1.2s] crate name`)
lines. Prints totals and the sorted case names per verdict, so two tools' logs can be diffed.
"""
import json
import re
import sys

ANSI = re.compile(r"\x1b\[[0-9;]*[A-Za-z]")
PATTERNS = [
    ("bun", re.compile(r"^\s*\((pass|fail|skip|todo)\) (.+?)(?: \[[\d.]+m?s\])?$")),
    ("libtest", re.compile(r"^test (\S.*?) \.\.\. (ok|FAILED|ignored)\b")),
    ("nextest", re.compile(r"^\s*(PASS|FAIL|SKIP|TIMEOUT|SIGSEGV|SIGABRT) \[\s*[\d.]+s\] (.+)$")),
]
VERDICT = {"pass": "pass", "ok": "pass", "PASS": "pass", "fail": "fail", "FAILED": "fail",
           "FAIL": "fail", "TIMEOUT": "fail", "SIGSEGV": "fail", "SIGABRT": "fail",
           "skip": "skip", "todo": "skip", "ignored": "skip", "SKIP": "skip"}


def cases(paths):
    found = {"pass": set(), "fail": set(), "skip": set()}
    for path in paths:
        with open(path, errors="replace") as log:
            for raw in log:
                line = ANSI.sub("", raw.rstrip("\n"))
                # A project's own gate may prefix lane output with a lane tag, such as `[platform-api] `.
                line = re.sub(r"^\[[\w.-]+\] ", "", line)
                for kind, pattern in PATTERNS:
                    match = pattern.match(line)
                    if not match:
                        continue
                    if kind == "libtest":
                        name, word = match[1], match[2]
                    else:
                        word, name = match[1], match[2]
                    found[VERDICT[word]].add(f"{kind}:{name.strip()}")
                    break
    return {k: sorted(v) for k, v in found.items()}


if __name__ == "__main__":
    result = cases(sys.argv[1:])
    print(json.dumps({"counts": {k: len(v) for k, v in result.items()}, **result}, indent=1))
