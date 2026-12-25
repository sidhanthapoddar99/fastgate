//! `fastgate config migrate`, from an old project to a new one, in the steps that a person takes.

use super::{Project, stderr};
use crate::common::{commit, stdout, write};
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

/// The call ends as `code` says.
fn ends(project: &Project, args: &[&str], code: i32) -> String {
    let out = run(project, args);
    let said = stderr(&out);
    assert_eq!(out.status.code(), Some(code), "{args:?}: {said}");
    said
}

/// The migration's report, when it ends as `code` says.
fn report(project: &Project, flags: &[&str], code: i32) -> Value {
    let (doc, ended) = migrate(project, flags);
    assert_eq!(ended, Some(code), "{flags:?}: {doc}");
    doc
}

#[test]
fn a_project_moves_in_steps() {
    let project = old_project();
    let root = project.dir.path();
    assert!(ends(&project, &["check"], 2).contains("fastgate config migrate"));

    let shown = report(&project, &[], 0);
    assert_eq!(shown["written"], json!(false), "{shown}");
    assert!(!root.join(NEW).exists());
    let same = json!({ "old": "files", "new": ["area.files"], "outcome": "same", "changes": [] });
    assert_eq!(shown["checks"], json!([same]));
    report(&project, &["--check"], 1);

    let wrote = report(&project, &["--write"], 0);
    assert_eq!(wrote["written"], json!(true), "{wrote}");
    let main = text(root, ".fastgate/fastgate.yaml");
    assert!(main.starts_with("# keep me\n"), "{main}");
    assert!(main.contains("case-limit: 15s"), "{main}");
    assert_eq!(text(root, "fastgate.toml"), MAIN, "the old files stay");
    ends(&project, &["run", "area.files"], 0);
    let left = ends(&project, &["check"], 0);
    let named = "warning[FG2066]: nothing reads these files of fastgate 0.8 any more: \
                 `.fastgate/boundaries/area.toml`, `fastgate.toml`";
    assert!(left.contains(named), "{left}");
    assert!(left.contains("config migrate --remove-old"), "{left}");

    let gone = report(&project, &["--remove-old"], 0);
    let old = json!([".fastgate/boundaries/area.toml", "fastgate.toml"]);
    assert_eq!(gone["removed"], old, "{gone}");
    ends(&project, &["run", "area.files"], 0);
    assert!(!ends(&project, &["check"], 0).contains("FG2066"));
}

/// 0.8 ran only the checks that the config named. The new files switch the others off, and the
/// summary says where and how to turn them on.
#[test]
fn the_summary_names_each_check_that_it_switches_off() {
    let project = old_project();
    let root = project.dir.path();
    let rust = "paths = [\"core/**\"]\n\n[target.unit]\nrunner = \"rust\"\n\
        manifest = \"core/Cargo.toml\"\n";
    write(root, ".fastgate/boundaries/core.toml", rust);
    let package = "[package]\nname = \"core\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";
    write(root, "core/Cargo.toml", package);
    write(root, "core/src/lib.rs", "\n");
    commit(root, "a crate without a lint");
    let out = run(&project, &["config", "migrate"]);
    let shown = format!("{}{}", stdout(&out), stderr(&out));
    let says = "had no built-in check of this kind there:\n  .fastgate/boundaries/core.yaml: \
        `lint: false`, `format: false`, `typecheck: false`. Take a line out, and that check runs\n";
    assert!(shown.contains(says), "{shown}");
}

/// The help and the errors name the file that this command reads, which is not the one of every
/// other command.
#[test]
fn the_old_file_is_the_one_that_the_command_speaks_of() {
    let project = old_project();
    let help = run(&project, &["config", "migrate", "--help"]);
    let help = String::from_utf8_lossy(&help.stdout).into_owned();
    assert!(
        help.contains("the first fastgate.toml in this folder"),
        "{help}"
    );
    assert!(
        !help.contains("the first .fastgate/fastgate.yaml"),
        "{help}"
    );
    let said = ends(
        &project,
        &["config", "migrate", "--config", "no/fastgate.toml"],
        2,
    );
    assert!(said.contains("is not a file"), "{said}");
    assert!(
        said.contains("hint: run fastgate config migrate\n"),
        "{said}"
    );
    assert!(!said.contains("fastgate init"), "{said}");
}

