//! What a build read, as its tool recorded it. A pass that rests on the build is stored with a stamp
//! for each of these that its key does not hold.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

/// Recorded state of one first-party compiled or build-script input from the guard's build record.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CompiledDigest {
    #[serde(with = "hex32")]
    File([u8; 32]),
    /// A read-access question, with its answer.
    Readable(bool),
    Absent,
    Dir,
    Link(String),
}

mod hex32 {
    use serde::{Deserializer, Serializer, de};

    pub(super) fn serialize<S: Serializer>(bytes: &[u8; 32], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&fastgate_base::hex::encode(bytes))
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 32], D::Error> {
        let text: &str = serde::Deserialize::deserialize(d)?;
        fastgate_base::hex::decode32(text)
            .ok_or_else(|| de::Error::custom("expected 64 hex digits"))
    }
}

/// What a build produced after watching checkout-specific Git files.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Scripts {
    pub digest: [u8; 32],
    pub watched: BTreeSet<PathBuf>,
}

/// What a Rust target's build read in first-party packages, as the stale-build guard recorded it.
/// A pass of the target is stored with a stamp for each input its declared inventory lacks.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CompiledInputs {
    /// Checkout inputs named by test tools, relative to the project's root.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub loaded: BTreeSet<PathBuf>,
    /// Each absolute path with what the build found there.
    pub files: BTreeMap<PathBuf, CompiledDigest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scripts: Option<Scripts>,
    /// Files the same build compiled for another target. A parallel watcher
    /// can see these reads. They never enter this target's input digest.
    #[serde(skip)]
    pub peer_files: Vec<PathBuf>,
    /// Those of `files` that the build tool watches only because a build script named none. An edit
    /// to one builds again, but nothing says that the build read it.
    #[serde(default)]
    pub by_default: BTreeSet<PathBuf>,
    /// The folders of the packages that the build compiled, from a tool that knows them all. The
    /// files say nothing of these: only some builds read the manifest of a package.
    #[serde(skip)]
    pub packages: BTreeSet<PathBuf>,
    /// Those of `files` that a package named and that lie in another one, such as a module that two
    /// packages share by its path. No dependency of a package says so.
    #[serde(skip)]
    pub borrowed: BTreeSet<PathBuf>,
    /// The folders Cargo writes the build into (`target_dir`, `build_dir`).
    pub output_dirs: BTreeSet<PathBuf>,
    /// Why no pass may rest on this build, when what it read is not known in full.
    pub refusal: Option<String>,
    /// The environment variables the build read, as build scripts and the compiler named them.
    pub env_vars: BTreeSet<String>,
}

impl CompiledInputs {
    /// Adds what another part of the same build read. One path with two contents means that it
    /// changed between the two, so no pass may rest on them.
    pub fn merge(&mut self, other: Self) {
        if other.scripts != self.scripts {
            self.scripts = None;
        }
        let named = |read: &Self, path: &PathBuf| {
            read.files.contains_key(path) && !read.by_default.contains(path)
        };
        let unnamed = self.by_default.iter().filter(|path| !named(&other, path));
        let theirs = other.by_default.iter().filter(|path| !named(self, path));
        self.by_default = unnamed.chain(theirs).cloned().collect();
        if self.refusal.is_none() {
            self.refusal = other.refusal;
        }
        for (path, digest) in other.files {
            match self.files.entry(path) {
                Entry::Vacant(slot) => {
                    slot.insert(digest);
                }
                Entry::Occupied(known) if *known.get() != digest => {
                    let why = format!("{} changed during the build", known.key().display());
                    self.refusal.get_or_insert(why);
                }
                Entry::Occupied(_) => {}
            }
        }
        self.loaded.extend(other.loaded);
        self.peer_files.extend(other.peer_files);
        self.packages.extend(other.packages);
        self.borrowed.extend(other.borrowed);
        self.output_dirs.extend(other.output_dirs);
        self.env_vars.extend(other.env_vars);
    }
}
