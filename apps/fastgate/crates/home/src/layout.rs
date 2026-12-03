//! The home's layout: each entry, what it holds and the one crate that writes it. A crate writes
//! only inside the entries it owns, and asks [`Area::path`] for their paths, so a path is spelt once.
//!
//! Checkout-bound build caches stay beside each project. Go's trimmed build cache is shared
//! across worktrees, so it has its own share here.

use serde::Serialize;
use std::path::{Path, PathBuf};

/// The file that holds the home's state format.
pub const VERSION_FILE: &str = "VERSION";

/// What an entry is on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    File,
    Dir,
    /// A folder that holds one subfolder per project, named by its project ID.
    PerProject,
}

/// One entry in the home.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Area {
    Config,
    Store,
    Cache,
    Queue,
    Runs,
    Tools,
    Db,
    Tui,
}

impl Area {
    pub const ALL: [Area; 8] = [
        Self::Config,
        Self::Store,
        Self::Cache,
        Self::Queue,
        Self::Runs,
        Self::Tools,
        Self::Db,
        Self::Tui,
    ];

    /// The entry's name inside the home.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Config => "fastgate.toml",
            Self::Store => "store-v2.sqlite",
            Self::Cache => "cache",
            Self::Queue => "queue",
            Self::Runs => "runs",
            Self::Tools => "tools",
            Self::Db => "db",
            Self::Tui => "tui.toml",
        }
    }

    pub const fn kind(self) -> Kind {
        match self {
            Self::Config | Self::Store | Self::Tui => Kind::File,
            Self::Cache | Self::Runs => Kind::PerProject,
            Self::Queue | Self::Tools | Self::Db => Kind::Dir,
        }
    }

    /// The crate that writes this entry. A crate named here that does not exist yet arrives in a
    /// later stage, and until then nothing writes the entry.
    pub const fn owner(self) -> &'static str {
        match self {
            Self::Config => "fastgate-config",
            Self::Store => "fastgate-home",
            Self::Cache => "fastgate-cache",
            Self::Queue => "fastgate-queue",
            Self::Runs => "fastgate-run",
            Self::Tools => "fastgate-run",
            Self::Db => "fastgate-db",
            Self::Tui => "fastgate-home",
        }
    }

    /// One line about what the entry holds.
    pub const fn holds(self) -> &'static str {
        match self {
            Self::Config => {
                "machine settings: the reserve, cache and log sizes, default tool versions"
            }
            Self::Store => "timings, the cache index and audits, in SQLite (WAL mode)",
            Self::Cache => {
                "cached result records and logs, one folder per project, one subfolder per owner"
            }
            Self::Queue => "measured peaks, run output and rolling memory-pressure samples",
            Self::Runs => "run records and logs, one folder per project",
            Self::Tools => "the runners and linters fastgate installs",
            Self::Db => "each test database server's state, one folder per server",
            Self::Tui => {
                "the live view's own settings, such as its colour theme, kept out of fastgate.toml \
                 so fastgate versions without the view never read them"
            }
        }
    }

    /// Whether the home creates this entry on first use. Files are written by their owners.
    pub const fn created_with_home(self) -> bool {
        !matches!(self.kind(), Kind::File)
    }

    /// The entry's path in the home at `root`.
    pub fn path(self, root: &Path) -> PathBuf {
        root.join(self.name())
    }
}

/// One owner's share of a project's folder in [`Area::Cache`]. Each owner writes only its own
/// subfolder, so two caches never share a file name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CacheShare {
    /// Each file's lint, format and typecheck findings, keyed by its content, the tool, its
    /// version, its arguments and its config files.
    Lint,
    /// Each test file's test-code findings, keyed by its content, the rules' version and the
    /// limits that apply to it.
    TestCode,
    /// Passed full test units, keyed by the inputs the recorded run proved.
    Results,
    /// Path-trimmed Go build artifacts owned and keyed by Go.
    Go,
    /// The shared pass store: what each passing run asked, its pass records found by the strong
    /// key, refusals, quarantines, pending marks and one seal per checkout, under one generation.
    Tree,
}

impl CacheShare {
    pub const ALL: [CacheShare; 5] = [
        Self::Lint,
        Self::TestCode,
        Self::Results,
        Self::Go,
        Self::Tree,
    ];

    /// The subfolder's name inside the project's cache folder.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Lint => "lint",
            Self::TestCode => "testcode",
            Self::Results => "results",
            Self::Go => "go",
            Self::Tree => "tree",
        }
    }

    /// The crate that writes this subfolder.
    pub const fn owner(self) -> &'static str {
        match self {
            Self::Lint => "fastgate-lint",
            Self::TestCode => "fastgate-testcode",
            Self::Results => "fastgate-cache",
            Self::Go => "fastgate-run",
            Self::Tree => "fastgate-passes",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn the_store_file_names_its_generation() {
        assert_eq!(
            Area::Store.name(),
            format!("store-v{}.sqlite", crate::STORE_GENERATION)
        );
    }

    #[test]
    fn every_entry_has_one_unique_name_an_owner_and_a_purpose() {
        let mut names = BTreeSet::new();
        for area in Area::ALL {
            assert!(names.insert(area.name()), "{} twice", area.name());
            assert!(area.owner().starts_with("fastgate-"));
            assert!(!area.holds().is_empty());
            assert_ne!(area.name(), VERSION_FILE);
        }
    }

    #[test]
    fn every_cache_share_has_one_unique_name_and_its_own_owner() {
        let (mut names, mut owners) = (BTreeSet::new(), BTreeSet::new());
        for share in CacheShare::ALL {
            assert!(names.insert(share.name()), "{} twice", share.name());
            assert!(
                owners.insert(share.owner()),
                "{} owns two shares",
                share.owner()
            );
            assert!(share.owner().starts_with("fastgate-"));
        }
    }

    #[test]
    fn the_pass_store_owns_the_tree_share() {
        assert!(CacheShare::ALL.contains(&CacheShare::Tree));
        assert_eq!(CacheShare::Tree.name(), "tree");
        assert_eq!(CacheShare::Tree.owner(), "fastgate-passes");
    }
}
