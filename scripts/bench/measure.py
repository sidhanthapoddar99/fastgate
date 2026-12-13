#!/usr/bin/env python3
"""Record one invocation in a Linux benchmark scope.

With --limit, a command that is still going after that many seconds is ended with everything it started,
and its metrics say so. The same happens to one that hangs: for five minutes the whole user slice used
next to no CPU. The output up to then is kept.
"""

import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import threading
import time

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import sweep  # noqa: E402  (the folder of this file is not on the path under -I)

TIMED_OUT = 124                 # the exit code of a command that was ended, as timeout(1) gives
IDLE_S, IDLE_CPU_S = 300, 15    # a hang: this long with less CPU than this; the sampler alone uses about 3 s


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


class Watch(threading.Thread):
    """Ends the command when it runs too long or hangs. `reason` says which, or None."""

    def __init__(self, limit, lab, cpu_stat):
        super().__init__(daemon=True)
        self.limit, self.lab, self.cpu_stat = limit, lab, cpu_stat
        self.reason, self.would_not_end, self.over = None, {}, threading.Event()

    def cpu_s(self):
        used = stat_number(read(self.cpu_stat), "usage_usec") if self.cpu_stat else None
        return None if used is None else used / 1e6

    def run(self):
        started = since = time.monotonic()
        cpu = self.cpu_s()
        while not self.over.wait(min(5, self.limit / 10)):
            now, used = time.monotonic(), self.cpu_s()
            if now - started >= self.limit:
                self.reason = f"over its limit of {self.limit:g} s"
            elif now - since >= IDLE_S:
                if None not in (cpu, used) and used - cpu < IDLE_CPU_S:
                    self.reason = f"hung: {used - cpu:.0f} CPU-seconds in {now - since:.0f} s"
                since, cpu = now, used
            if self.reason:
                # Only a scope that the runner made may end whole: by hand, this is the terminal's own.
                unit = cgroup_path().name
                _, self.would_not_end = sweep.end(self.lab, [unit] if unit.startswith(sweep.SAMPLE) else [])
                return


def measure(out, command, limit=None, lab=None):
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
        run = subprocess.Popen(["/usr/bin/time", "-v", "-o", str(out / "time.txt"), *command],
                               stdout=stdout, stderr=stderr)
        watch = Watch(limit, lab, user_slice / "cpu.stat" if user_slice else None) if limit else None
        if watch:
            watch.start()
        run.wait()
    wall = time.monotonic() - start
    if watch:
        watch.over.set()
        watch.join()
    stopped = watch.reason if watch else None
    code = TIMED_OUT if stopped else run.returncode
    cpu_after = read(user_slice / "cpu.stat") if user_slice else None
    memory_peak = read(cgroup / "memory.peak")
    memory_events_after = read(cgroup / "memory.events")
    subprocess.run(["sync"], check=True)
    sectors_after = int(counter.read_text().split()[6])
    metrics = {
        "command": command, "cwd": str(Path.cwd()), "exit": code, "wall_s": wall,
        "limit_s": limit, "timed_out": stopped, "would_not_end": watch.would_not_end if watch else {},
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
    output = read(out / "time.txt") or ""   # missing when the command was ended
    user = seconds_in_time(output, r"User time \(seconds\)")
    system = seconds_in_time(output, r"System time \(seconds\)")
    metrics["gnu_cpu_s"] = user + system if user is not None and system is not None else None
    metrics["gnu_peak_rss_kib"] = seconds_in_time(output, r"Maximum resident set size \(kbytes\)")
    (out / "metrics.json").write_text(json.dumps(metrics, indent=2) + "\n")
    return code


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--limit", type=float, help="seconds before the command is ended")
    parser.add_argument("--lab", type=Path, help="the lab folder, whose processes end with the command")
    parser.add_argument("out", type=Path)
    parser.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    if args.limit and not args.lab:
        parser.error("--limit needs --lab")
    sys.exit(measure(args.out, args.command, args.limit, args.lab))
