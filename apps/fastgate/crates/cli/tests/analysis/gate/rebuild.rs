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

    let (mut command, _runtime) = fixture::command(root, &sample.home.path().join("fastgate"));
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
    gate(&mut command);
    // Reading a fresh file can hit memory.max during page-cache reclaim while
    // leaving the worker alive to write the report required for replay.
    let cold = tempfile::NamedTempFile::new_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    cold.as_file().set_len(COLD_BYTES).unwrap();
    symlink(cold.path(), root.join(".git/cold")).unwrap();
    gate(&mut command);

    let text = fs::read_to_string(root.join(".git/allocations")).unwrap();
    let grants: Vec<u64> = text.lines().map(|line| line.parse().unwrap()).collect();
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

fn gate(command: &mut Command) {
    let output = command.output().unwrap();
    let doc: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(code(&output), 0, "{doc:#}");
}

const PAYLOAD: &str = r#"set -eu
[[ $1 == --gate-payload ]]
printf '%s\n' "$FASTGATE_LEASE_MEMORY" >> .git/allocations
if [[ -f .git/cold ]]; then
    dd if=.git/cold of=/dev/null bs=1M status=none
    if (( FASTGATE_LEASE_MEMORY < $(stat -Lc %s .git/cold) )); then exit 0; fi
fi
echo done >> .git/parity-completed
"#;
