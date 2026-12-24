//! A run that `--filter` or `--case` keeps to some of a target's cases. It starts nothing when the
//! whole target, or a run of the same filter, was green over the same files. A pass of a filter
//! answers that filter alone, and a red case ends every pass over its files.

use super::whole::{Project, RUST, why};
use crate::common::interrupt::interrupt_when;
use crate::common::{assert_moved, assert_reused, code, commit, document, stderr, target};
use serde_json::Value;
use std::fs;
use std::process::{Command, Output};

/// The cases of the Rust fixture.
const CASES: [&str; 3] = ["alpha_one", "alpha_two", "beta"];
const ALPHA: [&str; 3] = ["t", "--filter", "alpha"];
const BETA: [&str; 3] = ["t", "--filter", "beta"];
const WHOLE: [&str; 1] = ["t"];

struct Cases(Project);

impl Cases {
    /// A library whose cases each note that they ran, and fail while `GIT/fail-<case>` is there.
    fn rust(config: &str) -> Self {
        let cases = Self(Project::rust(config));
        cases.library(&CASES, "");
        commit(cases.0.root(), "the cases");
        cases
    }

    fn library(&self, names: &[&str], more: &str) {
        let each = names
            .iter()
            .map(|name| format!("#[test]\nfn {name}() {{ note(\"{name}\"); }}\n"));
        let note = "#[cfg(test)]\nfn note(name: &str) {\n    use std::io::Write;\n    let git = \
                    std::path::Path::new(\"GIT\");\n    let mut log = std::fs::OpenOptions::new();\n    \
                    let log = log.create(true).append(true).open(git.join(\"cases\"));\n    \
                    log.unwrap().write_all(format!(\"{name}\\n\").as_bytes()).unwrap();\n    \
                    let mark = |kind: &str| git.join(format!(\"{kind}-{name}\")).exists();\n    \
                    while mark(\"hold\") {\n        \
                    std::thread::sleep(std::time::Duration::from_millis(20));\n    }\n    \
                    assert!(!mark(\"fail\"));\n}\n";
        let ignored = "#[test]\n#[ignore]\nfn alpha_later() { note(\"alpha_later\"); }\n";
        let text = format!("{note}{}{ignored}{more}", each.collect::<String>());
        self.0.write("src/lib.rs", &text);
    }

    fn command(&self) -> Command {
        let mut command = self.0.sample.kept_command();
        // Only a file that is there draws a check, and the key holds the variable's value.
        command.env("FG_TEST_DRAW_SAMPLES", self.0.git.join("draw"));
        command
    }

    /// The cases that ran since the last question.
    fn ran(&self) -> Vec<String> {
        let log = self.0.git.join("cases");
        let notes = fs::read_to_string(&log).unwrap_or_default();
        let _ = fs::remove_file(log);
        let mut names: Vec<_> = notes.lines().map(str::to_owned).collect();
        names.sort_unstable();
        names
    }

    /// The report of `fastgate run` with `words`, which ends with `exit` after the cases `fresh` ran.
    #[track_caller]
    fn ends(&self, words: &[&str], (exit, fresh): (i32, &[&str])) -> Value {
        let out = self.command().args(["run", "--json"]).args(words).output();
        let (report, ended) = document(&out.expect("the binary runs"));
        assert_eq!(self.ran(), fresh, "{words:?}: {report}");
        assert_eq!(ended, exit, "{words:?}: {report}");
        report
    }

    #[track_caller]
    fn run(&self, words: &[&str], fresh: &[&str]) -> Value {
        self.ends(words, (0, fresh))
    }

    /// The run starts nothing, and its pass is of `passed` cases.
    #[track_caller]
    fn reused(&self, words: &[&str], passed: usize) -> Value {
        let report = self.run(words, &[]);
        assert_reused(&report, &["t"]);
        let row = target(&report, "t");
        assert_eq!(row["reused"]["passed"], passed, "{words:?}: {report}");
        report
    }

    fn mark(&self, name: &str, there: bool) {
        let mark = self.0.git.join(name);
        match there {
            true => fs::write(mark, "").expect("a mark"),
            false => fs::remove_file(mark).expect("the mark"),
        }
    }
}

const COVERS: &str = "a verified pass of the whole target, which covers the chosen cases";
const SAME: &str = "a verified pass of the chosen cases alone, not of the whole target";

