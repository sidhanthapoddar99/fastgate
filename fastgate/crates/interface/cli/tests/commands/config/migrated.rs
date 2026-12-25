//! `fastgate config migrate`, from an old project to a new one, in the steps that a person takes.

use super::{Project, stderr};
use crate::common::{commit, write};
use serde_json::{Value, json};
use std::path::Path;
use std::process::Output;

const MAIN: &str = "# keep me\n[general]\nmin-version = \"0.8.0\"\n\n[test]\nbudget = \"15s\"\n";
const AREA: &str = "paths = [\"area/**\"]\n\n[target.files]\nrunner = \"command\"\n\
    command = [\"sh\", \"area/check.sh\"]\nenv = { API_TOKEN = \"not-for-a-log\" }\n";
/// As a released fastgate: only the migration reads the old form.
const RELEASED: (&str, &str) = ("FG_TEST_OLD_FORM", "refuse");
const NEW: &str = ".fastgate/boundaries/area.yaml";

/// A project in the form of fastgate 0.8, committed.
fn old_project() -> Project {
    let project = Project::new(&[]);
    let root = project.dir.path();
    write(root, "fastgate.toml", MAIN);
    write(root, ".fastgate/boundaries/area.toml", AREA);
    write(root, "area/check.sh", "exit 0\n");
    commit(root, "the old form");
    project
}

fn run(project: &Project, args: &[&str]) -> Output {
    project.run(args, &[RELEASED])
}

fn migrate(project: &Project, flags: &[&str]) -> (Value, Option<i32>) {
    let args = [&["config", "migrate", "--json"], flags].concat();
    let (doc, out) = project.json(&args, &[RELEASED]);
    (doc, out.status.code())
}

fn text(root: &Path, file: &str) -> String {
    std::fs::read_to_string(root.join(file)).unwrap_or_default()
}

#[test]
fn a_project_moves_in_steps_and_each_step_can_be_done_again() {
    let project = old_project();
    let root = project.dir.path();
    let refused = run(&project, &["check"]);
    assert_eq!(refused.status.code(), Some(2), "{}", stderr(&refused));
    assert!(stderr(&refused).contains("fastgate config migrate"), "{}", stderr(&refused));

    let (shown, code) = migrate(&project, &[]);
    assert_eq!((code, &shown["written"]), (Some(0), &json!(false)), "{shown}");
    assert!(!root.join(NEW).exists());
    assert_eq!(shown["checks"][0]["old"], "files", "{shown}");
    assert_eq!(shown["checks"][0]["new"], json!(["area.files"]), "{shown}");
    assert_eq!(shown["checks"][0]["outcome"], "same", "{shown}");
    assert_eq!(migrate(&project, &["--check"]).1, Some(1));

    let (wrote, code) = migrate(&project, &["--write"]);
    assert_eq!((code, &wrote["written"]), (Some(0), &json!(true)), "{wrote}");
    let main = text(root, ".fastgate/fastgate.yaml");
    assert!(main.starts_with("# keep me\n") && main.contains("case-limit: 15s"), "{main}");
    assert_eq!(text(root, "fastgate.toml"), MAIN, "the old files stay");
    let ran = run(&project, &["run", "area.files"]);
    assert_eq!(ran.status.code(), Some(0), "{}", stderr(&ran));

    let (again, code) = migrate(&project, &["--write"]);
    let states = again["files"].as_array().expect("files").iter();
    let states: Vec<_> = states.map(|file| file["state"].as_str().expect("state")).collect();
    assert_eq!((code, states), (Some(0), vec!["there", "there"]), "{again}");

    let (gone, code) = migrate(&project, &["--remove-old"]);
    let old = json!([".fastgate/boundaries/area.toml", "fastgate.toml"]);
    assert_eq!((code, &gone["removed"]), (Some(0), &old), "{gone}");
    assert_eq!(migrate(&project, &["--check"]).1, Some(0));
    let (nothing, code) = migrate(&project, &[]);
    assert_eq!((code, &nothing["files"]), (Some(0), &json!([])), "{nothing}");
    let ran = run(&project, &["run", "area.files"]);
    assert_eq!(ran.status.code(), Some(0), "{}", stderr(&ran));
}

