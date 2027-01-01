//! A real job can use more than its earlier runs did without being throttled or rerun.

use crate::common::{LIGHT_JOBS, Sample, code, stdout};
use fastgate_queue::history::Measured;
use serde_json::{Value, json};
use std::{fs, path::PathBuf};

const MIB: u64 = 1 << 20;
const COLD: u64 = 384 * MIB;

pub(super) fn sample() -> Sample {
    sample_beside("true")
}

/// The boundary of the sample, with `work`, which may use several threads, and `peer`.
pub(super) fn checks(parallel: bool, peer: &str) -> String {
    let work = format!("run: [python3, payload.py], limit: 30s, parallel: {parallel}");
    format!(
        "\
paths: ['**']
custom:
  work: {{ type: test, {work}, reads: [] }}
  peer: {{ type: test, run: [sh, -c, '{peer}'], reads: [] }}
"
    )
}

/// The sample whose second target runs `peer` beside the first one.
fn sample_beside(peer: &str) -> Sample {
    let sample = Sample::with_config(&[("boundaries/api.yaml", &checks(false, peer))]);
    sample.machine("memory=384MiB");
    let root = sample.dir.path();
    fs::write(
        root.join("quiet-oom.sh"),
        include_str!("../../../../engine/queue/tests/fixtures/quiet_oom.sh"),
    )
    .unwrap();
    fs::write(
        root.join("payload.py"),
        r#"
import os
import signal
import subprocess
import sys
from contextlib import ExitStack
from pathlib import Path

path = Path("/sys/fs/cgroup" + Path("/proc/self/cgroup").read_text().split("::", 1)[1].strip())
for group in (path, *path.parents):
    if group.name.endswith(".slice"):
        limit = (group / "memory.max").read_text().strip()
        if limit != "max":
            break
else:
    raise RuntimeError("no job grant")
size = int(Path("asked").read_text())
# Split one over-cap allocation. A second fault can trigger another OOM before the
# first victim releases its pages. Keep two smaller parts preferable to the wrapper.
parts = 2
part_mib = 64
if len(sys.argv) > 1:
    Path("/proc/self/oom_score_adj").write_text("1000")
    if sys.argv[1] == "part":
        held = bytearray(part_mib << 20)
        print("ready", flush=True)
        sys.stdin.read()
        sys.exit(0)
    size -= parts * part_mib
elif (size << 20) > int(limit):
    command = ["/bin/bash", "quiet-oom.sh", str(group), limit, sys.executable, __file__]
    with ExitStack() as stack:
        workers = []
        for _ in range(parts):
            worker = stack.enter_context(subprocess.Popen(
                [*command, "part"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            ))
            if worker.stdout.readline() != b"ready\n":
                raise RuntimeError("a bounded allocator did not start")
            workers.append(worker)
        status = subprocess.run([*command, "capped"], check=False).returncode
    if status != -signal.SIGKILL:
        raise RuntimeError(f"the bounded allocator exited {status}, expected SIGKILL")
    for worker in workers:
        if worker.returncode not in (0, -signal.SIGKILL):
            raise RuntimeError(f"an allocation part exited {worker.returncode}")
    Path("quiet-kill").touch()
    # Even a successful wrapper must be unjudged after the kernel killed its producer.
    sys.exit(0)
with Path("grants").open("a") as receipt:
    receipt.write(limit + " " + (group / "memory.high").read_text())
(Path(os.environ["TMPDIR"]) / "marker").write_bytes(bytes((16 << 20) if size > 64 else 4096))
payload = bytearray(size << 20)
payload[::4096] = b'x' * (len(payload) // 4096)
with Path("allocated").open("a") as receipt:
    receipt.write((group / "memory.current").read_text())
"#,
    )
    .unwrap();
    fs::write(root.join("asked"), "64").unwrap();
    sample
}

fn warm_sample() -> Sample {
    let sample = sample();
    let (doc, out) = sample.json(&["run", "api.work", "api.peer"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(grants(&sample), [(COLD, "max".into())]);
    sample
}

pub(super) fn grants(sample: &Sample) -> Vec<(u64, String)> {
    fs::read_to_string(sample.dir.path().join("grants"))
        .unwrap()
        .lines()
        .map(|line| {
            let (hard, high) = line.split_once(' ').expect("memory limits");
            (hard.parse().unwrap(), high.into())
        })
        .collect()
}

fn measurements(path: &std::path::Path) -> Vec<Measured> {
    let mut doc: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    serde_json::from_value(doc["runs"].take()).unwrap()
}

fn work_history(sample: &Sample) -> PathBuf {
    workload_history(sample, "run_target_api.work_")
}

fn workload_history(sample: &Sample, prefix: &str) -> PathBuf {
    let peaks = sample.home.path().join("fastgate/queue/v1/peaks");
    let project = fs::read_dir(peaks)
        .unwrap()
        .next()
        .expect("a verified command saved its project workload history")
        .unwrap();
    let history = fs::read_dir(project.path())
        .unwrap()
        .map(|entry| entry.unwrap())
        .find(|entry| {
            let name = entry.file_name();
            let name = name.to_str().unwrap();
            name.starts_with(prefix) && name.ends_with(".json")
        })
        .expect("workload history");
    history.path()
}

#[test]
fn command_memory_limit_is_independent_of_matching_width_history() {
    if crate::common::guard_off() {
        return;
    }
    let sample = crate::queue::sample();
    assert_eq!(command_grant(&sample, false, "", 1024), 512 * MIB);
    seed_peak(&sample);
    assert_eq!(command_grant(&sample, false, "", 1024), 512 * MIB);
    assert_eq!(command_grant(&sample, true, "", 1024), 512 * MIB);
    assert_eq!(
        command_grant(&sample, false, "    env: { CARGO_BUILD_JOBS: '2' }\n", 1024),
        512 * MIB
    );
    assert_eq!(command_grant(&sample, false, "", 640), 512 * MIB);
}

#[test]
fn a_whole_junit_command_records_admission_history_after_a_verified_pass() {
    if crate::common::guard_off() {
        return;
    }
    let sample = crate::queue::sample();
    let script = r#"
echo "$FASTGATE_LEASE_MEMORY" > granted-memory
printf '%s\n' '<testsuite name="bun"><testcase name="first" time="0.001"/><testcase name="second" time="0.001"/></testsuite>' > "$FASTGATE_JUNIT"
"#;
    fs::write(sample.dir.path().join("junit-fixture"), script).unwrap();
    let work = "type: test, run: [sh, -ec, exec sh junit-fixture], reads: [], report: junit";
    let api = format!("paths: ['**']\ncustom: {{ work: {{ {work}, parallel: true }} }}\n");
    sample.config(&[("boundaries/api.yaml", &api)]);
    sample.machine("memory=1024MiB");
    let (cold, code) = run_command(&sample, "api.work");
    assert_eq!(code, 0, "{cold}");
    assert_eq!(cold["cases"]["passed"], 2, "{cold}");
    assert_eq!(granted_memory(&sample), 512 * MIB);
    seed_peak(&sample);
    let (warm, code) = run_command(&sample, "api.work");
    assert_eq!(code, 0, "{warm}");
    assert_eq!(warm["cases"]["passed"], 2, "{warm}");
    assert_eq!(granted_memory(&sample), 512 * MIB);
    let history = work_history(&sample);
    assert_eq!(measurements(&history).len(), 2);
    // The next run plans with the time of this one on the threads that it had.
    let kept: Value = serde_json::from_slice(&fs::read(&history).unwrap()).unwrap();
    assert_eq!(
        kept["runs"][1]["width"], warm["admission"]["threads"],
        "{kept}"
    );
}

#[test]
fn an_independently_charged_child_keeps_its_parent_bounded_cap() {
    if crate::common::guard_off() {
        return;
    }
    let sample = crate::queue::sample();
    assert_eq!(command_grant(&sample, false, "", 1024), 512 * MIB);
    seed_peak(&sample);
    let bin = env!("CARGO_BIN_EXE_fastgate");
    let outer = format!(
        r#"  outer:
    type: test
    run: [sh, -ec, 'exec "$1" run api.work --json > nested.json', fixture, {bin:?}]
    reads: []
    parallel: true
"#
    );
    let api = command_checks(false, "") + &outer;
    sample.config(&[("boundaries/api.yaml", &api)]);
    sample.machine("memory=640MiB");
    fs::remove_file(sample.dir.path().join("granted-memory")).unwrap();
    let (outer, code) = run_command(&sample, "api.outer");
    let nested: Value =
        serde_json::from_slice(&fs::read(sample.dir.path().join("nested.json")).unwrap()).unwrap();
    assert_eq!(code, 0, "outer {outer}\nnested {nested}");
    assert_eq!(nested["verdict"]["state"], "green", "{nested}");
    let grant = granted_memory(&sample);
    assert!(grant > 0 && grant <= 128 * MIB, "child grant {grant}");
}

fn seed_peak(sample: &Sample) {
    let path = work_history(sample);
    let mut history: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(history["runs"].as_array().unwrap().len(), 1);
    // Seed a deterministic peak above the default cap without allocating fixture RAM.
    history["runs"][0]["peak"] = json!(600 * MIB);
    fs::write(path, serde_json::to_vec(&history).unwrap()).unwrap();
}

/// A boundary with the check `work`, which writes down the memory that it got. `more` are other
/// options of it.
fn command_checks(parallel: bool, more: &str) -> String {
    format!(
        r#"paths: ['**']
custom:
  work:
    type: test
    run: [sh, -ec, 'echo "$FASTGATE_LEASE_MEMORY" > granted-memory']
    reads: []
    parallel: {parallel}
{more}"#
    )
}

fn command_grant(sample: &Sample, parallel: bool, more: &str, cap_mib: u64) -> u64 {
    sample.config(&[("boundaries/api.yaml", &command_checks(parallel, more))]);
    sample.machine(&format!("memory={cap_mib}MiB"));
    let (doc, code) = run_command(sample, "api.work");
    assert_eq!(code, 0, "{doc}");
    granted_memory(sample)
}

fn run_command(sample: &Sample, target: &str) -> (Value, i32) {
    let out = sample
        .command()
        .env(LIGHT_JOBS.0, LIGHT_JOBS.1)
        .args(["run", target, "--json"])
        .output()
        .unwrap();
    let doc = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|error| panic!("{error}: {}", stdout(&out)));
    (doc, code(&out))
}

fn granted_memory(sample: &Sample) -> u64 {
    fs::read_to_string(sample.dir.path().join("granted-memory"))
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

#[test]
fn a_warm_job_can_use_more_than_its_earlier_run_in_one_execution() {
    if crate::common::guard_off() {
        return;
    }
    let sample = warm_sample();
    let history = workload_history(&sample, "run_targets_");
    assert_eq!(measurements(&history).len(), 1);
    // Use more than the earlier run while leaving room for the peer, interpreter and tmpfs marker.
    fs::write(sample.dir.path().join("asked"), "272").unwrap();
    let (doc, out) = sample.json(&["run", "api.work", "api.peer"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 2, "{doc}");
    assert!(!sample.dir.path().join("quiet-kill").exists(), "{doc}");
    assert_eq!(
        grants(&sample),
        [(COLD, "max".into()), (COLD, "max".into())]
    );
    assert_eq!(measurements(&history).len(), 2);
    let allocated = fs::read_to_string(sample.dir.path().join("allocated")).unwrap();
    let current: u64 = allocated.lines().last().unwrap().parse().unwrap();
    assert!(current > 256 * MIB, "{allocated}");
}

#[test]
fn a_job_that_exceeds_its_cold_cap_is_unjudged_without_another_execution() {
    if crate::common::guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    let sample = sample();
    fs::write(sample.dir.path().join("asked"), "420").unwrap();
    // The run may stop the job before its wrapper has seen the kill, so only the report counts.
    let (doc, out) = sample.json(&["run", "api.work"]);
    assert_eq!(code(&out), 3, "{doc}");
    assert!(
        doc["diagnostics"]
            .as_array()
            .expect("diagnostics")
            .iter()
            .any(|item| {
                item["code"] == "FG8024"
                    && item["cause"]
                        .as_str()
                        .is_some_and(|why| why.contains("hard memory cap"))
            }),
        "{doc}"
    );
    assert!(doc["cases"].is_null(), "{doc}");
    assert_eq!(grants(&sample), [(COLD, "max".into())]);
}

/// No result counts after the kernel killed a process of the run, so the others do not go on.
#[test]
fn a_run_ends_as_soon_as_it_ran_out_of_memory() {
    if crate::common::guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    // The run repeats once, on one thread, and only its first round has to end the long one.
    let sample = sample_beside("test -e began || { touch began; sleep 90; touch ended; }");
    let root = sample.dir.path();
    fs::write(root.join("asked"), "420").unwrap();
    let (doc, out) = sample.json(&["run", "api.work", "api.peer"]);
    assert_eq!(code(&out), 3, "{doc}");
    let codes = doc["diagnostics"].as_array().expect("diagnostics");
    assert!(codes.iter().any(|item| item["code"] == "FG8024"), "{doc}");
    assert!(root.join("began").exists(), "both ran side by side: {doc}");
    assert!(!root.join("ended").exists(), "{doc}");
}
