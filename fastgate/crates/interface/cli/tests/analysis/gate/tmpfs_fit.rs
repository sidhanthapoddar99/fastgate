use crate::common::kinds::kind;
use crate::common::{FIXED_QUEUE, Sample, code, fixture, guard_off};
use fastgate_schedule::model::TempLimits;
use serde_json::Value;
use std::fs;
use std::path::Path;

/// A gate that knows the peak of the last one keeps the grant, and reports its own peak. One that
/// could not measure it says so, and never that nothing was used.
#[test]
fn a_warm_gate_keeps_declared_tmpdir_headroom_and_reports_the_peak_or_a_missing_sample() {
    if guard_off() {
        return;
    }
    let sample = Sample::with_config(&[("boundaries/all.yaml", BOUNDARY)]);
    let root = sample.dir.path();
    let (_unused, runtime) = fixture::command(root, &sample.home.path().join("fastgate"));
    let measured = [(); 2].map(|()| run(&sample, runtime.path()));
    fs::write(root.join(".git/private"), []).unwrap();
    let unreadable = run(&sample, runtime.path());

    let grants = fs::read_to_string(root.join(".git/grants")).unwrap();
    let grants: Vec<u64> = grants.lines().map(|line| line.parse().unwrap()).collect();
    assert_eq!(grants, [grants[0]; 3], "one launch and one grant per gate");
    for report in &measured {
        tmpdir_usage(report, grants[0]);
    }
    let sample = &kind(&unreadable, "tests")["tmpfs"];
    assert!(sample.is_null(), "{unreadable:#}");
}

fn tmpdir_usage(report: &Value, grant: u64) {
    let usage = &kind(&report, "tests")["tmpfs"];
    assert_eq!(usage["tmpdir_peak_bytes"], 88 << 20, "{report:#}");
    let limit = TempLimits::for_memory(grant).tmpdir;
    assert!(limit > 88 << 20, "{report:#}");
    assert_eq!(usage["tmpdir_limit_bytes"], limit, "{report:#}");
}

fn run(sample: &Sample, queue: &Path) -> Value {
    let (mut command, _runtime) =
        fixture::command(sample.dir.path(), &sample.home.path().join("fastgate"));
    let out = command
        // Compare the cold and warm grants at the same available capacity.
        .envs([FIXED_QUEUE])
        .env("FASTGATE_PRIVATE_QUEUE", queue)
        .env("FG_TEST_COLD_MEMORY_MIB", "2048")
        .args([
            "run",
            "--only",
            "tests",
            "--json",
            "--max-threads",
            "2",
            "--max-memory",
            "4GiB",
        ])
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(code(&out), 0, "{report:#}");
    report
}

const BOUNDARY: &str = r#"
paths: ['**']
custom:
  data-writer:
    type: test
    parallel: false
    run:
      - sh
      - -ec
      - |
        echo "$FASTGATE_LEASE_MEMORY" >> .git/grants
        if test -f .git/private; then mkdir -m 000 "$TMPDIR/private"; fi
        dd if=/dev/zero of="$TMPDIR/wrapper" bs=1M count=88 status=none
  peer: { type: test, run: ['true'], parallel: false }
"#;
