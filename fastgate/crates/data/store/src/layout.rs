//! The home's layout: each entry, what it holds and the one crate that writes it. A crate writes
//! only inside the entries it owns, and asks [`Area::path`] for their paths, so a path is spelt once.
//!
//! Checkout-bound build caches stay beside each project. Go's trimmed build cache is shared
//! across worktrees, so it has its own share here.

use fastgate_base::config_files::MAIN;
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
    Logs,
    Tools,
    Resources,
    Tui,
    LastPage,
    Reports,
    Update,
    Program,
    Vulnerabilities,
    Secrets,
    Removed,
    Cleanup,
    RunGraphs,
}

impl Area {
    pub const ALL: [Area; 18] = [
        Self::Config,
        Self::Store,
        Self::Cache,
        Self::Queue,
        Self::Runs,
        Self::Logs,
        Self::Tools,
        Self::Resources,
        Self::Tui,
        Self::LastPage,
        Self::Reports,
        Self::Update,
        Self::Program,
        Self::Vulnerabilities,
        Self::Secrets,
        Self::Removed,
        Self::Cleanup,
        Self::RunGraphs,
    ];

    /// The entry's name inside the home.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Config => MAIN,
            Self::Store => "store-v2.sqlite",
            Self::Cache => "cache",
            Self::Queue => "queue",
            Self::Runs => "runs",
            Self::Logs => "logs",
            Self::Tools => "tools",
            Self::Resources => "resources",
            Self::Tui => "tui.toml",
            Self::LastPage => "last-page",
            Self::Reports => "reports",
            Self::Update => "update.json",
            Self::Program => "program.json",
            Self::Vulnerabilities => "vulnerabilities",
            Self::Secrets => "secrets",
            Self::Removed => "removed",
            Self::Cleanup => "cleanup",
            Self::RunGraphs => "run-graphs",
        }
    }

    pub const fn kind(self) -> Kind {
        match self {
            Self::Config
            | Self::Store
            | Self::Tui
            | Self::LastPage
            | Self::Update
            | Self::Program => Kind::File,
            Self::Cache | Self::Runs | Self::Logs | Self::Secrets | Self::Removed => {
                Kind::PerProject
            }
            Self::Queue
            | Self::Tools
            | Self::Resources
            | Self::Reports
            | Self::Vulnerabilities
            | Self::Cleanup
            | Self::RunGraphs => Kind::Dir,
        }
    }

    /// The crate that writes this entry.
    pub const fn owner(self) -> &'static str {
        match self {
            Self::Config => "fastgate-workspace",
            Self::Store => "fastgate-store",
            Self::Cache => "fastgate-cache",
            Self::Queue => "fastgate-queue",
            Self::Runs => "fastgate-run",
            Self::Logs => "fastgate-store",
            Self::Tools | Self::Resources => "fastgate-run",
            Self::Tui | Self::LastPage | Self::Reports => "fastgate-store",
            Self::Update | Self::Program => "fastgate-update",
            Self::Vulnerabilities => "fastgate-vulnerabilities",
            Self::Secrets => "fastgate-secrets",
            Self::Removed => "fastgate-projects",
            Self::Cleanup => "fastgate-base",
            Self::RunGraphs => "fastgate-graph",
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
            Self::Queue => {
                "measured peaks and rolling memory-pressure samples; in the default home, also the \
                 machine queue every run of this user shares"
            }
            Self::Runs => "historical run records and logs",
            Self::Logs => "bounded run logs, reports and command captures",
            Self::Tools => "the runners and linters fastgate installs",
            Self::Resources => "private external resource handles and verified stop commands",
            Self::Tui => {
                "the live view's own settings, such as its colour theme, kept out of fastgate.yaml \
                 so fastgate versions without the view never read them"
            }
            Self::LastPage => {
                "where the live view was left, for `fastgate tui --last-page`; without it the \
                 view opens on Now"
            }
            Self::Reports => {
                "drafted reports about fastgate, each a redacted Markdown file that is sent to \
                 its maintainers only when the person says yes"
            }
            Self::Update => "when fastgate last looked for a newer release, and what it found",
            Self::Program => {
                "the newest fastgate that has run with this home and where its program is, so a run \
                 with an older one can name it"
            }
            Self::Vulnerabilities => {
                "the public lists of known vulnerabilities, for every project here, in SQLite"
            }
            Self::Secrets => "the last check for leaked keys in each checkout, without the keys",
            Self::Removed => {
                "what a removal of a project has taken out of the other folders, until it is deleted"
            }
            Self::Cleanup => {
                "when fastgate last cleaned up by itself, and when it saw each build folder in use"
            }
            Self::RunGraphs => {
                "what each check read, found and gave, one folder per repository and project in it"
            }
        }
    }

    /// Whether the home creates this entry on first use. Files are written by their owners.
    pub const fn created_with_home(self) -> bool {
        !matches!(
            self,
            Self::Resources | Self::Secrets | Self::Removed | Self::RunGraphs
        ) && !matches!(self.kind(), Kind::File)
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
    /// Passed full test units, keyed by a declared input inventory.
    Results,
    /// Path-trimmed Go build artifacts owned and keyed by Go.
    Go,
    /// The former Go link folder, still swept for old programs after an upgrade.
    GoTemp,
    /// What Jest compiled, and its list of each checkout's files.
    Jest,
    /// Cargo build folders that the project's checkouts take turns on.
    Lanes,
    /// CMake build folders, one for each checkout and each set of options.
    Cmake,
    /// What each pytest target's test files cost and need, one small file per target.
    Pytest,
    /// What Cargo said of each checkout's workspace, with the proof each later use checks. Apart
    /// from the lanes, because a lanes folder says that the project shares its builds.
    Cargo,
    /// What fastgate notes of each Cargo build folder, under the build folder's own token.
    Builds,
    /// A refreshed copy of the Git index of each checkout that a clone or a new worktree made.
    Index,
}

impl CacheShare {
    pub const ALL: [CacheShare; 11] = [
        Self::Lint,
        Self::Results,
        Self::Go,
        Self::GoTemp,
        Self::Jest,
        Self::Lanes,
        Self::Cmake,
        Self::Pytest,
        Self::Cargo,
        Self::Builds,
        Self::Index,
    ];

    /// The subfolder's name inside the project's cache folder.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Lint => "lint",
            Self::Results => "results",
            Self::Go => "go",
            Self::GoTemp => "go-tmp",
            Self::Jest => "jest",
            Self::Lanes => "lanes",
            Self::Cmake => "cmake",
            Self::Pytest => "pytest",
            Self::Cargo => "cargo",
            Self::Builds => "builds",
            Self::Index => "index",
        }
    }

    /// The crate that writes this subfolder.
    pub const fn owner(self) -> &'static str {
        match self {
            Self::Lint => "fastgate-lint",
            Self::Results => "fastgate-cache",
            Self::Go => "fastgate-run",
            Self::GoTemp => "fastgate-lang-go",
            Self::Jest => "fastgate-lang-web",
            Self::Lanes => "fastgate-lang-rust",
            Self::Cmake => "fastgate-lang-cmake",
            Self::Pytest => "fastgate-lang-python",
            Self::Cargo => "fastgate-lang-rust",
            Self::Builds => "fastgate-lang-rust",
            Self::Index => "fastgate-workspace",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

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
    fn every_cache_share_has_one_unique_name_and_an_owner() {
        let mut names = BTreeSet::new();
        for share in CacheShare::ALL {
            assert!(names.insert(share.name()), "{} twice", share.name());
            assert!(share.owner().starts_with("fastgate-"));
        }
    }
}
