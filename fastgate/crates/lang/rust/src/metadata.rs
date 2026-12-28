//! The one reader of `cargo metadata`: the words that ask for it and what each caller reads from
//! what it prints. Each caller runs Cargo its own way, from the project's PATH, the pinned
//! toolchain or a run's launcher, and reads the answer through its own view here, which requires
//! only the fields that caller uses.

pub(crate) mod lockfile;
pub(crate) mod proof;

/// Only an integration test in a package with a binary can read Cargo's
/// path to a sibling program. Both metadata views give the same target kinds.
pub(crate) fn has_helpers<'a>(kinds: impl Iterator<Item = &'a [String]>) -> bool {
    let (mut test, mut bin) = (false, false);
    for kind in kinds {
        test |= kind == ["test"];
        bin |= kind == ["bin"];
        if test && bin {
            return true;
        }
    }
    false
}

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

    /// [`Self::words`] and the manifest.
    pub fn args(self, manifest: &str) -> Vec<String> {
        let words = self.words().into_iter().chain([manifest]);
        words.map(str::to_owned).collect()
    }
}

/// What the crate graph reads: the workspace, its default members, each package's dependencies
/// and targets, and the resolved graph when it was asked for. Output missing any other field is
/// still read, so a Cargo that leaves out a field this reader does not use still answers.
pub mod graph {
    use serde::{Deserialize, Serialize};
    use std::collections::BTreeSet;
    use std::path::PathBuf;

    /// A Cargo workspace as the crate graph reads it.
    #[derive(Clone, Serialize, Deserialize)]
    pub struct Metadata {
        pub workspace_root: PathBuf,
        pub target_directory: Option<PathBuf>,
        pub build_directory: Option<PathBuf>,
        pub workspace_members: BTreeSet<String>,
        pub workspace_default_members: BTreeSet<String>,
        pub packages: Vec<Package>,
        /// Present only when dependencies were resolved.
        pub resolve: Option<Resolve>,
    }

    /// One package of the workspace or of its dependency graph.
    #[derive(Clone, Serialize, Deserialize)]
    pub struct Package {
        pub id: String,
        pub name: String,
        pub version: String,
        pub manifest_path: PathBuf,
        /// `None` for a path package, the registry or Git source otherwise.
        pub source: Option<String>,
        pub dependencies: Vec<Dependency>,
        pub targets: Vec<Target>,
    }

    /// A package's declared dependency.
    #[derive(Clone, Serialize, Deserialize)]
    pub struct Dependency {
        pub name: String,
        pub path: Option<PathBuf>,
    }

    /// One build target of a package.
    #[derive(Clone, Serialize, Deserialize)]
    pub struct Target {
        pub src_path: PathBuf,
        pub name: String,
        pub kind: Vec<String>,
        #[serde(default, rename = "required-features")]
        pub required_features: Vec<String>,
        /// Whether `cargo test` runs the doctests of this target.
        #[serde(default)]
        pub doctest: bool,
    }

    /// The resolved dependency graph.
    #[derive(Clone, Serialize, Deserialize)]
    pub struct Resolve {
        pub nodes: Vec<Node>,
    }

    /// One package's resolved dependencies, by package ID.
    #[derive(Clone, Serialize, Deserialize)]
    pub struct Node {
        pub id: String,
        pub dependencies: Vec<String>,
    }
}

/// What Clippy and rustfmt read: the workspace's members and each package's and target's
/// edition. Output missing any other field is still read.
pub mod lint {
    use serde::Deserialize;
    use std::collections::BTreeSet;
    use std::path::PathBuf;

    /// A Cargo workspace as the lint tools read it.
    #[derive(Deserialize)]
    pub struct Metadata {
        pub workspace_root: PathBuf,
        pub workspace_members: BTreeSet<String>,
        pub packages: Vec<Package>,
    }

    /// One package of the workspace.
    #[derive(Deserialize)]
    pub struct Package {
        pub id: String,
        pub name: String,
        #[serde(default)]
        pub version: String,
        pub manifest_path: PathBuf,
        pub edition: String,
        #[serde(default)]
        pub links: Option<String>,
        #[serde(default)]
        pub dependencies: Vec<super::runner::Dependency>,
        pub targets: Vec<Target>,
    }

    /// One build target of a package.
    #[derive(Deserialize)]
    pub struct Target {
        pub src_path: PathBuf,
        pub edition: String,
    }
}

/// What the libtest runner reads: the default members, and each package's version and targets.
/// Output missing any other field is still read.
pub mod runner {
    use serde::Deserialize;
    use std::collections::BTreeSet;
    use std::path::PathBuf;

