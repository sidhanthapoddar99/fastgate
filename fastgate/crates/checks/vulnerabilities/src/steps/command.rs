//! One command for the updates of a lockfile, to run in its own folder.

use super::{Affected, keep_latest};
use crate::language::Language;
use crate::lockfile::{self, Format};
use std::collections::{BTreeMap, HashSet};
use std::fmt::Write;

pub(super) fn update(lockfile: &str, packages: &[Affected]) -> Option<String> {
    let (_, format) = lockfile::kind(lockfile)?;
    let (start, before, end) = match format {
        Format::Cargo => return cargo(packages),
        Format::Bun => ("bun update", " ", ""),
        Format::Npm => ("npm update", " ", ""),
        Format::Pnpm => ("pnpm update", " ", " --no-save"),
        Format::Uv => ("uv lock", " --upgrade-package ", ""),
        Format::Poetry => ("poetry update", " ", ""),
        Format::Go => return go(packages),
        Format::Yarn | Format::Requirements | Format::Nuget | Format::Unread => return None,
        // A person writes the version of a step into the file.
        Format::ActionsLock | Format::Uses => return None,
    };
    let mut command = start.to_owned();
    let mut seen = HashSet::new();
    for package in packages {
        if seen.insert(&package.package) {
            command.push_str(before);
            command.push_str(word(&package.package)?);
        }
    }
    command.push_str(end);
    Some(command)
}

fn cargo(packages: &[Affected]) -> Option<String> {
    let mut command = "cargo update".to_owned();
    for package in packages {
        let name = word(&package.package)?;
        let version = word(&package.version)?;
        write!(command, " {name}@{version}").ok()?;
    }
    Some(command)
}

fn go(packages: &[Affected]) -> Option<String> {
    let mut modules = BTreeMap::new();
    for package in packages {
        let to = modules.entry(word(&package.package)?).or_default();
        keep_latest(to, Language::Go, word(package.to.as_deref()?)?);
    }
    let mut command = "go get".to_owned();
    for (name, to) in modules {
        let to = to?;
        let version = to.strip_prefix('v').unwrap_or(&to);
        write!(command, " {name}@v{version}").ok()?;
    }
    Some(command)
}

/// A word from a lockfile or list must neither expand in the shell nor act as a flag.
fn word(text: &str) -> Option<&str> {
    let allowed = |b: u8| b.is_ascii_alphanumeric() || b"._-+/@~".contains(&b);
    (!text.is_empty() && !text.starts_with(['-', '~']) && text.bytes().all(allowed)).then_some(text)
}
