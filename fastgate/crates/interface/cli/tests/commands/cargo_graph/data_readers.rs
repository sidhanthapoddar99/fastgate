//! A run over a changed data file, for a Rust target that says who reads such files.

use super::json_with;
use super::scope::{assert_builds, scoped_workspace};
use crate::common::{LIGHT_JOBS, Sample, commit, fixture, write};
use std::{fs, path::PathBuf};

const READERS: &str = "\n[target.workspace.data-readers]\n";

/// The workspace with a data file in each of two packages and one outside them, and a Cargo that
/// writes down what it was asked to build.
struct Project {
    sample: Sample,
    calls: PathBuf,
    path: String,
}

impl Project {
    fn new(readers: &str) -> Self {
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
        project.says(readers);
        project
    }

    /// Commits `readers` as what the target says after its other keys.
    fn says(&self, readers: &str) {
        let root = self.sample.dir.path();
        let config = "[boundary.lane-workspace]\npaths = ['**']\n[target.workspace]\nrunner = 'rust'\nboundary = 'lane-workspace'\n";
        write(
            root,
            "fastgate.toml",
            &crate::common::bounded(format!("{config}{readers}")),
        );
        commit(root, "who reads the data");
    }

    fn json(&self, args: &[&str]) -> (serde_json::Value, i32) {
        json_with(&self.sample, args, &[LIGHT_JOBS, ("PATH", &self.path)])
    }

    /// Runs the change and checks the packages Cargo built; none stands for the whole workspace.
    /// The only test of `independent` fails, so the exit code shows whether it ran.
    fn builds(&self, packages: &[&str]) {
        let _ = fs::write(&self.calls, "");
        let (run, exit) = self.json(&["run", "--changed", "HEAD"]);
        let fails = packages.is_empty() || packages.contains(&"independent");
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
fn a_data_file_runs_every_package_until_the_target_says_who_reads_it() {
    let project = Project::new("");
    project.edit("provider/data/x.txt");
    project.builds(&[]);

    // An empty table says that nothing but Cargo's own graph reads a package's files. The project
    // is a new one, because a build of the whole workspace that is there already serves its parts.
    let project = Project::new(READERS);
    project.edit("provider/data/x.txt");
    project.builds(&["consumer", "provider"]);
}

#[test]
fn a_named_package_runs_with_those_built_from_it_and_a_named_test_without() {
    let package = format!("{READERS}'independent/data/**' = ['provider']\n");
    let project = Project::new(&package);
    project.edit("independent/data/x.txt");
    project.builds(&["consumer", "independent", "provider"]);
    let reasons = project.reasons();
    let reader = reasons.iter().find(|it| it["via"][0] == "provider");
    let reader = reader.expect("a reason for the reader");
    assert_eq!(reader["path"], "independent/data/x.txt");
    assert_eq!(reader["owner"], "independent");
    assert_eq!(reader["pattern"]["glob"], "independent/data/**");
    assert_eq!(reader["pattern"]["line"], 7);

    // Another file of the same package has no entry.
    project.commit();
    project.edit("independent/other.txt");
    project.builds(&["independent"]);
    project.commit();

    let test = format!("{READERS}'independent/data/**' = ['consumer --test focused']\n");
    project.says(&test);
    write(
        project.sample.dir.path(),
        "independent/data/x.txt",
        "three\n",
    );
    project.builds(&["consumer", "independent"]);
}

#[test]
fn both_names_of_a_moved_file_count_and_so_does_a_removed_one() {
    let project = Project::new(READERS);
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
    // Naming a reader does not make the rest of the workspace safe to leave out.
    let project = Project::new(&format!("{READERS}'inputs/**' = ['provider']\n"));
    project.edit("inputs/x.txt");
    project.edit("provider/data/x.txt");
    project.builds(&[]);
    let whole = &project.reasons()[0];
    assert_eq!(whole["path"], "inputs/x.txt", "{whole}");
    assert_eq!(whole["kind"], "cargo-graph");
    let (why, _) = project.json(&["why", "workspace", "--changed", "HEAD"]);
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
    project.builds(&[]);
}

#[test]
fn an_entry_that_names_what_is_not_there_stops_the_run_and_the_check() {
    for (entry, says) in [
        ("'provider/gone/**' = ['consumer']", "matches no file"),
        ("'provider/data/**' = ['nobody']", "no package `nobody`"),
        (
            "'provider/data/**' = ['consumer --test gone']",
            "has no test `gone`",
        ),
    ] {
        let project = Project::new(&format!("{READERS}{entry}\n"));
        project.edit("independent/data/x.txt");
        for args in [&["run", "--changed", "HEAD"][..], &["check"]] {
            let (found, exit) = project.json(args);
            assert_eq!(exit, 2, "{found}");
            let diagnostics = found["diagnostics"].as_array().unwrap();
            let fault = diagnostics.iter().find(|it| it["code"] == "FG4015");
            let fault = fault.unwrap_or_else(|| panic!("{found}"));
            assert!(fault["cause"].as_str().unwrap().contains(says), "{fault}");
            assert_eq!(fault["location"]["line"], 7, "{fault}");
        }
    }
}

#[test]
fn an_ignored_file_has_no_reader() {
    let project = Project::new(&format!(
        "{READERS}\n[[rule]]\npaths = ['docs/**']\nignore = true\n"
    ));
    project.edit("docs/x.txt");
    project.edit("provider/data/x.txt");
    project.builds(&["consumer", "provider"]);
}

#[test]
fn one_change_in_a_hundred_runs_every_package_and_says_so() {
    let project = Project::new(READERS);
    // The path and the text of the file decide it.
    write(project.sample.dir.path(), "provider/data/x.txt", "160\n");
    let (why, _) = project.json(&["why", "workspace", "--changed", "HEAD"]);
    let because = why["explanation"]["selection"]["because"].as_str().unwrap();
    assert!(because.contains("one change in a hundred"), "{because}");
    project.builds(&[]);
}

#[test]
fn a_file_of_the_targets_test_database_runs_every_package() {
    // The migrations lie in one package, but every case of every package runs on the database.
    let database = "database = 'd'\n\
        [database.d]\nimage = 'postgres:19.0-alpine'\nschemas = ['test_d']\n\
        inputs = ['independent/migrations/*.sql']\nbuild-template = ['true']\n";
    let project = Project::new(&format!("{database}{READERS}"));
    let root = project.sample.dir.path();
    write(root, "independent/migrations/1.sql", "-- one\n");
    project.commit();
    project.edit("independent/migrations/1.sql");
    let (why, _) = project.json(&["why", "workspace", "--changed", "HEAD"]);
    let because = why["explanation"]["selection"]["because"].as_str().unwrap();
    let every = "independent/migrations/1.sql: every package runs: it builds or serves the test \
                 database that every case of the target runs on";
    assert!(because.starts_with(every), "{because}");
}