    /// A Cargo workspace as the runner reads it.
    #[derive(Deserialize)]
    pub struct Metadata {
        pub packages: Vec<Package>,
        #[serde(default)]
        pub workspace_members: BTreeSet<String>,
        pub workspace_default_members: Vec<String>,
        #[serde(skip)]
        pub(crate) lock: std::sync::OnceLock<super::lockfile::LockRead>,
        pub workspace_root: PathBuf,
        /// Cargo's output folder when no command-line flag moves it.
        pub target_directory: PathBuf,
        /// Cargo's intermediate build folder when `build.build-dir` moves it, if Cargo reports it.
        #[serde(default)]
        pub build_directory: Option<PathBuf>,
    }

    /// One package of the workspace.
    #[derive(Deserialize)]
    pub struct Package {
        pub id: String,
        pub name: String,
        pub version: String,
        pub manifest_path: PathBuf,
        /// The native library its build script answers for, which lets other scripts read its output.
        #[serde(default)]
        pub links: Option<String>,
        #[serde(default)]
        pub dependencies: Vec<Dependency>,
        pub targets: Vec<Target>,
    }

    /// A package's declared dependency: where it is, for finding external first-party roots, and
    /// the name the package gives it.
    #[derive(Deserialize)]
    pub struct Dependency {
        pub name: String,
        #[serde(default)]
        pub kind: Option<String>,
        #[serde(default)]
        pub rename: Option<String>,
        #[serde(default)]
        pub path: Option<PathBuf>,
    }

    /// One build target of a package.
    #[derive(Deserialize)]
    pub struct Target {
        pub name: String,
        pub kind: Vec<String>,
        #[serde(default)]
        pub doctest: bool,
        /// Whether `cargo test` builds it as a test by default.
        pub test: bool,
        /// Features that must be on before Cargo builds it at all.
        #[serde(default, rename = "required-features")]
        pub required_features: Vec<String>,
    }
}

/// What per-crate test-profile planning reads when `.dependencies` or `.package.<name>` is set:
/// the resolved package graph with edge kinds and target kinds (so build-only and proc-macro
/// dependencies stay on Cargo's `build-override`).
pub mod profile {
    use serde::Deserialize;
    use std::collections::BTreeSet;

    #[derive(Deserialize)]
    pub struct Metadata {
        pub workspace_members: BTreeSet<String>,
        pub packages: Vec<Package>,
        pub resolve: Option<Resolve>,
    }

    #[derive(Deserialize)]
    pub struct Package {
        pub id: String,
        pub name: String,
        pub version: String,
        /// The native library its build script answers for, which lets other scripts read its output.
        #[serde(default)]
        pub links: Option<String>,
        #[serde(default)]
        pub targets: Vec<Target>,
    }

    #[derive(Deserialize)]
    pub struct Target {
        #[serde(default)]
        pub kind: Vec<String>,
    }

    #[derive(Deserialize)]
    pub struct Resolve {
        pub nodes: Vec<Node>,
    }

    #[derive(Deserialize)]
    pub struct Node {
        pub id: String,
        #[serde(default)]
        pub deps: Vec<NodeDep>,
    }

    #[derive(Deserialize)]
    pub struct NodeDep {
        pub pkg: String,
        #[serde(default)]
        pub dep_kinds: Vec<DepKind>,
    }

    #[derive(Deserialize)]
    pub struct DepKind {
        /// `None` for normal dependency, `Some("dev")` for dev-dependency, `Some("build")` for
        /// build-dependency.
        pub kind: Option<String>,
    }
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
    fn each_view_needs_only_the_fields_it_reads() {
        let lint = r#"{"workspace_root":"/w","workspace_members":["a"],"packages":[
            {"id":"a","name":"a","manifest_path":"/w/Cargo.toml","edition":"2024",
             "targets":[{"src_path":"/w/src/lib.rs","edition":"2024"}]}]}"#;
        assert!(serde_json::from_str::<lint::Metadata>(lint).is_ok());
        assert!(serde_json::from_str::<graph::Metadata>(lint).is_err());
        assert!(serde_json::from_str::<runner::Metadata>(lint).is_err());
    }

    #[test]
    fn graph_and_runner_need_the_default_members() {
        let older = r#"{"workspace_root":"/w","workspace_members":[],"packages":[]}"#;
        assert!(serde_json::from_str::<lint::Metadata>(older).is_ok());
        let graph = serde_json::from_str::<graph::Metadata>(older)
            .err()
            .unwrap();
        assert!(graph.to_string().contains("workspace_default_members"));
        let runner = serde_json::from_str::<runner::Metadata>(older)
            .err()
            .unwrap();
        assert!(runner.to_string().contains("workspace_default_members"));
    }
}
