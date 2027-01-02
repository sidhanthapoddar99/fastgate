//! A run over a changed data file, for a Rust group that says who reads matching files.

use super::json_with;
use super::scope::{EVERY, assert_builds, scoped_workspace};
use crate::common::{LIGHT_JOBS, Sample, commit, fixture, write};
use std::{fs, path::PathBuf};

/// The workspace with a data file in each of two packages and one outside them, and a Cargo that
/// writes down what it was asked to build.
struct Project {
    sample: Sample,
    calls: PathBuf,
    path: String,
}

impl Project {
    fn new(readers_yaml: &str) -> Self {
        let sample = scoped_workspace();
        let root = sample.dir.path();
        for file in [
            "provider/data/x.txt",
            "independent/data/x.txt",
            "docs/x.txt",
            "inputs/x.txt",
        ] {
            write(root, file, "one\n");
        }
        let calls = root.join(".git/build-calls");
        let path = fixture::cargo_shim(
            sample.home.path(),
            &format!(r#"if [ "$1" = test ]; then printf '%s\n' "$*" >> {calls:?}; fi"#),
        );
        let project = Self {
            sample,
            calls,
            path,
        };
        project.says(readers_yaml, None);
        project
    }

    /// Commits `readers_yaml` inside `test.unit` (and optional extra boundary lines).
    fn says(&self, readers_yaml: &str, extra_boundary: Option<&str>) {
        let root = self.sample.dir.path();
        let extra = extra_boundary.unwrap_or("");
        let boundary = format!(
            "language: rust\npaths: ['**']\ncase-limit: 2m\n\
             lint: false\nformat: false\ntypecheck: false\n{extra}\
             test:\n  unit:\n{readers_yaml}"
        );
        write(root, ".fastgate/boundaries/all.yaml", &boundary);
        commit(root, "who reads the data");
    }

    fn json(&self, args: &[&str]) -> (serde_json::Value, i32) {
        json_with(&self.sample, args, &[LIGHT_JOBS, ("PATH", &self.path)])
    }

    /// Runs the change and checks the packages Cargo built; `EVERY` stands for the whole workspace.
    /// The only test of `independent` fails, so the exit code shows whether it ran.
    fn builds(&self, packages: &[&str]) {
        let _ = fs::write(&self.calls, "");
        let (run, exit) = self.json(&["run", "--only", "tests", "--changed", "HEAD"]);
        let fails = packages.contains(&"independent");
        assert_eq!(exit, i32::from(fails), "{run}");
        assert_builds(&self.calls, packages, None);
    }

    fn reasons(&self) -> Vec<serde_json::Value> {
        let (plan, exit) = self.json(&["plan", "--changed", "HEAD"]);
        assert_eq!(exit, 0, "{plan}");
        plan["targets"][0]["reasons"].as_array().unwrap().clone()
    }

    fn edit(&self, file: &str) {
        write(self.sample.dir.path(), file, "two\n");
    }

    fn commit(&self) {
        commit(self.sample.dir.path(), "the change");
    }
}

#[test]
fn a_data_file_runs_every_package_when_unpromised_or_unmatched() {
    let project = Project::new("    {}\n");
    project.edit("provider/data/x.txt");
    project.builds(&EVERY);
    project.commit();

    // An empty table promises nothing either.
    project.says("    data-readers: {}\n", None);
    write(project.sample.dir.path(), "provider/data/x.txt", "three\n");
    project.builds(&EVERY);
    project.commit();

    // A file matching no glob in `data-readers` still runs every package.
    project.says("    data-readers:\n      'independent/data/**': []\n", None);
    write(project.sample.dir.path(), "provider/data/x.txt", "four\n");
    project.builds(&EVERY);
}

#[test]
fn a_named_package_runs_with_those_built_from_it_and_a_named_test_without() {
    let readers = "    data-readers:\n\
                   \x20     'independent/**': []\n\
                   \x20     'independent/data/**': ['provider']\n";
    let project = Project::new(readers);
    // A file matching only `'independent/**': []` runs only its owning package.
    project.edit("independent/other.txt");
    project.builds(&["independent"]);
    project.commit();

    // A named integration test runs only its own package, not its consumers.
    let test = "    data-readers:\n      'independent/data/**': ['consumer --test focused']\n";
    project.says(test, None);
    project.edit("independent/data/x.txt");
    project.builds(&["consumer", "independent"]);
    project.commit();

    // A file matching two lines gets the union of both (independent + provider + consumer).
    project.says(readers, None);
    write(
        project.sample.dir.path(),
        "independent/data/x.txt",
        "three\n",
    );
    project.builds(&["consumer", "independent", "provider"]);
    let reasons = project.reasons();
    let reader = reasons.iter().find(|it| it["via"][0] == "provider");
    let reader = reader.expect("a reason for the reader");
    assert_eq!(reader["path"], "independent/data/x.txt");
    assert_eq!(reader["owner"], "independent");
    assert_eq!(reader["pattern"]["glob"], "independent/data/**");
}

#[test]
fn both_names_of_a_moved_file_count_and_so_does_a_removed_one() {
    let readers = "    data-readers:\n\
                   \x20     'consumer/**': []\n\
                   \x20     'independent/**': []\n\
                   \x20     'provider/**': []\n";
    let project = Project::new(readers);
    let root = project.sample.dir.path();
    fs::create_dir_all(root.join("consumer/data")).unwrap();
    let moved = root.join("consumer/data/x.txt");
    fs::rename(root.join("independent/data/x.txt"), &moved).unwrap();
    project.builds(&["consumer", "independent"]);
    project.commit();

    fs::remove_file(root.join("provider/data/x.txt")).unwrap();
    project.builds(&["consumer", "provider"]);
}

#[test]
fn a_file_outside_every_package_or_one_of_cargos_own_runs_them_all() {
    // Naming a reader does not make a file outside every package safe to narrow.
    let readers = "    data-readers:\n\
                   \x20     'inputs/**': ['provider']\n\
                   \x20     'provider/**': []\n";
    let project = Project::new(readers);
    project.edit("inputs/x.txt");
    project.edit("provider/data/x.txt");
    project.builds(&EVERY);
    let whole = &project.reasons()[0];
    assert_eq!(whole["path"], "inputs/x.txt", "{whole}");
    assert_eq!(whole["kind"], "cargo-graph");
    let (why, _) = project.json(&["why", "all.unit", "--changed", "HEAD"]);
    let because = why["explanation"]["selection"]["because"].as_str().unwrap();
    assert!(
        because.starts_with("inputs/x.txt: every package runs"),
        "{because}"
    );
    project.commit();

    let root = project.sample.dir.path();
    let manifest = root.join("provider/Cargo.toml");
    let text = fs::read_to_string(&manifest).unwrap();
    fs::write(manifest, format!("{text}\n# changed\n")).unwrap();
    write(root, "provider/data/x.txt", "three\n");
    project.builds(&EVERY);
}

#[test]
fn an_entry_that_names_what_is_not_there_stops_the_run_and_the_check() {
    for (entry, says) in [
        ("'provider/gone/**': ['consumer']", "matches no file"),
        ("'provider/data/**': ['nobody']", "no package `nobody`"),
        (
            "'provider/data/**': ['consumer --test gone']",
            "has no test `gone`",
        ),
    ] {
        let project = Project::new(&format!("    data-readers:\n      {entry}\n"));
        project.edit("independent/data/x.txt");
        for args in [&["run", "--changed", "HEAD"][..], &["check"]] {
            let (found, exit) = project.json(args);
            assert_eq!(exit, 2, "{found}");
            let diagnostics = found["diagnostics"].as_array().unwrap();
            let fault = diagnostics.iter().find(|it| it["code"] == "FG4015");
            let fault = fault.unwrap_or_else(|| panic!("{found}"));
            assert!(fault["cause"].as_str().unwrap().contains(says), "{fault}");
            assert_eq!(fault["location"]["line"], 10, "{fault}");
        }
    }
}

#[test]
fn an_empty_reader_list_runs_the_files_package_and_an_ignored_file_has_no_reader() {
    let project = Project::new("    data-readers:\n      'provider/**': []\n");
    write(project.sample.dir.path(), ".fastignore", "docs/**\n");
    project.commit();
    project.edit("docs/x.txt");
    project.edit("provider/data/x.txt");
    project.builds(&["consumer", "provider"]);
}

#[test]
fn one_change_in_a_hundred_says_that_every_package_runs() {
    let project = Project::new("    data-readers:\n      'provider/**': []\n");
    // The path and the text of the file decide it.
    write(project.sample.dir.path(), "provider/data/x.txt", "160\n");
    let (why, _) = project.json(&["why", "all.unit", "--changed", "HEAD"]);
    let because = why["explanation"]["selection"]["because"].as_str().unwrap();
    assert!(because.contains("one change in a hundred"), "{because}");
}

#[test]
fn a_file_of_the_targets_service_runs_every_package() {
    // The migrations lie in one package, but every test of the group uses the service.
    let project = Project::new("    data-readers:\n      'independent/**': []\n");
    let root = project.sample.dir.path();
    write(
        root,
        ".fastgate/resources/db.yaml",
        "services:\n  server:\n    run: ['true']\n    reads: ['independent/migrations/*.sql']\n    \
         cleanup: ['true']\n",
    );
    write(root, "independent/migrations/1.sql", "-- one\n");
    project.says(
        "    data-readers:\n      'independent/**': []\n",
        Some("resources: [db.server]\n"),
    );
    project.edit("independent/migrations/1.sql");
    let (why, _) = project.json(&["why", "all.unit", "--changed", "HEAD"]);
    let because = why["explanation"]["selection"]["because"].as_str().unwrap();
    let every = "independent/migrations/1.sql: every package runs: a service that any of its \
                 tests may use is made from it";
    assert!(because.starts_with(every), "{because}");
}
