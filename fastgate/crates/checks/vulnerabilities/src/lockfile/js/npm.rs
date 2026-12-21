//! `package-lock.json` and `npm-shrinkwrap.json`, from npm 7 on.

use crate::lockfile::Lock;
use crate::lockfile::graph::{From, Graph};
use serde_json::Value;
use std::collections::HashMap;

/// The fields of a package that name what it needs to run.
pub(in crate::lockfile) const NEEDS: [&str; 3] =
    ["dependencies", "optionalDependencies", "peerDependencies"];

/// The names in the maps `fields` of `of`.
pub(in crate::lockfile) fn names<'a>(
    of: &'a Value,
    fields: &'a [&str],
) -> impl Iterator<Item = &'a str> {
    let maps = fields
        .iter()
        .filter_map(|field| of.get(*field)?.as_object());
    maps.flat_map(|map| map.keys().map(String::as_str))
}

/// Whether the text is a version, and not an address or a folder.
pub(in crate::lockfile) fn registry_version(text: &str) -> bool {
    text.starts_with(|first: char| first.is_ascii_digit()) && !text.contains([':', '/'])
}

const FOLDER: &str = "node_modules/";

pub(in crate::lockfile) fn read(text: &str) -> Result<Lock, String> {
    let file: Value = serde_json::from_str(text).map_err(|e| format!("it is not JSON: {e}"))?;
    let Some(packages) = file["packages"].as_object() else {
        return Err("npm 6 wrote it; npm 7 or later writes one fastgate reads".to_owned());
    };
    let mut graph = Graph::default();
    let (mut at, mut members, mut links) = (HashMap::new(), Vec::new(), Vec::new());
    for (path, entry) in packages {
        let Some(folder) = path.rfind(FOLDER) else {
            // The project's own folder, or one of its workspaces.
            at.insert(path.as_str(), graph.add(path, "", From::Project));
            members.push(path.clone());
            continue;
        };
        if entry["link"] == true {
            links.push((path, entry["resolved"].as_str().unwrap_or_default()));
            continue;
        }
        let own = &path[folder + FOLDER.len()..];
        let name = entry["name"].as_str().unwrap_or(own);
        let version = entry["version"].as_str().unwrap_or_default();
        let resolved = entry["resolved"].as_str().unwrap_or_default();
        let elsewhere = resolved.starts_with("git") || resolved.starts_with("file:");
        let from = match registry_version(version) && !elsewhere {
            true => From::Registry,
            false => From::Elsewhere,
        };
        at.insert(path.as_str(), graph.add(name, version, from));
    }
    // A link leads to a workspace, which is there under its own folder.
    for (path, folder) in links {
        if let Some(&to) = at.get(folder) {
            at.insert(path, to);
        }
    }
    for (path, entry) in packages {
        let Some(&by) = at.get(path.as_str()) else {
            continue;
        };
        for (fields, development) in [(&NEEDS[..], false), (&["devDependencies"][..], true)] {
            for need in names(entry, fields) {
                match nearest(&at, path, need) {
                    Some(to) => graph.link(by, to, development),
                    // npm leaves out what is optional and does not fit the machine.
                    None if !entry["dependencies"][need].is_null() => graph.lose(),
                    None => {}
                }
            }
        }
    }
    Ok(graph.lock(Some(members)))
}

/// The copy of `need` that Node finds from the folder `path`: in its own `node_modules`, else in
/// that of a folder above.
fn nearest(at: &HashMap<&str, usize>, path: &str, need: &str) -> Option<usize> {
    let mut folder = path;
    loop {
        let candidate = match folder {
            "" => format!("{FOLDER}{need}"),
            folder => format!("{folder}/{FOLDER}{need}"),
        };
        if let Some(found) = at.get(candidate.as_str()) {
            return Some(*found);
        }
        if folder.is_empty() {
            return None;
        }
        folder = folder.rsplit_once('/').map_or("", |(above, _)| above);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packages_are_read_with_nested_copies_and_workspaces() {
        let lock = read(
            r#"{ "lockfileVersion": 3, "packages": {
  "": { "name": "app", "dependencies": { "web": "^1", "lib": "*" }, "devDependencies": { "test": "^1" } },
  "packages/lib": { "version": "0.1.0", "dependencies": { "deep": "^1" } },
  "node_modules/lib": { "resolved": "packages/lib", "link": true },
  "node_modules/web": { "version": "1.0.0", "resolved": "https://registry.npmjs.org/web/-/web-1.0.0.tgz", "dependencies": { "deep": "^2" } },
  "node_modules/web/node_modules/deep": { "version": "2.0.0" },
  "node_modules/deep": { "version": "1.0.0" },
  "node_modules/alias": { "name": "real", "version": "3.0.0" },
  "node_modules/fork": { "version": "1.0.0", "resolved": "git+ssh://git@github.com/a/b.git#abc" },
  "node_modules/test": { "version": "1.0.0", "dev": true, "dependencies": { "fork": "*" } }
} }"#,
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
            ("deep", "1.0.0", false, Some("deep")),
            ("deep", "2.0.0", false, Some("web")),
            ("real", "3.0.0", false, None),
            ("test", "1.0.0", true, Some("test")),
            ("web", "1.0.0", false, Some("web")),
        ];
        assert_eq!(seen, expected);
        assert_eq!(lock.elsewhere, 1);
        assert_eq!(
            lock.members,
            Some(vec![String::new(), "packages/lib".to_owned()])
        );
        let old = read(r#"{ "lockfileVersion": 1, "dependencies": {} }"#);
        assert!(old.expect_err("npm 6").contains("npm 6"));
    }
}
