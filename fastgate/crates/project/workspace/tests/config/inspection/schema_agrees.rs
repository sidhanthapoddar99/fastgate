//! The committed schemas and the loader accept and refuse the same documents: the project schema
//! for a whole project file, the fragment schema for an included part.

use crate::config::common::every_key_document;
use fastgate_workspace::config::migrate::convert_test_project;
use fastgate_workspace::config::{Find, LoadOptions, load, schema};

const TARGET: &str = "[boundary.lane]\npaths=['**']\n[target.t]\nboundary='lane'\nrunner = \"command\"\ncommand = [\"true\"]\n";

/// One person's part, the one that may still name a boundary or a target.
const LOCAL_PART: &str = ".fastgate/local/part.toml";

#[test]
fn native_database_selector_schema_and_loader_agree() {
    let schema = schema::merged();
    let base = "[boundary.lane]\npaths=['**']\n[target.t]\nboundary='lane'\n";
    for (selector, allowed) in [
        ("['api::','db::read::']", true),
        ("[]", false),
        ("['']", false),
        ("['api']", false),
    ] {
        let text = format!("{base}runner='rust'\nlib=true\ncase-prefixes={selector}\n");
        assert_eq!(valid(&schema, &text), allowed, "{text}");
        assert_eq!(loads(&[("fastgate.toml", &text)]), allowed, "{text}");
    }
    for (name, allowed) in [
        ("APP_URLS", true),
        ("", false),
        ("2BAD", false),
        ("a-b", false),
    ] {
        let text = format!(
            "{base}runner='pytest'\nsplit=false\ncache-inputs='never'\n\
            database='d'\nworker-urls-env='{name}'\n[database.d]\nimage='postgres:18'\n\
            schemas=['seed']\ninputs=['m.sql']\nbuild-template=['true']\n"
        );
        assert_eq!(valid(&schema, &text), allowed, "{text}");
        assert_eq!(loads(&[("fastgate.toml", &text)]), allowed, "{text}");
    }
}

#[test]
fn native_database_hook_expansion_schema_and_loader_agree() {
    let schema = schema::merged();
    for (mode, allowed) in [("copy", true), ("schema", true), ("all", false)] {
        let text = format!(
            "{TARGET}\n[database.d]\nimage='postgres:18'\nschemas=['seed']\n\
            inputs=['m.sql']\nbuild-template=['true']\n\
            before-rename={{command=['setup'], cases=['api::*'], expand='{mode}'}}\n"
        );
        assert_eq!(valid(&schema, &text), allowed, "{text}");
        assert_eq!(loads(&[("fastgate.toml", &text)]), allowed, "{text}");
    }
}

#[test]
fn the_rust_test_profile_schema_and_loader_accept_the_same_values() {
    let project = schema::merged();
    let fragment = schema::fragment();
    let global = schema::global();
    for (setting, allowed) in [
        ("opt-level = 3", true),
        ("opt-level = 'z'", true),
        ("opt-level = 'project'", true),
        ("opt-level = 4", false),
        ("opt-level = -1", false),
        ("opt-level = '3'", false),
        ("debug = true", true),
        ("debug = 2", true),
        ("debug = 'line-directives-only'", true),
        ("debug = 'project'", true),
        ("debug = 3", false),
        ("debug = 'some'", false),
        ("incremental = false", true),
        ("incremental = 'project'", true),
        ("incremental = 1", false),
    ] {
        let part = format!("[rust.test.profile]\n{setting}\n");
        let whole = format!("{part}{TARGET}");
        assert_eq!(valid(&project, &whole), allowed, "{setting}");
        assert_eq!(valid(&fragment, &part), allowed, "{setting}");
        assert_eq!(valid(&global, &part), allowed, "{setting}");
        assert_eq!(loads(&[("fastgate.toml", &whole)]), allowed, "{setting}");
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("fastgate.toml"), &part).unwrap();
        assert_eq!(
            fastgate_workspace::config::load_global(home.path()).is_ok(),
            allowed,
            "{setting}"
        );
    }
}

#[test]
fn the_share_builds_schema_and_loader_accept_the_same_values() {
    let schemas = [schema::merged(), schema::fragment(), schema::global()];
    for (value, allowed) in [
        ("'auto'", true),
        ("true", true),
        ("false", true),
        ("'true'", false),
        ("'on'", false),
        ("1", false),
    ] {
        let part = format!("[rust.test]\nshare-builds = {value}\n");
        for schema in &schemas[1..] {
            assert_eq!(valid(schema, &part), allowed, "{value}");
        }
        let whole = format!("{part}{TARGET}");
        assert_eq!(valid(&schemas[0], &whole), allowed, "{value}");
        assert_eq!(loads(&[("fastgate.toml", &whole)]), allowed, "{value}");
    }
}

