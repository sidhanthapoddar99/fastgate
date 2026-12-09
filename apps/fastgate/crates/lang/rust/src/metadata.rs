//! The one reader of `cargo metadata`: the words that ask for it and the model of what it prints.
//! Each caller runs Cargo its own way, from the project's PATH, the pinned toolchain or a run's
//! launcher, and reads the answer here.

use serde::Deserialize;
use std::collections::BTreeSet;
use std::path::PathBuf;

/// What to ask Cargo for.
#[derive(Clone, Copy)]
pub struct Query {
    /// Read only what is on disk, with no network.
    pub offline: bool,
    /// Resolve every feature's dependency graph, not only the workspace's own packages.
    pub resolve: bool,
}

impl Query {
    /// The words after `cargo`, ending with `--manifest-path`; the manifest follows them.
    pub fn words(self) -> Vec<&'static str> {
        let mut words = vec!["metadata", "--format-version=1", "--locked"];
        if self.offline {
            words.push("--offline");
        }
        // Feature-gated and platform-specific dependency edges count. Cargo only reads
        // metadata, so mutually exclusive build features are not compiled.
        words.push(if self.resolve {
            "--all-features"
        } else {
            "--no-deps"
        });
        words.push("--manifest-path");
        words
    }
}

/// A Cargo workspace as `cargo metadata --format-version=1` describes it.
#[derive(Deserialize)]
pub struct Metadata {
    pub workspace_root: PathBuf,
    pub workspace_members: BTreeSet<String>,
    /// Absent before Cargo 1.71.
    #[serde(default)]
    pub workspace_default_members: Option<BTreeSet<String>>,
    pub packages: Vec<Package>,
    /// Present only when dependencies were resolved.
    #[serde(default)]
    pub resolve: Option<Resolve>,
}

/// One package of the workspace or of its dependency graph.
#[derive(Deserialize)]
pub struct Package {
    pub id: String,
    pub name: String,
    pub version: String,
    pub manifest_path: PathBuf,
    /// `None` for a path package, the registry or Git source otherwise.
    pub source: Option<String>,
    pub edition: String,
    pub dependencies: Vec<Dependency>,
    pub targets: Vec<Target>,
}

/// A package's declared dependency.
#[derive(Deserialize)]
pub struct Dependency {
    pub name: String,
    pub path: Option<PathBuf>,
}

/// One build target of a package.
#[derive(Deserialize)]
pub struct Target {
    pub name: String,
    pub src_path: PathBuf,
    pub edition: String,
    pub kind: Vec<String>,
    #[serde(default)]
    pub crate_types: Vec<String>,
    #[serde(default)]
    pub doctest: bool,
    #[serde(default, rename = "required-features")]
    pub required_features: Vec<String>,
}

/// The resolved dependency graph.
#[derive(Deserialize)]
pub struct Resolve {
    pub nodes: Vec<Node>,
}

/// One package's resolved dependencies, by package ID.
#[derive(Deserialize)]
pub struct Node {
    pub id: String,
    pub dependencies: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_query_asks_for_what_it_reads() {
        let words = |offline, resolve| Query { offline, resolve }.words().join(" ");
        assert_eq!(
            words(false, false),
            "metadata --format-version=1 --locked --no-deps --manifest-path"
        );
        assert_eq!(
            words(true, true),
            "metadata --format-version=1 --locked --offline --all-features --manifest-path"
        );
    }

    #[test]
    fn default_members_are_optional_for_older_cargo() {
        let metadata: Metadata =
            serde_json::from_str(r#"{"workspace_root":"/w","workspace_members":[],"packages":[]}"#)
                .unwrap();
        assert!(metadata.workspace_default_members.is_none());
        assert!(metadata.resolve.is_none());
    }
}
