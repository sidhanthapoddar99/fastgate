//! One machine queue per user, whatever home a run uses.

use super::*;
use crate::common::{assert_json_exit, code, stderr, stdout};

#[test]
fn two_homes_share_one_queue_and_one_grant() {
    let first = sample();
    let second = sample();
    let _full = fill(&first);
    let runtime = first.runtime();
    let shared = [
        ("XDG_RUNTIME_DIR", runtime.to_str().expect("UTF-8")),
        ("FASTGATE_PRIVATE_QUEUE", "1"),
    ];
    let moved = second.dir.path().join("machine-settings");
    std::fs::create_dir(&moved).expect("moved settings");
    crate::common::write_test_project(
        moved.join("fastgate.toml"),
        "[defaults]\nbudget = \"20s\"\n[reserve]\ncpu = \"0%\"\n",
    )
    .expect("settings file");
    let width = waiter_width();
    let args = [
        "queue",
        "exec",
        "--json",
        "--config-dir",
        "machine-settings",
        "--edit",
        "--no-wait",
        "--threads",
        &width,
        "--memory",
        EXEC_FIXTURE_MEMORY,
        "--",
        "true",
    ];
    let out = second.run_env(&args, &shared);
    let doc = assert_json_exit(&out, 3);
    assert!(stdout(&out).contains("FG8004"), "{doc}");
    let listed = stdout(&second.run_env(&["queue"], &shared));
    assert!(
        listed.contains("full"),
        "the other home lists the run: {listed}"
    );
    assert_json_exit(&second.run(&args), 0);
}

#[test]
fn an_isolated_test_queue_requires_a_runtime_folder() {
    let s = sample();
    for (value, args) in [
        ("", &["queue", "--json"][..]),
        (
            "relative/run",
            &[
                "queue",
                "exec",
                "--json",
                "--edit",
                "--memory",
                EXEC_FIXTURE_MEMORY,
                "--",
                "true",
            ][..],
        ),
    ] {
        let out = s.run_env(
            args,
            &[("XDG_RUNTIME_DIR", value), ("FASTGATE_PRIVATE_QUEUE", "1")],
        );
        let doc = assert_json_exit(&out, 3);
        let err = stdout(&out);
        assert!(
            err.contains("FG8023") && err.contains("runtime must be absolute"),
            "{args:?}\n{doc}"
        );
    }
    let missing = s.home.path().join("gone");
    let out = s.run_env(
        &["queue"],
        &[
            ("XDG_RUNTIME_DIR", missing.to_str().expect("UTF-8")),
            ("FASTGATE_PRIVATE_QUEUE", "1"),
        ],
    );
    assert_eq!(code(&out), 3, "{}", stderr(&out));
    assert!(stderr(&out).contains("gone"), "{}", stderr(&out));
}
