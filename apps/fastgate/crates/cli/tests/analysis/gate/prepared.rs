use super::{CONFIG, Sample, code, configure, fixture, guard_off, statuses};
use crate::common::{LIGHT_JOBS, interrupt};
use serde_json::Value;
use std::{fs, path::Path, process::Command};

const READER: &str = r#"runner = "command"
threads = 1
needs = ["prep"]
prepare-output = { root = "studio", bytes = 4194304 }
command = ["sh", "-ec", '''
test "$(cat "$FASTGATE_RUN_DIR/studio/mark")" = ready
''']"#;

const PREP: &str = r#"
[step.prep]
command = ["sh", "-ec", '''
mkdir -p "$FASTGATE_RUN_DIR/studio"
printf ready > "$FASTGATE_RUN_DIR/studio/mark"
''']
"#;

fn audited_sample(disk: &Path, readers: &[&str]) -> Sample {
    let sample = configure(Sample::on_disk());
    let source = CONFIG.replace("1GiB", "2GiB");
    let (share, rest) = source.split_once("[target.app-tests]").unwrap();
    let (_, native) = rest.split_once("[target.app-lint]").unwrap();
    let mut config = format!("{share}[target.app-lint]{native}{PREP}");
    for reader in readers {
        config.push_str(&format!("\n[target.{reader}]\n{READER}\n"));
    }
    fs::write(sample.dir.path().join("fastgate.toml"), config).unwrap();
    let mut audit = vec!["audit", "--prepare"];
    audit.extend_from_slice(readers);
    let (doc, out) = sample.json_env(&audit, &[LIGHT_JOBS, queue(disk)]);
    assert_eq!(code(&out), 0, "{doc}");
    sample
}

fn queue(disk: &Path) -> (&str, &str) {
    ("FASTGATE_PRIVATE_QUEUE", disk.to_str().unwrap())
}

fn gate_with_one_free_thread(sample: &Sample, disk: &Path) -> Value {
    let threads = std::thread::available_parallelism().unwrap().get();
    assert!(threads >= 2, "the contention fixture needs two threads");
    let cpu = threads - 2;
    fs::write(
        sample.home.path().join("fastgate/fastgate.toml"),
        format!("[reserve]\ncpu = '{cpu}'\nedit-lane = '0%'\ndisk-floor = '0KiB'\n"),
    )
    .unwrap();
    let peer = fixture();
    let root = peer.dir.path();
    assert!(
        Command::new("mkfifo")
            .arg(root.join(".git/release"))
            .status()
            .unwrap()
            .success()
    );
    let mut borrower = sample.command();
    borrower.current_dir(root).env(queue(disk).0, disk).args([
        "queue",
        "exec",
        "--json",
        "--threads",
        "1",
        "--memory",
        "64MiB",
        "--",
        "sh",
        "-ec",
        "touch .git/ready; exec cat .git/release",
    ]);
    let mut report = None;
    let peer = interrupt::interrupt_after_inspecting_barrier(
        &mut borrower,
        &root.join(".git/ready"),
        || {
            report =
                Some(sample.json_env(&["gate", "--all", "--rerun"], &[LIGHT_JOBS, queue(disk)]))
        },
    );
    assert_eq!(code(&peer), 130);
    let (doc, out) = report.unwrap();
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(statuses(&doc), ["passed"; 4], "{doc}");
    assert_eq!(doc["rungs"][0]["details"]["threads"], 1, "{doc}");
    let diagnostics = doc["rungs"][2]["details"]["diagnostics"].to_string();
    assert!(
        diagnostics.contains("the combined request exceeds the stable budget")
            && diagnostics.contains("and 1 threads"),
        "{doc}"
    );
    doc
}

#[test]
fn one_explicit_test_thread_can_fund_audited_prepare_output() {
    if guard_off() {
        return;
    }
    let backing = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let disk = backing.path();
    let sample = audited_sample(disk, &["app-tests"]);
    // Make standalone choose local output too, regardless of FUSE support.
    let (doc, out) = sample.json_env(
        &["run", "app-tests", "--no-cache"],
        &[("FG_TEST_COLD_MEMORY_MIB", "1024"), queue(disk)],
    );
    assert_eq!(code(&out), 0, "{doc}");
    let report = gate_with_one_free_thread(&sample, disk);
    assert_eq!(
        report["rungs"][2]["details"]["cases"]["passed"], 1,
        "{report}"
    );
}

#[test]
fn multiple_prepare_readers_fall_back_when_a_peer_holds_the_other_thread() {
    if guard_off() {
        return;
    }
    let backing = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let disk = backing.path();
    let sample = audited_sample(disk, &["app-tests", "second-test"]);
    let report = gate_with_one_free_thread(&sample, disk);
    assert_eq!(
        report["rungs"][2]["details"]["cases"]["passed"], 2,
        "{report}"
    );
}
