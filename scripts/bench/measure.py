#!/usr/bin/env python3
"""Record one invocation in a Linux benchmark scope."""

import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time


def read(path):
    try:
        return path.read_text().strip()
    except OSError:
        return None


def cgroup_path():
    relative = Path("/proc/self/cgroup").read_text().split("0::", 1)[1].strip()
    return Path("/sys/fs/cgroup") / relative.lstrip("/")


def seconds_in_time(output, field):
    match = re.search(rf"^\s*{field}: (\S+)$", output, re.M)
    return None if match is None else float(match[1])


def stat_number(output, key):
    match = re.search(rf"^\s*{key} (\d+)$", output or "", re.M)
    return None if match is None else int(match[1])


def measure(out, command):
    out.mkdir(parents=True, exist_ok=False)
    root_device = subprocess.check_output(["findmnt", "-n", "-o", "SOURCE", "/"], text=True).strip()
    counter = Path("/sys/class/block") / Path(root_device).name / "stat"
    cgroup = cgroup_path()
    user_slice = next((p for p in cgroup.parents if p.name == f"user-{os.getuid()}.slice"), None)
    subprocess.run(["sync"], check=True)
    sectors_before = int(counter.read_text().split()[6])
    cpu_before = read(user_slice / "cpu.stat") if user_slice else None
    io_before = read(cgroup / "io.stat")
    memory_events_before = read(cgroup / "memory.events")
    start = time.monotonic()
    with (out / "stdout.log").open("wb") as stdout, (out / "stderr.log").open("wb") as stderr:
        run = subprocess.run(["/usr/bin/time", "-v", "-o", str(out / "time.txt"), *command],
                             stdout=stdout, stderr=stderr, check=False)
    wall = time.monotonic() - start
    cpu_after = read(user_slice / "cpu.stat") if user_slice else None
    memory_peak = read(cgroup / "memory.peak")
    memory_events_after = read(cgroup / "memory.events")
    subprocess.run(["sync"], check=True)
    sectors_after = int(counter.read_text().split()[6])
    metrics = {
        "command": command, "cwd": str(Path.cwd()), "exit": run.returncode, "wall_s": wall,
        "root_device": root_device, "root_block_stat": str(counter),
        "sectors_before": sectors_before, "sectors_after": sectors_after,
        "bytes_written": (sectors_after - sectors_before) * 512,
        "cgroup": str(cgroup), "io_stat_before": io_before,
        "io_stat_after": read(cgroup / "io.stat"), "scope_cpu_stat": read(cgroup / "cpu.stat"),
        "scope_memory_peak_bytes": memory_peak,
        "memory_events_before": memory_events_before, "memory_events_after": memory_events_after,
        "user_slice_cpu_before": cpu_before, "user_slice_cpu_after": cpu_after,
    }
    oom_before = stat_number(memory_events_before, "oom_kill")
    oom_after = stat_number(memory_events_after, "oom_kill")
    if oom_before is not None and oom_after is not None:
        metrics["oom_kills"] = oom_after - oom_before
    output = (out / "time.txt").read_text()
    user = seconds_in_time(output, r"User time \(seconds\)")
    system = seconds_in_time(output, r"System time \(seconds\)")
    metrics["gnu_cpu_s"] = user + system if user is not None and system is not None else None
    metrics["gnu_peak_rss_kib"] = seconds_in_time(output, r"Maximum resident set size \(kbytes\)")
    (out / "metrics.json").write_text(json.dumps(metrics, indent=2) + "\n")
    return run.returncode


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("out", type=Path)
    parser.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    sys.exit(measure(args.out, args.command))
