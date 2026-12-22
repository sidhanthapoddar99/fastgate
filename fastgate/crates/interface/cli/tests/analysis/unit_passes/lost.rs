//! A check that lost its worker did not end clean, so its older pass answers no more.

use super::Project;
use crate::common::document;
use crate::common::interrupt::{interrupt_when, kills_fastgate};
use std::fs;
use std::time::Duration;

#[test]
fn a_check_that_lost_its_worker_ends_its_pass() {
    let project = Project::new();
    project.settled("ts", "the first check");
    // Every tool runs the hook, each in the folder of its own unit.
    let kills = format!(
        "[ \"${{PWD##*/}}\" = web ] || exit 0\n{}",
        kills_fastgate("1")
    );
    for words in [&["typecheck", "ts"][..], &["gate", "--all"]] {
        let before = project.checks("ts");
        project.write(".git/during", &kills);
        let words = [words, &["--no-cache", "--json"]].concat();
        let (doc, exit) = document(&project.run(&words));
        assert_eq!(
            (exit, project.checks("ts")),
            (3, before + 1),
            "{words:?}: {doc}"
        );
        project.write(".git/during", "true\n");
        project.settled("ts", &format!("{words:?} lost its worker"));
    }
}

/// One check ended without a clean verdict, and the last one still runs. Inside another command's
/// lease the check has no worker of its own.
#[test]
fn a_check_that_failed_before_the_user_stopped_ends_its_pass() {
    let project = Project::new();
    project.settled("ts", "the first check");
    let leased = "queue exec --edit --threads 1 --memory 256MiB --";
    let leased: Vec<&str> = leased.split(' ').collect();
    let program = env!("CARGO_BIN_EXE_fastgate");
    let nested = [&leased[..], &[program, "typecheck"]].concat();
    // A file that makes the tool of `ts` find something, or die before it can say.
    let ways = [
        (&["typecheck"][..], "fail"),
        (&["typecheck"], "dies"),
        (&["gate", "--all"], "fail"),
        (&nested, "fail"),
    ];
    let during = "[ \"${PWD##*/}\" != web ] || [ ! -e ../.git/dies ] || kill -9 $PPID\n\
                  grep -aq /ty /proc/$PPID/cmdline || exit 0\n: > ../.git/waits\nsleep 60\n";
    for (words, how) in ways {
        project.write(&format!(".git/{how}"), "");
        project.write(".git/during", during);
        let before = project.checks("ts");
        let mut command = project.sample.kept_command();
        command.args(words).args(["--no-cache", "--json"]);
        let out = interrupt_when(&mut command, || {
            let ready = project.root().join(".git/waits").is_file();
            let ready = ready && project.checks("ts") > before;
            if ready {
                // The tool has ended, and nothing tells when fastgate has read what it said.
                std::thread::sleep(Duration::from_secs(2));
            }
            ready
        });
        assert_eq!(out.status.code(), Some(130), "{words:?}, {how}: {out:?}");
        for mark in [how, "waits"] {
            fs::remove_file(project.root().join(".git").join(mark)).expect("removed");
        }
        project.write(".git/during", "true\n");
        project.settled("ts", &format!("{how} came before {words:?} was stopped"));
    }
}
