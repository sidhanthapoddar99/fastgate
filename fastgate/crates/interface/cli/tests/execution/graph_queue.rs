//! Supervised runs and their shared resources.

use crate::common;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[test]
fn simultaneous_children_of_a_serial_grant_debit_with_and_without_the_hint() {
    if common::guard_off() {
        return;
    }
    let sample = common::Sample::new();
    let root = sample.dir.path();
    std::fs::create_dir(root.join("outside")).unwrap();
    std::fs::write(
        root.join("outer.sh"),
        r#"
set -eu
printf '%s\n' "$FASTGATE_LEASE" > outer-grant
"$1" run first --json > first-result &
first=$!
env -u FASTGATE_LEASE "$1" run second --json > second-result &
second=$!
wait "$first"
wait "$second"
"#,
    )
    .unwrap();
    let bin = serde_json::to_string(env!("CARGO_BIN_EXE_fastgate")).unwrap();
    crate::common::write_project(
        root.join("fastgate.toml"),
        format!(
            r#"
[machine]
cpu = "2"
memory = "2GiB"

[external.serial]
root = "outside"
targets = ["outer"]

[target.outer]
runner = "command"
command = ["sh", "outer.sh", {bin}]

[target.first]
runner = "command"
command = ["sh", "-ec", 'printf "%s\n" "$FASTGATE_LEASE" > first-grant']

[target.second]
runner = "command"
command = ["sh", "-ec", 'printf "%s\n" "$FASTGATE_LEASE" > second-grant']
"#
        ),
    )
    .unwrap();
    let (doc, out) = sample.json(&["run", "outer"]);
    let child_receipts = ["first-result", "second-result"]
        .map(|name| std::fs::read_to_string(root.join(name)).unwrap_or_default());
    assert_eq!(common::code(&out), 0, "{doc}\n{child_receipts:?}");
    assert!(
        doc["diagnostics"]
            .to_string()
            .contains("shared external resources"),
        "{doc}"
    );
    let grants: std::collections::BTreeSet<_> = ["outer-grant", "first-grant", "second-grant"]
        .into_iter()
        .map(|name| std::fs::read_to_string(root.join(name)).unwrap())
        .collect();
    assert_eq!(grants.len(), 3, "{grants:?}");
}

#[test]
fn queue_exec_discovering_an_application_grant_debits_and_respects_no_wait() {
    if common::guard_off() {
        return;
    }
    let sample = common::Sample::new();
    let root = sample.dir.path();
    std::fs::create_dir(root.join("outside")).unwrap();
    std::fs::write(
        root.join("exec-child.sh"),
        r#"
set -eu
trap 'touch release; wait' EXIT
printf '%s\n' "$FASTGATE_LEASE" > outer-grant
"$1" queue exec --run first --memory 128MiB -- sh -ec '
    printf "%s\n" "$FASTGATE_LEASE" > first-grant
    touch started
    while [ ! -f release ]; do sleep .02; done
' > first-result &
first=$!
while [ ! -f started ]; do
    kill -0 "$first" || { wait "$first"; exit 6; }
    sleep .02
done
code=0
env -u FASTGATE_LEASE "$1" queue exec --run second --memory 128MiB --no-wait --json -- touch unwanted > refused || code=$?
test "$code" = 3 && test ! -f unwanted || exit 7
test ! -e release || exit 8
touch release
wait "$first"
env -u FASTGATE_LEASE "$1" queue exec --run second --memory 128MiB -- sh -ec '
    printf "%s\n" "$FASTGATE_LEASE" > second-grant
' > second-result
"#,
    ).unwrap();
    let bin = serde_json::to_string(env!("CARGO_BIN_EXE_fastgate")).unwrap();
    crate::common::write_project(
        root.join("fastgate.toml"),
        format!(
            r#"
[machine]
cpu = "1"
memory = "1GiB"

[external.serial]
root = "outside"
targets = ["outer"]

[target.outer]
runner = "command"
command = ["sh", "exec-child.sh", {bin}]
timeout = "45s"
"#
        ),
    )
    .unwrap();
    let (doc, out) = sample.json(&["run", "outer"]);
    let read = |name| std::fs::read_to_string(root.join(name)).unwrap_or_default();
    assert_eq!(
        common::code(&out),
        0,
        "{doc}\nfirst: {}\nrefused: {}\nsecond: {}",
        read("first-result"),
        read("refused"),
        read("second-result")
    );
    assert_eq!(read("first-grant"), "first\n");
    assert_eq!(read("second-grant"), "second\n");
    assert!(read("refused").contains("FG8004"), "{}", read("refused"));
    assert_ne!(read("outer-grant"), "first\n");
}
pub(super) fn await_prepare_log(
    child: &mut std::process::Child,
    runs: &Path,
    step: &str,
    marker: &str,
) -> Option<PathBuf> {
    let cutoff = Instant::now() + Duration::from_secs(45);
    loop {
        if let Some(log) = prepare_log_at_barrier(runs, step, marker) {
            return Some(log);
        }
        if child.try_wait().unwrap().is_some() || Instant::now() >= cutoff {
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn prepare_log_at_barrier(runs: &Path, step: &str, marker: &str) -> Option<PathBuf> {
    std::fs::read_dir(runs)
        .ok()?
        .filter_map(Result::ok)
        .find_map(|project| {
            std::fs::read_dir(project.path())
                .ok()?
                .filter_map(Result::ok)
                .find_map(|run| {
                    let path = run.path().join(format!("step.{step}.log"));
                    let log = std::fs::read_to_string(&path).ok()?;
                    log.lines().any(|line| line == marker).then_some(path)
                })
        })
}
