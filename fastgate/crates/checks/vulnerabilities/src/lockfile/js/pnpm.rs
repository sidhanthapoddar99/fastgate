//! `pnpm-lock.yaml` of pnpm 8 (version 6), of pnpm 9 and later (version 9), and version 13.

use super::bun::split;
use super::npm::registry_version;
use crate::lockfile::Lock;
use crate::lockfile::graph::{From, Graph};
use serde_json::{Map, Value};
use std::collections::HashMap;

pub(in crate::lockfile) fn read(text: &str) -> Result<Lock, String> {
    let file = crate::lockfile::yaml::read(text)?;
    let version = file["lockfileVersion"].as_str().unwrap_or_default();
    if !["6", "9", "13"].contains(&version.split('.').next().unwrap_or_default()) {
        return Err(format!("its version `{version}` is not one fastgate reads"));
    }
    let empty = Map::new();
    // Version 9 keeps each package with its peers apart from what the registry says of it.
    let packages = match (&file["snapshots"], &file["packages"]) {
        (Value::Null, Value::Null) => &empty,
        (Value::Null, map) | (map, _) => map
            .as_object()
            .ok_or("its packages are not a list of names")?,
    };
    let (mut graph, mut at) = (Graph::default(), HashMap::new());
    for key in packages.keys() {
        let spec = key.trim_start_matches('/');
        // No version holds a `_`, which starts the hash of a patch.
        let plain = spec.split('(').next().unwrap_or(spec);
        let plain = plain.split("_patch_hash").next().unwrap_or(plain);
        let (name, version, from) = match split(plain) {
            Some((name, version)) if registry_version(version) => (name, version, From::Registry),
            Some((name, version)) => (name, version, From::Elsewhere),
            // One from an address has that address as its key.
            None if !key.starts_with('/') && plain.contains(['/', ':']) => {
                (plain, "", From::Elsewhere)
            }
            None => return Err(format!("it holds `{key}` without a version")),
        };
        at.insert(spec, graph.add(name, version, from));
    }
    let link = |graph: &mut Graph, by: usize, needs: &Value, development: bool| {
        for (name, need) in needs.as_object().into_iter().flatten() {
            // Version 13 leaves out the version where the project asks for exactly that one.
            let version = (need.as_str().or(need["version"].as_str()))
                .or(need["specifier"].as_str())
                .unwrap_or_default();
            // An alias names the real package before the version.
            let version = version.trim_start_matches('/').trim_start_matches("npm:");
            let to = at
                .get(version)
                .or_else(|| at.get(format!("{name}@{version}").as_str()));
            match to {
                Some(to) => graph.link(by, *to, development),
                None if development || local(version) => {}
                None => graph.lose(),
            }
        }
    };
    for (key, entry) in packages {
        let by = at[key.trim_start_matches('/')];
        for field in ["dependencies", "optionalDependencies"] {
            link(&mut graph, by, &entry[field], false);
        }
    }
    // A project of one package in version 6 has its needs at the top.
    let alone;
    let importers = match (file["importers"].as_object()).or(file["projects"].as_object()) {
        Some(importers) => importers,
        None => {
            alone = Map::from_iter([(".".to_owned(), file.clone())]);
            &alone
        }
    };
    let mut members = Vec::new();
    for (folder, importer) in importers {
        let by = graph.add(folder, "", From::Project);
        for (field, development) in [
            ("dependencies", false),
            ("optionalDependencies", false),
            ("devDependencies", true),
        ] {
            link(&mut graph, by, &importer[field], development);
        }
        members.push(crate::lockfile::member(folder));
    }
    Ok(graph.lock(Some(members)))
}

