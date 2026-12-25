//! What a recipe reads selects the checks that wait for it, in changed plans and runs, also where
//! `.fastignore` leaves it out.

use crate::common::{Sample, code, commit};
use std::fs;
use std::os::unix::fs::symlink;

fn names(doc: &serde_json::Value) -> Vec<&str> {
    let targets = doc["targets"].as_array().expect("run plan").iter();
    let names = targets.map(|target| target["name"].as_str().expect("target name"));
    names.collect()
}

/// A check for each `(name, reads, run)`, behind a recipe of the same name with these `reads`. No
/// boundary holds a file that a test edits.
fn sample(checks: &[(&str, &str, &str)]) -> Sample {
    let sample = Sample::new();
    let mut custom = String::from("paths: [src/**]\ncustom:\n");
    for (name, reads, run) in checks {
        custom.push_str(&format!(
            "  {name}: {{ type: test, run: {run}, reads: [], recipes: [{name}] }}\n"
        ));
        let recipe = format!("run: ['true']\nreads: {reads}\n");
        sample.write(&format!(".fastgate/recipes/{name}.yaml"), &recipe);
    }
    sample.write(".fastgate/boundaries/all.yaml", &custom);
    sample
}

#[track_caller]
fn selected(sample: &Sample, want: &[&str]) {
    let (doc, output) = sample.json(&["plan", "--changed", "HEAD"]);
    assert_eq!(code(&output), 0, "{doc}");
    assert_eq!(names(&doc), want, "{doc}");
}

#[test]
fn a_changed_link_on_the_way_to_an_input_selects_its_check() {
    let s = sample(&[(
        "consumer",
        "[input.link]",
        "[sh, -c, 'cat input.link > proof']",
    )]);
    let root = s.dir.path();
    s.write("old.txt", "old");
    s.write("new.txt", "new");
    s.write(".fastignore", "/alias.link\n");
    symlink("alias.link", root.join("input.link")).unwrap();
    let alias = root.join("alias.link");
    symlink("old.txt", &alias).unwrap();
    commit(root, "tracked input link chain");
    selected(&s, &[]);

    fs::remove_file(&alias).unwrap();
    symlink("new.txt", alias).unwrap();
    selected(&s, &["all.consumer"]);
    let (run, output) = s.json(&["run", "--changed", "HEAD"]);
    assert_eq!(code(&output), 0, "{run}");
    assert_eq!(fs::read_to_string(root.join("proof")).unwrap(), "new");
}

/// One recipe reads the folder `data`, and one its JSON files.
fn tree() -> Sample {
    let sample = sample(&[
        ("folder", "[data/**]", "['true']"),
        ("pattern", "['data/**/*.json']", "['true']"),
    ]);
    sample.write(".fastignore", "/data/\n/notes.md\n");
    sample.write(".gitignore", ".git-fixture-home/\n/data/local/\n");
    sample.write("notes.md", "before");
    sample.write("data/nested/input.json", "before");
    sample.write("data/nested/info.txt", "before");
    commit(sample.dir.path(), "a folder and a glob");
    sample
}

const BOTH: &[&str] = &["all.folder", "all.pattern"];

#[test]
fn the_inputs_of_a_recipe_count_even_when_the_project_leaves_them_out() {
    let sample = tree();
    sample.write("notes.md", "after");
    selected(&sample, &[]);
    sample.write("data/nested/info.txt", "after");
    selected(&sample, &["all.folder"]);
    sample.write("data/nested/input.json", "after");
    selected(&sample, BOTH);
}

#[test]
fn a_removed_and_a_new_input_of_a_recipe_count() {
    let sample = tree();
    fs::remove_file(sample.dir.path().join("data/nested/input.json")).unwrap();
    selected(&sample, BOTH);
    sample.write("data/nested/input.json", "before");
    selected(&sample, &[]);
    sample.write("data/new.json", "new");
    selected(&sample, BOTH);
}

/// Git never listed the file, so nobody could tell a new one from an old one.
#[test]
fn a_glob_of_a_recipe_leaves_out_what_git_ignores() {
    let sample = tree();
    sample.write("data/local/new.json", "invisible to Git");
    selected(&sample, &[]);
}
