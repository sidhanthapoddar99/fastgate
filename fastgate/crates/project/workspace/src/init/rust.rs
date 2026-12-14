//! Rust: each Cargo workspace, and each package that no workspace holds.

use super::links::Project;
use super::tree::{folder, resolve, upward, within};
use super::{Scan, blank, text};
use crate::config::keys::target::Runner;
use std::collections::BTreeMap;
use toml::{Table, Value};

type Manifests<'a> = BTreeMap<&'a str, (&'a str, Table)>;

pub(super) fn find(scan: &mut Scan<'_>) {
    let mut manifests = Manifests::new();
    for file in scan.tree.named("Cargo.toml") {
        let read = scan.tree.toml(file);
        if let Some(manifest) = scan.kept(file, read) {
            let mut paths = Vec::new();
            manifest
                .values()
                .for_each(|value| local_paths(value, &mut paths));
            scan.projects.push(Project {
                family: "rust",
                at: folder(file).to_owned(),
                name: None,
                names: Default::default(),
                paths,
            });
            manifests.insert(folder(file), (file, manifest));
        }
    }
    for (at, (file, manifest)) in &manifests {
        let held = |other: &&&str| holder(other, &manifests) == *at;
        let members: Vec<_> = manifests.keys().filter(held).collect();
        if !members.contains(&at) {
            continue;
        }
        // A target without a test is red for ever, and nothing in the manifest tells.
        if members.iter().any(|member| tested(scan, member)) {
            workspace(scan, file, manifest, members.len());
        } else {
            scan.leave(file, "no test function found in its sources");
        }
    }
}

fn workspace(scan: &mut Scan<'_>, file: &str, manifest: &Table, members: usize) {
    let at = folder(file);
    let mut config = blank(Runner::Rust);
    if !at.is_empty() {
        config.manifest = Some(text(file));
        // Cargo and rustup read these from the working folder, not from the manifest's.
        let local = [
            "rust-toolchain.toml",
            "rust-toolchain",
            ".cargo/config.toml",
        ];
        if local.iter().any(|name| scan.tree.has(at, name)) {
            config.cwd = Some(text(at));
        }
    }
    let table = manifest.get("workspace").and_then(Value::as_table);
    let defaults = table.and_then(|table| table.get("default-members"));
    if members > 1 && (manifest.contains_key("package") || defaults.is_some()) {
        // Plain Cargo would skip members here. The glob also takes a member that comes later.
        config.packages = vec![text("*")];
    }
    scan.add("rust", file, config);
}

/// The folder of the workspace that holds the package at `at`, or `at` itself. Cargo takes the
/// nearest workspace above it and refuses a package there that it neither lists nor excludes, so
/// one that is not excluded belongs to it.
fn holder<'a>(at: &'a str, manifests: &Manifests<'a>) -> &'a str {
    let workspace = |dir: &'a str| Some((dir, manifests.get(dir)?.1.get("workspace")?));
    let Some((above, found)) = upward(at).find_map(workspace) else {
        return at;
    };
    let excluded = found.get("exclude").and_then(Value::as_array);
    let excluded = excluded.into_iter().flatten();
    let mut excluded = excluded.filter_map(|path| resolve(above, path.as_str()?));
    if excluded.any(|path| within(at, &path)) {
        at
    } else {
        above
    }
}

/// Whether a source file of the package holds a test. It stops at the first one.
fn tested(scan: &Scan<'_>, at: &str) -> bool {
    let signs = ["#[test]", "::test]", "::test(", "#[rstest]", "#[cfg(test)]"];
    let mut sources = scan.tree.under(at).filter(|file| file.ends_with(".rs"));
    sources.any(|file| {
        let source = scan.tree.read(file).unwrap_or_default();
        signs.iter().any(|sign| source.contains(sign))
    })
}

/// Every `path` in the manifest. One that names a source file leads to no project.
fn local_paths(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Table(table) => {
            out.extend(table.get("path").and_then(Value::as_str).map(str::to_owned));
            table.values().for_each(|value| local_paths(value, out));
        }
        Value::Array(list) => list.iter().for_each(|value| local_paths(value, out)),
        _ => {}
    }
}