/// A target that can leave out one case, with an entry that has `until` as its last line.
fn skip(until: &str) -> String {
    let files = "per-file = { files = [\"t/*\"], command = [\"sh\", \"{file}\"] }";
    format!(
        "[boundary.lane]\npaths=['**']\n[target.t]\nboundary='lane'\nrunner = \"command\"\n{files}\n\
         [[skip]]\ncase = \"t/a\"\nreason = \"r\"\n{until}\n"
    )
}

fn valid(schema: &serde_json::Value, toml_text: &str) -> bool {
    let mut doc: toml::Value = toml::from_str(toml_text).expect("TOML");
    dates_as_text(&mut doc);
    let doc = serde_json::to_value(doc).expect("JSON");
    jsonschema::validator_for(schema)
        .expect("schema")
        .is_valid(&doc)
}

/// JSON has no date, so an editor hands a TOML date to the schema as text.
fn dates_as_text(value: &mut toml::Value) {
    match value {
        toml::Value::Datetime(date) => *value = toml::Value::String(date.to_string()),
        toml::Value::Array(items) => items.iter_mut().for_each(dates_as_text),
        toml::Value::Table(table) => table.iter_mut().for_each(|(_, item)| dates_as_text(item)),
        _ => {}
    }
}

#[test]
fn the_schema_and_loader_agree_on_the_per_file_command_form() {
    let project = schema::merged();
    let fragment = schema::fragment();
    let per_file =
        "per-file = { files = ['spec/**/*.test.ts'], command = ['bun', 'test', '{file}'] }";
    let fragment_header = "[target.t]\n";
    let command_settings = format!(
        "[boundary.lane]\npaths=['**']\n{fragment_header}boundary='lane'\nrunner = 'command'\n"
    );
    for (body, expected) in [
        (per_file.to_owned(), true),
        (format!("{per_file}\ncommand = ['true']"), false),
        (per_file.replace("'{file}'", "'missing'"), false),
        (per_file.replace("['spec/**/*.test.ts']", "[]"), false),
        (per_file.replace("['spec/**/*.test.ts']", "['']"), false),
        (
            per_file.replace("['bun', 'test', '{file}']", "['{file}', 'test']"),
            false,
        ),
    ] {
        let text = format!("{command_settings}{body}");
        assert_eq!(valid(&project, &text), expected, "project schema on {text}");
        assert_eq!(
            valid(&fragment, &text),
            expected,
            "fragment schema on {text}"
        );
        assert_eq!(
            loads(&[("fastgate.toml", &text)]),
            expected,
            "loader on {text}"
        );
    }
    let text = format!(
        "[boundary.lane]\npaths=['**']\n{fragment_header}boundary='lane'\nrunner = 'go'\n{per_file}"
    );
    assert!(!valid(&project, &text), "project permits a foreign key");
    let complete = "[boundary.lane]\npaths=['**']\n[target.t]\nboundary='lane'\nrunner = 'command'";
    let part = format!("{fragment_header}{per_file}");
    assert!(valid(&fragment, &part));
    assert!(loads(&[("fastgate.toml", complete), (LOCAL_PART, &part)]));
}

fn loads(files: &[(&str, &str)]) -> bool {
    let dir = tempfile::tempdir().expect("temp");
    for (name, text) in files {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().expect("fixture folder")).expect("fixture folder");
        std::fs::write(path, text).expect("write");
    }
    let _ = convert_test_project(&dir.path().join("fastgate.toml"));
    load(&LoadOptions::files_only(Find::File(
        dir.path().join("fastgate.toml"),
    )))
    .is_ok()
}

