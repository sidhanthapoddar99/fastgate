use crate::common::{Sample, code, fixture, guard_off};
use serde_json::Value;
use std::fs;
use std::path::Path;

#[test]
fn a_warm_native_wrapper_keeps_room_for_its_measured_tmpdir() {
    if !guard_off() {
        wrapper_twice(false);
    }
}

#[test]
fn a_warm_native_wrapper_keeps_the_declared_tmpdir_when_a_sample_is_unreadable() {
    if !guard_off() {
        wrapper_twice(true);
    }
}

fn wrapper_twice(unreadable: bool) {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(root.join("fastgate.toml"), CONFIG).unwrap();
    let (_unused, runtime) = fixture::command(root, &sample.home.path().join("fastgate"));
    if unreadable {
        fs::write(root.join(".git/private"), []).unwrap();
    }
    run(&sample, runtime.path(), "2", "4GiB");
    let report = run(&sample, runtime.path(), "4", "6GiB");

    let grants = fs::read_to_string(root.join(".git/grants")).unwrap();
    let grants: Vec<u64> = grants.lines().map(|line| line.parse().unwrap()).collect();
    let [cold, warm] = grants[..] else {
        panic!("expected one launch per gate, got {grants:?}");
    };
    assert!(cold > warm, "{grants:?}");
    assert!(warm <= 320 << 20, "{report:#}");
    let usage = &report["rungs"][2]["details"]["tmpfs"];
    assert_eq!(usage["tmpdir_peak_bytes"], 88 << 20, "{report:#}");
    let limit = usage["tmpdir_limit_bytes"].as_u64().unwrap();
    if unreadable {
        assert!((110 << 20) < limit && limit <= warm, "{report:#}");
        assert_eq!(usage["unmeasured"][0]["kind"], "tmpdir", "{report:#}");
    } else {
        assert_eq!(limit, 110 << 20, "{report:#}");
        assert!(usage["unmeasured"].is_null(), "{report:#}");
    }
}

fn run(sample: &Sample, queue: &Path, threads: &str, memory: &str) -> Value {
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
            threads,
            "--max-memory",
            memory,
        ])
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(code(&out), 0, "{threads} threads, {memory}: {report:#}");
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
