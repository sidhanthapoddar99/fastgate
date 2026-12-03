//! Real cgroup charges held across an admission attempt in a private queue.

use super::{Capped, sample, systemd};
use crate::common::{assert_json_exit, stderr};
use std::process::{Command, Output};

const PRESSURE: &str = r#"
import os
import subprocess
import sys
import time
from pathlib import Path

size = 100 << 20
group = Path("/sys/fs/cgroup") / Path("/proc/self/cgroup").read_text().strip()[4:]
kind, path = sys.argv[1:3]
if kind in ("file", "shmem"):
    target = path if kind == "file" else os.memfd_create("charged-shmem")
    with open(target, "wb", closefd=kind == "file") as f:
        for _ in range(100):
            f.write(bytes(1 << 20))
        f.flush()
        os.fsync(f.fileno())
else:
    held = bytearray(size)
    for offset in range(0, size, 4096):
        held[offset] = 1

def current():
    return int((group / "memory.current").read_text())

def counters():
    names = ("anon", "file", "active_file", "inactive_file", "file_dirty", "file_writeback", "shmem", "kernel")
    stats = dict(line.split() for line in (group / "memory.stat").read_text().splitlines())
    return {key: int(stats[key]) for key in names}

# The charge is held until the queue command returns, but its cgroup stats can lag.
deadline = time.monotonic() + 10
stats = counters()
while stats[kind] < 96 << 20:
    assert time.monotonic() < deadline, (kind, current(), stats)
    time.sleep(0.02)
    stats = counters()
if kind == "file":
    assert int(stats["file_dirty"]) + int(stats["file_writeback"]) < 1 << 20, stats
    assert int(stats["shmem"]) < 1 << 20, stats
before = current()
assert before + (112 << 20) > int((group / "memory.max").read_text()), stats
result = subprocess.run(sys.argv[3:])
print(f"{kind} pressure: memory.current {before} -> {current()}", file=sys.stderr)
print(f"memory.stat before {stats}", file=sys.stderr)
print(f"memory.stat after  {counters()}", file=sys.stderr)
if kind == "file" and result.returncode == 0:
    assert before - current() >= 40 << 20, stats
sys.exit(result.returncode)
"#;

fn queue_under_charge(kind: &str) -> Output {
    systemd();
    let s = sample();
    let file = tempfile::NamedTempFile::new_in(std::env::current_dir().unwrap())
        .expect("file cache fixture on the checkout filesystem");
    Capped::new()
        .payload(&s, "160M", &[], &[])
        .args([
            "python3",
            "-c",
            PRESSURE,
            kind,
            file.path().to_str().expect("fixture path"),
            env!("CARGO_BIN_EXE_fastgate"),
            "queue",
            "exec",
            "--json",
            "--edit",
            "--no-wait",
            "--memory",
            "112MiB",
            "--",
            "true",
        ])
        .output()
        .expect("run under a finite cgroup limit")
}

const TWO_BOUNDS: &str = r#"
import json
import os
import subprocess
import sys
from pathlib import Path

def charge(path):
    with open(path, "wb") as f:
        for _ in range(80):
            f.write(bytes(1 << 20))
        f.flush()
        os.fsync(f.fileno())

def current(group):
    return int((group / "memory.current").read_text())

outer = Path("/sys/fs/cgroup") / Path("/proc/self/cgroup").read_text().strip()[4:]
assert outer.name == sys.argv[1], f"expected owned transient scope, found {outer}"
assert int((outer / "memory.max").read_text()) == 192 << 20
cache = outer / "cache"
cache.mkdir()
tight = outer / "tight"
tight.mkdir()
(cache / "cgroup.procs").write_text(str(os.getpid()))
(outer / "cgroup.subtree_control").write_text("+memory")
(tight / "memory.max").write_text(str(160 << 20))
charge(sys.argv[2])
(tight / "cgroup.procs").write_text(str(os.getpid()))
charge(sys.argv[3])
before = current(tight)
parent_before = current(outer)
assert before >= 80 << 20
assert parent_before >= 160 << 20
out = subprocess.run(sys.argv[4:], stdout=subprocess.PIPE, timeout=15)
sys.stdout.buffer.write(out.stdout)
print(f"tight memory.current {before} -> {current(tight)}", file=sys.stderr)
print(f"outer memory.current {parent_before} -> {current(outer)}", file=sys.stderr)
assert before - current(tight) >= 24 << 20
if out.returncode == 3:
    cause = json.loads(out.stdout)["diagnostics"][0]["cause"]
    assert f"ancestor {outer} has" in cause and "memory.stat (bytes)" in cause, cause
sys.exit(out.returncode)
"#;

fn fill_two_bounds(
    cmd: &mut Command,
    scope: &str,
    outer: &std::path::Path,
    inner: &std::path::Path,
) -> Output {
    cmd.args(["python3", "-c", TWO_BOUNDS])
        .arg(scope)
        .arg(outer)
        .arg(inner)
        .args([
            env!("CARGO_BIN_EXE_fastgate"),
            "queue",
            "exec",
            "--json",
            "--edit",
            "--no-wait",
            "--memory",
            "112MiB",
            "--",
            "true",
        ])
        .output()
        .expect("run inside two capped cgroups")
}

#[test]
fn a_nonwaiting_request_reclaims_at_most_one_of_two_cgroup_bounds() {
    systemd();
    let s = sample();
    let disk = tempfile::tempdir_in(std::env::current_dir().unwrap()).expect("disk cache fixture");
    let cap = Capped::new();
    let out = fill_two_bounds(
        &mut cap.payload(&s, "192M", &[], &["Delegate=memory", "MemorySwapMax=0"]),
        &cap.0,
        &disk.path().join("outer"),
        &disk.path().join("inner"),
    );
    let doc = assert_json_exit(&out, 3);
    assert_eq!(doc["diagnostics"][0]["code"], "FG8004", "{doc}");
    eprintln!("{}\n{}", doc["diagnostics"][0]["cause"], stderr(&out));
}

#[test]
fn a_capped_queue_reclaims_clean_file_cache_before_refusing_room() {
    let out = queue_under_charge("file");
    let doc = assert_json_exit(&out, 0);
    assert_eq!(doc["exec"]["exit_code"], 0, "{doc}");
    eprint!("{}", stderr(&out));
}

#[test]
fn a_capped_queue_still_refuses_room_used_by_anonymous_memory() {
    assert_refusal("anon");
}

#[test]
fn a_capped_queue_still_refuses_room_used_by_shared_memory() {
    assert_refusal("shmem");
}

fn assert_refusal(kind: &str) {
    let out = queue_under_charge(kind);
    let doc = assert_json_exit(&out, 3);
    let diagnostic = &doc["diagnostics"][0];
    assert_eq!(diagnostic["code"], "FG8004", "{doc}");
    let cause = diagnostic["cause"].as_str().expect("the refusal cause");
    assert!(cause.contains("after existing charges"), "{doc}");
    assert!(cause.contains("memory.stat (bytes)"), "{doc}");
    for counter in [
        "anon",
        "file",
        "active_file",
        "inactive_file",
        "file_dirty",
        "file_writeback",
        "shmem",
        "kernel",
    ] {
        assert!(cause.contains(&format!(" {counter}=")), "{doc}");
    }
    eprintln!("{cause}\n{}", stderr(&out));
}