#[test]
fn the_project_schema_and_the_loader_agree() {
    let project = schema::merged();
    let mut every = every_key_document();
    // A merged view includes Git lines. Only the old inline test writer needs TOML globs.
    every.insert("ignore".into(), vec!["**/*.snap", "**/.scratch"].into());
    let every = every.to_string();
    let rule = |body: &str| format!("[[rule]]\npaths = [\"a/**\"]\n{body}{TARGET}");
    let cases = [
        (TARGET.to_owned(), true),
        ("[target.t]\nrunner='go'\n".to_owned(), false),
        ("[boundary.lane]\npaths=['src/**']\n[target.t]\nrunner='go'".to_owned(), false),
        ("[boundary.lane]\npaths=[]\n".to_owned(), false),
        ("[boundary.lane]\npaths=['src/**']\nrunner='go'\n[target.t]\nboundary='lane'".to_owned(), true),
        ("[boundary.lane]\npaths=['src/**']\ncommand=['echo']\n[target.t]\nboundary='lane'\nrunner='command'".to_owned(), true),
        (format!("{TARGET}path-independent = true\n"), true),
        (format!("{TARGET}path-independent = 'true'\n"), false),
        (every, true),
        (rule("owner = \"t\"\n"), true),
        (rule("ignore = true\n"), true),
        (format!("[group.g]\nreaches = []\n{TARGET}"), true),
        (rule(""), false),
        (rule("owner = \"t\"\nignore = true\n"), false),
        (rule("ignore = false\n"), false),
        (
            format!("[[rule]]\npaths = []\nignore = true\n{TARGET}"),
            false,
        ),
        (
            "[boundary.lane]\npaths=['**']\n[target.t]\nboundary='lane'\nrunner = \"command\"\ncommand = []\n".to_owned(),
            false,
        ),
        (
            "[boundary.lane]\npaths=['**']\n[target.t]\nboundary='lane'\nrunner = \"command\"\ncommand = [\"\"]\n".to_owned(),
            false,
        ),
        (
            "[boundary.lane]\npaths=['**']\n[target.t]\nboundary='lane'\nrunner = \"command\"\ncommand = [\"x\", \"\"]\n".to_owned(),
            true,
        ),
        ("[boundary.lane]\npaths=['**']\n[target.t]\nboundary='lane'\nrunner = \"command\"\n".to_owned(), false),
        (
            "[boundary.lane]\npaths=['**']\n[target.-t]\nboundary='lane'\nrunner = \"command\"\ncommand = [\"x\"]\n".to_owned(),
            false,
        ),
        (
            format!("[group.g]\nreaches = []\nselects = []\n{TARGET}"),
            false,
        ),
        (format!("[group.g]\ndescription = \"x\"\n{TARGET}"), false),
        (format!("[test]\nbudget = \"0s\"\n{TARGET}"), false),
        (format!("[test]\nbudget = \"1s1s\"\n{TARGET}"), false),
        (format!("[test]\nbudgte = \"5s\"\n{TARGET}"), false),
        (format!("{TARGET}owns = []\n"), false),
        (skip("until = 2099-01-01"), true),
        (skip("until = \"2099-01-01\""), true),
        (skip("until = \"soon\""), false),
        (skip("until = 2099-01-01T00:00:00Z"), false),
        (skip(""), false),
    ];
    for (text, ok) in cases {
        assert_eq!(valid(&project, &text), ok, "schema on:\n{text}");
        assert_eq!(
            loads(&[("fastgate.toml", &text), ("machine/fastgate.toml", "")]),
            ok,
            "loader on:\n{text}"
        );
    }
}

#[test]
fn the_project_schema_and_loader_refuse_removed_ignore_settings() {
    let project = schema::merged();
    for text in [
        format!("[cache]\nexclude = ['logs']\n{TARGET}"),
        format!("[cache]\ninclude-ignored = []\n{TARGET}"),
        format!("{TARGET}include-ignored = ['logs']\n"),
        TARGET.replace("paths=", "include-ignored = ['logs']\npaths="),
    ] {
        assert!(!valid(&project, &text), "schema on {text}");
        assert!(!loads(&[("fastgate.toml", &text)]), "loader on {text}");
    }
}

