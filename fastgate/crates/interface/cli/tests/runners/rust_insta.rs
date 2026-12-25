//! The variable that spares a test process insta's search for the workspace.

use super::rust_pool::boundary;
use crate::common::cargo::{generate_lockfile, write_workspace};
use crate::common::{Sample, assert_json_exit, commit, write};

const NAME: &str = "INSTA_WORKSPACE_ROOT";

/// A workspace whose one test passes only when the variable holds `expected`. `None` wants it unset.
fn sample(dependency: &str, expected: Option<&str>) -> Sample {
    let sample = Sample::with_config(&[("boundaries/rust.yaml", &boundary("unit: {}"))]);
    let source = format!(
        "#[test] fn sees_it() {{ assert_eq!(std::env::var({NAME:?}).ok().as_deref(), {}); }}",
        match expected {
            Some("") => "Some(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/..\")).map(|path| \
                         Box::leak(std::fs::canonicalize(path).unwrap().into_os_string()\
                         .into_string().unwrap().into_boxed_str()) as &str)"
                .to_owned(),
            other => format!("{other:?}"),
        }
    );
    let uses = format!("[dependencies]\n{dependency} = {{ path = \"../{dependency}\" }}\n");
    write_workspace(
        sample.dir.path(),
        &[("app", &uses, &source), (dependency, "", "")],
    );
    generate_lockfile(sample.dir.path());
    commit(sample.dir.path(), "workspace");
    sample
}

/// Runs the tests green, with `given` as the outer value of the variable.
#[track_caller]
fn passes(sample: &Sample, given: Option<&str>) {
    let mut command = sample.kept_command();
    command
        .env_remove(NAME)
        .args(["run", "--json", "rust.unit"]);
    command.envs(given.map(|value| (NAME, value)));
    assert_json_exit(&command.output().expect("fastgate runs"), 0);
}

#[test]
fn a_project_with_insta_gets_its_workspace_root() {
    passes(&sample("insta", Some("")), None);
}

#[test]
fn a_project_without_insta_gets_no_variable() {
    passes(&sample("other", None), None);
}

#[test]
fn a_value_the_project_sets_stays() {
    let own = sample("insta", Some("/its/own"));
    let rust = boundary("unit: { env: { INSTA_WORKSPACE_ROOT: /its/own } }");
    own.config(&[("boundaries/rust.yaml", &rust)]);
    passes(&own, None);

    passes(
        &sample("insta", Some("/from/outside")),
        Some("/from/outside"),
    );

    let configured = sample("insta", Some("/in/the/build"));
    let config = "[env]\nINSTA_WORKSPACE_ROOT = \"/in/the/build\"\n";
    write(configured.dir.path(), ".cargo/config.toml", config);
    passes(&configured, None);
}
