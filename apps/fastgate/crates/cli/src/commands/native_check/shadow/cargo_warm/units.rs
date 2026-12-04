//! Output tuples and recipe keys for the independently validated Cargo units.

use super::Before;
use super::compiler::{Calls, Compiled, artifact_layout, sidecar};
use super::layout::Layout;
use fastgate_answer::{GuardedRead, Kind, NoLease, Root};
use fastgate_lint::{CargoArtifact, CargoDebuginfo, CargoInventory};
use fastgate_tree::{Digest, Recipe, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

pub(super) struct Unit<'a> {
    pub artifact: &'a CargoArtifact,
    pub weak: Digest,
    pub compiled: Option<Compiled>,
    pub files: BTreeMap<PathBuf, GuardedRead>,
}

impl<'a> Unit<'a> {
    pub(super) fn read(
        parent_recipe: Digest,
        inventory: &CargoInventory,
        artifact: &'a CargoArtifact,
        calls: &Calls<'_>,
        root: &Root,
        before: Option<&Before>,
    ) -> Result<Self, &'static str> {
        let fresh = artifact.fresh.ok_or("Cargo omitted the fresh flag")?;
        let layout = artifact_layout(artifact, inventory).ok_or("unrecognized output layout")?;
        let compiled = if fresh {
            if before.is_none() {
                return Err("no pre-launch artifact snapshot");
            }
            None
        } else {
            Some(Compiled::prove(artifact, inventory, calls, root)?)
        };
        let files = outputs(root, artifact, &layout, fresh.then_some(before).flatten())
            .ok_or("output tuple could not be read at its required cut")?;
        let weak = weak(parent_recipe, artifact, root.path(), &files)
            .ok_or("the Cargo unit recipe could not be represented")?;
        Ok(Self {
            artifact,
            weak,
            compiled,
            files,
        })
    }
}

fn outputs(
    root: &Root,
    artifact: &CargoArtifact,
    layout: &Layout,
    before: Option<&Before>,
) -> Option<BTreeMap<PathBuf, GuardedRead>> {
    let mut paths = BTreeSet::new();
    for output in &artifact.outputs {
        paths.insert(output.clone());
        paths.insert(sidecar(output)?);
    }
    let marker = &layout.marker;
    for dir in &layout.fingerprints {
        for name in [
            marker.clone(),
            format!("dep-{marker}"),
            format!("{marker}.json"),
            format!("output-{marker}"),
            "invoked.timestamp".into(),
        ] {
            let file = dir.join(name);
            let relative = file.strip_prefix(root.path()).ok()?;
            match root.stat(relative) {
                Ok(stamp) if stamp.kind() == Kind::File => {
                    paths.insert(file);
                }
                Err(fastgate_answer::Refused::Errno(why)) if why == rustix::io::Errno::NOENT => {}
                _ => return None,
            }
        }
    }
    paths
        .into_iter()
        .map(|path| {
            let relative = path.strip_prefix(root.path()).ok()?;
            let read = match before {
                Some(before) => before.snapshot.read_unchanged(relative, &NoLease),
                None => root.read(relative, &NoLease),
            }
            .ok()?;
            Some((path, read))
        })
        .collect()
}

pub(super) fn weak(
    parent_recipe: Digest,
    artifact: &CargoArtifact,
    target: &Path,
    files: &BTreeMap<PathBuf, GuardedRead>,
) -> Option<Digest> {
    let mut recipe = Recipe::new();
    let profile = &artifact.profile;
    let debug = match &profile.debuginfo {
        CargoDebuginfo::Unset => Value::Unset,
        CargoDebuginfo::Level(level) => Value::Bytes(vec![*level]),
        CargoDebuginfo::Named(name) => Value::List(vec![name.as_bytes().to_vec()]),
    };
    for (name, value) in [
        ("adapter", text("cargo unit proof v1")),
        ("clippy-recipe", Value::Bytes(parent_recipe.0.to_vec())),
        ("package", text(&artifact.package_id)),
        ("manifest", path_value(&artifact.manifest_path)),
        ("target", text(&artifact.target.name)),
        ("source", path_value(&artifact.target.source)),
        ("edition", text(&artifact.target.edition)),
        ("kind", strings(&artifact.target.kind)),
        ("crate-types", strings(&artifact.target.crate_types)),
        ("features", strings(&artifact.features)),
        ("optimization", text(&profile.opt_level)),
        ("debuginfo", debug),
        (
            "profile-flags",
            Value::Bytes(vec![
                u8::from(profile.debug_assertions),
                u8::from(profile.overflow_checks),
                u8::from(profile.test),
            ]),
        ),
    ] {
        recipe.set(name, value).ok()?;
    }
    let mut outputs = Vec::new();
    for (path, file) in files {
        outputs.push(
            path.strip_prefix(target)
                .ok()?
                .as_os_str()
                .as_bytes()
                .to_vec(),
        );
        outputs.push(file.digest().to_vec());
    }
    recipe
        .set("output-paths-and-bytes", Value::List(outputs))
        .ok()?;
    Some(recipe.weak())
}

fn path_value(path: &Path) -> Value {
    Value::Bytes(path.as_os_str().as_bytes().to_vec())
}

fn text(value: &str) -> Value {
    Value::Bytes(value.as_bytes().to_vec())
}

fn strings(values: impl IntoIterator<Item = impl AsRef<str>>) -> Value {
    Value::List(
        values
            .into_iter()
            .map(|value| value.as_ref().as_bytes().to_vec())
            .collect(),
    )
}
