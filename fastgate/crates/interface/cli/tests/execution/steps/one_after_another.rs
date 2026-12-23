//! A step runs once for the targets that need it. When they run one after another, somebody can
//! edit what it read before the last of them starts. A pass then says what the step saw, or there
//! is none, and the run says so.
use super::*;
use std::time::{Duration, Instant};

/// The step `build` copies `seed` into its output, which `a` and then `b` check. A step with
/// `outputs` keeps the targets that need it one after another. Each script holds once while
/// `.git/hold-<name>` is there, after it told so with `.git/at-<name>`. With `part` the step stands
/// above `b`, which is then a part of `whole`.
fn builds(ignored: bool, part: bool) -> Sample {
    let s = Sample::new();
    let mut text = String::from(
        "[boundary.fixture]\npaths=['**']\n[step.build]\ncommand=['sh','build']\ninputs=['seed']\noutputs=['made/out']\n",
    );
    for (name, needs) in [
        ("a", "needs=['build']"),
        (
            "b",
            if part {
                "selection='opt-in'"
            } else {
                "needs=['build']"
            },
        ),
    ] {
        text.push_str(&format!(
            "[target.{name}]\nboundary='fixture'\nrunner='command'\ncommand=['sh','check','{name}']\n{needs}\n"
        ));
    }
    if part {
        text.push_str("[target.whole]\nrunner='parts'\nparts=['b']\nneeds=['build']\n");
    }
    common::write_project(s.dir.path().join("fastgate.toml"), text).unwrap();
    let hold = "hold() { if test -e .git/hold-$1; then : > .git/at-$1; \
                while test -e .git/hold-$1; do sleep 0.05; done; fi; }\n";
    s.write(
        "build",
        &format!("set -e\n{hold}mkdir -p made\ncp seed made/out\nhold build\n"),
    );
    s.write(
        "check",
        &format!("set -e\n{hold}test \"$(cat made/out)\" = good\nhold $1\n"),
    );
    let rules = if ignored {
        "/made/\n/seed\n"
    } else {
        "/made/\n"
    };
    s.write(".gitignore", rules);
    s.write("seed", "good");
    common::commit(s.dir.path(), "two targets behind one build");
    s
}

/// One run in which `seed` gets each of `texts` while the script `during` holds.
fn edited(s: &Sample, during: &str, texts: &[&str]) -> Value {
    edited_at(s, during, ("seed", texts))
}

