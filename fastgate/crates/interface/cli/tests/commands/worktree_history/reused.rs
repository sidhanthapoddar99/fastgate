use crate::common::{Sample, code, conforms};
use std::fs;

/// The files of the last pass came back, so the failure from between is no longer the result.
#[test]
fn a_reused_pass_is_the_latest_result_of_its_target() {
    let sample = Sample::with_config(&[(
        "boundaries/api.yaml",
        "paths: ['**']\ncustom:\n  unit: { type: test, run: [sh, t.sh], reads: [] }\n",
    )]);
    let root = sample.dir.path();
    crate::common::commit(root, "the test declaration");
    let latest = |text: &str, exit: i32| {
        fs::write(root.join("t.sh"), text).unwrap();
        let (run, output) = sample.json(&["run", "api.unit"]);
        assert_eq!(code(&output), exit, "{run}");
        let (status, output) = sample.json(&["status"]);
        assert_eq!(code(&output), 0, "{status}");
        conforms(&sample, &["status"], &status);
        let result = &status["worktree"]["targets"]["api.unit"];
        assert_eq!(result["run_id"], run["run_id"], "{status}");
        (result["status"].clone(), run["targets"][0]["cache"].clone())
    };
    assert_eq!(latest("true\n", 0).0, "passed");
    assert_eq!(latest("false\n", 1).0, "failed");
    let (result, cache) = latest("true\n", 0);
    assert_eq!(
        (result, &cache["state"]),
        ("passed".into(), &"reused".into())
    );
}