#[test]
fn a_step_can_be_done_again() {
    let project = old_project();
    report(&project, &["--write"], 0);
    let again = report(&project, &["--write"], 0);
    let states = again["files"].as_array().expect("files").iter();
    let states: Vec<_> = states.map(|file| &file["state"]).collect();
    assert_eq!(states, [&json!("there"), &json!("there")], "{again}");
    report(&project, &["--remove-old"], 0);
    report(&project, &["--remove-old"], 0);
    report(&project, &["--check"], 0);
    assert_eq!(report(&project, &[], 0)["files"], json!([]));
}

/// Git does not hold a person's own file, so it stays under a name that nothing reads.
#[test]
fn a_persons_own_file_moves_to_the_local_folder_and_is_never_deleted() {
    let project = old_project();
    let root = project.dir.path();
    let mine = "[test]\nbudget = \"60s\"\n";
    write(root, "fastgate.local.toml", mine);
    report(&project, &["--write"], 0);
    assert_eq!(
        text(root, ".fastgate/local/fastgate.yaml"),
        "checks:\n  case-limit: 60s\n"
    );
    assert_eq!(text(root, ".fastgate/.gitignore"), "local/\n");
    let gone = report(&project, &["--remove-old"], 0);
    assert!(
        gone["removed"].to_string().contains("fastgate.local.toml"),
        "{gone}"
    );
    assert!(!root.join("fastgate.local.toml").exists());
    assert_eq!(text(root, "fastgate.local.toml.old"), mine);
    ends(&project, &["check"], 0);
}

#[test]
fn no_file_of_a_person_is_written_over_or_deleted_for_good() {
    let project = old_project();
    let root = project.dir.path();
    let early = run(&project, &["config", "migrate", "--remove-old"]);
    assert_eq!(early.status.code(), Some(2), "{}", stderr(&early));
    assert!(
        stderr(&early).contains("do not load yet"),
        "{}",
        stderr(&early)
    );

    write(root, NEW, "paths: [mine/**]\n");
    let (doc, code) = migrate(&project, &["--write"]);
    assert_eq!(code, Some(2), "{doc}");
    assert_eq!(text(root, NEW), "paths: [mine/**]\n");
    assert!(
        !root.join(".fastgate/fastgate.yaml").exists(),
        "nothing else is written either"
    );
    std::fs::remove_file(root.join(NEW)).expect("delete");

    assert_eq!(migrate(&project, &["--write"]).1, Some(0));
    write(root, "fastgate.toml", &format!("{MAIN}fail-fast = false\n"));
    let out = run(&project, &["config", "migrate", "--remove-old"]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("fastgate.toml is not committed"),
        "{}",
        stderr(&out)
    );
    assert!(
        root.join(".fastgate/boundaries/area.toml").exists(),
        "none is deleted"
    );
}

#[test]
fn a_secret_is_masked_on_the_screen_and_whole_in_the_file() {
    let project = old_project();
    let shown = run(&project, &["config", "migrate"]);
    let shown = String::from_utf8_lossy(&shown.stdout).into_owned();
    assert!(
        shown.contains("API_TOKEN") && !shown.contains("not-for-a-log"),
        "{shown}"
    );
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
        assert!(
            said.contains("`fastgate config migrate` of fastgate 0.8.1 first"),
            "{said}"
        );
    }
}

#[test]
fn the_settings_of_the_computer_move_and_the_old_file_stays_under_another_name() {
    let project = old_project();
    let home = tempfile::tempdir().expect("home");
    let old = "[reserve]\ncpu = \"25%\"\n";
    write(home.path(), "fastgate.toml", old);
    let folder = home.path().to_str().expect("path");
    let global = |flags: &[&str]| {
        let args = [&["config", "migrate", "--global", "--json"], flags].concat();
        let (doc, out) = project.json(&args, &[RELEASED, ("FASTGATE_CONFIG_DIR", folder)]);
        (doc, out.status.code())
    };
    assert_eq!(global(&["--check"]).1, Some(1));
    // `config schema` calls the same place `--home`.
    let args = ["config", "migrate", "--home", "--check", "--json"];
    let (doc, out) = project.json(&args, &[RELEASED, ("FASTGATE_CONFIG_DIR", folder)]);
    assert_eq!(out.status.code(), Some(1), "{doc}");
    let (doc, code) = global(&["--write"]);
    assert_eq!(code, Some(0), "{doc}");
    let new = text(home.path(), "fastgate.yaml");
    assert!(
        new.contains("reserve:") && new.contains("cpu: 25%"),
        "{new}"
    );
    assert!(!home.path().join("fastgate.toml").exists());
    assert_eq!(text(home.path(), "fastgate.toml.old"), old);
    assert_eq!(global(&["--check"]).1, Some(0));
}
