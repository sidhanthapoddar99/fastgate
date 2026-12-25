//! `config show` names the source of every value, and what each value overrides.

use crate::config::form::{MAIN, Project};
use fastgate_workspace::config::show::{secret_values, set_values};
use fastgate_workspace::config::{Find, LoadOptions, load};
use std::collections::BTreeMap;

#[test]
fn an_overridden_value_lists_what_it_overrode() {
    let api = (".fastgate/boundaries/api.yaml", "paths: ['**']\n");
    let project = Project::new(&[(MAIN, "checks: { case-limit: 2s }\n"), api]);
    let env = [("FASTGATE_CASE_LIMIT", "4s")];
    let flags = [("checks.case-limit", "5s")];
    let loaded = project.with(&env, &flags).expect("loads");
    let rows = set_values(&loaded);
    let row = rows
        .iter()
        .find(|row| row.key == "checks.case-limit")
        .expect("the limit");
    assert_eq!(row.value, "5s");
    assert_eq!(row.source.to_string(), "flag --case-limit");
    let lost = row.overrides.iter();
    let lost: Vec<_> = lost
        .map(|lost| {
            (
                lost.value.as_str().unwrap_or_default(),
                lost.source.to_string(),
            )
        })
        .collect();
    assert_eq!(
        lost,
        [
            ("4s", "env FASTGATE_CASE_LIMIT".to_owned()),
            ("2s", format!("{MAIN}:1:23"))
        ]
    );
}

#[test]
fn a_database_s_build_variables_are_secret_values_too() {
    let dir = tempfile::tempdir().expect("temp");
    fastgate_workspace::config::migrate::write_test_project(
        dir.path().join("fastgate.toml"),
        "[boundary.lane]\npaths=['**']\n[target.t]\nboundary='lane'\nrunner = \"command\"\n\
         command = [\"true\"]\n[database.d]\nimage='postgres:18'\nschemas=['seed']\n\
         inputs=['m.sql']\nbuild-template=['true']\n\
         build-env = { API_TOKEN = \"planted-in-build\", PLAIN = \"seen\" }\n",
    )
    .expect("write");
    let options = LoadOptions {
        find: Find::Upward(dir.path().into()),
        home: None,
        env: BTreeMap::new(),
        flags: Vec::new(),
        running_version: None,
    };
    let loaded = load(&options).expect("loads");
    assert_eq!(secret_values(&loaded), ["planted-in-build"]);
}
