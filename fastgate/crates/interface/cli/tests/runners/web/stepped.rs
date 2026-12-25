//! Two targets share a step, and one of them starts a Bun that does not always say its version. That
//! costs its pass and nothing else: its tests run after the step, and so do those of the other.

use super::Project;
use super::managed::managed;
use crate::common::{code, commit, target, write};
use serde_json::Value;

/// Answers the question for its version as the next word of `answers` says, and with the last word
/// from then on.
const BY_TURNS: &str = r#"if test "$*" = --version; then
  echo >> "$dir/asks"; n=$(wc -l < "$dir/asks"); set -- $(cat "$dir/answers")
  test $n -le $# || n=$#
  shift $((n - 1))
  case $1 in
  fails) echo 'no such bun' >&2; exit 1 ;;
  hangs) echo 'waits for a lock' >&2; exec sleep 300 ;;
  esac
  set -- --version
fi"#;

/// `web` runs with Bun and `plain` without, and both need the step.
fn stepped() -> Project {
    let project = managed(BY_TURNS);
    let path = format!("{}:/usr/bin:/bin", project.bin.path().display());
    let config = format!(
        "[step.s]\ncommand = ['true']\n[target.web]\nneeds = ['s']\nenv = {{ PATH = '{path}' }}\n\
         runner = 'bun'\n[target.plain]\nneeds = ['s']\nrunner = 'command'\ncommand = ['true']\n"
    );
    let sample = &project.sample;
    std::fs::remove_dir_all(sample.dir.path().join(".fastgate")).expect("the other config goes");
    sample.write("fastgate.toml", &crate::common::bounded(&config));
    commit(sample.dir.path(), "a shared step");
    project
}

/// The report of a green run of both while Bun answers as `answers` says.
fn runs(project: &Project, answers: &str) -> Value {
    let bin = project.bin.path();
    write(bin, "answers", answers);
    write(bin, "asks", "");
    let env = [crate::common::LIGHT_JOBS, ("FG_TEST_ASK_LIMIT_MS", "2000")];
    let (doc, out) = (project.sample).json_env(&["run", "web", "plain"], &env);
    assert_eq!(code(&out), 0, "{answers}: {doc:#}");
    for name in ["web", "plain"] {
        assert_eq!(target(&doc, name)["status"], "passed", "{answers}: {doc:#}");
    }
    doc
}

/// What it said before the step says nothing of the time after it.
#[test]
fn a_bun_that_answers_once_the_step_ran_keeps_its_pass() {
    for answers in ["fails fails answers", "hangs answers"] {
        let project = stepped();
        let doc = runs(&project, answers);
        assert!(!doc.to_string().contains("FG4026"), "{answers}: {doc:#}");
        let doc = runs(&project, "answers");
        assert!(!target(&doc, "web")["reused"].is_null(), "{doc:#}");
    }
}

/// It is asked before the step, after it, and by the worker that starts the tests. A start that may
/// install it comes after the first question that fails.
#[test]
fn a_bun_without_an_answer_costs_its_target_the_pass_and_not_the_start() {
    for answers in [
        "fails",
        "hangs",
        "answers fails",
        "answers fails fails answers",
        "answers answers fails",
    ] {
        let project = stepped();
        let doc = runs(&project, answers);
        let all = doc["diagnostics"].as_array().expect("diagnostics");
        let told: Vec<_> = all.iter().filter(|d| d["code"] == "FG4026").collect();
        assert_eq!(told.len(), 1, "{answers}: {doc:#}");
        let why = target(&doc, "web")["cache"]["why"].to_string();
        assert!(why.contains("`bun --version` did not "), "{answers}: {why}");
        // It stored no pass, and the other keeps its own.
        let doc = runs(&project, "answers");
        assert!(target(&doc, "web")["reused"].is_null(), "{doc:#}");
        assert!(!target(&doc, "plain")["reused"].is_null(), "{doc:#}");
    }
}
