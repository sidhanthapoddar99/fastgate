//! No shipped build turns a test switch on. A test switch is a crate feature named `test-…`: the
//! fake backend, the worker link a variable picks, a lease slice's hooks, the readers' hooks and
//! the rest. A shipped build is any workspace crate built with its default features, which turns
//! on what its own defaults name and what each of its non-dev dependencies asks, through the
//! workspace's entry for that dependency and the crate's own, and then each feature those name in
//! turn, `other/feature` and `other?/feature` chains included. Dev-dependencies alone may turn a
//! switch on, because only a test build reads them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// One workspace crate: its features and what its non-dev dependencies on other workspace crates
/// turn on.
struct Krate {
    features: BTreeMap<String, Vec<String>>,
    /// Each workspace dependency's name, with the features it is asked for and whether its own
    /// defaults stay on.
    deps: Vec<(String, Vec<String>, bool)>,
}

#[test]
fn no_shipped_build_turns_a_test_switch_on() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .expect("the workspace folder");
    let workspace = table(&root.join("Cargo.toml"));
    let entries = workspace["workspace"]["dependencies"]
        .as_table()
        .expect("[workspace.dependencies]");
    let crates: BTreeMap<String, Krate> = workspace["workspace"]["members"]
        .as_array()
        .expect("members")
        .iter()
        .map(|member| krate(&root.join(member.as_str().expect("a path")), entries))
        .collect();
    assert!(crates.len() > 10, "read too few crates");
    let defined: BTreeSet<&str> = crates
        .values()
        .flat_map(|krate| krate.features.keys().map(String::as_str))
        .collect();
    for switch in ["test-isolation", "test-link", "test-lease", "test-pool"] {
        assert!(defined.contains(switch), "no crate defines {switch}");
    }

    let on = shipped(&crates);
    let switches: Vec<_> = on
        .iter()
        .filter(|(_, feature)| feature.starts_with("test-"))
        .collect();
    assert!(switches.is_empty(), "a shipped build turns on {switches:?}");
    assert!(
        on.contains(&("fastgate".into(), "schema".into()))
            && on.contains(&("fastgate-workspace".into(), "schema".into())),
        "the walk follows defaults and their chains: {on:?}"
    );
}

/// Every feature of a workspace crate some shipped build turns on, as (crate, feature).
fn shipped(crates: &BTreeMap<String, Krate>) -> BTreeSet<(String, String)> {
    let mut todo: Vec<(String, String)> = Vec::new();
    for (name, krate) in crates {
        todo.push((name.clone(), "default".into()));
        for (dep, features, defaults) in &krate.deps {
            if *defaults {
                todo.push((dep.clone(), "default".into()));
            }
            todo.extend(features.iter().map(|f| (dep.clone(), f.clone())));
        }
    }
    let mut on = BTreeSet::new();
    while let Some((name, feature)) = todo.pop() {
        let Some(krate) = crates.get(&name) else {
            continue;
        };
        if !on.insert((name.clone(), feature.clone())) {
            continue;
        }
        for item in krate.features.get(&feature).into_iter().flatten() {
            if item.starts_with("dep:") {
                continue;
            }
            match item.split_once('/') {
                Some((dep, inner)) => {
                    todo.push((dep.trim_end_matches('?').to_owned(), inner.to_owned()));
                }
                None => todo.push((name.clone(), item.clone())),
            }
        }
    }
    on.retain(|(_, feature)| feature != "default");
    on
}

/// The crate whose folder is `dir`, by its package name.
fn krate(dir: &Path, entries: &toml::Table) -> (String, Krate) {
    let manifest = table(&dir.join("Cargo.toml"));
    let name = manifest["package"]["name"]
        .as_str()
        .expect("a package name")
        .to_owned();
    let features = manifest
        .get("features")
        .and_then(toml::Value::as_table)
        .into_iter()
        .flatten()
        .map(|(feature, items)| (feature.clone(), strings(items)))
        .collect();
    let targets = manifest
        .get("target")
        .and_then(toml::Value::as_table)
        .into_iter()
        .flat_map(|targets| targets.values())
        .flat_map(|target| ["dependencies", "build-dependencies"].map(|t| target.get(t)));
    let deps = ["dependencies", "build-dependencies"]
        .map(|t| manifest.get(t))
        .into_iter()
        .chain(targets)
        .flatten()
        .filter_map(toml::Value::as_table)
        .flatten()
        .filter(|(dep, _)| dep.starts_with("fastgate"))
        .map(|(dep, spec)| {
            let shared = spec
                .get("workspace")
                .and_then(toml::Value::as_bool)
                .unwrap_or(false)
                .then(|| &entries[dep.as_str()]);
            let mut features = shared.map(asked).unwrap_or_default();
            features.extend(asked(spec));
            let defaults = [shared, Some(spec)]
                .into_iter()
                .flatten()
                .all(|e| e.get("default-features").and_then(toml::Value::as_bool) != Some(false));
            (dep.clone(), features, defaults)
        })
        .collect();
    (name, Krate { features, deps })
}

fn asked(spec: &toml::Value) -> Vec<String> {
    spec.get("features").map(strings).unwrap_or_default()
}

fn strings(value: &toml::Value) -> Vec<String> {
    value
        .as_array()
        .expect("a list")
        .iter()
        .map(|item| item.as_str().expect("a name").to_owned())
        .collect()
}

fn table(path: &PathBuf) -> toml::Table {
    let text = std::fs::read_to_string(path).expect("a manifest");
    toml::from_str(&text).expect("a TOML manifest")
}
