#!/usr/bin/env python3
"""Read a fleet file for `ctl aws fleet` and print one line per job, or refuse the whole file.

Usage: python3 -I fleet-file.py <file.json>

Each line is: server, hours, kind, label, then the plan or the script's words, quoted for Bash; tabs between.
A job's label names its run folder, so a later start finds what is finished. A script's label holds a
checksum of its arguments, because the same script with other arguments is another job.
"""

import json
from pathlib import PurePath
import re
import shlex
import sys
import zlib


def refuse(why):
    sys.exit(f"{sys.argv[1]}: {why}")


def keys(thing, where, needed, allowed):
    """A dict with the keys it needs and no unknown one, because a misspelt key would be ignored for hours."""
    if not isinstance(thing, dict):
        refuse(f"{where} is not an object")
    if missing := sorted(needed - thing.keys()):
        refuse(f"{where} has no {', '.join(missing)}")
    if unknown := sorted(thing.keys() - needed - allowed):
        refuse(f"{where} has an unknown {', '.join(unknown)}")


def job(given, where):
    if "script" not in given:
        keys(given, where, {"plan"}, set())
        words = [given["plan"]]
    else:
        keys(given, where, {"script"}, {"args"})
        words = [given["script"], *given.get("args", [])]
        if PurePath(str(words[0])).name != words[0]:
            refuse(f"{where}: a script is a file name at the top of BENCH_PRIVATE_DIR")
    if not all(isinstance(word, str) and word.isprintable() for word in words) or not words[0]:
        refuse(f"{where}: the plan, the script and its arguments are texts on one line")
    label = re.sub(r"[^A-Za-z0-9.-]", "_", re.sub(r"\.(json|py)$", "", PurePath(words[0]).name))
    if "script" not in given:
        return "plan", label, words
    first = re.sub(r"[^A-Za-z0-9.-]", "_", words[1])[:20] + "-" if len(words) > 1 else ""
    return "script", f"{label}-{first}{zlib.crc32(json.dumps(words).encode()):08x}", words


def main():
    try:
        with open(sys.argv[1], encoding="utf-8") as file:
            fleet = json.load(file)
    except (OSError, ValueError) as error:
        refuse(f"not a readable JSON file: {error}")
    keys(fleet, "the file", {"servers"}, {"about"})
    if not isinstance(fleet["servers"], list) or not fleet["servers"]:
        refuse("servers is not a list with a server in it")
    lines, names = [], set()
    for at, server in enumerate(fleet["servers"], 1):
        keys(server, f"server {at}", {"name", "hours", "jobs"}, {"about"})
        name, hours = server["name"], server["hours"]
        if not isinstance(name, str) or not re.fullmatch(r"(?!i-)[a-z][a-z0-9-]{0,30}", name) or name in names:
            refuse(f"server {at}: its name must be its own, in small letters, digits and dashes, not {name!r}")
        names.add(name)
        if type(hours) is not int or not 1 <= hours <= 24:
            refuse(f"{name}: hours must be 1 to 24, not {hours!r}")
        if not isinstance(server["jobs"], list) or not server["jobs"]:
            refuse(f"{name} has no jobs")
        labels = set()
        for number, given in enumerate(server["jobs"], 1):
            kind, label, words = job(given, f"{name}, job {number}")
            if label in labels:
                refuse(f"{name}: two jobs are called {label}")
            labels.add(label)
            lines.append("\t".join([name, str(hours), kind, label, shlex.join(words)]))
    print(*lines, sep="\n")


if __name__ == "__main__":
    main()
