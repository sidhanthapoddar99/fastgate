//! A `wrap` that never answers fastgate's question.

use super::*;
use crate::common::interrupt::{interrupt_when, output_within};
use crate::common::{alive, fixture::shim, tidy};
use rustix::process::{Pid, Signal, kill_process};
use std::os::unix::process::ExitStatusExt;
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

/// The manager answers no question, and starts every command of a target.
const HANGS: &str = "test \"$1\" = sh || sleep 300";

/// As [`HANGS`], and notes the process that hangs.
const HANGS_AND_NOTES: &str = "test \"$1\" = sh || { sleep 300 & echo $! > \"$dir/pid\"; wait; }";

/// The question under a `wrap` that hangs ends with the run, together with all that it started.
#[test]
fn a_stop_ends_all_that_a_wrap_started_for_its_question() {
    let manager = Manager::new(HANGS_AND_NOTES);
    let config = format!("{COMMAND}{}\n", manager.wrap());
    let second = config
        .replace("[target.t]", "[target.u]")
        .replace("'t'", "'u'");
    let project = Project::new(&format!("{config}{second}"));
    let pid = manager.dir().join("pid");
    for names in [&["t"][..], &["t", "u"]] {
        let mut command = project.0.command("one");
        command.args(["run", "--cache", "--json"]).args(names);
        let told = || fs::read_to_string(&pid).is_ok_and(|pid| pid.ends_with('\n'));
        let out = interrupt_when(&mut command, told);
        assert_eq!(out.status.code(), Some(130), "{names:?}");
        let sleeps = fs::read_to_string(&pid).unwrap();
        let stat = fs::read_to_string(format!("/proc/{}/stat", sleeps.trim()));
        assert!(stat.is_err(), "{names:?}: {stat:?}");
        fs::remove_file(&pid).unwrap();
    }
}

/// The parent of the process `pid`.
fn parent(pid: i32) -> i32 {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).expect("a live process");
    let (_, after) = stat.rsplit_once(')').expect("a name");
    let parent = after.split_whitespace().nth(1).expect("a parent");
    parent.parse().expect("a pid")
}

