//! A `wrap` that never answers fastgate's question.

use super::*;
use crate::common::interrupt::interrupt_when;

/// The manager answers no question, and starts every command of a target.
const HANGS: &str = "test \"$1\" = sh || sleep 300";

/// The question under a `wrap` that hangs ends with the run, together with all that it started.
#[test]
fn a_stop_ends_all_that_a_wrap_started_for_its_question() {
    let hangs = "test \"$1\" = sh || { sleep 300 & echo $! > \"$dir/pid\"; wait; }";
    let manager = Manager::new(hangs);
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
        command.env("FG_TEST_WRAP_LIMIT_MS", "1500");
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
        command.env("FG_TEST_WRAP_LIMIT_MS", "1500");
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
