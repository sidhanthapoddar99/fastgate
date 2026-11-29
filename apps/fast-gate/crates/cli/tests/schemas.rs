//! Every command's real output against its schema: each example in the catalog runs under `--json`
//! in a sample project, and its document must pass the schema `fast-gate schema <command>` prints.
//! At least one example of each command must succeed, so the success shape is checked too.

mod common;

use common::{Sample, code};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::Path;

fn validator(schema: &Value) -> jsonschema::Validator {
    jsonschema::validator_for(schema).unwrap_or_else(|e| panic!("not a valid schema: {e}"))
}

fn check(v: &jsonschema::Validator, doc: &Value, what: &str) {
    let errors: Vec<String> = v
        .iter_errors(doc)
        .map(|e| format!("{} at {}", e, e.instance_path()))
        .collect();
    assert!(errors.is_empty(), "{what}: {errors:#?}\n{doc:#}");
}

/// Splits `NAME=value … fast-gate <args>` into the variables and the arguments after `fast-gate`.
fn split(run: &str) -> (Vec<(&str, &str)>, Vec<&str>) {
    let mut words = run.split(' ');
    let mut env = Vec::new();
    for w in words.by_ref() {
        if w == "fast-gate" {
            break;
        }
        let (name, value) = w
            .split_once('=')
            .unwrap_or_else(|| panic!("`{run}`: `{w}`"));
        env.push((name, value));
    }
    (env, words.filter(|w| *w != "--json").collect())
}

/// Runs one example under `--json`, checks it against `v`, and returns whether it succeeded.
fn run_example(sample: &Sample, v: &jsonschema::Validator, path: &str, run: &str) -> bool {
    let (env, mut args) = split(run);
    args.push("--json");
    let out = sample.run_env(&args, &env);
    let doc: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("`{run}` printed no JSON document: {e}"));
    check(v, &doc, run);
    assert_eq!(doc["command"], path, "{run}");
    assert_eq!(
        i64::from(code(&out)),
        doc["exit_code"].as_i64().unwrap_or(-1),
        "{run}"
    );
    doc["ok"] == true
}

#[test]
fn every_example_and_failing_example_passes_its_commands_schema() {
    let sample = Sample::new();
    let catalog = common::catalog();
    for c in catalog["commands"].as_array().expect("commands") {
        let path = c["path"].as_str().expect("path");
        if !c["has_schema"].as_bool().unwrap_or(false) {
            assert!(
                !c["subcommands"].as_array().expect("subs").is_empty(),
                "`{path}` runs alone but has no schema"
            );
            continue;
        }
        let words: Vec<&str> = path.split(' ').collect();
        let (schema_doc, out) = sample.json(&[&["schema"], words.as_slice()].concat());
        assert_eq!(code(&out), 0, "schema {path}");
        let v = validator(&schema_doc["schema"]);
        let runs = |key: &str| -> Vec<String> {
            c[key]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|e| e["run"].as_str().map(str::to_owned))
                .collect()
        };
        let passed = runs("examples")
            .iter()
            .filter(|run| run_example(&sample, &v, path, run))
            .count();
        assert!(passed > 0, "no example of `{path}` succeeds");
        let failing = runs("failing");
        assert!(!failing.is_empty(), "`{path}` has no failing example");
        for run in &failing {
            assert!(!run_example(&sample, &v, path, run), "`{run}` succeeded");
        }
    }
}

#[test]
fn every_schema_file_belongs_to_a_command() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas/commands");
    let files: BTreeSet<String> = std::fs::read_dir(&dir)
        .expect("schemas/commands")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    let (doc, _) = Sample::new().json(&["schema"]);
    let mut expected: BTreeSet<String> = doc["commands"]
        .as_array()
        .expect("commands")
        .iter()
        .map(|p| format!("{}.json", p.as_str().expect("path").replace(' ', "-")))
        .collect();
    expected.insert("envelope.json".into());
    assert_eq!(
        files, expected,
        "each schema file is <command path with dashes>.json"
    );
}

#[test]
fn every_command_schema_refers_to_the_envelope() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas/commands");
    for entry in std::fs::read_dir(&dir).expect("schemas/commands") {
        let path = entry.expect("entry").path();
        let schema: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read")).expect("JSON");
        if path.file_name().is_some_and(|n| n == "envelope.json") {
            continue;
        }
        let refs = schema["allOf"]
            .as_array()
            .is_some_and(|all| all.iter().any(|s| s["$ref"] == "envelope.json"));
        assert!(
            refs,
            "{} is not allOf a $ref to envelope.json",
            path.display()
        );
    }
}
