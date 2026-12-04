use crate::common::{Sample, code, fixture, guard_off};
use serde_json::Value;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::Command;

#[test]
fn a_synchronous_landing_runs_doctests_inside_the_existing_leaf_grant() {
    if guard_off() {
        return;
    }
    let sample = Sample::new();
    let root = sample.dir.path();
    let fixture_dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let charged = tempfile::NamedTempFile::new_in(sample.home.path()).unwrap();
    configure(root, charged.path());

    let out = active_gate(&sample, fixture_dir.path());
    let report: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|error| panic!("{error}: {}", String::from_utf8_lossy(&out.stderr)));
    assert!(root.join(".git/first-producer").is_file(), "{report:#}");
    assert_eq!(code(&out), 0, "{report:#}");
    assert!(root.join(".git/doctest").is_file(), "{report:#}");
}

fn configure(root: &Path, charged: &Path) {
    fs::write(root.join("fastgate.toml"), CONFIG).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = 'child-fit'\nversion = '0.1.0'\nedition = '2024'\n",
    )
    .unwrap();
    fixture::lock(root, "child-fit");
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/lib.rs"), RUST_CASES).unwrap();
    fs::create_dir_all(root.join("apps/fastgate/target/fixture-runtime")).unwrap();
    symlink(charged, root.join(".git/charge")).unwrap();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(4)
        .unwrap();
    symlink(repo.join("scripts"), root.join("scripts")).unwrap();
}

fn active_gate(sample: &Sample, activation: &Path) -> std::process::Output {
    let root = sample.dir.path();
    let (settings, _runtime) = fixture::command(root, &sample.home.path().join("fastgate"));
    let mut shell = Command::new("bash");
    for (name, value) in settings.get_envs() {
        if let Some(value) = value {
            shell.env(name, value);
        } else {
            shell.env_remove(name);
        }
    }
    shell
        .current_dir(root)
        .env("FG_TEST_COLD_MEMORY_MIB", "256")
        .args([
            "-ec",
            ACTIVE_GATE,
            "activated-fixture",
            env!("CARGO_BIN_EXE_fastgate"),
        ])
        .arg(activation)
        .output()
        .unwrap()
}

const CONFIG: &str = r#"
[target.fastgate]
runner = 'rust'
timeout = '10s'

[target.peer]
runner = 'command'
threads = 1
command = ['true']
"#;

const RUST_CASES: &str = r#"
//! ```
//! assert!(std::path::Path::new(".git/first-producer").is_file());
//! std::fs::write(".git/doctest", []).unwrap();
//! ```

#[test]
fn retain_memory_between_producers() {
    use std::io::Write;
    use std::path::Path;
    let mut file = std::fs::OpenOptions::new().write(true).open(".git/charge").unwrap();
    let chunk = vec![0u8; 1 << 20];
    for _ in 0..768 {
        file.write_all(&chunk).unwrap();
    }
    let member = std::fs::read_to_string("/proc/self/cgroup").unwrap();
    let dir = Path::new("/sys/fs/cgroup").join(member.trim().strip_prefix("0::/").unwrap());
    let grant: u64 = std::env::var("FASTGATE_LEASE_MEMORY").unwrap().parse().unwrap();
    let number = |dir: &Path, file| -> Option<u64> {
        std::fs::read_to_string(dir.join(file)).ok()?.trim().parse().ok()
    };
    let leaf = dir.ancestors().find(|dir| number(dir, "memory.max") == Some(grant)).unwrap();
    let parent = leaf.parent().unwrap();
    let cap = number(parent, "memory.max").unwrap();
    let current = number(parent, "memory.current").unwrap();
    let retained = file.metadata().unwrap().len();
    assert!(retained <= current && retained + grant > cap,
        "retained={retained}, current={current}, leaf={grant}, cap={cap}");
    std::fs::write(".git/first-producer", []).unwrap();
}
"#;

const ACTIVE_GATE: &str = r#"
umask 077
binary=$1 fixture=$2 CTL_ROOT=$PWD GATE_LOCK_FILE=$2/gate.lock TEST_MEMORY_MIN_MIB=256
unset FG_CTL_QUEUE_SESSION FG_CTL_LEGACY GATE_LID TEST_MEMORY FG_CTL_NATIVE_TRIAL_PIN
unset FG_LANDING_QUEUE FG_LANDING_PRESUBMIT_BASE
export CTL_MERGE=1 GATE_NATIVE=1 GATE_REUSE=0
source scripts/gate/_queue.sh
source scripts/gate/_queue-lock.sh
source scripts/gate/_queue-pin.sh
source scripts/gate/_queue-mode.sh
source scripts/gate/_queue-native.sh
source scripts/gate/_queue-legacy.sh
source scripts/gate/_lock.sh
fg_queue_state() { printf '%s/.local/state/fast-gate-dev\n' "$fixture"; }
activate_tools() { :; }
test_allowed_cores() { printf '0-3\n'; }
test_core_count() { printf '4\n'; }
fg_gate_go_fixture() { "$@"; }

state=$(fg_queue_state)
version=$("$binary" --version)
version=${version#fastgate }
commit=$(git rev-parse HEAD)
key="$version-$commit"
pin="$state/pins/$key"
mkdir -p "$pin"
# A hard link changes the shared executable's ctime, invalidating other tests' receipts.
cp --reflink=auto -- "$binary" "$pin/binary"
if [[ "$binary" -ef "$pin/binary" ]]; then
    printf '%s\n' 'fixture pin shares the test executable inode' >&2
    exit 1
fi
digest=$(sha256sum "$pin/binary")
printf '%s %s %s\n' "$version" "$commit" "${digest%% *}" >"$pin/source"
printf '%s 4 4096\n' "$key" >"$state/active"
fg_gate_native_ladder --test-all --no-cache --json
"#;
