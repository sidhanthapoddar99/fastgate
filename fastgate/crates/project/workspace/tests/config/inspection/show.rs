//! `config show` names the source of every value, and what each value overrides.

use crate::config::common::every_key_position;
use fastgate_workspace::config::show::{effective, secret_values, set_values};
use fastgate_workspace::config::{Find, FlagValue, LoadOptions, Source, load};
use std::collections::BTreeMap;
use std::path::Path;

fn every_key() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/config/fixtures/every-key")
}

#[test]
fn every_value_set_in_the_sample_names_its_file_and_line() {
    let loaded = load(&LoadOptions::files_only(Find::Upward(every_key()))).expect("loads");
    let rows = set_values(&loaded);
    assert!(rows.len() > 30, "{} rows", rows.len());
    for row in &rows {
        let Source::File { file, line, .. } = &row.source else {
            panic!("{} has no file source: {}", row.key, row.source);
        };
        let own = ["boundary.", "target."]
            .iter()
            .any(|at| row.key.starts_with(at));
        assert_eq!(file.starts_with(".fastgate/boundaries"), own, "{}", row.key);
        assert!(*line > 0, "{}", row.key);
    }
    // Each element of a list is its own row, with its own place.
    let except = rows
        .iter()
        .find(|r| r.key == "rule[2].except[0]")
        .expect("row");
    assert_eq!(except.value, serde_json::json!("apps/**"));
    let (line, column) = every_key_position(r#"except = ["apps/**"]"#, r#""apps/**""#);
    assert_eq!(
        except.source.to_string(),
        format!("fastgate.toml:{line}:{column}")
    );
}

#[test]
fn the_effective_view_adds_defaults_and_inherited_values() {
    let loaded = load(&LoadOptions::files_only(Find::Upward(every_key()))).expect("loads");
    let rows = effective(&loaded);
    let get = |key: &str| {
        rows.iter()
            .find(|r| r.key == key)
            .unwrap_or_else(|| panic!("no {key}"))
    };
    // Set in the file.
    assert_eq!(get("target.platform-api.tier").value, "heavy");
    // Not set: the built-in default.
    let rung = get("target.agent-protocol.rung");
    assert_eq!(
        (rung.value.as_str(), &rung.source),
        (Some("test"), &Source::Default)
    );
    let except = get("rule[0].except");
    assert_eq!(
        (except.value.clone(), &except.source),
        (serde_json::json!([]), &Source::Default)
    );
    // Not set: taken from general.tier, with that key's source.
    let tier = get("target.agent-protocol.tier");
    assert_eq!(tier.from_key.as_deref(), Some("general.tier"));
    let (line, column) = every_key_position(r#"tier = "fast""#, r#""fast""#);
    assert_eq!(
        tier.source.to_string(),
        format!("fastgate.toml:{line}:{column}")
    );
    // Every key of every target appears, set or not.
    for key in [
        "rung",
        "runner",
        "command",
        "selection",
        "tier",
        "reaches",
        "reads",
        "covered-by",
    ] {
        // A list with elements shows them one per row; an empty one shows as `[]`.
        let key = format!("target.web-browser.{key}");
        if !rows
            .iter()
            .any(|r| r.key == key || r.key.starts_with(&format!("{key}[")))
        {
            panic!("no {key}");
        }
    }
}

#[test]
fn an_overridden_value_lists_what_it_overrode() {
    let dir = tempfile::tempdir().expect("temp");
    fastgate_workspace::config::migrate::write_test_project(
        dir.path().join("fastgate.toml"),
        "[defaults]\nbudget = \"2s\"\n[boundary.lane]\npaths=['**']\n[target.t]\nboundary='lane'\nrunner = \"command\"\ncommand = [\"true\"]\n",
    )
    .expect("write");
    let options = LoadOptions {
        find: Find::Upward(dir.path().into()),
        home: None,
        env: BTreeMap::from([("FASTGATE_BUDGET".into(), "4s".into())]),
        flags: vec![FlagValue::option("defaults.budget", "5s")],
        running_version: None,
    };
    let loaded = load(&options).expect("loads");
    let row = set_values(&loaded)
        .into_iter()
        .find(|r| r.key == "test.budget")
        .expect("budget");
    assert_eq!(row.value, "5s");
    assert_eq!(row.source.to_string(), "flag --case-limit");
    let lost: Vec<_> = row
        .overrides
        .iter()
        .map(|s| {
            (
                s.value.as_str().unwrap_or_default().to_owned(),
                s.source.to_string(),
            )
        })
        .collect();
    assert_eq!(
        lost,
        [
            ("4s".into(), "env FASTGATE_BUDGET".into()),
            ("2s".into(), "fastgate.toml:2:10".into())
        ]
    );
}

#[test]
fn the_secret_values_are_those_of_env_entries_whose_names_mark_a_secret() {
    let dir = tempfile::tempdir().expect("temp");
    fastgate_workspace::config::migrate::write_test_project(
        dir.path().join("fastgate.toml"),
        "[boundary.lane]\npaths=['**']\nenv = { API_TOKEN = \"planted-in-config\", PLAIN = \"seen\" }\n[target.t]\nboundary='lane'\nrunner = \"command\"\ncommand = [\"true\"]\n",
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
    assert_eq!(secret_values(&loaded), ["planted-in-config"]);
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
