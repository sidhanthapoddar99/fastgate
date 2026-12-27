//! What each first-party unit of a guarded build read, gathered per package and then per target.

use super::Session;
use super::discover::canonical_member;
use super::state::{InputRecord, UnitRecord};
use crate::metadata::runner::Metadata;
use fastgate_base::hex;
use fastgate_reuse::compiled::{CompiledDigest, CompiledInputs};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// What the units of each package read, by package root.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct ObservedInputs {
    by_package: BTreeMap<PathBuf, CompiledInputs>,
    #[serde(default)]
    pub(crate) scripts: Option<fastgate_reuse::compiled::Scripts>,
    output_dirs: BTreeSet<PathBuf>,
    /// Why nothing at all may rest on this build.
    refusal: Option<String>,
}

impl ObservedInputs {
    /// What one target's build read: every package of the call but those in `others`.
    pub(crate) fn into_compiled_inputs(self, others: &BTreeSet<PathBuf>) -> CompiledInputs {
        let mut all = CompiledInputs {
            refusal: self.refusal,
            output_dirs: self.output_dirs,
            ..CompiledInputs::default()
        };
        let roots: BTreeSet<PathBuf> = self.by_package.keys().cloned().collect();
        for (package, inputs) in self.by_package {
            if others.contains(&package) {
                all.peer_files.extend(inputs.files.into_keys());
            } else {
                all.borrowed.extend(borrowed(&package, &inputs, &roots));
                all.merge(inputs);
                all.packages.insert(package);
            }
        }
        if others.is_empty() {
            all.scripts = self.scripts;
        }
        all
    }
}

/// The files that `package` named and that lie in another of the packages in `roots`.
fn borrowed(package: &Path, inputs: &CompiledInputs, roots: &BTreeSet<PathBuf>) -> Vec<PathBuf> {
    let elsewhere = |path: &&PathBuf| {
        let path = fastgate_base::path::lexical(path);
        let holder = path.ancestors().skip(1).find(|dir| roots.contains(*dir));
        holder.is_some_and(|holder| holder != package)
    };
    let named = inputs.files.keys();
    let named = named.filter(|path| !inputs.by_default.contains(*path));
    named.filter(elsewhere).cloned().collect()
}

/// What one recorded unit read. An input the guard could not read leaves nothing to compare.
pub(super) fn unit_read(record: &UnitRecord) -> CompiledInputs {
    let mut read = CompiledInputs {
        env_vars: record.env.clone(),
        ..CompiledInputs::default()
    };
    if !record.named {
        read.by_default = record.inputs.keys().cloned().collect();
    }
    for (path, entry) in &record.inputs {
        let digest = match entry {
            InputRecord::Absent => Some(CompiledDigest::Absent),
            InputRecord::Dir => Some(CompiledDigest::Dir),
            InputRecord::Link { target } => Some(CompiledDigest::Link(target.clone())),
            InputRecord::File { sha256, .. } => hex::decode32(sha256).map(CompiledDigest::File),
            InputRecord::Unreadable => None,
        };
        match digest {
            Some(digest) => {
                read.files.insert(path.clone(), digest);
            }
            None => {
                let why = format!("{} could not be read", path.display());
                read.refusal.get_or_insert(why);
            }
        }
    }
    read
}

impl Session {
    /// Everything the units of this session read, as their records have it.
    pub(crate) fn observed_inputs(&self) -> ObservedInputs {
        let mut by_package: BTreeMap<PathBuf, CompiledInputs> = BTreeMap::new();
        for (package, read) in self.observed.values() {
            by_package
                .entry(package.clone())
                .or_default()
                .merge(read.clone());
        }
        let mut refusal = self.observed_refusal.clone();
        ObservedInputs {
            by_package,
            scripts: self.scripts(&mut refusal),
            output_dirs: self.outputs.dirs.iter().cloned().collect(),
            refusal,
        }
    }

    /// Keeps why a compiled unit has no record, so no pass rests on what it may have read.
    pub(super) fn unit_not_recorded(&mut self, key: PathBuf, package: PathBuf, why: String) {
        let read = CompiledInputs {
            refusal: Some(why),
            ..CompiledInputs::default()
        };
        self.observed.insert(key, (package, read));
    }
}

