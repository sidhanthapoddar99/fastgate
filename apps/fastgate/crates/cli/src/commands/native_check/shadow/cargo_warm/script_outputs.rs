//! Read build-script run records and complete retained OUT_DIR trees through the pinned root.

use super::{Before, layout};
use fastgate_answer::{ArtifactSnapshot, GuardedRead, NoLease};
use fastgate_lint::CargoBuildScript;
use fastgate_observe::{CargoScriptRole, CargoScripts};
use fastgate_tree::{Digest, Recipe, Value};
use std::{
    collections::BTreeMap,
    path::{Component, Path, PathBuf},
};

mod dependencies;

#[cfg(test)]
mod tests;

const RUN_FILES: [&str; 2] = ["stdout", "root-output"];
const RUN_FINGERPRINTS: [&str; 2] = [
    "run-build-script-build-script-build",
    "run-build-script-build-script-build.json",
];

pub(super) fn snapshot_inputs(snapshot: &ArtifactSnapshot) -> BTreeMap<PathBuf, GuardedRead> {
    snapshot
        .entries()
        .filter(|(path, _)| run_input(path))
        .filter_map(|(path, _)| {
            let read = snapshot.read_unchanged(path, &NoLease).ok()?;
            Some((path.to_owned(), read))
        })
        .collect()
}

fn run_input(path: &Path) -> bool {
    let parts: Vec<_> = path.components().collect();
    let [
        Component::Normal(profile),
        Component::Normal(build),
        Component::Normal(package),
        Component::Normal(hash),
        Component::Normal(directory),
        Component::Normal(name),
    ] = parts.as_slice()
    else {
        return false;
    };
    *profile == "debug"
        && *build == "build"
        && package.to_str().is_some_and(layout::cargo_name)
        && hash.to_str().is_some_and(layout::valid_hash)
        && name.to_str().is_some_and(|name| {
            *directory == "run" && RUN_FILES.contains(&name)
                || *directory == "fingerprint" && RUN_FINGERPRINTS.contains(&name)
        })
}

/// Identifies a retained execution without using Cargo's report to assert that it ran.
pub(super) fn retained(
    script: &CargoBuildScript,
    scripts: &CargoScripts,
    before: &Before,
) -> Result<Option<Digest>, &'static str> {
    if scripts.execs.iter().any(|exec| {
        exec.role == CargoScriptRole::Execute
            && exec
                .environment
                .as_ref()
                .and_then(|env| env.out_dir.as_ref())
                == Some(&script.out_dir)
    }) {
        return Ok(None);
    }
    if scripts.execs.iter().any(|exec| {
        exec.role == CargoScriptRole::Execute
            && exec
                .environment
                .as_ref()
                .is_none_or(|env| env.out_dir.is_none())
    }) {
        return Err("a script executed without a complete output directory binding");
    }
    let retained = retained_outputs(
        &script.out_dir,
        &before.root,
        &before.snapshot,
        &before.script_inputs,
    )?;
    dependencies::read(&before.root, &script.out_dir, &before.script_inputs)?;
    Ok(Some(retained))
}

fn retained_outputs(
    output: &Path,
    target: &Path,
    snapshot: &ArtifactSnapshot,
    previous: &BTreeMap<PathBuf, GuardedRead>,
) -> Result<Digest, &'static str> {
    let out = output
        .strip_prefix(target)
        .map_err(|_| "OUT_DIR is outside the authenticated target")?;
    let sibling = out.parent().ok_or("OUT_DIR has no run directory")?;
    let paths = RUN_FILES.map(|name| sibling.join("run").join(name));
    let root_output = Digest::of(output.as_os_str().as_encoded_bytes());
    let fingerprints = RUN_FINGERPRINTS.map(|name| sibling.join("fingerprint").join(name));
    let mut bytes = Vec::new();
    for file in paths.into_iter().chain(fingerprints) {
        let when_launched = previous
            .get(&file)
            .ok_or("the old run inputs could not be verified")?;
        let at_retirement = snapshot
            .read_unchanged(&file, &NoLease)
            .map_err(|_| "a retained run input changed")?;
        if when_launched.stamp() != at_retirement.stamp()
            || when_launched.digest() != at_retirement.digest()
        {
            return Err("a retained run input changed");
        }
        if file.ends_with("root-output") && at_retirement.digest() != &root_output.0 {
            return Err("the retained run names another OUT_DIR");
        }
        record_file(&mut bytes, &file, Some(&at_retirement));
    }
    let tree = snapshot
        .output_tree(out, &NoLease)
        .map_err(|_| "the retained OUT_DIR tree changed")?;
    for (path, read) in tree {
        record_file(&mut bytes, &path, read.as_ref());
    }
    let mut recipe = Recipe::new();
    recipe
        .set("cargo-script-retained-output-v1", Value::List(bytes))
        .map_err(|_| "retained outputs exceeded their recipe limits")?;
    Ok(recipe.weak())
}

fn record_file(bytes: &mut Vec<Vec<u8>>, path: &Path, read: Option<&GuardedRead>) {
    bytes.push(path.as_os_str().as_encoded_bytes().to_vec());
    bytes.push(read.map_or_else(Vec::new, |read| read.digest().to_vec()));
}