#[test]
fn no_file_of_a_person_is_written_over_or_deleted_for_good() {
    let project = old_project();
    let root = project.dir.path();
    let early = run(&project, &["config", "migrate", "--remove-old"]);
    assert_eq!(early.status.code(), Some(2), "{}", stderr(&early));
    assert!(stderr(&early).contains("do not load yet"), "{}", stderr(&early));

    write(root, NEW, "paths: [mine/**]\n");
    let (doc, code) = migrate(&project, &["--write"]);
    assert_eq!(code, Some(2), "{doc}");
    assert_eq!(text(root, NEW), "paths: [mine/**]\n");
    assert!(!root.join(".fastgate/fastgate.yaml").exists(), "nothing else is written either");
    std::fs::remove_file(root.join(NEW)).expect("delete");

    assert_eq!(migrate(&project, &["--write"]).1, Some(0));
    write(root, "fastgate.toml", &format!("{MAIN}fail-fast = false\n"));
    let out = run(&project, &["config", "migrate", "--remove-old"]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(stderr(&out).contains("fastgate.toml is not committed"), "{}", stderr(&out));
    assert!(root.join(".fastgate/boundaries/area.toml").exists(), "none is deleted");
}

#[test]
fn a_secret_is_masked_on_the_screen_and_whole_in_the_file() {
    let project = old_project();
    let shown = run(&project, &["config", "migrate"]);
    let shown = String::from_utf8_lossy(&shown.stdout).into_owned();
    assert!(shown.contains("API_TOKEN") && !shown.contains("not-for-a-log"), "{shown}");
    let (doc, code) = migrate(&project, &["--write"]);
    assert_eq!(code, Some(0), "{doc}");
    assert!(!doc.to_string().contains("not-for-a-log"), "{doc}");
    assert!(text(project.dir.path(), NEW).contains("not-for-a-log"));
}

#[test]
fn a_config_from_before_the_last_form_names_the_release_that_converts_it() {
    let project = Project::new(&[]);
    let old = "[boundary.all]\npaths = [\"**\"]\n\n[target.t]\nboundary = \"all\"\n\
        runner = \"command\"\ncommand = [\"true\"]\n";
    for text in [old, "[general]\nmin-version = \"0.4.1\"\n"] {
        std::fs::write(project.dir.path().join("fastgate.toml"), text).expect("write");
        let out = run(&project, &["config", "migrate"]);
        let said = stderr(&out);
        assert_eq!(out.status.code(), Some(2), "{said}");
        assert_eq!(said.matches("error[").count(), 1, "{said}");
        assert!(said.contains("`fastgate config migrate` of fastgate 0.8.1 first"), "{said}");
    }
}

#[test]
fn the_settings_of_the_computer_move_and_the_old_file_stays_under_another_name() {
    let project = old_project();
    let home = tempfile::tempdir().expect("home");
    let old = "[reserve]\ncpu = 2\n";
    write(home.path(), "fastgate.toml", old);
    let folder = home.path().to_str().expect("path");
    let global = |flags: &[&str]| {
        let args = [&["config", "migrate", "--global", "--json"], flags].concat();
        let (doc, out) = project.json(&args, &[RELEASED, ("FASTGATE_CONFIG_DIR", folder)]);
        (doc, out.status.code())
    };
    assert_eq!(global(&["--check"]).1, Some(1));
    let (doc, code) = global(&["--write"]);
    assert_eq!(code, Some(0), "{doc}");
    let new = text(home.path(), "fastgate.yaml");
    assert!(new.contains("reserve:") && new.contains("cpu: 2"), "{new}");
    assert!(!home.path().join("fastgate.toml").exists());
    assert_eq!(text(home.path(), "fastgate.toml.old"), old);
    assert_eq!(global(&["--check"]).1, Some(0));
}
