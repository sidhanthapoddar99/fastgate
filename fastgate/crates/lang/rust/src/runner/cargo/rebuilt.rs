//! Adds the test programs to what a build compiled, from the executable stamps already taken for
//! launch checks and shared builds.

use super::{Binary, BuildMessages, Built, Metadata, rust_binary_id};
use crate::runner::shared;
use fastgate_base::rebuilt::Rebuilt;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

impl BuildMessages {
    pub(in crate::runner) fn group_programs(
        &self,
        metadata: &Metadata,
        build: &shared::Built,
    ) -> Vec<Rebuilt> {
        let made = build.made.rebuilt.iter().map(|made| Rebuilt {
            programs: self.measured(metadata, &build.made.files),
            ..made.clone()
        });
        made.collect()
    }

    fn measured(
        &self,
        metadata: &Metadata,
        files: &BTreeMap<PathBuf, Value>,
    ) -> BTreeMap<String, u64> {
        let mut programs = BTreeMap::new();
        for artifact in &self.artifacts {
            if artifact.fresh != Some(false) || !artifact.is_test() {
                continue;
            }
            let Some(path) = &artifact.executable else {
                continue;
            };
            let Some(size) = files.get(path).and_then(|stamp| stamp["size"].as_u64()) else {
                continue;
            };
            let Some(package) = metadata.find(&artifact.package_id) else {
                continue;
            };
            let Some(kind) = artifact.target.kind.first() else {
                continue;
            };
            let name = rust_binary_id(&package.name, &artifact.target.name, kind);
            if !name.is_empty() {
                programs.insert(name, size);
            }
        }
        programs
    }
}

/// An unshared build takes its stamps only when it prepares the binaries to run.
pub(in crate::runner) fn measure_programs(built: &mut Built, binaries: &[Arc<Binary>]) {
    if built.shared.is_some() {
        return;
    }
    let Some(made) = built.rebuilt.first_mut() else {
        return;
    };
    for binary in binaries.iter().filter(|binary| binary.rebuilt) {
        if let Some(original) = &binary.original {
            made.programs.insert(binary.id.clone(), original.size());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_explicitly_rebuilt_harnesses_with_sizes_count() {
        let metadata: Metadata = serde_json::from_value(json!({
            "packages":[{"name":"lib","id":"pkg","version":"1","targets":[], "manifest_path":"Cargo.toml"}],
            "workspace_root":"/w", "workspace_default_members":[], "target_directory":"/w/target"
        })).unwrap();
        let mut build = BuildMessages::default();
        let mut files = BTreeMap::new();
        for (name, fresh, test) in [
            ("made", Some(false), true),
            ("kept", Some(true), true),
            ("old", None, true),
            ("tool", Some(false), false),
        ] {
            files.insert(PathBuf::from(name), json!({"size": 55}));
            build.artifacts.push(
                serde_json::from_value(json!({
                    "package_id":"pkg", "manifest_path":"Cargo.toml", "executable":name,
                    "target":{"name":name, "kind":[if test { "test" } else { "bin" }]},
                    "profile":{"test":test}, "fresh":fresh,
                }))
                .unwrap(),
            );
        }
        let result = build.measured(&metadata, &files);
        assert_eq!(result, [("lib::made".to_owned(), 55)].into());
        files.remove(&PathBuf::from("made"));
        assert!(build.measured(&metadata, &files).is_empty());
    }
}
