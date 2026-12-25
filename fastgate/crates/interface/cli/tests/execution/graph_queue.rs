//! Supervised runs and their shared resources.

use crate::common;
use serde_json::json;

const BIN: &str = env!("CARGO_BIN_EXE_fastgate");

/// A project of these commands, each run only by name, on a machine of this size.
fn nested(sample: &common::Sample, machine: &str, checks: &[(&str, serde_json::Value)]) {
    let mut boundary = String::from("paths: ['**']\ncustom:\n");
    for (name, run) in checks {
        let check = format!("  {name}: {{ type: test, when: asked, run: {run}, reads: [] }}\n");
        boundary.push_str(&check);
    }
    sample.write(".fastgate/boundaries/all.yaml", &boundary);
    sample.machine(machine);
}

#[test]
fn simultaneous_children_of_a_grant_debit_with_and_without_the_hint() {
    if common::guard_off() {
        return;
    }
    let sample = common::Sample::new();
    let root = sample.dir.path();
    std::fs::write(
        root.join("outer.sh"),
        r#"
set -eu
printf '%s\n' "$FASTGATE_LEASE" > outer-grant
"$1" run all.first --json > first-result &
first=$!
env -u FASTGATE_LEASE "$1" run all.second --json > second-result &
second=$!
wait "$first"
wait "$second"
"#,
    )
    .unwrap();
    let grant = |name: &str| format!("printf '%s\\n' \"$FASTGATE_LEASE\" > {name}-grant");
    nested(
        &sample,
        "cpu=2 memory=2GiB",
        &[
            ("outer", json!(["sh", "outer.sh", BIN])),
            ("first", json!(["sh", "-ec", grant("first")])),
            ("second", json!(["sh", "-ec", grant("second")])),
        ],
    );
    let (doc, out) = sample.json(&["run", "all.outer"]);
    let child_receipts = ["first-result", "second-result"]
        .map(|name| std::fs::read_to_string(root.join(name)).unwrap_or_default());
    assert_eq!(common::code(&out), 0, "{doc}\n{child_receipts:?}");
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
    let outer = json!(["sh", "exec-child.sh", BIN]);
    nested(&sample, "cpu=1 memory=1GiB", &[("outer", outer)]);
    let (doc, out) = sample.json(&["run", "all.outer"]);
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
