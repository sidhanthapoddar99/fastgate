//! This repository's own config, which `fixtures/own/` holds, against Cargo's graph. A boundary that
//! leaves out one its crates are built from would let an edit there keep an old pass, and a package
//! no target names would never be tested.

use fastgate_workspace::config::de::Sourced;
use fastgate_workspace::config::project::BoundaryDef;
use fastgate_workspace::config::{Find, LoadOptions, Loaded, RunKind};
use fastgate_workspace::config::load::load_given;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// A crate: its folder from the repository's root, and the workspace packages it depends on.
struct Krate {
    folder: String,
    deps: BTreeSet<String>,
}

fn root() -> PathBuf {
    let own = Path::new(env!("CARGO_MANIFEST_DIR"));
    own.ancestors().nth(4).expect("the repository").to_owned()
}

fn table(path: &Path) -> toml::Table {
    let text = std::fs::read_to_string(path).expect("a readable file");
    toml::from_str(&text).expect("a TOML file")
}

fn strings(value: Option<&toml::Value>) -> Vec<String> {
    let list = value.and_then(toml::Value::as_array).into_iter().flatten();
    list.map(|item| item.as_str().expect("a string").to_owned())
        .collect()
}

/// Every dependency a manifest names, of each kind and for each platform.
fn dependencies(manifest: &toml::Table) -> BTreeSet<String> {
    let platforms = manifest.get("target").and_then(toml::Value::as_table);
    let platforms = platforms.into_iter().flat_map(toml::Table::values);
    let tables = platforms.filter_map(toml::Value::as_table);
    std::iter::once(manifest)
        .chain(tables)
        .flat_map(|table| {
            ["dependencies", "dev-dependencies", "build-dependencies"]
                .into_iter()
                .filter_map(|kind| table.get(kind)?.as_table())
                .flat_map(|deps| deps.keys().cloned())
        })
        .collect()
}

/// The workspace's crates by package name, each with its dependencies on the others.
fn crates(root: &Path) -> BTreeMap<String, Krate> {
    let workspace = table(&root.join("fastgate/Cargo.toml"));
    let mut all: BTreeMap<String, Krate> = strings(workspace["workspace"].get("members"))
        .into_iter()
        .map(|member| {
            let folder = format!("fastgate/{member}");
            let manifest = table(&root.join(&folder).join("Cargo.toml"));
            let name = manifest["package"]["name"].as_str().expect("a name");
            let deps = dependencies(&manifest);
            (name.to_owned(), Krate { folder, deps })
        })
        .collect();
    let names: BTreeSet<String> = all.keys().cloned().collect();
    for krate in all.values_mut() {
        krate.deps.retain(|dep| names.contains(dep));
    }
    all
}

/// The project over the real tree: what a check does depends on the files that are there.
fn config(root: &Path) -> Loaded {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/config/fixtures/own");
    let mut files = Vec::new();
    texts(&fixture, &root.join(".fastgate"), &mut files);
    let main = root.join(".fastgate/fastgate.yaml");
    load_given(&LoadOptions::files_only(Find::File(main)), files).expect("this repository's config")
}

fn texts(from: &Path, to: &Path, files: &mut Vec<(PathBuf, String)>) {
    for entry in std::fs::read_dir(from).expect("the fixture") {
        let from = entry.expect("an entry").path();
        let to = to.join(from.file_name().expect("a name"));
        if from.is_dir() {
            texts(&from, &to, files);
        } else {
            let text = std::fs::read_to_string(&from).expect("a config file");
            // The version of this build may still be the one before.
            files.push((to, text.replace("min-version: 0.9.0", "min-version: 0.8.0")));
        }
    }
}

/// A boundary and every one it uses, through any chain.
fn reach(boundaries: &BTreeMap<String, Sourced<BoundaryDef>>, from: &str) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut left = vec![from.to_owned()];
    while let Some(name) = left.pop() {
        if seen.insert(name.clone()) {
            let uses = &boundaries[&name].value.uses;
            left.extend(uses.iter().map(|used| used.value.clone()));
        }
    }
    seen
}

#[test]
fn our_own_boundaries_follow_the_crates_they_hold() {
    let root = root();
    follow_the_crates(&root, &config(&root));
}

fn follow_the_crates(root: &Path, config: &Loaded) {
    let boundaries = &config.project.boundary;
    let all = crates(root);
    let mut home: BTreeMap<String, String> = BTreeMap::new();
    for (target, keys) in &config.project.target {
        // A lint or typecheck unit is no run, and only a Rust run tests crates.
        let Some(RunKind::Rust(run)) = config.config.runs.get(target).map(|run| &run.kind) else {
            continue;
        };
        let boundary = &keys.value.boundary.as_ref().expect("a boundary").value;
        for package in &run.build.packages {
            assert!(
                all.contains_key(package),
                "{target} names {package}, no crate"
            );
            let other = home.insert(package.clone(), boundary.to_owned());
            assert_eq!(other, None, "two targets test {package}");
        }
    }
    let mut faults = Vec::new();
    for (name, krate) in &all {
        let Some(boundary) = home.get(name) else {
            faults.push(format!("no target tests {name}"));
            continue;
        };
        let paths = &boundaries[boundary].value.paths;
        let inside = |glob: &Sourced<String>| {
            let glob = &glob.value;
            let folder = glob.strip_suffix("/**").unwrap_or(glob);
            Path::new(&krate.folder).starts_with(folder)
        };
        if !paths.iter().any(inside) {
            faults.push(format!("`{boundary}` tests {name} without its folder"));
        }
        let reached = reach(boundaries, boundary);
        for dep in &krate.deps {
            let of = home.get(dep);
            if of.is_some_and(|of| !reached.contains(of)) {
                faults.push(format!(
                    "{name} is built from {dep}, so `{boundary}` must use `{}`",
                    of.expect("a boundary")
                ));
            }
        }
        if !reached.contains("cargo") {
            faults.push(format!("`{boundary}` does not reach `cargo`"));
        }
    }
    assert!(all.len() > 10, "read too few crates");
    assert!(
        faults.is_empty(),
        "the boundaries in .fastgate/:\n{}",
        faults.join("\n")
    );
}