#[test]
fn a_pass_of_the_whole_target_answers_a_filter_that_names_one_of_its_cases() {
    let cases = Cases::rust(RUST);
    let whole = cases.run(&WHOLE, &CASES);
    let case = "reuse-fixture beta";
    let id = target(&whole, "t")["cases"]["selected"].as_u64();
    assert_eq!(id, Some(3), "{whole}");
    for (words, passed, skipped) in [
        (&ALPHA[..], 2, 1),
        (&BETA, 1, 0),
        (&["t", "--filter", "beta", "--filter", "alpha_two"], 2, 0),
        (&["t", "--case", case], 1, 0),
    ] {
        let report = cases.reused(words, passed);
        let row = target(&report, "t");
        assert_eq!(row["reused"]["origin"], whole["run_id"], "{report}");
        // The case that is ignored counts as it does in a run of the same cases.
        assert_eq!(row["cases"]["skipped"], skipped, "{report}");
        assert!(why(&report).contains(COVERS), "{report}");
    }
    // As in every run, a text that takes no case is an error, and one that takes one is spared.
    let none = cases.ends(&["t", "--filter", "nowhere"], (2, &[]));
    assert!(target(&none, "t")["reused"].is_null(), "{none}");
    let words = ["t", "--filter", "beta", "--filter", "nowhere"];
    let half = cases.ends(&words, (2, &[]));
    assert_reused(&half, &["t"]);
    let said = half["diagnostics"].to_string();
    assert!(said.contains("`nowhere` matches no case"), "{half}");
}

#[test]
fn a_green_filter_answers_itself_and_nothing_else() {
    let cases = Cases::rust(RUST);
    let both = ["t", "--filter", "alpha_one", "--filter", "beta"];
    let turned = ["t", "--filter", "beta", "--filter", "alpha_one"];
    let first = cases.run(&both, &["alpha_one", "beta"]);
    assert!(why(&first).contains("no matching verified pass of the chosen cases"));
    assert!(why(&first).ends_with("a verified pass of the chosen cases alone was stored"));
    for words in [both, turned] {
        let report = cases.reused(&words, 2);
        assert_eq!(target(&report, "t")["reused"]["origin"], first["run_id"]);
        assert!(why(&report).contains(SAME), "{report}");
    }
    // Less, more and the whole target are other questions, although each case of the first passed.
    cases.run(&BETA, &["beta"]);
    cases.run(&["t", "--case", "reuse-fixture beta"], &["beta"]);
    cases.run(&ALPHA, &["alpha_one", "alpha_two"]);
    let whole = cases.run(&WHOLE, &CASES);
    assert_eq!(target(&whole, "t")["cache"]["changed"], Value::Null);
    cases.reused(&WHOLE, 3);

    // A text that takes nothing here is an error each time, whether or not a pass answers.
    let cases = Cases::rust(RUST);
    let words = ["t", "--filter", "beta", "--filter", "nowhere"];
    cases.ends(&words, (2, &["beta"]));
    let again = cases.ends(&words, (2, &[]));
    assert_reused(&again, &["t"]);
}

#[test]
fn a_red_case_ends_the_passes_of_the_whole_target_and_of_every_filter() {
    let cases = Cases::rust(RUST);
    for red in [&ALPHA[..], &WHOLE] {
        // The filter keeps a pass of its own first, because nothing else answers it then.
        cases.0.write("data/input.txt", red[red.len() - 1]);
        cases.run(&BETA, &["beta"]);
        cases.run(&WHOLE, &CASES);
        cases.reused(&BETA, 1);
        cases.mark("fail-alpha_two", true);
        let fresh = [&["--no-cache", "--no-fail-fast"], red].concat();
        let ran = if red == WHOLE {
            &CASES[..]
        } else {
            &CASES[..2]
        };
        cases.ends(&fresh, (1, ran));
        // Red outside the filter takes nothing from what a later run of the filter proves.
        cases.run(&BETA, &["beta"]);
        cases.reused(&BETA, 1);
        cases.ends(&[&["--no-fail-fast"], red].concat(), (1, ran));
        cases.mark("fail-alpha_two", false);
        cases.run(&ALPHA, &["alpha_one", "alpha_two"]);
        cases.run(&WHOLE, &CASES);
        cases.reused(&BETA, 1);
        cases.0.write("data/input.txt", "one");
    }
}

