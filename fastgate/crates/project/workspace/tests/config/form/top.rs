//! What stands at the top of a boundary, and which of its checks take it.

use super::Project;
use fastgate_workspace::config::Loaded;
use serde_json::Value;
use std::path::Path;

const API: &str = ".fastgate/boundaries/api.yaml";

/// Keys that say what the boundary is, and which checks it has.
const ITSELF: [&str; 11] = [
    "description",
    "paths",
    "uses",
    "language",
    "platform",
    "root",
    "lint",
    "format",
    "typecheck",
    "test",
    "custom",
];

/// A key with its line, whether the tests and the `custom` take it, and another value that one of them
/// says itself. A list and a table add up, so they have none.
const ROWS: [(&str, &str, [bool; 2], &str); 12] = [
    ("when", "asked", [true, true], "change"),
    ("limit", "4m", [true, true], "5m"),
    ("case-limit", "4s", [true, true], "5s"),
    ("parallel", "false", [true, true], "true"),
    ("reuse", "whole", [true, true], "false"),
    ("wrap", "[env]", [true, true], "[nice]"),
    ("target-dir", "target/api", [true, false], "target/own"),
    ("env", "{ A: b }", [true, true], ""),
    ("reads", "[notes]", [true, true], ""),
    ("recipes", "[make]", [true, false], ""),
    ("resources", "[data]", [true, false], ""),
    // The names of all boundaries reach every check, so none of these two shows it alone.
    ("variables", "{ keep: [TERM] }", [false, false], ""),
];

/// The project with `checks`, with `top` as the last line of its boundary, and `own` in its group and its `custom`.
fn project(checks: &str, top: &str, own: [&str; 2]) -> Loaded {
    let [group, custom] = own;
    let boundary = format!(
        "paths: [api/**]\nlanguage: rust\ntest: {{ unit: {{ {group} }} }}\n\
         custom: {{ own: {{ type: test, run: [look], report: junit, reads: [], {custom} }} }}\n{top}\n"
    );
    let main = format!("checks: {{ {checks} }}\n");
    Project::new(&[
        (".fastgate/fastgate.yaml", &main),
        (
            "api/Cargo.toml",
            "[package]\nname = \"api\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[workspace]\n",
        ),
        ("api/src/lib.rs", ""),
        (
            ".fastgate/recipes/make.yaml",
            "run: [make]\nwrites: [made]\n",
        ),
        (
            ".fastgate/resources/data.yaml",
            "services:\n  s: { run: [serve], reads: [], cleanup: [end] }\n",
        ),
        (API, &boundary),
    ])
    .loaded()
}

/// Everything that fastgate knows of the group and of the `custom`, wherever the project lies.
fn told(loaded: &Loaded) -> [String; 2] {
    let root = loaded.root.to_str().expect("text");
    ["api.unit", "api.own"].map(|name| {
        let (target, model) = (
            &loaded.project.target[name],
            &loaded.config.model.targets[name],
        );
        let all = format!("{target:?} {model:?} {:?}", loaded.config.runs[name]);
        all.replace(root, "")
    })
}

#[test]
fn an_option_at_the_top_reaches_every_check_that_can_take_it_and_a_nearer_one_wins() {
    let plain = told(&project("", "", ["", ""]));
    for (key, value, takes, nearer) in ROWS {
        let top = format!("{key}: {value}");
        let wide = told(&project("", &top, ["", ""]));
        let reached = [wide[0] != plain[0], wide[1] != plain[1]];
        assert_eq!(
            reached, takes,
            "{top}: which of the tests and the `custom` take it"
        );
        if !nearer.is_empty() {
            let line = format!("{key}: {nearer}");
            let own = takes.map(|takes| if takes { line.as_str() } else { "" });
            assert_eq!(
                told(&project("", &top, own)),
                told(&project("", "", own)),
                "{top} below {line}"
            );
        }
    }
}

/// The other values that `checks` holds for every check reach the `custom` too. How many threads it uses
/// only its own command knows, so the project can't say it for all of them. `reuse` stays with the
/// project, which asks it for each pass.
#[test]
fn an_option_of_checks_reaches_the_custom_but_for_its_threads() {
    let plain = told(&project("", "", ["", ""]));
    for key in ["limit", "case-limit", "parallel", "wrap", "env"] {
        let row = ROWS.iter().find(|row| row.0 == key).expect("a row");
        let wide = told(&project(&format!("{key}: {}", row.1), "", ["", ""]));
        let reached = [wide[0] != plain[0], wide[1] != plain[1]];
        assert_eq!(reached, [true, key != "parallel"], "checks.{key}");
    }
}

#[test]
fn every_key_of_a_boundary_is_in_the_table() {
    let schema = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../schemas/fastgate.boundary.schema.json");
    let text = std::fs::read_to_string(schema).expect("the schema");
    let schema: Value = serde_json::from_str(&text).expect("JSON");
    let keys = schema["properties"].as_object().expect("keys").keys();
    let known = |key: &&String| {
        ITSELF.contains(&key.as_str()) || ROWS.iter().any(|row| row.0 == key.as_str())
    };
    let missing: Vec<_> = keys.filter(|key| !known(key)).collect();
    assert!(
        missing.is_empty(),
        "say of each which checks take it: {missing:?}"
    );
}
