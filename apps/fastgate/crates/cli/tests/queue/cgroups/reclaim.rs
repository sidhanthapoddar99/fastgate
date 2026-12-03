//! Real cgroup charges held across an admission attempt in a private queue.

use super::{Capped, sample, systemd};
use crate::common::{assert_json_exit, stderr};
use std::process::{Command, Output};

const SETUP_ERROR: i32 = 70;

const PRESSURE: &str = r#"
import json
import mmap
import os
import subprocess
import sys
import time
from contextlib import ExitStack
from pathlib import Path

MIB = 1 << 20
REQUEST = 112 * MIB
SETUP_ERROR = 70
COUNTERS = ("anon", "file", "active_file", "inactive_file", "file_dirty", "file_writeback",
            "shmem", "kernel", "pgsteal_kswapd", "pgsteal_direct")

def group():
    return Path("/sys/fs/cgroup") / Path("/proc/self/cgroup").read_text().strip()[4:]

def snapshot(cgroup):
    stats = dict(line.split() for line in (cgroup / "memory.stat").read_text().splitlines())
    events = dict(line.split() for line in (cgroup / "memory.events").read_text().splitlines())
    limit = (cgroup / "memory.max").read_text().strip()
    if "pgsteal_proactive" in stats:
        stats["reclaim_pages"] = stats["pgsteal_proactive"]
    else:
        # Older kernels include proactive reclaim in their direct-reclaim counter.
        stats["reclaim_pages"] = stats["pgsteal_direct"]
    return dict(current=int((cgroup / "memory.current").read_text()),
                limit=None if limit == "max" else int(limit), events=events,
                reclaim_pages=int(stats["reclaim_pages"]),
                **{key: int(stats[key]) for key in COUNTERS})

def clean(stats):
    return stats["file"] - stats["shmem"] - stats["file_dirty"] - stats["file_writeback"]

def shortfall(stats):
    return stats["current"] + REQUEST - stats["limit"]

def enter(cgroup):
    (cgroup / "cgroup.procs").write_text(str(os.getpid()))
    if group() != cgroup:
        raise RuntimeError(f"expected the cache reader in {cgroup}, found {group()}")

def warm(path, size, buffer):
    # Fault clean pages in the owning cgroup. Writing and syncing them first gives the
    # kernel a writeback window in which the pages can become clean and be reclaimed.
    if not path.exists():
        with path.open("wb") as file:
            file.truncate(size)
    with path.open("rb") as file:
        while file.readinto(buffer):
            pass

def hold(kind, resources):
    size = 100 * MIB
    if kind == "anon":
        memory = bytearray(size)
    else:
        fd = os.memfd_create("charged-shmem")
        resources.callback(os.close, fd)
        os.ftruncate(fd, size)
        memory = resources.enter_context(mmap.mmap(fd, size))
    for offset in range(0, size, mmap.PAGESIZE):
        memory[offset] = 1
    return memory

def one_bound(kind, path, outer):
    buffer = bytearray(MIB) if kind == "file" else None
    deadline = time.monotonic() + 10
    while True:
        if kind == "file":
            warm(path, 100 * MIB, buffer)
        before = snapshot(outer)
        charged = clean(before) if kind == "file" else before[kind]
        shortage = shortfall(before)
        if (charged >= 96 * MIB and shortage > 0
                and (kind != "file" or shortage <= charged)):
            return before
        if time.monotonic() >= deadline:
            raise RuntimeError(f"{kind} requires 96 MiB charged and a blocked 112 MiB request; {before}")
        time.sleep(0.02)

def two_bounds(outer, outer_file, inner_file):
    cache = outer / "cache"
    tight = outer / "tight"
    cache.mkdir()
    tight.mkdir()
    enter(cache)
    (outer / "cgroup.subtree_control").write_text("+memory")
    (tight / "memory.max").write_text(str(160 * MIB))
    buffer = bytearray(MIB)
    deadline = time.monotonic() + 10
    while True:
        enter(cache)
        warm(outer_file, 80 * MIB, buffer)
        enter(tight)
        warm(inner_file, 80 * MIB, buffer)
        sibling, inner, parent = (snapshot(cgroup) for cgroup in (cache, tight, outer))
        # Each file has slack above the minimum charge. The child needs to reclaim at
        # least 24 MiB, while the sibling's clean charge will still block its ancestor.
        if (clean(sibling) >= 76 * MIB and clean(inner) >= 76 * MIB
                and 24 * MIB <= shortfall(inner) <= clean(inner)
                and 0 < shortfall(parent) <= clean(parent)):
            return tight, inner, parent
        if time.monotonic() >= deadline:
            raise RuntimeError(f"two bounds require at least 76 MiB of clean file cache in each leaf "
                               f"and a blocked 112 MiB request at both limits; "
                               f"sibling={sibling}, inner={inner}, outer={parent}")
        time.sleep(0.02)

