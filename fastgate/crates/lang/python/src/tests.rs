use super::*;
use fastgate_workspace::config::{Find, LoadOptions, Loaded, load, migrate::write_test_project};

fn project() -> Loaded {
    let root = tempfile::tempdir().unwrap();
    write_test_project(
        root.path().join("fastgate.toml"),
        r#"
[boundary.suite]
paths = ["**"]
[target.db]
boundary = "suite"
runner = "pytest"
split = false
cache-inputs = "never"
database = "local"
worker-urls-env = "APP_WORKER_URLS"
[database.local]
image = "postgres:18"
schemas = ["seed"]
inputs = ["m.sql"]
build-template = ["true"]
[target.plain]
boundary = "suite"
runner = "pytest"
"#,
    )
    .unwrap();
    load(&LoadOptions::files_only(Find::Upward(root.path().into()))).unwrap()
}

#[test]
fn native_database_pytest_disallows_filter_hints() {
    let project = project();
    let python = Python::new(&|| panic!("no run records needed"));
    for (name, expected) in [("db", false), ("plain", true)] {
        let runner = python
            .runner(&project.config.runs[name], Schedule::Full)
            .unwrap();
        assert_eq!(runner.capabilities().filter, expected, "{name}");
    }
}

/// Each run's worker servers are new and its controller copy fresh, and the engine keys the
/// database's state for every target, so a worker database adds nothing to the language's inputs.
#[test]
fn native_database_pytest_keys_its_inputs_as_a_plain_suite_does() {
    let project = project();
    let python = Python::new(&|| panic!("no run records needed"));
    let inputs = |name: &str| {
        python.pass_inputs(
            &project.root,
            &project.config.runs[name],
            &BTreeMap::new(),
            &|_| Err("unexpected tool query".into()),
        )
    };
    assert_eq!(inputs("db"), inputs("plain"));
}
