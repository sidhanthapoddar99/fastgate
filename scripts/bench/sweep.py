#!/usr/bin/env python3
"""Find or end everything a benchmark started, wherever it went.

Usage: python3 -I sweep.py list [--lab DIR]     one line per unit or process that is still there; exit 1 when any is
       python3 -I sweep.py end [--lab DIR]      end them all; exit 1 when one would not end

Ending a sample's own scope is not enough. fastgate starts its work in units of its own beside that scope,
and a compiler server outlives the command that started it. So a process counts as the benchmark's when its
working folder or its FASTGATE_HOME lies in the lab's tools/, wt/, src/ or home/ folder, or in bench/runs/,
where a script keeps its own checkouts. The unit that holds such a process ends whole, because a test may
have moved elsewhere and cleared its environment.
Login sessions and the caller's own unit are never ended: a person may have a shell in a checkout.
"""

import argparse
import os
from pathlib import Path
import signal
import subprocess
import sys
import time

CGROUPS = Path("/sys/fs/cgroup")
WORK_FOLDERS = ("tools", "wt", "src", "home", "bench/runs")
SAMPLE = "fastgate-bench-sample-"   # how the name of every scope that runner.py makes begins
GRACE = 10          # seconds between the polite signal and the kill


def cgroup_of(pid):
    try:
        return Path(f"/proc/{pid}/cgroup").read_text().split("0::", 1)[1].split("\n", 1)[0]
    except (OSError, IndexError):
        return None


def unit_of(cgroup):
    """The cgroup to end for a process: fastgate's own slice when it is in one, else its scope or service.
    None for a login session and for anything that is not a unit of the user's manager."""
    parts = Path(cgroup).parts
    try:
        start = next(at for at, part in enumerate(parts) if part.startswith("user@")) + 1
    except StopIteration:
        return None
    for at, part in enumerate(parts[start:], start):
        if part.endswith((".scope", ".service")) or (part.endswith(".slice") and "fastgate_" in part):
            return "/".join(parts[1:at + 1])
    return None


def inside(path, folders):
    return any(path == folder or path.startswith(folder + "/") for folder in folders)


def is_ours(pid, folders):
    try:
        if inside(os.readlink(f"/proc/{pid}/cwd"), folders):
            return True
        environment = Path(f"/proc/{pid}/environ").read_bytes().split(b"\0")
    except OSError:     # it ended, or it is another user's
        return False
    home = next((line[len(b"FASTGATE_HOME="):] for line in environment if line.startswith(b"FASTGATE_HOME=")), b"")
    return inside(os.fsdecode(home), folders)


def command_of(pid):
    try:
        return Path(f"/proc/{pid}/cmdline").read_bytes().replace(b"\0", b" ").decode(errors="replace").strip()[:200]
    except OSError:
        return ""


def zombie(pid):
    try:
        return Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[0] == "Z"
    except (OSError, IndexError):
        return True


def find(lab, keep=()):
    """Every process of the benchmark that this one may end, as {pid: unit's cgroup or None}."""
    folders = [f"{os.path.realpath(lab)}/{name}" for name in WORK_FOLDERS]
    mine, found = cgroup_of(os.getpid()), {}
    for entry in os.listdir("/proc"):
        if not entry.isdigit() or int(entry) in keep or int(entry) == os.getpid():
            continue
        cgroup = cgroup_of(entry)
        if cgroup is None or cgroup == mine or "/session-" in cgroup or zombie(entry) or not is_ours(entry, folders):
            continue
        found[int(entry)] = unit_of(cgroup)
    return found


def members(unit):
    """Every process in a unit's cgroup and the groups below it."""
    out = set()
    for procs in (CGROUPS / unit).rglob("cgroup.procs"):
        try:
            out.update(int(line) for line in procs.read_text().split())
        except OSError:     # the group went away, or holds threads only
            continue
    return {pid for pid in out if not zombie(pid)}


def end(lab, units=(), keep=(), grace=GRACE):
    """End the benchmark's processes and the named units (unit names, such as a sample's scope), politely
    first. `keep` holds process IDs to leave alone. Returns (what was ended, what would not end)."""
    ended, skip = {}, {os.getpid(), *keep}
    own = [scope_path(unit) for unit in units]
    for signum, wait in ((signal.SIGTERM, grace), (signal.SIGKILL, 10), (signal.SIGKILL, 10)):
        found = find(lab, skip)
        groups = {unit for unit in [*found.values(), *own] if unit}
        targets = (set(found) | {pid for group in groups for pid in members(group)}) - skip
        if not targets:
            break
        for pid in targets:
            ended.setdefault(pid, command_of(pid))
            try:
                os.kill(pid, signum)
            except OSError:
                pass
        deadline = time.monotonic() + wait
        while time.monotonic() < deadline and any(alive(pid) for pid in targets):
            time.sleep(0.1)
    names = sorted({Path(unit).name for unit in own if unit and not members(unit)})
    if names:   # a unit whose last process was killed would stay behind as failed
        subprocess.run(["systemctl", "--user", "reset-failed", *names], capture_output=True, check=False)
    left = find(lab, skip)
    return sorted(set(ended.values())), {pid: command_of(pid) for pid in left}


def alive(pid):
    return Path(f"/proc/{pid}").exists() and not zombie(pid)


def scope_path(unit):
    """A unit's cgroup, or None when it is gone."""
    said = subprocess.run(["systemctl", "--user", "show", "-p", "ControlGroup", "--value", unit],
                          text=True, capture_output=True, check=False).stdout.strip()
    return said.lstrip("/") or None


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("what", choices=("list", "end"))
    parser.add_argument("--lab", type=Path, default=Path(os.environ.get("FG_LAB") or Path.home() / "fastgate-lab"))
    args = parser.parse_args()
    if args.what == "list":
        found = find(args.lab)
        for pid, unit in sorted(found.items()):
            print(f"{pid} {Path(unit).name if unit else '-'} {command_of(pid)}")
        return 1 if found else 0
    ended, left = end(args.lab)
    for command in ended:
        print(f"ended: {command}")
    for pid, command in left.items():
        print(f"would not end: {pid} {command}", file=sys.stderr)
    return 1 if left else 0


if __name__ == "__main__":
    sys.exit(main())