/// The workspace members that the packages `own` do not reach through a path dependency, so a build
/// shared with other targets compiled them for those targets. A member that a `[patch]` table names
/// is reached, because it can stand in for a dependency of any package.
pub(crate) fn other_members(metadata: &Metadata, own: &BTreeSet<String>) -> BTreeSet<PathBuf> {
    let workspace = &metadata.workspace_root;
    let canonical = fastgate_base::path::canonical(workspace);
    let root = canonical.as_deref().unwrap_or(workspace);
    let folder = |path: &Path| canonical_member(workspace, root, path);
    let mut members = BTreeMap::new();
    let mut pending = super::discover::patch_paths(root);
    for package in &metadata.packages {
        if let Some(dir) = package.manifest_path.parent().map(folder) {
            if own.contains(&package.id) {
                pending.push(dir.clone());
            }
            members.insert(dir, package);
        }
    }
    // A local package outside the workspace leads no further: the pass key refuses one that depends
    // on another local package.
    while let Some(dir) = pending.pop() {
        let Some(package) = members.remove(&dir) else {
            continue;
        };
        let paths = package.dependencies.iter().filter_map(|d| d.path.as_ref());
        pending.extend(paths.map(|path| folder(path)));
    }
    members.into_keys().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn metadata(root: &Path, packages: &[(&str, &[&str])]) -> Metadata {
        let packages: Vec<_> = packages
            .iter()
            .map(|(name, deps)| {
                let deps: Vec<_> = deps
                    .iter()
                    .map(|dep| serde_json::json!({"name": dep, "path": root.join(dep)}))
                    .collect();
                serde_json::json!({
                    "id": name, "name": name, "version": "0.1.0", "targets": [],
                    "manifest_path": root.join(name).join("Cargo.toml"), "dependencies": deps,
                })
            })
            .collect();
        serde_json::from_value(serde_json::json!({
            "packages": packages, "workspace_members": [], "workspace_default_members": [],
            "workspace_root": root, "target_directory": root.join("target"),
        }))
        .unwrap()
    }

    #[test]
    fn a_shared_build_leaves_out_only_members_the_target_cannot_reach() {
        let dir = tempfile::tempdir().unwrap();
        let root = fastgate_base::path::canonical(dir.path()).unwrap();
        let packages: [(&str, &[&str]); 6] = [
            ("a", &["direct"]),
            ("direct", &["below"]),
            ("below", &[]),
            ("patched", &["under-patch"]),
            ("under-patch", &[]),
            ("other", &["below"]),
        ];
        for (name, _) in &packages {
            fs::create_dir(root.join(name)).unwrap();
        }
        let manifest = "[workspace]\n[patch.crates-io]\nserde = { path = 'patched' }\n";
        fs::write(root.join("Cargo.toml"), manifest).unwrap();
        let others = other_members(&metadata(&root, &packages), &BTreeSet::from(["a".into()]));
        assert_eq!(others, BTreeSet::from([root.join("other")]));
    }

    #[test]
    fn a_file_that_a_package_names_in_another_one_is_borrowed() {
        let ours = [
            "/ws/a/src/lib.rs",
            "/ws/notes",
            "/ws/a/src/../../b/shared.rs",
        ];
        let theirs = ["/ws/b/shared.rs", "/ws/a/inner/lib.rs", "/ws/a/watched"];
        let read = |paths: [&str; 3]| CompiledInputs {
            files: paths.map(|path| (path.into(), CompiledDigest::Dir)).into(),
            by_default: BTreeSet::from(["/ws/a/watched".into()]),
            ..CompiledInputs::default()
        };
        let build = ObservedInputs {
            by_package: BTreeMap::from([
                ("/ws/a".into(), read(ours)),
                ("/ws/a/inner".into(), CompiledInputs::default()),
                ("/ws/b".into(), read(theirs)),
            ]),
            ..ObservedInputs::default()
        };
        let borrowed = |others| build.clone().into_compiled_inputs(&others).borrowed;
        let both = [ours[2].into(), theirs[1].into()];
        assert_eq!(borrowed(BTreeSet::new()), both.into());
        assert_eq!(
            borrowed([PathBuf::from("/ws/b")].into()),
            [ours[2].into()].into()
        );
    }

    #[test]
    fn a_unit_with_no_record_or_two_states_of_one_file_refuses_a_pass() {
        let file = |digest| CompiledInputs {
            files: BTreeMap::from([(PathBuf::from("/ws/v.in"), CompiledDigest::File(digest))]),
            ..CompiledInputs::default()
        };
        let build = |other: CompiledInputs| ObservedInputs {
            by_package: BTreeMap::from([
                (PathBuf::from("/ws/a"), file([1; 32])),
                (PathBuf::from("/ws/b"), other),
            ]),
            ..ObservedInputs::default()
        };
        let none = BTreeSet::new();
        let b = BTreeSet::from([PathBuf::from("/ws/b")]);
        let both = build(file([1; 32]));
        let own = both.clone().into_compiled_inputs(&b).packages;
        assert_eq!(own, [PathBuf::from("/ws/a")].into());
        assert_eq!(both.into_compiled_inputs(&none).refusal, None);
        for other in [
            file([2; 32]),
            CompiledInputs {
                refusal: Some("no record".to_owned()),
                ..CompiledInputs::default()
            },
        ] {
            assert!(
                build(other.clone())
                    .into_compiled_inputs(&none)
                    .refusal
                    .is_some()
            );
            // Another target's package is not this target's trouble.
            assert_eq!(build(other).into_compiled_inputs(&b).refusal, None);
        }
    }
}
