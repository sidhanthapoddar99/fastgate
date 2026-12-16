use crate::common::{Sample, code, conforms};
use std::fs;

/// The files of the last pass came back, so the failure from between is no longer the result.
#[test]
fn a_reused_pass_is_the_latest_result_of_its_target() {
    let sample = Sample::new();
    let root = sample.dir.path();
    let config = "[target.t]\nrunner = \"command\"\ncommand = [\"sh\", \"t.sh\"]\n";
    crate::common::write_project(root.join("fastgate.toml"), config).unwrap();
    crate::common::commit(root, "the test declaration");
    let latest = |text: &str, exit: i32| {
        fs::write(root.join("t.sh"), text).unwrap();
        let (run, output) = sample.json(&["run", "t"]);
        assert_eq!(code(&output), exit, "{run}");
        let (status, output) = sample.json(&["status"]);
        assert_eq!(code(&output), 0, "{status}");
        conforms(&sample, &["status"], &status);
        let result = &status["worktree"]["targets"]["t"];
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
