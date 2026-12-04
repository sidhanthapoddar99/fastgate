//! The committed schemas and the loader accept and refuse the same documents: the project schema
//! for a whole project file, the fragment schema for an included part.

use fastgate_config::{Find, LoadOptions, load, schema};
use std::path::Path;

const TARGET: &str = "[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\n";

fn valid(schema: &serde_json::Value, toml_text: &str) -> bool {
    let doc: toml::Value = toml::from_str(toml_text).expect("TOML");
    let doc = serde_json::to_value(doc).expect("JSON");
    jsonschema::validator_for(schema)
        .expect("schema")
        .is_valid(&doc)
}

#[test]
fn the_schema_and_loader_agree_on_the_per_file_command_form() {
    let project = schema::project();
    let fragment = schema::fragment();
    let per_file =
        "per-file = { files = ['spec/**/*.test.ts'], command = ['bun', 'test', '{file}'] }";
    let fragment_header = "[target.t]\n";
    let command_settings = format!("{fragment_header}runner = 'command'\n");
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
    let text = format!("{fragment_header}runner = 'go'\n{per_file}");
    assert!(!valid(&project, &text), "project permits a foreign key");
    let complete = "[project]\ninclude = ['part.toml']\n[target.t]\nrunner = 'command'";
    let part = format!("{fragment_header}{per_file}");
    assert!(valid(&fragment, &part));
    assert!(loads(&[("fastgate.toml", complete), ("part.toml", &part)]));
}

#[test]
fn the_project_schema_and_loader_agree_on_command_presubmit() {
    let project = schema::project();
    let fragment = schema::fragment();
    let smoke = "smoke = 'test/smoke.cases'";
    let paths = "full-paths = ['scripts/**', 'crates/protocol/**']";
    for (target, policy, ok) in [
        (TARGET, format!("{smoke}\n{paths}"), true),
        (TARGET, format!("{smoke}\nfull-paths = []"), true),
        (TARGET, smoke.to_owned(), false),
        (TARGET, format!("{smoke}\nmode = 'smoke-only'"), false),
        (
            TARGET,
            format!("{smoke}\n{paths}\nheavy-binaries = []"),
            false,
        ),
        (
            "[target.t]\nrunner = 'rust'\n",
            format!("{smoke}\n{paths}"),
            false,
        ),
        (
            "[target.t]\nrunner = 'rust'\n",
            format!("{smoke}\nmode = 'smoke-only'"),
            true,
        ),
        (
            "[target.t]\nrunner = 'command'\nper-file = { files = ['spec/*.test.ts'], command = ['bun', 'test', '{file}'] }\n",
            format!("{smoke}\n{paths}"),
            false,
        ),
    ] {
        let text = format!("{target}[target.t.presubmit]\n{policy}\n");
        assert_eq!(valid(&project, &text), ok, "project schema on {text}");
        assert!(valid(&fragment, &text), "fragment schema on {text}");
        assert_eq!(loads(&[("fastgate.toml", &text)]), ok, "loader on {text}");
    }
    let mixed = format!("{TARGET}[target.t.presubmit]\n{smoke}\n{paths}\nmode = 'smoke-only'\n");
    assert!(!valid(&project, &mixed));
    assert!(!valid(&fragment, &mixed));
    assert!(!loads(&[("fastgate.toml", &mixed)]));
    let bad_glob =
        format!("{TARGET}[target.t.presubmit]\n{smoke}\nfull-paths = ['../outside/**']\n");
    assert!(!loads(&[("fastgate.toml", &bad_glob)]));
}

fn loads(files: &[(&str, &str)]) -> bool {
    let dir = tempfile::tempdir().expect("temp");
    for (name, text) in files {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().expect("fixture folder")).expect("fixture folder");
        std::fs::write(path, text).expect("write");
    }
    load(&LoadOptions::files_only(Find::File(
        dir.path().join("fastgate.toml"),
    )))
    .is_ok()
}

