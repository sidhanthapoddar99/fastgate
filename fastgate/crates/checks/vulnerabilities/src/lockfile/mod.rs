//! Reads the names and versions a project takes from outside: the exact ones from its lockfiles,
//! and those that its CI files name. Each format has one reader, and nothing that comes after knows
//! which one it was.

mod cargo;
mod files;
mod github;
mod go;
mod graph;
mod js;
mod nuget;
mod python;
mod yaml;

pub(crate) use files::{Files, Found, find};

use crate::language::Language;
use js::{bun, npm, pnpm, yarn};
use python::{poetry, requirements, uv};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::collections::hash_map::Entry;

/// Raised when a reader gives another answer for the same lockfile, so no older answer is used.
pub(crate) const READERS: u32 = 1;

/// One exact package a lockfile installs, or one step a CI file takes from outside.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Package {
    #[serde(rename = "n")]
    pub(crate) name: String,
    #[serde(rename = "v")]
    pub(crate) version: String,
    /// Only development needs it. A lockfile that does not say so leaves this false, because a
    /// package used in production must not pass as one that is not.
    #[serde(rename = "d", default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) development: bool,
    /// The package the project names itself that brings this one in, which may be this one. `None`
    /// when the lockfile does not say.
    #[serde(rename = "by", default, skip_serializing_if = "Option::is_none")]
    pub(crate) by: Option<String>,
}

/// What one lockfile installs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Lock {
    pub(crate) packages: Vec<Package>,
    /// Packages that come from somewhere else than the language's registry, such as a Git
    /// repository, so no list says anything about them.
    pub(crate) elsewhere: usize,
    /// The folders whose manifests the lockfile covers, beside its own, when it names them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) members: Option<Vec<String>>,
}

/// What an answer says of a lockfile beside its findings. It is kept on its own, because a check
/// whose findings are kept needs no more and the packages of a large project are long.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Summary {
    pub(crate) packages: usize,
    pub(crate) elsewhere: usize,
    pub(crate) members: Option<Vec<String>>,
}

impl Lock {
    pub(crate) fn summary(&self) -> Summary {
        Summary {
            packages: self.packages.len(),
            elsewhere: self.elsewhere,
            members: self.members.clone(),
        }
    }

    /// Each version of a package once, by the spelling `name` gives it. Production wins.
    pub(crate) fn once(mut self, name: impl Fn(&str) -> String) -> Self {
        let mut seen: HashMap<(String, String), usize> = HashMap::new();
        let mut kept: Vec<Package> = Vec::with_capacity(self.packages.len());
        for package in self.packages {
            match seen.entry((name(&package.name), package.version.clone())) {
                Entry::Vacant(new) => {
                    new.insert(kept.len());
                    kept.push(package);
                }
                Entry::Occupied(at) => {
                    let first = &mut kept[*at.get()];
                    if first.development && !package.development {
                        *first = package;
                    }
                }
            }
        }
        self.packages = kept;
        self
    }
}

/// The folder a lockfile names as a member, from the lockfile's own: `.` and `./web` are the ways
/// to say the folder itself and `web`.
fn member(folder: &str) -> String {
    let folder = folder.strip_prefix("./").unwrap_or(folder);
    if folder == "." { "" } else { folder }.to_owned()
}

/// A format of lockfile. Each has one file name, but the two of npm and Python's requirements.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Format {
    Cargo,
    Bun,
    Npm,
    Pnpm,
    Yarn,
    Uv,
    Poetry,
    Requirements,
    Go,
    Nuget,
    /// GitHub's lockfile for the steps of the workflows.
    ActionsLock,
    /// A workflow or an action of GitHub's, which names steps with `uses`.
    Uses,
    /// A lockfile that installs packages and that this program cannot read.
    Unread,
}

impl Format {
    pub(crate) const fn id(self) -> &'static str {
        match self {
            Self::Cargo => "cargo",
            Self::Bun => "bun",
            Self::Npm => "npm",
            Self::Pnpm => "pnpm",
            Self::Yarn => "yarn",
            Self::Uv => "uv",
            Self::Poetry => "poetry",
            Self::Requirements => "requirements",
            Self::Go => "go",
            Self::Nuget => "nuget",
            Self::ActionsLock => "actions-lock",
            Self::Uses => "uses",
            Self::Unread => "unread",
        }
    }

    /// Reads a lockfile's text. The error says why it cannot be read, in a few words.
    pub(crate) fn read(self, text: &str) -> Result<Lock, String> {
        match self {
            Self::Cargo => cargo::read(text),
            Self::Bun => bun::read(text),
            Self::Npm => npm::read(text),
            Self::Pnpm => pnpm::read(text),
            Self::Yarn => yarn::read(text),
            Self::Uv => uv::read(text),
            Self::Poetry => poetry::read(text),
            Self::Requirements => requirements::read(text),
            Self::Go => go::read(text),
            Self::Nuget => nuget::read(text),
            Self::ActionsLock => github::lock(text),
            Self::Uses => github::uses(text),
            Self::Unread => Err("fastgate does not read this kind of lockfile".to_owned()),
        }
    }
}

/// The language and the format of the lockfile or CI file at `path`.
pub(crate) fn kind(path: &str) -> Option<(Language, Format)> {
    let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
    // GitHub starts only the workflows of this one folder. An action can lie in any.
    let workflows = folder == ".github/workflows";
    Some(match name {
        "Cargo.lock" => (Language::Rust, Format::Cargo),
        "bun.lock" => (Language::Npm, Format::Bun),
        "package-lock.json" | "npm-shrinkwrap.json" => (Language::Npm, Format::Npm),
        "pnpm-lock.yaml" => (Language::Npm, Format::Pnpm),
        "yarn.lock" => (Language::Npm, Format::Yarn),
        "uv.lock" => (Language::Python, Format::Uv),
        "poetry.lock" => (Language::Python, Format::Poetry),
        "go.mod" => (Language::Go, Format::Go),
        "packages.lock.json" => (Language::Dotnet, Format::Nuget),
        "bun.lockb" => (Language::Npm, Format::Unread),
        "Pipfile.lock" | "pdm.lock" => (Language::Python, Format::Unread),
        name if name.starts_with("requirements") && name.ends_with(".txt") => {
            (Language::Python, Format::Requirements)
        }
        "actions.lock" if workflows => (Language::GithubActions, Format::ActionsLock),
        "action.yml" | "action.yaml" => (Language::GithubActions, Format::Uses),
        name if workflows && (name.ends_with(".yml") || name.ends_with(".yaml")) => {
            (Language::GithubActions, Format::Uses)
        }
        _ => return None,
    })
}
