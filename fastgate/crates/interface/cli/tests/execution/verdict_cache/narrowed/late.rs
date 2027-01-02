//! A run asks Cargo which packages an edit reaches in each of its processes. On a busy machine one of
//! them can get its answer late, or none, and the run must still start what it planned.

use super::*;
use crate::common::{alive, interrupt::interrupt_when, write_script};
use std::ffi::OsString;

/// `alpha` with an edit of a later time than any question to Cargo. No answer stands for such a new
/// file, so each process of a run asks again.
fn edited() -> Project {
    let project = Project::new(APP);
    project.edit("alpha", "edited");
    let source = fs::File::options()
        .write(true)
        .open(project.root().join("alpha/src/lib.rs"));
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(600);
    source
        .expect("the edit")
        .set_modified(later)
        .expect("a later time");
    project
}

/// Puts a `cargo` before the real one that sleeps for `seconds` when it is asked for the workspace
/// for the `nth` time, and notes the process that sleeps. Returns the `PATH` that has it.
fn slow(project: &Project, nth: u32, seconds: u32) -> OsString {
    let tools = project.sample.home.path().join("tools");
    fs::create_dir(&tools).expect("a folder");
    let script = format!(
        "#!/bin/sh\nat='{tools}'\ncase \" $* \" in *' metadata '*)\n    \
         echo asked >> \"$at/asked\"\n    if [ $(wc -l < \"$at/asked\") -eq {nth} ]; then\n        \
         sleep {seconds} & echo $! > \"$at/sleeps\"; wait\n    fi ;;\nesac\n\
         exec '{cargo}' \"$@\"\n",
        tools = tools.display(),
        cargo = env!("CARGO"),
    );
    write_script(&tools.join("cargo"), &script);
    let path = std::env::var_os("PATH").expect("PATH");
    let all = std::iter::once(tools).chain(std::env::split_paths(&path));
    std::env::join_paths(all).expect("tool path")
}

/// The first process of the run waits for nothing, so it plans the whole target. The ones after it
/// would get an answer, and narrow the target.
#[test]
fn a_cargo_that_gives_the_first_look_no_answer_only_ends_the_narrowing() {
    let project = edited();
    let mut command = project.fastgate(project.root());
    command.env("PATH", slow(&project, 1, 9));
    command.env("FG_TEST_ASK_LIMIT_MS", "4000");
    let out = command
        .args(["run", "--only", "tests", "--json"])
        .args(CHANGED)
        .output();
    let (report, exit) = document(&out.expect("the binary runs"));
    assert_eq!(exit, 0, "{report}");
    assert_eq!(project.ran(), ["alpha", "beta"], "{report}");
}

#[test]
fn a_cargo_that_answers_a_later_look_slowly_stops_no_run() {
    let project = edited();
    let mut command = project.fastgate(project.root());
    command.env("PATH", slow(&project, 2, 7));
    let out = command
        .args(["run", "--only", "tests", "--json"])
        .args(CHANGED)
        .output();
    let (report, exit) = document(&out.expect("the binary runs"));
    assert_eq!(exit, 0, "{report}");
    assert_eq!(project.ran(), ["alpha"], "{report}");
}

/// A question to Cargo may take a minute, and a stop of the run does not wait for it.
#[test]
fn a_stop_ends_a_question_that_cargo_does_not_answer() {
    for nth in [1, 2] {
        let project = edited();
        let mut command = project.fastgate(project.root());
        command.env("PATH", slow(&project, nth, 300));
        command
            .args(["run", "--only", "tests", "--json"])
            .args(CHANGED);
        let sleeps = project.sample.home.path().join("tools/sleeps");
        let told = || fs::read_to_string(&sleeps).is_ok_and(|pid| pid.ends_with('\n'));
        let out = interrupt_when(&mut command, told);
        assert_eq!(out.status.code(), Some(130), "{nth}");
        let pid = fs::read_to_string(&sleeps).expect("the process");
        let pid = pid.trim().parse().expect("its ID");
        assert!(!alive(pid), "{nth}: Cargo goes on");
    }
}
