//! A step runs once for the targets that need it. When they run one after another, somebody can
//! edit what it read before the last of them starts. A pass then says what the step saw, or there
//! is none.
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
        s.write("seed", text);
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
        edited(&s, during, &["bad", "good"]);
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
