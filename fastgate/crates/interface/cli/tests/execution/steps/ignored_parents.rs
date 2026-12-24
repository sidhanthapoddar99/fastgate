//! The tracked file that keeps a scratch directory in Git must stay
//! protected without treating every temporary sibling as an input.
use super::*;

const RULES: &str = "logs\n!/logs/\n/logs/*\n!/logs/.gitignore\n/data/\n/.worktrees/\n";

fn project(command: &str) -> Sample {
    let s = Sample::new();
    s.write(".gitignore", ".git-fixture-home/\n");
    let mut text = String::from("[step.stage]\ncommand=['sh','prepare']\n");
    for name in ["a", "b"] {
        text.push_str(&format!(
            "[target.{name}]\nrunner='command'\ncommand=['sh','check']\nneeds=['stage']\n"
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
    s.write(".fastignore", RULES);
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
    let s = project(script);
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

/// The step moves an input in both attempts, so the targets run and store no pass. Gives why.
fn no_pass(s: &Sample) -> String {
    let doc = run(s, 0);
    assert_eq!(names(&doc, "steps"), ["stage", "stage"]);
    let again = run(s, 0);
    assert_eq!(names(&again, "steps"), ["stage", "stage"], "a stored pass");
    let why = |name: &str| common::target(&doc, name)["cache"]["why"].to_string();
    assert!(why("b").contains("no pass can say"), "{}", why("b"));
    why("a")
}

#[test]
fn a_temporary_child_of_a_reopened_scratch_folder_is_not_an_input() {
    stores("mkdir logs/temporary; rmdir logs/temporary");
}

#[test]
fn an_edit_to_the_tracked_exception_is_still_an_input() {
    let s = project("echo '# still ignored' >> logs/.gitignore");
    assert!(no_pass(&s).contains("`logs/.gitignore` changed"));
}