/// Only a user's stop says nothing against the pass of the whole target, as without a filter.
#[test]
fn a_filtered_run_that_does_not_end_stores_nothing_and_ends_what_it_ended_before() {
    let cases = Cases::rust(&format!("{RUST}timeout = '20s'\nbudget = '1s'\n"));
    cases.run(&WHOLE, &CASES);
    cases.mark("hold-beta", true);
    let mut command = cases.command();
    command.args(["run", "--no-cache"]).args(BETA);
    let started = cases.0.git.join("cases");
    let out = interrupt_when(&mut command, || started.exists());
    assert_eq!(out.status.code(), Some(130), "{out:?}");
    cases.ran();
    cases.reused(&BETA, 1);

    // The case runs into its cap.
    let words = [&["--no-cache"], &BETA[..]].concat();
    let out = cases
        .command()
        .args(["run", "--json"])
        .args(&words)
        .output();
    let (report, exit) = document(&out.expect("the binary runs"));
    assert!([1, 3].contains(&exit), "{report}");
    cases.mark("hold-beta", false);
    cases.ran();
    cases.run(&BETA, &["beta"]);
    cases.reused(&BETA, 1);
    cases.run(&WHOLE, &CASES);
}

/// What the source alone does not give a case decides nothing about another run.
#[test]
fn a_whole_pass_does_not_answer_where_its_names_do_not_decide() {
    let cases = Cases::rust(&format!("{RUST}filter = 'alpha'\n"));
    cases.run(&WHOLE, &CASES[..2]);
    // The filter of the command line stands in the place of the target's own.
    let words = ["t", "--filter", "a"];
    cases.run(&words, &CASES);
    cases.reused(&words, 3);
}

#[test]
fn a_person_reads_that_nothing_ran_and_how_to_run_the_cases_again() {
    let cases = Cases::rust(RUST);
    cases.run(&BETA, &["beta"]);
    const SAID: &str = "reused from the last pass, nothing ran, `--no-cache` runs fresh";
    let report = cases.reused(&BETA, 1);
    assert_eq!(target(&report, "t")["reused"]["says"], SAID, "{report}");
    let out = cases.command().arg("run").args(BETA).output();
    let out: Output = out.expect("the binary runs");
    assert_eq!(code(&out), 0, "{out:?}");
    let said = format!("{}{}", crate::common::stdout(&out), stderr(&out));
    assert!(said.contains(SAID), "{said}");
    for _ in 0..2 {
        cases.run(&[&["--no-cache"], &BETA[..]].concat(), &["beta"]);
    }
}

#[test]
fn a_filter_runs_again_when_what_it_reads_is_no_longer_the_same() {
    let cases = Cases::rust(RUST);
    cases.run(&BETA, &["beta"]);
    cases.0.write("data/input.txt", "two");
    let edited = cases.run(&BETA, &["beta"]);
    assert_moved(&edited, "t", "files");
    cases.0.write("data/input.txt", "one");
    cases.reused(&BETA, 1);

    cases.run(&WHOLE, &CASES);
    cases.0.configure(&format!("{RUST}threads = 1\n"));
    let configured = cases.run(&BETA, &["beta"]);
    assert_moved(&configured, "t", "settings");
    // A tool that is another one is another key too.
    let mut command = cases.command();
    command
        .env("RUSTFLAGS", "--cfg other")
        .args(["run", "--json"]);
    let out = command.args(BETA).output().expect("the binary runs");
    let (other, exit) = document(&out);
    assert_eq!((exit, cases.ran()), (0, vec!["beta".to_owned()]), "{other}");
}

#[test]
fn a_renamed_or_a_new_case_is_not_answered_from_before() {
    let cases = Cases::rust(RUST);
    cases.run(&WHOLE, &CASES);
    cases.run(&BETA, &[]);
    cases.library(&["alpha_one", "alpha_two", "gamma"], "");
    cases.ends(&BETA, (2, &[]));
    cases.run(&["t", "--filter", "gamma"], &["gamma"]);
    cases.library(&["alpha_one", "alpha_two", "beta", "beta_new"], "");
    cases.mark("fail-beta_new", true);
    cases.ends(
        &[&["--no-fail-fast"], &BETA[..]].concat(),
        (1, &["beta", "beta_new"]),
    );
}