#[test]
fn session_environment_names_are_exact_and_cannot_remove_run_controls() {
    let project = schema::merged();
    let fragment = schema::fragment();
    for (name, ok) in [
        ("APP_SESSION_ID", true),
        ("_APP_SESSION_2", true),
        ("APP_*", false),
        ("APP_ID=x", false),
        ("PATH", false),
        ("HOME", false),
        ("FASTGATE_HOME", false),
        ("FG_TEMP_CONTROL", false),
        ("GIT_DIR", false),
        ("LD_PRELOAD", false),
        ("XDG_CONFIG_HOME", false),
        ("XDG_RUNTIME_DIR", false),
        ("XDG_DATA_DIRS", false),
        ("XDG_SESSION_UNKNOWN", false),
        ("XDG_SESSION_ID", true),
        ("XDG_SESSION_TYPE", true),
    ] {
        let section = format!("[cache]\nstrip-session-env = ['{name}']\n");
        let complete = format!("{section}{TARGET}");
        assert_eq!(valid(&project, &complete), ok, "project schema {name}");
        assert_eq!(valid(&fragment, &section), ok, "fragment schema {name}");
        assert_eq!(loads(&[("fastgate.toml", &complete)]), ok, "loader {name}");
    }
    for (setting, ok) in [
        ("env-mode = 'inherit'", true),
        ("env-mode = 'strict'", true),
        ("env-mode = 'session'", false),
        ("env-mode = true", false),
        ("pass-env = ['APP_MODE']", true),
        ("pass-env = ['_CUSTOM']", true),
        ("pass-env = ['TMPDIR_EXTRA']", true),
        ("pass-env = ['DISPLAY', 'LC_ALL']", true),
        ("pass-env = ['APP_*']", false),
        ("pass-env = ['APP=1']", false),
        ("pass-env = ['OLDPWD']", false),
        ("pass-env = ['_']", false),
        ("pass-env = ['PWD']", false),
        ("pass-env = ['SHLVL']", false),
        ("pass-env = ['INVOCATION_ID']", false),
        ("pass-env = ['FASTGATE_LEASE_SLOTS']", false),
        ("pass-env = ['FASTGATE_JUNIT']", false),
        ("pass-env = ['FG_TEMP_CONTROL']", false),
        ("pass-env = ['TMPDIR']", false),
        ("pass-env = ['CARGO_BUILD_JOBS']", false),
        ("pass-env = ['RUST_TEST_THREADS']", false),
    ] {
        let section = format!("[cache]\n{setting}\n");
        let complete = format!("{section}{TARGET}");
        assert_eq!(valid(&project, &complete), ok, "project schema {setting}");
        assert_eq!(valid(&fragment, &section), ok, "fragment schema {setting}");
        assert_eq!(
            loads(&[("fastgate.toml", &complete)]),
            ok,
            "loader {setting}"
        );
    }
}

#[test]
fn the_fragment_schema_and_the_loader_agree_on_a_part() {
    let fragment = schema::fragment();
    let cases = [
        ("[[rule]]\npaths = [\"a\"]\nowner = \"t\"\n", true),
        ("[target.t]\nreaches = []\ndescription = \"x\"\n", true),
        ("[test]\nbudget = \"5s\"\n", true),
        ("[general]\ntier = \"heavy\"\n", true),
        ("[[rule]]\npaths = [\"a\"]\n", false),
        ("[[rule]]\npaths = []\nignore = true\n", false),
        ("[test]\nbudget = \"0s\"\n", false),
        ("[target.t]\nrung = \"lnt\"\n", false),
        ("[general]\nid = \"x\"\n", false),
        ("[general]\nmin-version = \"0.1.0\"\n", false),
        ("\"$schema\" = \"fastgate.fragment.schema.json\"\n", true),
        ("[target.t]\nrunner = \"shell\"\n", false),
        ("[target.t]\nselection = \"sometimes\"\n", false),
        ("[target.t]\nselection = \"opt-in\"\n", true),
        ("[group.g]\nreaches = []\n", true),
        ("[group.g]\nreaches = []\nselects = []\n", false),
        (
            "[target.u]\nboundary='lane'\nrunner = \"command\"\ncommand = [\"\"]\n",
            false,
        ),
        (
            "[target.u]\nboundary='lane'\nrunner = \"command\"\ncommand = [\"u\"]\n",
            true,
        ),
    ];
    for (part, ok) in cases {
        assert_eq!(valid(&fragment, part), ok, "schema on:\n{part}");
        assert_eq!(
            loads(&[("fastgate.toml", TARGET), (LOCAL_PART, part)]),
            ok,
            "loader on:\n{part}"
        );
    }
}

