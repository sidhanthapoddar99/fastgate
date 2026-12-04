use crate::common::{Sample, code, fixture, guard_off};
use fastgate_queue::model::TempLimits;
use serde_json::Value;
use std::fs;
use std::path::Path;

#[test]
fn a_warm_gate_keeps_declared_tmpdir_headroom_and_reports_the_peak() {
    if !guard_off() {
        wrapper_twice(false);
    }
}

#[test]
fn a_warm_gate_keeps_declared_tmpdir_headroom_and_reports_a_missing_sample() {
    if !guard_off() {
        wrapper_twice(true);
    }
}

fn wrapper_twice(unreadable: bool) {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(root.join("fastgate.toml"), CONFIG).unwrap();
    let (_unused, runtime) = fixture::command(root, &sample.home.path().join("fastgate"));
    let cold_report = run(&sample, runtime.path());
    if unreadable {
        fs::write(root.join(".git/private"), []).unwrap();
    }
    let warm_report = run(&sample, runtime.path());

    let grants = fs::read_to_string(root.join(".git/grants")).unwrap();
    let grants: Vec<u64> = grants.lines().map(|line| line.parse().unwrap()).collect();
    let [cold, warm] = grants[..] else {
        panic!("expected one launch per gate, got {grants:?}");
    };
    assert_eq!(cold, warm, "{grants:?}");

    let cold_usage = tmpdir_usage(&cold_report, cold);
    assert!(cold_usage["unmeasured"].is_null(), "{cold_report:#}");
    let warm_usage = tmpdir_usage(&warm_report, warm);
    if unreadable {
        assert_eq!(
            warm_usage["unmeasured"][0]["kind"], "tmpdir",
            "{warm_report:#}"
        );
    } else {
        assert!(warm_usage["unmeasured"].is_null(), "{warm_report:#}");
    }
}

fn tmpdir_usage(report: &Value, grant: u64) -> &Value {
    let usage = &report["rungs"][2]["details"]["tmpfs"];
    assert_eq!(usage["tmpdir_peak_bytes"], 88 << 20, "{report:#}");
    let limit = TempLimits::for_memory(grant).tmpdir;
    assert!(limit > 88 << 20, "{report:#}");
    assert_eq!(usage["tmpdir_limit_bytes"], limit, "{report:#}");
    usage
}

fn run(sample: &Sample, queue: &Path) -> Value {
    let (mut command, _runtime) =
        fixture::command(sample.dir.path(), &sample.home.path().join("fastgate"));
    let out = command
        .env("FASTGATE_PRIVATE_QUEUE", queue)
        .env("FG_TEST_COLD_MEMORY_MIB", "2048")
        .args([
            "gate",
            "--test-all",
            "--no-cache",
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

const CONFIG: &str = r#"
[target.data-writer]
runner = 'command'
threads = 1
command = ['sh', '-ec', '''
    echo "$FASTGATE_LEASE_MEMORY" >> .git/grants
    if test -f .git/private; then mkdir -m 000 "$TMPDIR/private"; fi
    dd if=/dev/zero of="$TMPDIR/wrapper" bs=1M count=88 status=none
''']

[target.peer]
runner = 'command'
threads = 1
command = ['true']
"#;