/// The one reuse in a hundred that a run checks: the same cases of the same filter, compared with
/// what the stored pass says of them.
#[test]
fn a_filtered_reuse_that_is_drawn_runs_and_is_compared() {
    let cases = Cases::rust(RUST);
    cases.run(&WHOLE, &CASES);
    cases.mark("draw", true);
    let report = cases.run(&ALPHA, &["alpha_one", "alpha_two"]);
    assert_eq!(
        target(&report, "t")["cache"]["state"],
        "sampled",
        "{report}"
    );
    let said = report["diagnostics"].to_string();
    assert!(!said.contains("FG6037"), "the pass held: {report}");
    cases.mark("fail-alpha_one", true);
    let words = [&["--no-fail-fast"], &ALPHA[..]].concat();
    let report = cases.ends(&words, (1, &["alpha_one", "alpha_two"]));
    let said = report["diagnostics"].to_string();
    assert!(said.contains("FG6037"), "the pass did not hold: {report}");
    cases.mark("fail-alpha_one", false);
    cases.mark("draw", false);
    cases.run(&WHOLE, &CASES);
}

/// A text that is given twice is one text, for a run that starts as for one that a pass answers.
#[test]
fn a_text_given_twice_ends_as_it_does_once() {
    let cases = Cases::rust(RUST);
    cases.0.configure(
        "[target.smoke]\nrunner = 'command'\njunit = true\ncommand = ['sh', 'report']\n\
         cache-inputs = 'declared'\nreads = ['report']\n",
    );
    let report = "echo '<testsuite><testcase name=\"adds\" time=\"0\"/></testsuite>'";
    let report = format!("{report} > \"$FASTGATE_JUNIT\"\n");
    cases.0.write("report", &report);
    commit(cases.0.root(), "a command");
    let ends = |words: &[&str]| {
        let words = [&["run", "--json", "smoke"], words].concat();
        let out = cases.command().args(&words).output();
        let (report, exit) = document(&out.expect("the binary runs"));
        (target(&report, "smoke")["reused"].is_null(), exit)
    };
    assert_eq!(ends(&[]), (true, 0));
    for words in [&["--filter", "smoke"][..], &["--filter", "smoke"].repeat(2)] {
        assert_eq!(ends(words), (false, 0), "{words:?}");
        let fresh = [words, &["--no-cache"]].concat();
        assert_eq!(ends(&fresh), (true, 0), "{words:?}");
    }
}

/// By these numbers a later look at the runs finds those that did the same work. A run of some cases
/// and one of all did, also when one was red and when a pass answered.
#[test]
fn every_run_over_the_same_files_tells_the_same_work_whatever_it_was_asked() {
    let cases = Cases::rust(RUST);
    cases.mark("fail-beta", true);
    let all = |words: &[&'static str]| [&["--no-fail-fast"], words].concat();
    let red = cases.ends(&all(&WHOLE), (1, &CASES));
    let red_beta = cases.ends(&all(&BETA), (1, &["beta"]));
    let alpha = cases.run(&ALPHA, &["alpha_one", "alpha_two"]);
    cases.mark("fail-beta", false);
    let whole = cases.run(&WHOLE, &CASES);
    let again = cases.reused(&WHOLE, 3);
    let some = cases.reused(&ALPHA, 2);
    let proof = |report: &Value| target(report, "t")["proof"].clone();
    let first = proof(&red);
    assert!(
        first["work"].is_string() && first["evidence"].is_string(),
        "{red}"
    );
    for (report, checked) in [
        (&red, "red"),
        (&red_beta, "red"),
        (&alpha, "stored"),
        (&whole, "stored"),
        (&again, "reused"),
        (&some, "reused"),
    ] {
        let now = proof(report);
        assert_eq!(now["checked"], checked, "{report}");
        assert_eq!(
            [&now["work"], &now["evidence"]],
            [&first["work"], &first["evidence"]]
        );
    }
    cases.0.write("data/input.txt", "two");
    let edited = proof(&cases.run(&WHOLE, &CASES));
    assert!(edited["work"].is_string() && edited["work"] != first["work"]);
}
