//! What a message says about a counted file that changed during a run, when the target needs a step:
//! the `outputs` of the step settle a file that was written before the target started, and the
//! `rewrites` of the target one that was written after.

use super::whole::{NOTE, Project, why};
use crate::common::commit;
use serde_json::Value;

/// The rule that settles a file that a step writes, and the one for a file that the target writes.
const STEP: &str = "If the recipe `make` writes it, name it in the `writes` of that recipe";
const TARGET: &str = "[target.t]\nrewrites = [\"gen/made\"]";

/// The times of the writes lie well apart from the start of the target, because the clock of a file
/// is some milliseconds coarse and a doubtful time is told as one.
///
/// A target that counts `gen`, which Git ignores. Its step runs `step`, says that it reads one file
/// and `says`, and the test runs `test`.
fn project(step: &str, says: &str, test: &str) -> Project {
    let project = Project::command(&format!(
        "include = ['gen/**']\n[target.t]\nrunner = 'command'\ncommand = ['sh', 'note']\n\
         needs = ['make']\n\
         [step.make]\ncommand = ['sh', '-c', '{step}']\ninputs = ['data/input.txt']\n{says}"
    ));
    project.write(".gitignore", "/target\n/gen/\n");
    project.write("gen/made", "one");
    project.write("gen/other", "one");
    project.write("note", &format!("{NOTE}{test}\n"));
    commit(project.root(), "a step before the test");
    project
}

/// All that the run says about the files: why it kept no pass, and its warnings.
fn told(report: &Value) -> String {
    let warnings = report["diagnostics"].as_array().into_iter().flatten();
    let causes = warnings.filter(|warning| warning["code"] == "FG6038");
    let causes = causes.filter_map(|warning| warning["cause"].as_str());
    std::iter::once(why(report))
        .chain(causes)
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a_file_that_a_step_writes_is_told_as_the_steps_and_its_line_keeps_the_pass() {
    let again = "cat data/input.txt > gen/made; sleep 0.1";
    let anew = "date +%N%s > gen/made; sleep 0.1";
    for step in [again, anew] {
        let project = project(step, "", "cat gen/made");
        project.fresh("the first run finds what the step did not write");
        let report = project.fresh("the step writes the file on each run");
        let text = told(&report);
        assert!(!why(&report).contains("was stored"), "{step}: {report}");
        assert!(text.contains(STEP), "{step}: {text}");
        assert!(text.contains("`t` did not write it"), "{step}: {text}");
        assert!(!text.contains("rewrites"), "{step}: {text}");
    }
    let project = project(again, "outputs = ['gen/made']\n", "cat gen/made");
    project.fresh_once("the line that the message names");
}

#[test]
fn a_file_that_the_target_writes_after_its_step_is_told_as_its_own() {
    let test = "sleep 0.1; printf one > gen/made";
    let project = project("true", "", test);
    let text = told(&project.fresh("the test writes the file"));
    assert!(text.contains(TARGET), "{text}");
    assert!(!text.contains("outputs"), "{text}");
}

/// The step writes one file and the test the other, so the message names both ways.
#[test]
fn files_of_a_step_and_of_the_target_are_told_with_both_ways() {
    let project = project(
        "printf one > gen/other; sleep 0.1",
        "",
        "sleep 0.1; printf one > gen/made",
    );
    let text = told(&project.fresh("both write a file again"));
    let both = "[target.t]\nrewrites = [\"gen/made\", \"gen/other\"]";
    assert!(text.contains(both), "{text}");
    assert!(
        text.contains(
            "If the recipe `make` writes them, name them in the `writes` of that recipe instead"
        ),
        "{text}"
    );
}
