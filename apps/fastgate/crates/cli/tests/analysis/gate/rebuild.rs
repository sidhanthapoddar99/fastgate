use crate::common::{Sample, code, fixture, guard_off};
use serde_json::Value;
use std::fs;
use std::os::unix::fs::symlink;
use std::process::Command;

const COLD_BYTES: u64 = 640 << 20;

#[test]
fn a_cold_native_parity_build_retries_a_proved_cap_stop_at_the_ceiling() {
    if guard_off() {
        return;
    }
    let sample = Sample::new();
    let root = sample.dir.path();
    let (mut command, _runtime) = parity_gate(&sample);
    gate(&mut command);
    let _cold = cold_input(root);
    fs::write(root.join(".git/omit-report"), "").unwrap();
    gate(&mut command);

    let grants = grants(root);
    let [ceiling, learned, retry] = grants[..] else {
        panic!("expected a warm run, a cold attempt and one replay, got {grants:?}");
    };
    assert!(learned < COLD_BYTES, "{grants:?}");
    assert!(retry > COLD_BYTES, "{grants:?}");
    assert_eq!(retry, ceiling, "{grants:?}");
    assert_eq!(
        fs::read_to_string(root.join(".git/peer-runs")).unwrap(),
        "ran\nran\n"
    );
    assert_eq!(
        fs::read_to_string(root.join(".git/parity-completed")).unwrap(),
        "done\ndone\n"
    );
}

#[test]
fn a_completed_native_parity_build_with_max_events_is_not_replayed() {
    if guard_off() {
        return;
    }
    let sample = Sample::new();
    let root = sample.dir.path();
    let (mut command, _runtime) = parity_gate(&sample);
    gate(&mut command);
    let _cold = cold_input(root);
    let doc = gate(&mut command);

    let grants = grants(root);
    let [ceiling, learned] = grants[..] else {
        panic!("expected one parity execution per gate, got {grants:?}");
    };
    assert!(learned < COLD_BYTES && learned < ceiling, "{grants:?}");
    assert!(doc.to_string().contains("FG8033"), "{doc:#}");
    assert_eq!(
        fs::read_to_string(root.join(".git/parity-completed")).unwrap(),
        "done\ndone\n"
    );
}

#[test]
fn a_cap_hit_with_payload_allocation_failure_evidence_is_replayed() {
    if guard_off() {
        return;
    }
    let sample = Sample::new();
    let root = sample.dir.path();
    let (mut command, _runtime) = parity_gate(&sample);
    gate(&mut command);
    let _cold = cold_input(root);
    fs::write(root.join(".git/report-enomem"), "").unwrap();
    let doc = gate(&mut command);
    let grants = grants(root);
    let [ceiling, learned, retry] = grants[..] else {
        panic!("expected one ceiling replay, got {grants:?}");
    };
    assert!(learned < COLD_BYTES, "{grants:?}");
    assert_eq!(retry, ceiling, "{grants:?}");
    assert!(!doc.to_string().contains("FG8033"), "{doc:#}");
}

fn parity_gate(sample: &Sample) -> (Command, tempfile::TempDir) {
    let root = sample.dir.path();
    fs::write(
        root.join("fastgate.toml"),
        r#"[target.parity]
runner = 'command'
threads = 1
command = ['bash', 'scripts/test/parity.sh', '--gate-payload']

[target.peer]
runner = 'command'
threads = 1
command = ['bash', '-c', 'echo ran >> .git/peer-runs']
"#,
    )
    .unwrap();
    fs::create_dir_all(root.join("scripts/test")).unwrap();
    fs::write(root.join("scripts/test/parity.sh"), PAYLOAD).unwrap();
    let (mut command, runtime) = fixture::command(root, &sample.home.path().join("fastgate"));
    command
        .args([
            "gate",
            "--test-all",
            "--no-cache",
            "--max-threads",
            "4",
            "--max-memory",
            "4GiB",
            "--json",
        ])
        .env("FG_TEST_COLD_MEMORY_MIB", "2048");
    (command, runtime)
}

fn cold_input(root: &std::path::Path) -> tempfile::NamedTempFile {
    // Reading a fresh file hits memory.max during page-cache reclaim without killing the worker.
    let cold = tempfile::NamedTempFile::new_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    cold.as_file().set_len(COLD_BYTES).unwrap();
    symlink(cold.path(), root.join(".git/cold")).unwrap();
    cold
}

fn grants(root: &std::path::Path) -> Vec<u64> {
    fs::read_to_string(root.join(".git/allocations"))
        .unwrap()
        .lines()
        .map(|line| line.parse().unwrap())
        .collect()
}

fn gate(command: &mut Command) -> Value {
    let output = command.output().unwrap();
    let doc: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(code(&output), 0, "{doc:#}");
    doc
}

const PAYLOAD: &str = r#"set -eu
[[ $1 == --gate-payload ]]
printf '%s\n' "$FASTGATE_LEASE_MEMORY" >> .git/allocations
if [[ -f .git/cold ]]; then
    dd if=.git/cold of=/dev/null bs=1M status=none
    if (( FASTGATE_LEASE_MEMORY < $(stat -Lc %s .git/cold) )); then
        if [[ -f .git/omit-report ]]; then exit 0; fi
        if [[ -f .git/report-enomem ]]; then printf 'Cannot allocate memory (os error 12)\n' >&2; fi
    fi
fi
echo done >> .git/parity-completed
if [[ -n ${FG_NATIVE_PARITY_COMPLETION:-} ]]; then
    printf '%s\n' 'fastgate-parity-complete-v1' > "$FG_NATIVE_PARITY_COMPLETION"
fi
"#;
