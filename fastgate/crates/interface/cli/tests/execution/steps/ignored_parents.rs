//! The tracked file that keeps a scratch directory in Git must stay
//! protected without treating every temporary sibling as an input.
use super::*;

const RULES: &str = "logs\n!/logs/\n/logs/*\n!/logs/.gitignore\n/data/\n/.worktrees/\n";

fn project(rules: &str, command: &str, reads: &str) -> Sample {
    let s = Sample::new();
    s.write(".gitignore", ".git-fixture-home/\n");
    let mut text = String::from("[step.stage]\ncommand=['sh','prepare']\n");
    for name in ["a", "b"] {
        text.push_str(&format!(
            "[target.{name}]\nrunner='command'\ncommand=['sh','check']\nneeds=['stage']\nreads=[{reads}]\n"
        ));
    }
    common::write_project(s.dir.path().join("fastgate.toml"), text).unwrap();
    for folder in ["logs", "data", ".worktrees"] {
        s.write(
            &format!("{folder}/.gitignore"),
            "*\n!.gitignore\n!.gitkeep\n",
        );
    }
    s.write("data/.gitkeep", "");
    s.write(".fastignore", rules);
    // A computed command widens both consumers to the entire checkout.
    s.write(
        "prepare",
        &format!("set -e\ntool=true\n\"$tool\"\n{command}\n"),
    );
    s.write("check", "echo ran >> .git/runs\n");
    common::commit(s.dir.path(), "shared build with ignored scratch");
    s
}

fn run(s: &Sample, exit: i32) -> Value {
    let (doc, out) = s.json_env(
        &["run", "--cache", "--no-fail-fast"],
        &[common::FIXED_QUEUE],
    );
    assert_eq!(code(&out), exit, "{}", doc["diagnostics"]);
    doc
}

fn stores(script: &str) {
    let s = project(RULES, script, "");
    let first = run(&s, 0);
    assert_eq!(names(&first, "steps"), ["stage"]);
    assert!(
        first["diagnostics"].to_string().contains("FG4024"),
        "{first}"
    );
    let warm = run(&s, 0);
    assert!(names(&warm, "steps").is_empty(), "{warm}");
    for name in ["a", "b"] {
        assert!(!common::target(&warm, name)["reused"].is_null(), "{warm}");
    }
}

#[test]
fn a_temporary_child_of_a_reopened_scratch_folder_is_not_an_input() {
    stores("mkdir logs/temporary; rmdir logs/temporary");
}

#[test]
fn a_file_written_beside_an_excluded_tracked_file_is_not_an_input() {
    stores("echo generated > data/new");
}

#[test]
fn a_new_ignored_worktree_is_not_an_input() {
    stores("test -d .worktrees/other || git worktree add -q --detach .worktrees/other HEAD");
}

#[test]
fn an_explicit_read_under_a_closed_folder_still_guards_temporary_inputs() {
    let s = project(
        RULES,
        "echo bad > data/in; cat data/in; rm data/in",
        "'data/*.in'",
    );
    let doc = run(&s, 3);
    assert_eq!(names(&doc, "steps"), ["stage", "stage"]);
    assert!(doc["diagnostics"].to_string().contains("FG6025"));
}

#[test]
fn a_missing_exception_keeps_the_scratch_parent_watched() {
    let s = project(
        &format!("{RULES}!/logs/input\n"),
        "echo bad > logs/input; cat logs/input; rm logs/input",
        "",
    );
    let doc = run(&s, 3);
    assert_eq!(names(&doc, "steps"), ["stage", "stage"]);
    assert!(doc["diagnostics"].to_string().contains("FG6025"));
}

#[test]
fn an_edit_to_the_tracked_exception_is_still_an_input() {
    let s = project(RULES, "echo '# still ignored' >> logs/.gitignore", "");
    let doc = run(&s, 3);
    assert_eq!(names(&doc, "steps"), ["stage", "stage"]);
    assert!(doc["diagnostics"].to_string().contains("logs/.gitignore"));
}

#[test]
fn git_ignore_alone_is_not_a_promise_that_tests_ignore_the_data() {
    let s = project(
        "",
        "echo bad > data/input; cat data/input; rm data/input",
        "",
    );
    let doc = run(&s, 3);
    assert_eq!(names(&doc, "steps"), ["stage", "stage"]);
    assert!(doc["diagnostics"].to_string().contains("FG6025"));
}
