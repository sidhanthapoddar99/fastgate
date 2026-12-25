//! Real end-to-end tests of recipe naming and unopened-change proof.

use super::super::whole::Project;
use crate::common::{commit, document, target};
use serde_json::Value;

const APP: &str = "\
paths: [read_a.sh, list_top.sh]
custom:
  uses_a: { type: test, run: [sh, read_a.sh], reads: [], recipes: [stage] }
  lists_top: { type: test, run: [sh, list_top.sh], reads: [], recipes: [stage] }
";

const STAGE: &str = "\
run:
  - [sh, stage.sh]
reads: ['src/**']
writes: ['copy/**']
";

const STAGE_SH: &str = "\
rm -rf copy
mkdir -p copy/a copy/b
cp src/a/keep.txt copy/a/keep.txt
cp src/b/* copy/b/
";

fn fixture() -> Project {
    let config = [("boundaries/app.yaml", APP), ("recipes/stage.yaml", STAGE)];
    let project = Project::custom_with(&config);
    project.write(".gitignore", "/target\n/copy\n");
    project.write("src/a/keep.txt", "keep\n");
    project.write("src/b/other.txt", "v1\n");
    project.write("stage.sh", STAGE_SH);
    project.write("read_a.sh", "grep -q keep copy/a/keep.txt\n");
    project.write("list_top.sh", "ls copy >/dev/null\ngrep -q keep copy/a/keep.txt\n");
    commit(project.root(), "stage recipe");
    project
}

fn run_json(project: &Project, names: &[&str]) -> Value {
    let mut cmd = project.sample.kept_command();
    let out = cmd
        .args(["run", "--no-fail-fast", "--json"])
        .args(names)
        .output()
        .expect("run fastgate");
    let (doc, exit) = document(&out);
    assert_eq!(exit, 0, "{doc:#}");
    doc
}

#[test]
fn recipe_change_names_recipe_proves_unopened_handles_listed_top_and_added_file() {
    let project = fixture();
    let names = ["app.uses_a", "app.lists_top"];

    // 1. Cold run populates passes.
    let first = run_json(&project, &names);
    assert!(target(&first, "app.uses_a")["cache"]["rerun_cause"].is_null());

    // 2. Edit an unused file in place: run each target on its own so parallel inotify watches do
    //    not see the sibling target's `ls copy`.
    project.write("src/b/other.txt", "v2\n");
    let second_a = run_json(&project, &["app.uses_a"]);
    let second_top = run_json(&project, &["app.lists_top"]);

    let uses_a = &target(&second_a, "app.uses_a")["cache"];
    assert_eq!(
        uses_a["changed"],
        serde_json::json!(["recipe stage"]),
        "{uses_a:#}"
    );
    let cause_a = &uses_a["rerun_cause"]["recipes"][0];
    assert_eq!(cause_a["recipe"], "stage", "{cause_a:#}");
    assert_eq!(cause_a["changed"], serde_json::json!(["copy/b/other.txt"]));
    assert_eq!(cause_a["opened_dirs"], serde_json::json!(["copy/a"]));
    assert_eq!(cause_a["unopened_proven"], true, "{cause_a:#}");
    assert_eq!(
        cause_a["top_folder_listed"].as_bool().unwrap_or(false),
        false,
        "{cause_a:#}"
    );

    // `lists_top` listed `copy` itself: proof still holds, but `top_folder_listed` is true.
    let lists_top = &target(&second_top, "app.lists_top")["cache"];
    assert_eq!(lists_top["changed"], serde_json::json!(["recipe stage"]));
    let cause_top = &lists_top["rerun_cause"]["recipes"][0];
    assert_eq!(cause_top["unopened_proven"], true, "{cause_top:#}");
    assert_eq!(cause_top["top_folder_listed"], true, "{cause_top:#}");

    // `fastgate why` names `recipe stage`, never `toolchain`.
    let why_out = project
        .sample
        .kept_command()
        .args(["why", "app.uses_a"])
        .output()
        .expect("why");
    let why_text = String::from_utf8_lossy(&why_out.stdout);
    assert!(why_text.contains("recipe stage"), "{why_text}");
    assert!(!why_text.contains("toolchain"), "{why_text}");

    // 3. Unchanged run reuses passes and writes no rerun_cause.
    let third = run_json(&project, &names);
    assert!(!target(&third, "app.uses_a")["reused"].is_null());
    assert!(target(&third, "app.uses_a")["cache"]["rerun_cause"].is_null());

    // 4. Adding a new file to the copy must not prove unopened.
    project.write("src/b/new.txt", "added\n");
    let fourth = run_json(&project, &["app.uses_a"]);
    let cause_added = &target(&fourth, "app.uses_a")["cache"]["rerun_cause"]["recipes"][0];
    assert_eq!(cause_added["added_or_removed"], 1, "{cause_added:#}");
    assert_eq!(
        cause_added["unopened_proven"].as_bool().unwrap_or(false),
        false,
        "{cause_added:#}"
    );
}
