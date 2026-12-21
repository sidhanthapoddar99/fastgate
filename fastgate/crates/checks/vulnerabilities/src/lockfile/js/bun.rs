//! `bun.lock`, JSON with commas at the end of lists.

use super::npm::{NEEDS, names, registry_version};
use crate::lockfile::Lock;
use crate::lockfile::graph::{From, Graph};
use serde_json::{Map, Value};
use std::collections::HashMap;

/// The newest form of the file this program knows.
const NEWEST: u64 = 2;

pub(in crate::lockfile) fn read(text: &str) -> Result<Lock, String> {
    let file: Value =
        jsonc_parser::parse_to_serde_value(text, &jsonc_parser::ParseOptions::default())
            .map_err(|e| format!("it is not JSON: {e}"))?;
    let version = file["lockfileVersion"].as_u64();
    if version.is_none_or(|version| version > NEWEST) {
        return Err("its version is not one fastgate reads".to_owned());
    }
    let empty = Map::new();
    let map = |name: &str| match &file[name] {
        Value::Null => Ok(&empty),
        map => map
            .as_object()
            .ok_or_else(|| format!("its `{name}` is not a list of names")),
    };
    let (workspaces, packages) = (map("workspaces")?, map("packages")?);
    if workspaces.is_empty() {
        return Err("it names no workspace".to_owned());
    }
    let mut graph = Graph::default();
    let mut at = HashMap::new();
    for (path, entry) in packages {
        // The first part is `<real name>@<version>`, or another place after the `@`.
        let spec = entry[0].as_str().unwrap_or_default();
        let (name, version) =
            split(spec).ok_or_else(|| format!("it holds `{path}` without a version"))?;
        let from = match () {
            () if registry_version(version) => From::Registry,
            () if version.starts_with("workspace:") => From::Project,
            () => From::Elsewhere,
        };
        at.insert(path.as_str(), graph.add(name, version, from));
    }
    for (path, entry) in packages {
        // A Git package has one part fewer before its needs.
        let needs = (entry.as_array().into_iter().flatten()).find(|part| part.is_object());
        for need in needs.into_iter().flat_map(|needs| names(needs, &NEEDS)) {
            match nearest(&at, path, need) {
                Some(to) => graph.link(at[path.as_str()], to, false),
                None if needs.is_some_and(|needs| !needs["dependencies"][need].is_null()) => {
                    graph.lose();
                }
                None => {}
            }
        }
    }
    let mut members = Vec::new();
    for (folder, workspace) in workspaces {
        let name = workspace["name"].as_str().unwrap_or_default();
        let by = graph.add(name, "", From::Project);
        // A package can have the name of the project itself, whose own needs are at the top.
        let start = if folder.is_empty() { "" } else { name };
        for (fields, development) in [(&NEEDS[..], false), (&["devDependencies"][..], true)] {
            for need in names(workspace, fields) {
                match nearest(&at, start, need) {
                    Some(to) => graph.link(by, to, development),
                    None if !workspace["dependencies"][need].is_null() => graph.lose(),
                    None => {}
                }
            }
        }
        members.push(folder.clone());
    }
    Ok(graph.lock(Some(members)))
}

/// The name and the rest of `name@rest`. A scoped name starts with an `@` of its own.
pub(in crate::lockfile) fn split(spec: &str) -> Option<(&str, &str)> {
    let at = spec.get(1..)?.find('@')? + 1;
    Some((&spec[..at], &spec[at + 1..]))
}

/// The copy of `need` that the package at `path` gets: the one nested deepest on its way, else the
/// one at the top.
fn nearest(at: &HashMap<&str, usize>, path: &str, need: &str) -> Option<usize> {
    let mut path = path;
    while !path.is_empty() {
        if let Some(found) = at.get(format!("{path}/{need}").as_str()) {
            return Some(*found);
        }
        let end = path.rfind('/').unwrap_or(0);
        // The `/` inside a scoped name does not end a step.
        path = match path[..end].rfind('/').map_or(0, |start| start + 1) {
            start if path[start..end].starts_with('@') => path[..start].trim_end_matches('/'),
            _ => &path[..end],
        };
    }
    at.get(need).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packages_are_read_with_nested_copies_and_workspaces() {
        let lock = read(
            r#"{
  "lockfileVersion": 1,
  "workspaces": {
    "": { "name": "app", "dependencies": { "@s/web": "^1" }, "devDependencies": { "test": "^1", "lib": "workspace:*" } },
    "packages/lib": { "name": "lib", "dependencies": { "deep": "^1" }, },
  },
  "packages": {
    "@s/web": ["@s/web@1.0.0", "", { "dependencies": { "deep": "^2" } }, "sha512-x"],
    "@s/web/deep": ["deep@2.0.0", "", {}, "sha512-x"],
    "alias": ["real@3.0.0", "", {}, "sha512-x"],
    "deep": ["deep@1.0.0", "", {}, "sha512-x"],
    "git": ["git@github:a/b#abc", {}, "x"],
    "lib": ["lib@workspace:packages/lib"],
    "test": ["test@1.0.0", "", { "peerDependencies": { "deep": "*" } }, "sha512-x"],
  },
}"#,
        )
        .expect("reads");
        let seen: Vec<_> = (lock.packages.iter())
            .map(|p| {
                (
                    p.name.as_str(),
                    p.version.as_str(),
                    p.development,
                    p.by.as_deref(),
                )
            })
            .collect();
        let expected = [
            ("@s/web", "1.0.0", false, Some("@s/web")),
            ("deep", "1.0.0", false, Some("deep")),
            ("deep", "2.0.0", false, Some("@s/web")),
            ("real", "3.0.0", false, None),
            ("test", "1.0.0", true, Some("test")),
        ];
        assert_eq!(seen, expected);
        assert_eq!(lock.elsewhere, 1);
        assert_eq!(
            lock.members,
            Some(vec![String::new(), "packages/lib".to_owned()])
        );
        assert!(read("{}").is_err() && read("{").is_err());
    }
}