#[test]
fn the_project_schema_and_the_loader_agree() {
    let project = schema::project();
    let every = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/every-key/fastgate.toml"),
    )
    .expect("sample");
    let rule = |body: &str| format!("[[rule]]\npaths = [\"a/**\"]\n{body}{TARGET}");
    let cases = [
        (TARGET.to_owned(), true),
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
            "[target.t]\nrunner = \"command\"\ncommand = []\n".to_owned(),
            false,
        ),
        (
            "[target.t]\nrunner = \"command\"\ncommand = [\"\"]\n".to_owned(),
            false,
        ),
        (
            "[target.t]\nrunner = \"command\"\ncommand = [\"x\", \"\"]\n".to_owned(),
            true,
        ),
        ("[target.t]\nrunner = \"command\"\n".to_owned(), false),
        (
            "[target.-t]\nrunner = \"command\"\ncommand = [\"x\"]\n".to_owned(),
            false,
        ),
        (
            format!("[group.g]\nreaches = []\nselects = []\n{TARGET}"),
            false,
        ),
        (format!("[group.g]\ndescription = \"x\"\n{TARGET}"), false),
        (format!("[defaults]\nbudget = \"0s\"\n{TARGET}"), false),
        (format!("[defaults]\nbudget = \"1s1s\"\n{TARGET}"), false),
        (format!("[defaults]\nbudgte = \"5s\"\n{TARGET}"), false),
        (format!("{TARGET}owns = []\n"), false),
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
fn the_project_schema_and_loader_expect_literal_cache_directory_names() {
    let project = schema::project();
    for (name, ok) in [
        (".scratch", true),
        ("folder with spaces", true),
        ("", false),
        (".", false),
        ("..", false),
        ("a/b", false),
        ("a\\b", false),
        ("a?", false),
        ("a*", false),
        ("[ab]", false),
        ("{a,b}", false),
    ] {
        let text = format!("[cache]\nexclude = ['{name}']\n{TARGET}");
        assert_eq!(valid(&project, &text), ok, "schema on {text}");
        assert_eq!(loads(&[("fastgate.toml", &text)]), ok, "loader on {text}");
    }
}

#[test]
fn the_global_tree_cache_setting_agrees_with_the_loader() {
    let global = schema::global();
    let home = tempfile::tempdir().expect("home");
    let config = home.path().join("fastgate.toml");
    for (text, expected) in [
        ("", Some("off")),
        ("[cache]\nkeep-days = 7\n", Some("off")),
        ("[cache]\ntree = 'off'\n", Some("off")),
        ("[cache]\ntree = 'shadow'\n", Some("shadow")),
        ("[cache]\ntree = 'on'\n", Some("on")),
        ("[cache]\ntree = 'Shadow'\n", None),
        ("[cache]\ntree = true\n", None),
    ] {
        assert_eq!(valid(&global, text), expected.is_some(), "schema on {text}");
        std::fs::write(&config, text).expect("global config");
        let loaded = fastgate_config::load_global(home.path());
        if let Some(expected) = expected {
            let loaded = loaded.expect("valid global setting");
            assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
            let cache = serde_json::to_value(loaded.global.cache).expect("cache values");
            assert_eq!(cache["tree"], expected, "loader on {text}");
        } else {
            let faults = loaded.expect_err("invalid global setting");
            assert!(faults.iter().any(|fault| {
                fault.location.as_ref().and_then(|loc| loc.key.as_deref()) == Some("cache.tree")
            }));
        }
    }
}

#[test]
fn session_environment_names_are_exact_and_cannot_remove_run_controls() {
    let project = schema::project();
    let fragment = schema::fragment();
    for (name, ok) in [
        ("APP_SESSION_ID", true),
        ("_APP_SESSION_2", true),
        ("APP_*", false),
        ("APP_ID=x", false),
        ("PATH", false),
        ("HOME", false),
        ("CTL_MERGE", false),
        ("FASTGATE_HOME", false),
        ("FG_TEMP_CONTROL", false),
        ("GIT_DIR", false),
        ("LD_PRELOAD", false),
        ("XDG_CONFIG_HOME", false),
    ] {
        let section = format!("[cache]\nstrip-session-env = ['{name}']\n");
        let complete = format!("{section}{TARGET}");
        assert_eq!(valid(&project, &complete), ok, "project schema {name}");
        assert_eq!(valid(&fragment, &section), ok, "fragment schema {name}");
        assert_eq!(loads(&[("fastgate.toml", &complete)]), ok, "loader {name}");
    }
}

