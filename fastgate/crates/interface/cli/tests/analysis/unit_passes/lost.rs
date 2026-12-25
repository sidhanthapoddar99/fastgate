//! A check that lost its worker did not end clean, so its older pass answers no more.

use super::Project;
use crate::common::document;
use crate::common::interrupt::{interrupt_when, kill_every_fastgate, kills_fastgate};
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

/// The command that was killed looked for a pass and found none. Another one stored one meanwhile.
#[test]
fn a_check_that_was_killed_whole_ends_the_pass_that_came_beside_it() {
    let project = Project::new();
    // Tests old pass reuse while another run is open; in decide mode an open run blocks reuse.
    project.sample.run_graph("beside");
    let during = "mkdir ../.git/first 2> /dev/null || exit 0\n\
                  while [ ! -e ../.git/enough ]; do sleep 0.05; done\n";
    project.write(".git/during", during);
    // A lease of one thread leaves room for the other command.
    let mut command = project.sample.kept_command();
    command.args("queue exec --edit --threads 1 --memory 256MiB --".split(' '));
    command.args([env!("CARGO_BIN_EXE_fastgate"), "typecheck", "ts"]);
    let mut killed = command.spawn().expect("it runs");
    while !project.root().join(".git/first").is_dir() {
        assert!(killed.try_wait().expect("a state").is_none());
        std::thread::sleep(Duration::from_millis(20));
    }
    project.settled("ts", "the other one is under way");
    kill_every_fastgate(&project.sample);
    killed.wait().expect("it ended");
    project.write(".git/enough", "");
    project.settled("ts", "nobody knows what the other one saw");
}

/// One check ended without a clean verdict, and the last one still runs. Inside another command's
/// lease the check has no worker of its own.
#[test]
fn a_check_that_failed_before_the_user_stopped_ends_its_pass() {
    // With one thread the checks go by their names, and `ts` has to end before the other one.
    let project = Project::with_ty();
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
                  grep -aq /ty /proc/$PPID/cmdline || exit 0\n: > ../.git/waits\nsleep 600\n";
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

/// Commands under one lease have their notes in one folder. One check here starts after the other
/// was killed, or runs beside it and is stopped first.
#[test]
fn a_check_that_was_killed_beside_another_one_ends_its_pass() {
    let project = Project::new();
    project.settled("ts", "the first check");
    let during = ": > \"../.git/${PWD##*/}.up\"\n[ ! -e ../.git/waits ] || sleep 600\n";
    let program = env!("CARGO_BIN_EXE_fastgate");
    let start = |unit: &str| format!("'{program}' typecheck {unit} --no-cache & {unit}=$!");
    let up = |folder: &str| format!("while [ ! -e .git/{folder}.up ]; do sleep 0.05; done");
    let (ts, py) = (start("ts"), start("py"));
    let (web, app) = (up("web"), up("app"));
    let after = format!("{ts}\n{web}\nkill -9 $ts\nwait $ts\nrm .git/waits\n{py}\nwait $py\n");
    let beside =
        format!("{ts}\n{web}\n{py}\n{app}\nkill $py\nwait $py\nkill -9 $ts\nwait $ts\ntrue\n");
    for script in [&after, &beside] {
        project.write(".git/waits", "");
        project.write(".git/during", during);
        let mut command = project.sample.kept_command();
        command.args("queue exec --edit --threads 1 --memory 256MiB -- sh -c".split(' '));
        let out = command.arg(script).output().expect("the binary runs");
        assert!(out.status.success(), "{script}: {out:?}");
        project.write(".git/during", "true\n");
        let _ = fs::remove_file(project.root().join(".git/waits"));
        for folder in ["web", "app"] {
            fs::remove_file(project.root().join(format!(".git/{folder}.up"))).expect("it ran");
        }
        project.settled("ts", &format!("it was killed in {script}"));
    }
}
