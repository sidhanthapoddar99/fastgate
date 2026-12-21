//! `poetry.lock`. It does not say what the project names itself, and only poetry 2 says the groups.

use crate::lockfile::{Lock, Package};
use serde::Deserialize;

#[derive(Deserialize)]
struct File {
    #[serde(default)]
    package: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    name: String,
    version: String,
    /// Poetry 2: the groups that need the package.
    #[serde(default)]
    groups: Vec<String>,
    /// Before poetry 1.5: `main` or `dev`.
    category: Option<String>,
    source: Option<Origin>,
}

#[derive(Deserialize)]
struct Origin {
    #[serde(rename = "type")]
    kind: Option<String>,
}

pub(in crate::lockfile) fn read(text: &str) -> Result<Lock, String> {
    let file: File = toml::from_str(text).map_err(|e| e.message().to_owned())?;
    let mut lock = Lock::default();
    for entry in file.package {
        let kind = entry.source.and_then(|source| source.kind);
        if matches!(kind.as_deref(), Some("git" | "url" | "file" | "directory")) {
            lock.elsewhere += 1;
            continue;
        }
        let groups = !entry.groups.is_empty() && !entry.groups.iter().any(|group| group == "main");
        lock.packages.push(Package {
            name: entry.name,
            version: entry.version,
            development: groups || entry.category.as_deref() == Some("dev"),
            by: None,
        });
    }
    Ok(lock)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packages_are_read_with_the_group_of_each_poetry() {
        let lock = read(
            r#"
[[package]]
name = "web"
version = "1.0"
groups = ["main", "dev"]
[[package]]
name = "test"
version = "1.0"
groups = ["dev"]
[[package]]
name = "old"
version = "1.0"
category = "dev"
[[package]]
name = "unsaid"
version = "1.0"
[[package]]
name = "fork"
version = "1.0"
[package.source]
type = "git"
url = "https://example.com/fork"
"#,
        )
        .expect("reads");
        let seen: Vec<_> = (lock.packages.iter())
            .map(|p| (p.name.as_str(), p.development))
            .collect();
        assert_eq!(
            seen,
            [
                ("web", false),
                ("test", true),
                ("old", true),
                ("unsaid", false)
            ]
        );
        assert_eq!(lock.elsewhere, 1);
    }
}