#[test]
fn the_fragment_schema_and_the_loader_agree_on_a_part() {
    let fragment = schema::fragment();
    let main = format!("[project]\ninclude = [\"part.toml\"]\n{TARGET}");
    let cases = [
        ("[[rule]]\npaths = [\"a\"]\nowner = \"t\"\n", true),
        ("[target.t]\nreaches = []\ndescription = \"x\"\n", true),
        ("[defaults]\nbudget = \"5s\"\n", true),
        ("[[rule]]\npaths = [\"a\"]\n", false),
        ("[[rule]]\npaths = []\nignore = true\n", false),
        ("[defaults]\nbudget = \"0s\"\n", false),
        ("[target.t]\nrung = \"lnt\"\n", false),
        ("[project]\nid = \"x\"\n", false),
        ("\"$schema\" = \"fastgate.fragment.schema.json\"\n", true),
        ("[target.t]\nrunner = \"shell\"\n", false),
        ("[target.t]\nselection = \"sometimes\"\n", false),
        ("[target.t]\nselection = \"opt-in\"\n", true),
        ("[group.g]\nreaches = []\n", true),
        ("[group.g]\nreaches = []\nselects = []\n", false),
        (
            "[target.u]\nrunner = \"command\"\ncommand = [\"\"]\n",
            false,
        ),
        (
            "[target.u]\nrunner = \"command\"\ncommand = [\"u\"]\n",
            true,
        ),
    ];
    for (part, ok) in cases {
        assert_eq!(valid(&fragment, part), ok, "schema on:\n{part}");
        assert_eq!(
            loads(&[("fastgate.toml", &main), ("part.toml", part)]),
            ok,
            "loader on:\n{part}"
        );
    }
}

#[test]
fn the_fragment_schema_and_the_loader_agree_on_the_extra_json() {
    let fragment = schema::fragment();
    let cases = [
        (r#"{"$schema": "x", "defaults": {"tier": "heavy"}}"#, true),
        (r#"{"target": {"t": {"selection": "affected"}}}"#, true),
        (r#"{"project": {"id": "x"}}"#, false),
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
fn coverage_exemptions_join_across_project_layers() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let exemption = |path: &str| {
        format!(
            "[[gate-coverage-exempt]]\npaths = ['{path}']\nrungs = ['lint']\nreason = 'Fixture scope.'\n"
        )
    };
    let project = format!(
        "[project]\ninclude = ['part.toml']\n{TARGET}{}",
        exemption("main.ts")
    );
    for (file, text) in [
        ("fastgate.toml", project),
        ("part.toml", exemption("part.ts")),
        ("fastgate.local.toml", exemption("local.ts")),
        ("fastgate.extra.json", serde_json::json!({
            "gate-coverage-exempt": [{"paths": ["extra.ts"], "rungs": ["lint"], "reason": "Fixture scope."}]
        }).to_string()),
    ] {
        std::fs::write(root.join(file), text).unwrap();
    }
    let options = LoadOptions::files_only(Find::File(root.join("fastgate.toml")));
    let loaded = load(&options).expect("coverage exemption arrays should join");
    let mut paths: Vec<_> = loaded
        .project
        .gate_coverage_exempt
        .iter()
        .map(|entry| entry.value.paths[0].as_str())
        .collect();
    paths.sort_unstable();
    assert_eq!(paths, ["extra.ts", "local.ts", "main.ts", "part.ts"]);
}

#[test]
fn coverage_exemption_fragments_require_their_own_paths_rungs_and_reason() {
    let fragment = schema::fragment();
    let project = format!("[project]\ninclude = ['part.toml']\n{TARGET}");
    let complete = "[[gate-coverage-exempt]]\npaths = ['outside.ts']\nrungs = ['lint']\nreason = 'Fixture scope.'\n";
    assert!(valid(&fragment, complete));
    assert!(loads(&[
        ("fastgate.toml", &project),
        ("part.toml", complete)
    ]));
    for field in ["paths", "rungs", "reason"] {
        let part = complete
            .lines()
            .filter(|line| !line.starts_with(field))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!valid(&fragment, &part), "{part}");
        assert!(
            !loads(&[("fastgate.toml", &project), ("part.toml", &part)]),
            "{part}"
        );
    }
}

#[test]
fn coverage_exemptions_use_selection_globs_and_hooks_need_a_program() {
    let fragment = schema::fragment();
    for glob in ["./outside.ts", "src/foo**.ts"] {
        let text = format!(
            "{TARGET}\n[[gate-coverage-exempt]]\npaths = ['{glob}']\nrungs = ['lint']\nreason = 'Fixture scope.'\n"
        );
        assert!(!loads(&[("fastgate.toml", &text)]), "{text}");
    }
    assert!(!valid(&fragment, "gate-check = ['']"));
    assert!(valid(&fragment, "gate-check = ['sh', '']"));
}
