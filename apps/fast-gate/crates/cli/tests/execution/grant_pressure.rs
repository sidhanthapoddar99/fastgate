//! A real job can outgrow its admission forecast without being throttled or rerun.

use crate::common::{LIGHT_JOBS, Sample, code, stdout};
use serde_json::{Value, json};
use std::{fs, path::PathBuf};

const MIB: u64 = 1 << 20;
const COLD: u64 = 384 * MIB;

fn sample() -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(
        root.join("fast-gate.toml"),
        r#"
[share]
memory = "384MiB"

[target.work]
runner = "command"
command = ["python3", "payload.py"]
timeout = "30s"

[target.peer]
runner = "command"
command = ["true"]
"#,
    )
    .unwrap();
    fs::write(
        root.join("quiet-oom.sh"),
        include_str!("../../../queue/tests/fixtures/quiet_oom.sh"),
    )
    .unwrap();
    fs::write(
        root.join("payload.py"),
        r#"
import os
import signal
import subprocess
import sys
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
if (size << 20) > int(limit) and len(sys.argv) == 1:
    status = subprocess.run([
        "/bin/bash", "quiet-oom.sh", str(group), limit,
        sys.executable, __file__, "capped",
    ], check=False).returncode
    if status != -signal.SIGKILL:
        raise RuntimeError(f"the bounded allocator exited {status}, expected SIGKILL")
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
    let (doc, out) = sample.json(&["run", "work"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(grants(&sample), [(COLD, "max".into())]);
    sample
}

fn grants(sample: &Sample) -> Vec<(u64, String)> {
    fs::read_to_string(sample.dir.path().join("grants"))
        .unwrap()
        .lines()
        .map(|line| {
            let (hard, high) = line.split_once(' ').expect("memory limits");
            (hard.parse().unwrap(), high.into())
        })
        .collect()
}

fn measured_work_peaks(sample: &Sample) -> Vec<u64> {
    let doc: Value = serde_json::from_slice(&fs::read(work_history(sample)).unwrap()).unwrap();
    doc["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|run| run["peak"].as_u64().unwrap())
        .collect()
}

fn work_history(sample: &Sample) -> PathBuf {
    let peaks = sample.home.path().join("fastgate/queue/v1/peaks");
    let project = fs::read_dir(peaks).unwrap().next().unwrap().unwrap();
    let history = fs::read_dir(project.path())
        .unwrap()
        .map(|entry| entry.unwrap())
        .find(|entry| {
            let name = entry.file_name();
            let name = name.to_str().unwrap();
            name.starts_with("run_target_work_") && name.ends_with(".json")
        })
        .expect("workload history");
    history.path()
}

#[test]
fn command_memory_follows_only_matching_width_history_and_still_fits_the_cap() {
    if crate::common::guard_off() {
        return;
    }
    let sample = crate::queue::sample();
    let reserve = crate::queue::GLOBAL.replace("99%", "0%");
    fs::write(sample.home.path().join("fastgate/config.toml"), reserve).unwrap();
    assert_eq!(command_grant(&sample, 1, "", 1024), 512 * MIB);
    let path = work_history(&sample);
    let mut history: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(history["runs"].as_array().unwrap().len(), 1);
    // Seed a deterministic peak above the fixture's cold ask. The test need not allocate RAM.
    history["runs"][0]["peak"] = json!(600 * MIB);
    fs::write(path, serde_json::to_vec(&history).unwrap()).unwrap();

    assert_eq!(command_grant(&sample, 1, "", 1024), 750 * MIB);
    assert_eq!(command_grant(&sample, 3, "", 1024), 512 * MIB);
    assert_eq!(
        command_grant(&sample, 1, "env.CARGO_BUILD_JOBS = '2'", 1024),
        512 * MIB
    );
    assert_eq!(command_grant(&sample, 1, "", 640), 640 * MIB);
}

fn command_grant(sample: &Sample, width: u32, tool_override: &str, cap_mib: u64) -> u64 {
    let root = sample.dir.path();
    let config = format!(
        r#"
[share]
memory = "{cap_mib}MiB"

[target.work]
runner = "command"
threads = {width}
command = ["sh", "-ec", 'echo "$FASTGATE_LEASE_MEMORY" > granted-memory']
{tool_override}
"#
    );
    fs::write(root.join("fast-gate.toml"), config).unwrap();
    let out = sample
        .command()
        .env(LIGHT_JOBS.0, LIGHT_JOBS.1)
        .args(["run", "work", "--json"])
        .output()
        .unwrap();
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    fs::read_to_string(root.join("granted-memory"))
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

#[test]
fn a_warm_job_can_exceed_its_forecast_and_still_uses_its_cold_caps() {
    if crate::common::guard_off() {
        return;
    }
    let sample = sample();
    let seed = measured_work_peaks(&sample);
    assert_eq!(seed.len(), 1);
    fs::write(sample.dir.path().join("asked"), "320").unwrap();
    let (doc, out) = sample.json(&["run", "work", "peer"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 2, "{doc}");
    assert_eq!(
        grants(&sample),
        [(COLD, "max".into()), (COLD, "max".into())]
    );

    let peaks = measured_work_peaks(&sample);
    assert_eq!(peaks.len(), 2, "{peaks:?}");
    assert_eq!(&peaks[..1], seed);
    // A short allocation can finish between supervisor samples, so use the kernel
    // reading captured by the payload while it still holds the allocation.
    let allocated = fs::read_to_string(sample.dir.path().join("allocated")).unwrap();
    let current: u64 = allocated.lines().last().unwrap().parse().unwrap();
    assert!(current > 256 * MIB, "{allocated}");
}

#[test]
fn a_job_that_exceeds_its_cold_cap_is_unjudged_without_another_execution() {
    if crate::common::guard_off() {
        return;
    }
    let sample = sample();
    fs::write(sample.dir.path().join("asked"), "420").unwrap();
    let (doc, out) = sample.json(&["run", "work"]);
    assert!(sample.dir.path().join("quiet-kill").is_file(), "{doc}");
    assert_eq!(code(&out), 3, "{doc}");
    assert!(doc.to_string().contains("OOM kill"), "{doc}");
    assert!(doc["cases"].is_null(), "{doc}");
    assert_eq!(
        grants(&sample),
        [(COLD, "max".into()), (COLD, "max".into())]
    );
}
