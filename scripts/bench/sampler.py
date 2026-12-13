#!/usr/bin/env python3
"""Sample the whole machine once a second until stopped: samples.csv in the given folder.

Columns: t (seconds since start), cpu_busy_pct for each core (cpu0..cpuN), iowait_pct,
mem_used_bytes (MemTotal - MemAvailable), disk_write_bytes and disk_read_bytes in that second
(the root device), the number of running processes, and user_slice_mem_bytes, what the processes of
this user's slice held at most, looked at ten times a second, because a whole run may take one second.
A last, shorter row is written at the stop. The run's phases show up as shapes:
all cores busy while compiling, one core busy during a final link, idle cores while waiting.
"""

import os
from pathlib import Path
import signal
import subprocess
import sys
import time

out = Path(sys.argv[1])
out.mkdir(parents=True, exist_ok=True)
device = Path(subprocess.check_output(["findmnt", "-n", "-o", "SOURCE", "/"], text=True).strip()).name
block = Path("/sys/class/block") / device / "stat"
# The slice holds every worker fastgate starts; the scope around the timed command holds only its launcher.
slice_memory = Path(f"/sys/fs/cgroup/user.slice/user-{os.getuid()}.slice/memory.stat")
stopping = False


def stop(*_):
    global stopping
    stopping = True


signal.signal(signal.SIGTERM, stop)
signal.signal(signal.SIGINT, stop)


def cpu_times():
    rows = {}
    for line in Path("/proc/stat").read_text().splitlines():
        if line.startswith("cpu") and line[3:4].isdigit():
            name, *values = line.split()
            values = [int(v) for v in values]
            rows[name] = (sum(values), values[3] + values[4], values[4])  # total, idle+iowait, iowait
    return rows


def memory_used():
    info = dict(line.split(":", 1) for line in Path("/proc/meminfo").read_text().splitlines())
    kib = lambda key: int(info[key].split()[0]) * 1024
    return kib("MemTotal") - kib("MemAvailable")


def slice_memory_used():
    """Anonymous and shared memory. memory.current also counts page cache, which grows to fill the RAM."""
    try:
        rows = dict(line.split() for line in slice_memory.read_text().splitlines())
    except OSError:
        return -1
    return int(rows["anon"]) + int(rows["shmem"])


def sectors():
    fields = block.read_text().split()
    return int(fields[2]), int(fields[6])  # read, written


def running():
    for line in Path("/proc/stat").read_text().splitlines():
        if line.startswith("procs_running"):
            return int(line.split()[1])
    return 0


cores = sorted(cpu_times(), key=lambda name: int(name[3:]))
with (out / "samples.csv").open("w") as csv:
    csv.write("t," + ",".join(f"{c}_busy_pct" for c in cores)
              + ",iowait_pct,mem_used_bytes,disk_write_bytes,disk_read_bytes,procs_running,user_slice_mem_bytes\n")
    start = time.monotonic()
    before, (read0, write0) = cpu_times(), sectors()
    while not stopping:
        most, row_end = slice_memory_used(), time.monotonic() + 1
        while not stopping and time.monotonic() < row_end:
            time.sleep(0.1)
            most = max(most, slice_memory_used())
        now, (read1, write1) = cpu_times(), sectors()
        busy, iowait_total, total_all = [], 0, 0
        for core in cores:
            total = now[core][0] - before[core][0]
            idle = now[core][1] - before[core][1]
            busy.append(100 * (total - idle) / total if total else 0)
            iowait_total += now[core][2] - before[core][2]
            total_all += total
        csv.write(f"{time.monotonic() - start:.1f}," + ",".join(f"{b:.0f}" for b in busy)
                  + f",{100 * iowait_total / total_all if total_all else 0:.1f},{memory_used()},"
                  f"{(write1 - write0) * 512},{(read1 - read0) * 512},{running()},{most if most >= 0 else ''}\n")
        csv.flush()
        before, read0, write0 = now, read1, write1
