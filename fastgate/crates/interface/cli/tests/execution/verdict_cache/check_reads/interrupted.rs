//! An interrupted read audit keeps nothing a later command reads, such as the latest result
//! `fastgate status` shows for its check.

use crate::common::interrupt::interrupt_when_ready;
use crate::common::{Sample, code, commit};

#[test]
fn an_interrupted_audit_leaves_its_check_without_a_result_in_status() {
    let sample = Sample::new();
    let ready = sample.dir.path().join("ready");
    let waits = format!(
        "paths: ['src/**']\ncustom:\n  t:\n    type: test\n    reads: []\n    \
         run: [sh, -c, 'cat src/input; touch {}; sleep 600']\n",
        ready.display()
    );
    sample.config(&[("boundaries/b.yaml", &waits)]);
    sample.write(".gitignore", "/ready\n");
    sample.write("src/input", "declared");
    commit(sample.dir.path(), "a check that waits");

    let out = interrupt_when_ready(
        sample
            .kept_command()
            .args(["check", "--json", "--reads", "b.t"]),
        &ready,
    );
    assert_ne!(out.status.code(), Some(0), "{out:?}");

    let (status, output) = sample.json(&["status"]);
    assert_eq!(code(&output), 0, "{status}");
    assert!(status["worktree"]["targets"]["b.t"].is_null(), "{status}");
}
