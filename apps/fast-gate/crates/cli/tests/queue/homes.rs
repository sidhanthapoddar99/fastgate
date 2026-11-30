//! One machine queue per user, whatever home a run uses.

use super::*;
use crate::common::{code, stderr, stdout};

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
    std::fs::write(
        moved.join("config.toml"),
        "[defaults]\nbudget = \"20s\"\n[reserve]\ncpu = \"0%\"\n",
    )
    .expect("settings file");
    let width = waiter_width();
    let args = [
        "queue",
        "exec",
        "--config-dir",
        "machine-settings",
        "--edit",
        "--no-wait",
        "--threads",
        &width,
        "--memory",
        "8MiB",
        "--",
        "true",
    ];
    let out = second.run_env(&args, &shared);
    assert_eq!(
        code(&out),
        3,
        "the other home's run holds the lane: {}",
        stderr(&out)
    );
    assert!(stderr(&out).contains("FG8004"), "{}", stderr(&out));
    let listed = stdout(&second.run_env(&["queue"], &shared));
    assert!(
        listed.contains("full"),
        "the other home lists the run: {listed}"
    );
    let alone = second.run(&args);
    assert_eq!(
        code(&alone),
        0,
        "another user's queue is apart: {}",
        stderr(&alone)
    );
}

#[test]
fn an_isolated_test_queue_requires_a_runtime_folder() {
    let s = sample();
    for (value, args) in [
        ("", &["queue"][..]),
        (
            "relative/run",
            &["queue", "exec", "--edit", "--memory", "8MiB", "--", "true"][..],
        ),
    ] {
        let out = s.run_env(
            args,
            &[("XDG_RUNTIME_DIR", value), ("FASTGATE_PRIVATE_QUEUE", "1")],
        );
        assert_eq!(code(&out), 3, "{args:?}: {}", stderr(&out));
        let err = stderr(&out);
        assert!(
            err.contains("FG8023") && err.contains("runtime must be absolute"),
            "{err}"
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
