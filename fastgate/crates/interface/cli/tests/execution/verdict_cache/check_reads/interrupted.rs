//! An interrupted read audit keeps nothing a later command reads, such as the latest result
//! `fastgate status` shows for its target.

use crate::common::interrupt::interrupt_when_ready;
use crate::common::{Sample, code, commit};

#[test]
fn an_interrupted_audit_leaves_its_target_without_a_result_in_status() {
    let sample = Sample::new();
    let ready = sample.dir.path().join("ready");
    sample.write(
        "fastgate.toml",
        &format!(
            "[boundary.b]\npaths = ['src/**']\n[target.t]\nboundary = 'b'\nrunner = 'command'\ncommand = ['sh', '-c', 'cat src/input; touch {}; sleep 600']\n",
            ready.display()
        ),
    );
    sample.write(".gitignore", "/ready\n");
    sample.write("src/input", "declared");
    commit(sample.dir.path(), "a target that waits");

    let out = interrupt_when_ready(
        sample
            .kept_command()
            .args(["check", "--json", "--reads", "t"]),
        &ready,
    );
    assert_ne!(out.status.code(), Some(0), "{out:?}");

    let (status, output) = sample.json(&["status"]);
    assert_eq!(code(&output), 0, "{status}");
    assert!(status["worktree"]["targets"]["t"].is_null(), "{status}");
}
