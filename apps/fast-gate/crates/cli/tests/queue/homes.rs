//! One machine queue per user, whatever home a run uses.

use crate::common::{code, fast_gate, stderr, stdout};
use crate::*;

#[test]
fn two_homes_share_one_queue_and_one_grant() {
    let first = sample();
    let second = sample();
    let _full = fill(&first);
    let runtime = first.runtime();
    let shared = [("XDG_RUNTIME_DIR", runtime.to_str().expect("UTF-8"))];
    let args = [
        "queue",
        "exec",
        "--edit",
        "--no-wait",
        "--threads",
        "2",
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
fn no_runtime_folder_is_could_not_run_naming_it() {
    let s = sample();
    for (value, args) in [
        ("", &["queue"][..]),
        (
            "relative/run",
            &["queue", "exec", "--edit", "--memory", "8MiB", "--", "true"][..],
        ),
    ] {
        let out = s.run_env(args, &[("XDG_RUNTIME_DIR", value)]);
        assert_eq!(code(&out), 3, "{args:?}: {}", stderr(&out));
        let err = stderr(&out);
        assert!(
            err.contains("FG8023") && err.contains("XDG_RUNTIME_DIR"),
            "{err}"
        );
    }
    let missing = s.home.path().join("gone");
    let out = s.run_env(
        &["queue"],
        &[("XDG_RUNTIME_DIR", missing.to_str().expect("UTF-8"))],
    );
    assert_eq!(code(&out), 3, "{}", stderr(&out));
    assert!(stderr(&out).contains("gone"), "{}", stderr(&out));
}

#[test]
fn a_second_runtime_folder_of_one_user_is_refused() {
    let s = sample();
    let uid = String::from_utf8(
        std::process::Command::new("id")
            .arg("-u")
            .output()
            .expect("id runs")
            .stdout,
    )
    .expect("UTF-8");
    let logind = std::path::PathBuf::from(format!("/run/user/{}", uid.trim()));
    assert!(
        logind.is_dir(),
        "this machine has a login manager: {}",
        logind.display()
    );
    std::fs::create_dir_all(s.runtime()).expect("the sample's runtime folder");
    let runtime = s.runtime();
    let home = s.home.path().join("fastgate");
    let env = [
        ("FASTGATE_HOME", home.to_str().expect("UTF-8")),
        ("XDG_RUNTIME_DIR", runtime.to_str().expect("UTF-8")),
    ];
    let out = fast_gate(s.dir.path(), s.home.path(), &["queue"], &env);
    assert_eq!(code(&out), 3, "{}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains("FG8023") && err.contains("is not this user's runtime folder"),
        "{err}"
    );
}