def reclaimed(before, after):
    return (after["reclaim_pages"] - before["reclaim_pages"]) * mmap.PAGESIZE

def refusal(out):
    diagnostic = json.loads(out.stdout)["diagnostics"][0]
    assert diagnostic["code"] == "FG8004" and "memory.stat (bytes)" in diagnostic["cause"], diagnostic
    return diagnostic["cause"]

def file_result(out, argv, target, before, after):
    assert reclaimed(before, after) >= 40 * MIB, (before, after)
    assert clean(before) - clean(after) >= 40 * MIB, (before, after)
    if out.returncode != 3:
        return out
    cause = refusal(out)
    assert f"ancestor {target} has" in cause, cause
    # The first reclaim aims at the exact cap. A few new CLI/page-counter charges can
    # leave the replan just short. Prove admission with headroom without warming again.
    assert after["limit"] - after["current"] >= 108 * MIB, (cause, after)
    print(cause, file=sys.stderr)
    argv[argv.index("--memory") + 1] = "104MiB"
    return subprocess.run(argv, stdout=subprocess.PIPE, timeout=15)

def check_two_bounds(out, outer, target, before, after, parent_before):
    parent_after = snapshot(outer)
    print(f"outer memory.stat before {parent_before}", file=sys.stderr)
    print(f"outer memory.stat after  {parent_after}", file=sys.stderr)
    # The parent's hierarchical counter includes the child's reclaim. Any further
    # reclaim outside the child would grow the difference.
    child_reclaimed = reclaimed(before, after)
    assert child_reclaimed >= 24 * MIB, (before, after)
    assert reclaimed(parent_before, parent_after) == child_reclaimed, (parent_before, parent_after, after)
    assert shortfall(parent_after) > 0, parent_after
    if out.returncode == 3:
        cause = refusal(out)
        if f"ancestor {target} has" in cause:
            assert after["limit"] - after["current"] >= 108 * MIB, (cause, after)
        else:
            assert f"ancestor {outer} has" in cause, cause

def run(kind, expected_scope, outer_file, inner_file, argv):
    with ExitStack() as resources:
        try:
            outer = group()
            expected_limit = (192 if kind == "two" else 160) * MIB
            if outer.name != expected_scope or snapshot(outer)["limit"] != expected_limit:
                raise RuntimeError(f"expected scope {expected_scope} with limit {expected_limit}; "
                                   f"found {outer}: {snapshot(outer)}")
            if kind == "two":
                target, before, parent_before = two_bounds(outer, outer_file, inner_file)
            else:
                _held = hold(kind, resources) if kind != "file" else None
                target, before = outer, one_bound(kind, outer_file, outer)
        except (KeyError, OSError, ValueError, RuntimeError) as error:
            print(f"reclaim fixture setup: {error}", file=sys.stderr)
            return SETUP_ERROR
        out = subprocess.run(argv, stdout=subprocess.PIPE, timeout=15)
        after = snapshot(target)
        print(f"{kind} memory.stat before {before}", file=sys.stderr)
        print(f"{kind} memory.stat after  {after}", file=sys.stderr)
        if kind == "two":
            check_two_bounds(out, outer, target, before, after, parent_before)
        if kind == "file":
            out = file_result(out, argv, target, before, after)
        sys.stdout.buffer.write(out.stdout)
        return out.returncode

kind, scope, outer_file, inner_file = sys.argv[1:5]
sys.exit(run(kind, scope, Path(outer_file), Path(inner_file), sys.argv[5:]))
"#;

fn queue_under_charge(kind: &str) -> Output {
    systemd();
    let s = sample();
    let disk = tempfile::tempdir_in(std::env::current_dir().unwrap()).expect("disk cache fixture");
    let scope = Capped::new();
    let limit = if kind == "two" { "192M" } else { "160M" };
    let properties: &[_] = if kind == "two" {
        &["MemorySwapMax=0", "Delegate=memory"]
    } else {
        &["MemorySwapMax=0"]
    };
    run_with_charge(
        &mut scope.payload(&s, limit, &[], properties),
        &scope.0,
        kind,
        disk.path(),
    )
}

fn run_with_charge(cmd: &mut Command, scope: &str, kind: &str, disk: &std::path::Path) -> Output {
    let out = cmd
        .args(["python3", "-c", PRESSURE, kind, scope])
        .arg(disk.join("outer"))
        .arg(disk.join("inner"))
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
        .expect("run the reclaim fixture in its private scope");
    assert_ne!(out.status.code(), Some(SETUP_ERROR), "{}", stderr(&out));
    out
}

#[test]
fn a_nonwaiting_request_reclaims_at_most_one_of_two_cgroup_bounds() {
    let out = queue_under_charge("two");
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
