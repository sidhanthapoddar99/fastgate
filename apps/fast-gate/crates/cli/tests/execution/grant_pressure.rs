//! Bounded job-local allocation with a real learned grant and verified cold retry.

use crate::common::{Sample, code};
use std::fs;

const MIB: u64 = 1 << 20;
const COLD: u64 = 384 * MIB;
const LEARNED: u64 = 256 * MIB;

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
        root.join("payload.py"),
        r#"
import os
from pathlib import Path

path = Path("/sys/fs/cgroup" + Path("/proc/self/cgroup").read_text().split("::", 1)[1].strip())
for group in (path, *path.parents):
    if group.name.endswith(".slice") and "fastgate" in group.name:
        limit = (group / "memory.max").read_text().strip()
        if limit != "max":
            with Path("grants").open("a") as receipt:
                receipt.write(limit + "\n")
            break
else:
    raise RuntimeError("no job grant")
(Path(os.environ["TMPDIR"]) / "marker").write_bytes(bytes(4096))
payload = bytearray(int(Path("asked").read_text()) << 20)
payload[::4096] = b'x' * (len(payload) // 4096)
"#,
    )
    .unwrap();
    fs::write(root.join("asked"), "64").unwrap();
    let (doc, out) = sample.json(&["run", "work"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(grants(&sample), [COLD]);
    sample
}

fn grants(sample: &Sample) -> Vec<u64> {
    fs::read_to_string(sample.dir.path().join("grants"))
        .unwrap()
        .lines()
        .map(|line| line.parse().unwrap())
        .collect()
}

fn measured_work_peaks(sample: &Sample) -> Vec<u64> {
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
    let doc: serde_json::Value =
        serde_json::from_slice(&fs::read(history.path()).unwrap()).unwrap();
    doc["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|run| run["peak"].as_u64().unwrap())
        .collect()
}

#[test]
fn a_learned_limit_kill_retries_the_graph_leaf_and_records_the_new_peak() {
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
    assert_eq!(grants(&sample), [COLD, LEARNED, COLD]);
    assert!(
        doc.to_string().contains("retrying once at the cold grant"),
        "{doc}"
    );

    let peaks = measured_work_peaks(&sample);
    assert_eq!(peaks.len(), 2, "{peaks:?}");
    assert_eq!(&peaks[..1], seed);
    assert!(peaks[1] > 0, "{peaks:?}");
}

#[test]
fn a_job_that_also_exceeds_its_capped_cold_grant_is_unjudged() {
    if crate::common::guard_off() {
        return;
    }
    let sample = sample();
    fs::write(sample.dir.path().join("asked"), "420").unwrap();
    let (doc, out) = sample.json(&["run", "work"]);
    assert_eq!(code(&out), 3, "{doc}");
    assert!(
        doc.to_string().contains("run memory limit exceeded"),
        "{doc}"
    );
    assert_eq!(grants(&sample), [COLD, LEARNED, COLD]);
}
