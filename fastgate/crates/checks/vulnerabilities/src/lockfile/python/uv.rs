//! `uv.lock`.

use crate::lockfile::Lock;
use crate::lockfile::graph::{From, Graph, Names};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Component, Path};

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct File {
    version: u32,
    #[serde(default)]
    package: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Entry {
    name: String,
    /// Missing where the project works its own version out while it builds.
    #[serde(default)]
    version: String,
    #[serde(default)]
    source: BTreeMap<String, toml::Value>,
    #[serde(default)]
    dependencies: Vec<Need>,
    #[serde(default)]
    optional_dependencies: BTreeMap<String, Vec<Need>>,
    #[serde(default)]
    dev_dependencies: BTreeMap<String, Vec<Need>>,
}

#[derive(Deserialize)]
struct Need {
    name: String,
    /// Only where the lockfile holds more than one version of the name.
    version: Option<String>,
}

pub(in crate::lockfile) fn read(text: &str) -> Result<Lock, String> {
    let file: File = toml::from_str(text).map_err(|e| e.message().to_owned())?;
    if file.version != 1 {
        return Err(format!(
            "its version {} is not one fastgate reads",
            file.version
        ));
    }
    let (mut graph, mut names) = (Graph::default(), Names::default());
    let mut members = Vec::new();
    for entry in &file.package {
        let folder = ["editable", "virtual", "directory"]
            .iter()
            .find_map(|kind| {
                let folder = entry.source.get(*kind)?.as_str()?;
                // A folder outside the lockfile's own is another project's.
                let path = Path::new(folder);
                let up = path.components().any(|part| part == Component::ParentDir);
                let outside = path.is_absolute() || up;
                (!outside).then(|| crate::lockfile::member(folder))
            });
        let from = if entry.source.contains_key("registry") {
            From::Registry
        } else if let Some(folder) = folder {
            members.push(folder);
            From::Project
        } else {
            From::Elsewhere
        };
        if from == From::Registry && entry.version.is_empty() {
            return Err(format!("it holds `{}` without a version", entry.name));
        }
        let at = graph.add(&entry.name, &entry.version, from);
        names.add(&entry.name, &entry.version, at);
    }
    for (by, entry) in file.package.iter().enumerate() {
        let optional = entry.optional_dependencies.values().flatten();
        let always = entry
            .dependencies
            .iter()
            .chain(optional)
            .map(|need| (need, false));
        let development = entry
            .dev_dependencies
            .iter()
            .flat_map(|(group, needs)| needs.iter().map(|need| (need, super::development(group))));
        for (need, development) in always.chain(development) {
            let mut found = false;
            for to in names.meant(&need.name, need.version.as_deref()) {
                graph.link(by, to, development);
                found = true;
            }
            if !found && !development {
                graph.lose();
            }
        }
    }
    Ok(graph.lock(Some(members)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packages_are_read_with_their_groups() {
        let lock = read(
            r#"
version = 1
revision = 3
requires-python = ">=3.12"

[[package]]
name = "app"
source = { editable = "." }
dependencies = [{ name = "web", extra = ["fast"] }]
[package.dev-dependencies]
dev = [{ name = "test" }]

[[package]]
name = "deep"
version = "2.0"
source = { registry = "https://pypi.org/simple" }

[[package]]
name = "fork"
version = "0.1"
source = { git = "https://example.com/fork#abc" }

[[package]]
name = "beside"
version = "0.1"
source = { directory = "../beside" }

[[package]]
name = "test"
version = "1.0"
source = { registry = "https://pypi.org/simple" }
dependencies = [{ name = "fork" }]

[[package]]
name = "web"
version = "1.0"
source = { registry = "https://pypi.org/simple" }
[package.optional-dependencies]
fast = [{ name = "deep" }]
"#,
        )
        .expect("reads");
        let seen: Vec<_> = (lock.packages.iter())
            .map(|p| (p.name.as_str(), p.development, p.by.as_deref()))
            .collect();
        let expected = [
            ("deep", false, Some("web")),
            ("test", true, Some("test")),
            ("web", false, Some("web")),
        ];
        assert_eq!(seen, expected);
        assert_eq!(lock.elsewhere, 2);
        assert_eq!(lock.members, Some(vec![String::new()]));
        assert!(read("version = 2").is_err());
    }
}