/// Whether a need is a folder of the project, which is read as a part of its own.
fn local(version: &str) -> bool {
    ["link:", "workspace:"]
        .iter()
        .any(|kind| version.starts_with(kind))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(lock: &Lock) -> Vec<(&str, &str, bool, Option<&str>)> {
        (lock.packages.iter())
            .map(|p| {
                (
                    p.name.as_str(),
                    p.version.as_str(),
                    p.development,
                    p.by.as_deref(),
                )
            })
            .collect()
    }

    const EXPECTED: [(&str, &str, bool, Option<&str>); 4] = [
        ("@s/web", "1.0.0", false, Some("@s/web")),
        ("deep", "2.0.0", false, Some("@s/web")),
        ("real", "3.0.0", false, Some("real")),
        ("test", "1.0.0", true, Some("test")),
    ];

    #[test]
    fn version_9_is_read_through_its_snapshots() {
        let lock = read(
            r"
lockfileVersion: '9.0'
importers:
  .:
    dependencies:
      '@s/web': {specifier: ^1, version: 1.0.0(deep@2.0.0)}
      alias: {specifier: npm:real@3, version: real@3.0.0}
      lib: {specifier: workspace:*, version: link:packages/lib}
    devDependencies:
      test: {specifier: ^1, version: 1.0.0}
  packages/lib: {}
packages:
  '@s/web@1.0.0': {resolution: {integrity: x}}
snapshots:
  '@s/web@1.0.0(deep@2.0.0)':
    dependencies:
      deep: 2.0.0
  deep@2.0.0: {}
  fork@https://codeload.github.com/a/b/tar.gz/abc: {}
  real@3.0.0: {}
  test@1.0.0:
    dependencies:
      fork: https://codeload.github.com/a/b/tar.gz/abc
",
        )
        .expect("reads");
        assert_eq!(seen(&lock), EXPECTED);
        assert_eq!(lock.elsewhere, 1);
        assert_eq!(
            lock.members,
            Some(vec![String::new(), "packages/lib".to_owned()])
        );
    }

    #[test]
    fn version_6_is_read_with_and_without_importers() {
        let lock = read(
            r"
lockfileVersion: '6.0'
dependencies:
  '@s/web': {specifier: ^1, version: 1.0.0(deep@2.0.0)}
  alias: {specifier: npm:real@3, version: /real@3.0.0}
devDependencies:
  test: {specifier: ^1, version: 1.0.0}
packages:
  /@s/web@1.0.0(deep@2.0.0):
    dependencies: {deep: 2.0.0}
  /deep@2.0.0: {dev: false}
  /real@3.0.0: {dev: false}
  /test@1.0.0: {dev: true}
",
        )
        .expect("reads");
        assert_eq!(seen(&lock), EXPECTED);
        assert!(read("lockfileVersion: 5.4").is_err());
    }

    #[test]
    fn version_13_keeps_everything_of_a_package_in_one_place() {
        let text = |catalog: &str| {
            format!(
                r#"---
lockfileVersion: '9.0'
packages: {{}}
---
{{
	"lockfileVersion": "13.0",
	"projects": {{
		".": {{
			"dependencies": {{
				"@s/web": {{"specifier": "^1", "version": "1.0.0"}},
				"alias": "npm:real@3.0.0",
				"lib": "workspace:*",{catalog}
			}},
			"devDependencies": {{"test": {{"specifier": "1.0.0", "with": {{}}}}}},
		}},
		"packages/lib": {{}},
	}},
	"packages": {{
		"@s/web@1.0.0": {{"integrity": "x", "dependencies": {{"deep": "2.0.0"}}}},
		"deep@2.0.0": {{"integrity": "x"}},
		"fork@https://codeload.github.com/a/b/tar.gz/abc": {{}},
		"real@3.0.0": {{"integrity": "x"}},
		"test@1.0.0": {{"integrity": "x"}},
	}},
}}
"#
            )
        };
        let lock = read(&text("")).expect("reads");
        assert_eq!(seen(&lock), EXPECTED);
        assert_eq!(lock.elsewhere, 1);
        // A catalog's version is not followed, so nothing may be called development's alone.
        let lock = read(&text("\n\"other\": \"catalog:\",")).expect("reads");
        assert!(lock.packages.iter().all(|package| !package.development));
    }
}
