//! Reads the names and versions a project takes from outside: the exact ones from its lockfiles,
//! and those that its CI files name. Each format has one reader, and nothing that comes after knows
//! which one it was.

mod cargo;
mod ci;
mod files;
mod go;
mod graph;
mod js;
mod nuget;
mod python;
mod yaml;

pub(crate) use files::{Files, Found, find};

use crate::language::Language;
use crate::named::Named;
use js::{bun, npm, pnpm, yarn};
use python::{poetry, requirements, uv};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::collections::hash_map::Entry;

/// Raised when a reader gives another answer for the same lockfile, so no older answer is used.
pub(crate) const READERS: u32 = 1;

/// One package a lockfile installs, or one step a CI file takes from outside.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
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
    #[serde(rename = "n", default, skip_serializing_if = "Named::is_plain")]
    pub(crate) named: Named,
}

impl Package {
    /// Whether `listed`, a version that a record names alone, is the very text the project wrote.
    pub(crate) fn wrote(&self, listed: &str) -> bool {
        let version = &self.version;
        let version = version.strip_prefix('v').unwrap_or(version);
        !self.named.by_comment && listed.strip_prefix('v').unwrap_or(listed) == version
    }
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

    /// Each version of a package once, by the spelling `name` gives it, with every line that names
    /// it. Production wins.
    pub(crate) fn once(mut self, name: impl Fn(&str) -> String) -> Self {
        let mut seen: HashMap<(String, String), usize> = HashMap::new();
        let mut kept: Vec<Package> = Vec::with_capacity(self.packages.len());
        for package in self.packages {
            let key = (name(&package.name), package.version.clone());
            match seen.entry(key) {
                Entry::Vacant(new) => {
                    new.insert(kept.len());
                    kept.push(package);
                }
                Entry::Occupied(at) => {
                    let first = &mut kept[*at.get()];
                    let mut named = std::mem::take(&mut first.named);
                    named.lines.extend_from_slice(&package.named.lines);
                    // A line that names the version itself says more than another's comment.
                    named.by_comment &= package.named.by_comment;
                    if first.development && !package.development {
                        *first = package;
                    }
                    first.named = named;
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

/// A format of lockfile, or of a CI file that names steps.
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

    /// The format of the file that answers for what this one names, where the project has one.
    pub(crate) const fn answered_by(self) -> Option<Self> {
        match self {
            Self::Uses => Some(Self::ActionsLock),
            _ => None,
        }
    }

    /// Reads a file's text. `answer` is the text of the file that [`Format::answered_by`] names,
    /// and what it holds is left to it. The error says why it cannot be read, in a few words.
    pub(crate) fn read(self, text: &str, answer: Option<&str>) -> Result<Lock, String> {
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
            Self::ActionsLock => ci::github::lock(text),
            Self::Uses => ci::github::uses(text, answer),
            Self::Unread => Err("fastgate does not read this kind of lockfile".to_owned()),
        }
    }
}

/// The language and the format of the lockfile or CI file at `path`.
pub(crate) fn kind(path: &str) -> Option<(Language, Format)> {
    let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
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
        _ => return ci::kind(folder, name),
    })
}
