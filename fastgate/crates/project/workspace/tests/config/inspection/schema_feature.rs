//! schemars and its derive macros build only where the JSON Schemas are printed: in this crate's
//! own tests and in the CLI. Every other crate takes this one without the `schema` feature, so it
//! builds without them.

use std::path::{Path, PathBuf};

const FEATURE: &str = "fastgate-workspace/schema";

fn manifest(path: &Path) -> toml::Table {
    let text = std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("{} could not be read: {e}", path.display()));
    toml::from_str(&text).unwrap_or_else(|e| panic!("{} is not TOML: {e}", path.display()))
}

/// Every member manifest: crates sit one folder deep in a group folder, `crates/<group>/<crate>`.
fn members(crates: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(crates)
        .expect("crates")
        .map(|group| group.expect("group").path())
        .filter(|group| group.is_dir())
        .flat_map(|group| std::fs::read_dir(group).expect("group folder"))
        .map(|entry| entry.expect("crate").path().join("Cargo.toml"))
        .filter(|manifest| manifest.is_file())
        .collect();
    found.sort();
    found
}

/// The features a dependency table turns on in this crate, in any of the manifest's dependency
/// tables, target-specific ones included.
fn requested(doc: &toml::Table) -> Vec<String> {
    let mut tables: Vec<&toml::Value> = ["dependencies", "dev-dependencies", "build-dependencies"]
        .iter()
        .filter_map(|t| doc.get(*t))
        .collect();
    if let Some(targets) = doc.get("target").and_then(toml::Value::as_table) {
        for target in targets.values() {
            for t in ["dependencies", "dev-dependencies", "build-dependencies"] {
                tables.extend(target.get(t));
            }
        }
    }
    let mut out = Vec::new();
    for dep in tables.iter().filter_map(|t| t.get("fastgate-workspace")) {
        if dep.get("default-features").and_then(toml::Value::as_bool) == Some(true) {
            out.push("default".to_owned());
        }
        let features = dep.get("features").and_then(toml::Value::as_array);
        out.extend(
            features
                .into_iter()
                .flatten()
                .filter_map(|f| f.as_str())
                .map(str::to_owned),
        );
    }
    // A test helper, which builds no schema.
    out.retain(|feature| feature != "test-project");
    out
}

#[test]
fn only_the_cli_builds_the_json_schemas() {
    let own = Path::new(env!("CARGO_MANIFEST_DIR"));
    let crates = own.ancestors().nth(2).expect("crates folder");
    let root = manifest(&crates.join("../Cargo.toml"));
    let entry = &root["workspace"]["dependencies"]["fastgate-workspace"];
    assert_eq!(
        entry.get("default-features").and_then(toml::Value::as_bool),
        Some(false),
        "the workspace's fastgate-workspace entry must turn default features off, or every crate builds schemars"
    );
    let this = manifest(&own.join("Cargo.toml"));
    assert_eq!(
        this["dependencies"]["schemars"]
            .get("optional")
            .and_then(toml::Value::as_bool),
        Some(true),
        "schemars must stay optional"
    );
    assert_eq!(this["features"]["schema"].as_array().map(Vec::len), Some(1));
    let mut enabling = Vec::new();
    for path in members(crates) {
        let doc = manifest(&path);
        let name = doc["package"]["name"]
            .as_str()
            .expect("package name")
            .to_owned();
        if name == "fastgate-workspace" {
            continue;
        }
        let in_features = doc
            .get("features")
            .and_then(toml::Value::as_table)
            .is_some_and(|f| {
                f.values()
                    .flat_map(|v| v.as_array().into_iter().flatten())
                    .any(|v| v.as_str() == Some(FEATURE))
            });
        let requested = requested(&doc);
        assert!(
            requested.is_empty(),
            "{name} turns on fastgate-workspace features {requested:?}; only the CLI may, through its own `schema` feature"
        );
        if in_features {
            enabling.push(name);
        }
    }
    assert_eq!(enabling, ["fastgate"], "only the CLI turns on {FEATURE}");
}