fn edited_at(s: &Sample, during: &str, (path, texts): (&str, &[&str])) -> Value {
    let (hold, at) = (
        s.dir.path().join(format!(".git/hold-{during}")),
        s.dir.path().join(format!(".git/at-{during}")),
    );
    std::fs::write(&hold, "").unwrap();
    let mut child = s
        .command()
        .env(common::FIXED_QUEUE.0, common::FIXED_QUEUE.1)
        .args(["run", "--json", "--cache", "--no-fail-fast"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let until = Instant::now() + Duration::from_secs(60);
    while !at.exists() {
        if child.try_wait().unwrap().is_some() {
            panic!("ended before the hold: {:?}", child.wait_with_output());
        }
        assert!(Instant::now() < until, "`{during}` never held");
        std::thread::sleep(Duration::from_millis(10));
    }
    for text in texts {
        s.write(path, text);
    }
    std::fs::remove_file(hold).unwrap();
    common::assert_json_exit(&child.wait_with_output().unwrap(), 0)
}

fn again(s: &Sample, exit: i32) -> Value {
    let (doc, out) = s.json_env(
        &["run", "--cache", "--no-fail-fast"],
        &[common::FIXED_QUEUE],
    );
    assert_eq!(code(&out), exit, "{doc}");
    doc
}

#[test]
fn a_target_behind_a_step_that_ran_earlier_stores_no_pass_over_a_later_edit() {
    for (ignored, part, during) in [
        (false, false, "build"),
        (false, false, "a"),
        (true, false, "a"),
        (false, true, "a"),
    ] {
        let s = builds(ignored, part);
        let first = edited(&s, during, &["bad"]);
        assert_eq!(names(&first, "steps"), ["build"], "{first}");
        let told = stale(&first);
        assert!(told.len() == 1 && told[0].contains("`seed`"), "{first}");
        let next = again(&s, 1);
        let case = format!("ignored {ignored}, part {part}, during {during}: {next}");
        assert_eq!(next["cases"]["failed"], 2, "{case}");
    }
}

/// The step may have read what was there between the edit and its undo. After the step only what
/// the files hold when the target starts counts.
#[test]
fn an_edit_that_was_undone_costs_a_waiting_target_its_pass_only_while_the_step_ran() {
    for (during, kept) in [("build", false), ("a", true)] {
        let s = builds(false, false);
        let first = edited(&s, during, &["bad", "good"]);
        assert!(stale(&first).is_empty(), "{first}");
        let next = again(&s, 0);
        let reused = !common::target(&next, "b")["reused"].is_null();
        assert_eq!(reused, kept, "during {during}: {next}");
    }
}

/// Without an edit the waiting target keeps the pass of the run that ran the step.
#[test]
fn a_target_behind_a_step_that_ran_earlier_keeps_its_pass() {
    let s = builds(false, false);
    for run in 0..3 {
        let (doc, out) = s.json_env(&["run", "--cache"], &[common::FIXED_QUEUE]);
        assert_eq!(code(&out), 0, "{doc}");
        let reused = |name: &str| !common::target(&doc, name)["reused"].is_null();
        assert_eq!(reused("b"), run > 0, "run {run}: {doc}");
        assert!(run < 2 || reused("a"), "run {run}: {doc}");
    }
}

/// The warnings of `doc` that say its results may not fit the files.
fn stale(doc: &Value) -> Vec<&str> {
    let all = doc["diagnostics"].as_array().unwrap().iter();
    all.filter(|d| d["code"] == "FG6046")
        .map(|d| d["cause"].as_str().unwrap())
        .collect()
}

/// `b` counts the ignored `seed` by its own `reads`, and the step names no `inputs`. The key of `b`
/// then holds `seed` twice, as the step left it and as `b` found it, so no later run matches it.
#[test]
fn an_edit_to_an_ignored_file_that_no_step_names_is_no_pass_for_a_later_run() {
    let s = builds(true, false);
    configure(
        &s,
        &[
            ("inputs=['seed']\n", ""),
            ("needs=['build']\n", "needs=['build']\nreads=['seed']\n"),
        ],
    );
    edited(&s, "a", &["bad"]);
    let next = again(&s, 1);
    assert_eq!(next["cases"]["failed"], 2, "{next}");
}

/// A step that says what it reads is asked for that also when another one does not say it.
#[test]
fn an_input_of_one_step_counts_beside_a_step_that_names_none() {
    let s = builds(true, false);
    configure(
        &s,
        &[
            (
                "[step.build]",
                "[step.other]\ncommand=['true']\n[step.build]",
            ),
            ("needs=['build']", "needs=['build','other']"),
        ],
    );
    let first = edited(&s, "build", &["bad"]);
    let next = again(&s, 1);
    assert_eq!(next["cases"]["failed"], 2, "{next}");
    assert_eq!(stale(&first).len(), 1, "{first}");
}

/// Only a step writes what its `outputs` names, but not while a target runs. The target may then
/// have read what another program put there for a while. An output that Git ignores counts nowhere.
#[test]
fn an_output_of_a_step_that_changes_and_changes_back_during_a_target_costs_its_pass() {
    for during in ["a", "b"] {
        for texts in [&["bad", "good"][..], &[]] {
            let s = builds(false, false);
            s.write(".gitignore", "");
            s.write("made/out", "good");
            common::commit(s.dir.path(), "the output");
            let doc = edited_at(&s, during, ("made/out", texts));
            assert_eq!(names(&doc, "steps"), ["build"], "{doc}");
            let next = again(&s, 0);
            let reused = !common::target(&next, during)["reused"].is_null();
            assert_eq!(reused, texts.is_empty(), "during {during}: {doc}\n{next}");
        }
    }
}

/// No target ever runs between two steps of another one, because targets that run one after
/// another in one process must need the same steps. The looks at what a step left rest on that.
#[test]
fn targets_that_need_different_steps_never_run_one_after_another() {
    let s = builds(false, false);
    let second = "command=['sh','check','b']\nneeds=['build']";
    configure(
        &s,
        &[
            (
                "[step.build]",
                "[step.other]\ncommand=['true']\n[step.build]",
            ),
            (second, &second.replace("['build']", "['build','other']")),
        ],
    );
    let doc = again(&s, 3);
    let cause = doc["diagnostics"][0]["cause"].as_str().unwrap();
    assert!(cause.contains("`b` needs [build, other]"), "{doc}");
    assert!(!s.dir.path().join("made").exists(), "no step ran: {doc}");
}
