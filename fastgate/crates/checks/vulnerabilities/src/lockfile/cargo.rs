//! `Cargo.lock`. It does not say which packages only development needs.

use super::Lock;
use super::graph::{From, Graph, Names};
use serde::Deserialize;

/// The registry crates.io, by its Git index and by its sparse one.
const CRATES_IO: [&str; 2] = [
    "registry+https://github.com/rust-lang/crates.io-index",
    "sparse+https://index.crates.io/",
];

/// The newest form of the file. The first two forms have no number.
const NEWEST: u32 = 4;

#[derive(Deserialize)]
struct File {
    version: Option<u32>,
    #[serde(default)]
    package: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    name: String,
    version: String,
    source: Option<String>,
    #[serde(default)]
    dependencies: Vec<String>,
}

pub(super) fn read(text: &str) -> Result<Lock, String> {
    let file: File = toml::from_str(text).map_err(|e| e.message().to_owned())?;
    if let Some(version) = file.version.filter(|version| *version > NEWEST) {
        return Err(format!("its version {version} is not one fastgate reads"));
    }
    // The project's own packages are always in it.
    if file.package.is_empty() {
        return Err("it holds no package".to_owned());
    }
    let (mut graph, mut names) = (Graph::default(), Names::default());
    for entry in &file.package {
        let from = match entry.source.as_deref() {
            None => From::Project,
            Some(source) if CRATES_IO.contains(&source) => From::Registry,
            Some(_) => From::Elsewhere,
        };
        let at = graph.add(&entry.name, &entry.version, from);
        names.add(&entry.name, &entry.version, at);
    }
    for (by, entry) in file.package.iter().enumerate() {
        for dependency in &entry.dependencies {
            // `name`, `name version` or `name version (source)`.
            let mut words = dependency.split(' ');
            let name = words.next().unwrap_or_default();
            for to in names.meant(name, words.next()) {
                graph.link(by, to, false);
            }
        }
    }
    Ok(graph.lock(None))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crates_are_read_with_the_one_that_brings_them_in() {
        let lock = read(
            r#"
version = 4
[[package]]
name = "app"
version = "0.0.0"
dependencies = ["syn 2.0.1", "fork"]
[[package]]
name = "fork"
version = "0.1.0"
source = "git+https://example.com/fork#abc"
[[package]]
name = "ident"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
[[package]]
name = "syn"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
[[package]]
name = "syn"
version = "2.0.1"
source = "sparse+https://index.crates.io/"
dependencies = ["ident"]
"#,
        )
        .expect("reads");
        let seen: Vec<_> = (lock.packages.iter())
            .map(|p| (p.name.as_str(), p.version.as_str(), p.by.as_deref()))
            .collect();
        let expected = [
            ("ident", "1.0.0", Some("syn")),
            ("syn", "1.0.0", None),
            ("syn", "2.0.1", Some("syn")),
        ];
        assert_eq!(seen, expected);
        assert_eq!(lock.elsewhere, 1);
        for strange in ["package = 1", "", "[workspace]", "version = 99"] {
            assert!(read(strange).is_err(), "{strange}");
        }
    }
}
