//! `fastgate config migrate --write` when a new file has the path of an old one, and when an
//! earlier call was stopped before its end.

use super::Project;
use serde_json::{Value, json};

const DATA: &str = ".fastgate/resources/data.yaml";
const MAIN: &str = ".fastgate/fastgate.yaml";
const OLD: &str = "inputs: []\nshare: run\nstart:\n  - run: [sh, api/start]\nstop: []\n";

/// A project in the form of fastgate 0.8, committed, seen by a released fastgate.
fn old_project() -> Project {
    let mut project = Project::new(&[
        ("fastgate.toml", "[general]\nmin-version = \"0.8.0\"\n"),
        (
            ".fastgate/boundaries/api.toml",
            "paths = [\"api/**\"]\n\n[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\n\
             resources = [\"data\"]\n",
        ),
        (DATA, OLD),
        ("api/start", "true\n"),
    ]);
    project.env.push(("FG_TEST_OLD_FORM", "refuse"));
    project
}

fn write(project: &Project) -> (Value, i32) {
    project.ask(&["config", "migrate", "--write"])
}

fn text(project: &Project, file: &str) -> Option<String> {
    std::fs::read_to_string(project.root().join(file)).ok()
}

#[test]
fn an_old_file_gives_its_place_to_a_new_one_only_when_git_holds_its_text() {
    let project = old_project();
    let mine = format!("# mine\n{OLD}");
    project.write(DATA, &mine);
    let (report, exit) = write(&project);
    assert_eq!(exit, 2, "{report:#}");
    assert!(
        report
            .to_string()
            .contains("Git does not hold the one it has"),
        "{report:#}"
    );
    assert_eq!(text(&project, DATA), Some(mine));
    assert_eq!(text(&project, MAIN), None, "nothing else is written either");

    project.commit("the old text is safe");
    let (report, exit) = write(&project);
    assert_eq!(exit, 0, "{report:#}");
    assert!(
        text(&project, DATA)
            .expect("the file")
            .contains("services:")
    );
}

#[test]
fn a_move_that_was_stopped_halfway_is_finished_by_the_next_call() {
    let project = old_project();
    let (report, exit) = write(&project);
    assert_eq!(exit, 0, "{report:#}");
    let boundary = ".fastgate/boundaries/api.yaml";
    let whole = [MAIN, DATA, boundary].map(|file| text(&project, file));
    assert!(whole.iter().all(Option::is_some), "{whole:?}");

    // The main file comes last, and before it the one that takes an old file's place.
    std::fs::remove_file(project.root().join(MAIN)).expect("removed");
    project.write(DATA, OLD);
    let (report, exit) = write(&project);
    assert_eq!((exit, &report["written"]), (0, &json!(true)), "{report:#}");
    assert_eq!(
        [MAIN, DATA, boundary].map(|file| text(&project, file)),
        whole
    );
    let old = ["fastgate.toml", ".fastgate/boundaries/api.toml"].map(|file| text(&project, file));
    assert!(old.iter().all(Option::is_some), "the old files stay");
}

const DATABASES: &str = r#"[general]
min-version = "0.8.0"

[database.one]
image = "postgres:19.0"
schemas = ["app"]
inputs = ["m.sql"]
build-template = ["sh", "fill.sh"]
env = { ONE_URL = "{url}" }

[database.two]
image = "postgres:19.0"
schemas = ["app"]
inputs = ["m.sql"]
build-template = ["sh", "fill.sh"]
env = { TWO_URL = "{url}" }
"#;
const BOTH: &str = r#"paths = ["web/**", "py/**"]

[target.web]
runner = "bun"
cwd = "web"

[target.py]
runner = "pytest"
cwd = "py"

[target.one]
runner = "command"
command = ["true"]
database = "one"

[target.two]
runner = "command"
command = ["true"]
database = "two"
"#;

#[test]
fn a_move_joins_equal_databases_and_splits_a_boundary_of_two_languages() {
    let mut project = Project::new(&[
        ("fastgate.toml", DATABASES),
        (".fastgate/boundaries/both.toml", BOTH),
        ("fill.sh", "true\n"),
        ("m.sql", "select 1;\n"),
        ("web/package.json", "{}\n"),
        ("web/a.test.ts", "export {};\n"),
        ("py/pyproject.toml", "[project]\n"),
        ("py/test_a.py", "def test_a(): pass\n"),
    ]);
    project.env.push(("FG_TEST_OLD_FORM", "refuse"));
    let (report, exit) = write(&project);
    assert_eq!(exit, 0, "{report:#}");
    let checks = report["checks"].as_array().expect("the checks");
    let same = checks.iter().all(|check| check["outcome"] == "same");
    assert!(same && checks.len() >= 4, "{checks:#?}");

    let read = |file: &str| text(&project, file).unwrap_or_else(|| panic!("no {file}"));
    let servers = read(".fastgate/resources/database.yaml");
    assert_eq!(
        servers.matches("pg.sh, start").count(),
        1,
        "one server for both: {servers}"
    );
    let boundary = |name: &str| read(&format!(".fastgate/boundaries/{name}.yaml"));
    assert!(boundary("both").contains("language: python"));
    assert!(boundary("both-typescript").contains("language: typescript"));
}