/// Ctrl-C reaches a coordinator as a word of the starter, long before the launcher asks it to end. It
/// ends its question at that word. The launcher is held here, so nobody else can.
#[test]
fn a_coordinator_ends_its_question_when_the_starter_says_so() {
    let manager = Manager::new(HANGS_AND_NOTES);
    let config = format!("{COMMAND}{}\n", manager.wrap());
    let second = config
        .replace("[target.t]", "[target.u]")
        .replace("'t'", "'u'");
    let project = Project::new(&format!("{config}{second}"));
    let mut command = project.0.command("one");
    command.env("FG_TEST_ASK_LIMIT_MS", "600000");
    let command = command.args(["run", "--cache", "--json", "t", "u"]);
    let mut run = command.stdout(Stdio::piped()).spawn().unwrap();
    let pid = manager.dir().join("pid");
    let waits_for = |run: &mut Child, holds: &dyn Fn() -> bool| {
        let end = Instant::now() + Duration::from_mins(2);
        while !holds() {
            if run.try_wait().unwrap().is_some() || Instant::now() >= end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        true
    };
    let told = || fs::read_to_string(&pid).is_ok_and(|pid| pid.ends_with('\n'));
    assert!(waits_for(&mut run, &told), "nobody asked");
    let sleeps = fs::read_to_string(&pid).unwrap().trim().parse().unwrap();
    // The question, the coordinator and the launcher.
    let launcher = Pid::from_raw(parent(parent(parent(sleeps)))).unwrap();
    kill_process(launcher, Signal::STOP).unwrap();
    kill_process(Pid::from_child(&run), Signal::INT).unwrap();
    let ended = waits_for(&mut run, &|| !alive(sleeps));
    let held = alive(launcher.as_raw_nonzero().get());
    let _ = kill_process(launcher, Signal::CONT);
    let out = output_within(run, Duration::from_mins(1), "the run did not end");
    assert!(
        ended && held,
        "ended: {ended}, and the launcher lived: {held}"
    );
    assert_eq!(code(&out), 130, "{}", stdout(&out));
}

/// With a stored pass at hand, the first process of a run or a gate asks. A terminal's Ctrl-C does not
/// reach the question, which has a group of its own.
#[test]
fn a_stop_while_the_first_process_looks_leaves_nothing_of_its_question() {
    let manager = Manager::new("");
    let project = Project::new(&format!("{COMMAND}{}\n", manager.wrap()));
    let pid = manager.dir().join("pid");
    for words in [&["run", "--cache"][..], &["gate", "--test-all"]] {
        manager.sets("");
        let command = || {
            let mut command = project.0.command("one");
            command.args(words);
            command
        };
        let out = command().output().unwrap();
        assert_eq!(code(&out), 0, "{words:?}: {}", stdout(&out));
        manager.sets(HANGS_AND_NOTES);
        let told = || fs::read_to_string(&pid).is_ok_and(|pid| pid.ends_with('\n'));
        let out = interrupt_when(&mut command(), told);
        let sleeps = fs::read_to_string(&pid).unwrap().trim().parse().unwrap();
        let left = alive(sleeps);
        tidy(sleeps);
        assert!(!left, "{words:?}: the question goes on");
        // Nothing of a run catches Ctrl-C yet, so the signal ends it.
        let ended = (out.status.code(), out.status.signal());
        let expected = [(None, Some(2)), (Some(130), None)];
        assert_eq!(
            ended,
            expected[usize::from(words[0] == "gate")],
            "{words:?}"
        );
        fs::remove_file(&pid).unwrap();
    }
}

/// A gate that waits for Git ends at Ctrl-C too, and says that it was stopped.
#[test]
fn a_stop_ends_a_question_of_the_gate_to_git() {
    let project = Project::new(COMMAND);
    let folder = tempfile::tempdir().unwrap();
    let pid = folder.path().join("pid");
    let script = format!(
        "case \"$*\" in *' diff --raw '*) echo $$ > '{}'; exec sleep 300;; esac",
        pid.display()
    );
    let path = shim(folder.path(), "git", &script);
    let mut command = project.0.command("one");
    command.env("PATH", path).args(["gate", "--test-all"]);
    let told = || fs::read_to_string(&pid).is_ok_and(|pid| pid.ends_with('\n'));
    let out = interrupt_when(&mut command, told);
    let git = fs::read_to_string(&pid).unwrap().trim().parse().unwrap();
    let left = alive(git);
    tidy(git);
    assert!(!left, "git goes on");
    assert_eq!(code(&out), 130, "{}", stdout(&out));
}

/// The starter of a run, its coordinator and a worker each look at a target. The first one that
/// waited for the `wrap` in vain tells the others.
#[test]
fn a_run_waits_once_for_a_wrap_that_never_answers() {
    let manager = Manager::new(HANGS);
    let config = format!("{COMMAND}{}\n", manager.wrap());
    let second = COMMAND
        .replace("[target.t]", "[target.u]")
        .replace("'t'", "'u'");
    let project = Project::new(&format!("{config}{second}"));
    let run = |names: &[&str]| {
        let mut command = project.0.command("one");
        command.env("FG_TEST_ASK_LIMIT_MS", "1500");
        command.args(["run", "--cache", "--json"]).args(names);
        assert_json_exit(&command.output().unwrap(), 0)
    };
    // Without a stored pass, the run begins with its coordinator. With one, its starter looks first,
    // and leaves both targets to the coordinator, or one of them to a worker of its own.
    let note = "echo run >> .git/ran-$1\n";
    for (note, names) in [
        (note.to_owned(), &["t", "u"][..]),
        (format!("# edited\n{note}"), &["t", "u"]),
        (format!("# edited\n{note}"), &["t"]),
    ] {
        project.0.write("note", &note);
        let report = run(names);
        let cache = &target(&report, "t")["cache"];
        assert_eq!(cache["state"], "fresh", "{names:?}: {cache:#}");
        let why = cache.to_string();
        assert!(
            why.contains("did not answer in time under the `wrap`"),
            "{why}"
        );
        assert_eq!(manager.starts(), 2, "{names:?}: a question and the command");
    }
    assert_eq!((project.ran("t"), project.ran("u")), (3, 2));

    // The next run asks anew.
    manager.sets("");
    run(&["t", "u"]);
    assert_reused(&run(&["t", "u"]), &["t", "u"]);
}

/// A green run says in its text what it waited for, once for all targets, and what to do.
#[test]
fn a_green_run_says_in_its_text_what_it_waited_for_in_vain() {
    let manager = Manager::new(HANGS);
    let config = format!("{COMMAND}{}\n", manager.wrap());
    let second = config
        .replace("[target.t]", "[target.u]")
        .replace("'t'", "'u'");
    let project = Project::new(&format!("{config}{second}"));
    for names in [&["t", "u"][..], &["t", "u"], &["t"]] {
        let mut command = project.0.command("one");
        command.env("FG_TEST_ASK_LIMIT_MS", "1500");
        let out = command.args(["run", "--cache"]).args(names).output();
        let out = out.unwrap();
        let text = stdout(&out);
        assert_eq!(code(&out), 0, "{text}");
        assert!(text.contains("fastgate run: green"), "{text}");
        let lines = text
            .lines()
            .filter(|line| line.starts_with("warning[FG4026]: "));
        let lines: Vec<_> = lines.collect();
        let [line] = lines[..] else {
            panic!("one line: {text}");
        };
        for part in [
            "did not answer in time under the `wrap`",
            "each run waits for it",
            "Start `cat` under this `wrap` by hand",
        ] {
            assert!(line.contains(part), "{part}: {line}");
        }
    }
}