#[test]
fn the_fragment_schema_and_the_loader_agree_on_the_extra_json() {
    let fragment = schema::fragment();
    let cases = [
        (r#"{"$schema": "x", "general": {"tier": "heavy"}}"#, true),
        (r#"{"target": {"t": {"selection": "affected"}}}"#, true),
        (r#"{"general": {"id": "x"}}"#, false),
        (r#"{"target": {"t": {"runner": 5}}}"#, false),
        (r#"{"rule": [{"paths": ["a"]}]}"#, false),
    ];
    for (json, ok) in cases {
        let doc: serde_json::Value = serde_json::from_str(json).expect("JSON");
        let schema_ok = jsonschema::validator_for(&fragment)
            .expect("schema")
            .is_valid(&doc);
        assert_eq!(schema_ok, ok, "schema on {json}");
        let loader_ok = loads(&[("fastgate.toml", TARGET), ("fastgate.extra.json", json)]);
        assert_eq!(loader_ok, ok, "loader on {json}");
    }
}

#[test]
fn command_resource_schema_and_loader_agree() {
    use serde_json::json;
    let validator = jsonschema::validator_for(&schema::resource()).expect("resource schema");
    for (document, allowed) in [
        (
            json!({"inputs":[],"start":[{"run":["serve"]}],"stop":[]}),
            true,
        ),
        (
            json!({"inputs":["one"],"share":"per-worker","start":[{"run":["serve"],"background":true}],"ready":[{"run":["probe"]}],"stop":[]}),
            true,
        ),
        (
            json!({"inputs":[],"start":[{"run":["serve"]}],"stop":[{"run":["halt"],"background":true}]}),
            false,
        ),
        (
            json!({"inputs":[],"start":[{"run":["serve"],"background":true}],"stop":[]}),
            false,
        ),
        (json!({"start":[{"run":["serve"]}],"stop":[]}), false),
        (json!({"inputs":[],"start":[{"run":["serve"]}]}), false),
        (json!({"inputs":[],"start":[],"stop":[]}), false),
        (
            json!({"inputs":[],"copies":1,"start":[{"run":["serve"]}],"stop":[]}),
            true,
        ),
        (
            json!({"inputs":[],"copies":3,"start":[{"run":["serve"]}],"ready":[{"run":["emit"]}],"stop":[]}),
            true,
        ),
        (
            json!({"inputs":[],"copies":0,"start":[{"run":["serve"]}],"stop":[]}),
            false,
        ),
        (
            json!({"inputs":[],"copies":3,"start":[{"run":["serve"]}],"stop":[]}),
            false,
        ),
        (
            json!({"inputs":[],"copies":3,"share":"run","start":[{"run":["serve"]}],"ready":[{"run":["emit"]}],"stop":[]}),
            false,
        ),
        (
            json!({"inputs":[],"prepare":[{"run":["build"]}],"release":[{"run":["clean"]}],"max-copies":2,"start":[{"run":["copy"]}],"ready":[{"run":["probe"]}],"stop":[]}),
            true,
        ),
        (
            json!({"inputs":[],"prepare":[{"run":["build"]}],"release":[],"start":[{"run":["copy"]}],"ready":[{"run":["probe"]}],"stop":[]}),
            false,
        ),
        (
            json!({"inputs":[],"release":[{"run":["clean"]}],"start":[{"run":["copy"]}],"ready":[{"run":["probe"]}],"stop":[]}),
            false,
        ),
        (
            json!({"inputs":[],"prepare":[{"run":["build"]}],"release":[{"run":["clean"]}],"start":[{"run":["copy"]}],"stop":[]}),
            false,
        ),
        (
            json!({"inputs":[],"max-copies":2,"start":[{"run":["copy"]}],"stop":[]}),
            false,
        ),
        (json!({"inputs":[],"start":[{"run":[]}],"stop":[]}), false),
        (
            json!({"inputs":[],"memory":"768MiB","start":[{"run":["serve"]}],"stop":[]}),
            true,
        ),
        (
            json!({"inputs":[],"memory":"0MiB","start":[{"run":["serve"]}],"stop":[]}),
            false,
        ),
        (
            json!({"inputs":[],"memory":"768m","start":[{"run":["serve"]}],"stop":[]}),
            false,
        ),
        (
            json!({"inputs":[],"start":[{"run":["serve"]}],"stop":[],"kind":"container"}),
            false,
        ),
        (
            json!({"inputs":[],"start":[{"run":["serve"]}],"stop":[],"share":"run"}),
            true,
        ),
        (
            json!({"inputs":[],"start":[{"run":["serve"]}],"stop":[],"share":"global"}),
            false,
        ),
        (
            json!({"inputs":[],"start":[{"run":["serve"]}],"stop":[],"identity":{"run":["tool"],"extra":2}}),
            false,
        ),
    ] {
        assert_eq!(validator.is_valid(&document), allowed, "{document}");
        let text = document.to_string();
        assert_eq!(
            loads(&[
                ("fastgate.toml", TARGET),
                (".fastgate/resources/mail.yaml", &text)
            ]),
            allowed,
            "{text}"
        );
    }
}

#[test]
fn resource_commands_only_appear_in_owned_schemas() {
    for schema in [schema::fragment(), schema::boundary(), schema::project()] {
        assert!(schema["$defs"].get("ResourceCommand").is_none());
    }
}
