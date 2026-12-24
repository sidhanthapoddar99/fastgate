//! Old-to-new config key table and canonical key lookup.

use super::numbers;

/// One renamed key, dotted as a file spells it. No old or new key holds a quoted part.
pub(in crate::config) struct Rename {
    pub old: &'static str,
    pub new: &'static str,
    pub in_global: bool,
    pub in_project: bool,
}

impl Rename {
    /// Whether the rename holds in the global file, or else in a project's files.
    pub(in crate::config) fn applies(&self, is_global: bool) -> bool {
        if is_global {
            self.in_global
        } else {
            self.in_project
        }
    }
}

const fn rename(old: &'static str, new: &'static str) -> Rename {
    Rename {
        old,
        new,
        in_global: true,
        in_project: true,
    }
}

const fn project(old: &'static str, new: &'static str) -> Rename {
    Rename {
        in_global: false,
        ..rename(old, new)
    }
}

const fn global(old: &'static str, new: &'static str) -> Rename {
    Rename {
        in_project: false,
        ..rename(old, new)
    }
}

pub(in crate::config) const RENAMES: &[Rename] = &[
    project("project.id", "general.id"),
    project("project.include", "general.include"),
    project("project.show-insights", "general.show-insights"),
    rename("defaults.tier", "general.tier"),
    rename("defaults.budget", "test.budget"),
    rename("defaults.fail_fast", "test.fail-fast"),
    rename("rust.build-once", "rust.test.build-once"),
    rename("rust.one-target", "rust.test.one-target"),
    rename("rust.test-profile.opt-level", "rust.test.profile.opt-level"),
    rename("rust.test-profile.debug", "rust.test.profile.debug"),
    rename(
        "rust.test-profile.incremental",
        "rust.test.profile.incremental",
    ),
    global("builds.ram-budget", "ram.budget"),
    global("cache.max-pass-bytes", "retention.max-pass-bytes"),
    global("cache.max-trace-bytes", "retention.max-trace-bytes"),
];

/// The old tables, each with the table its keys moved to. The keys of `[defaults]` moved to
/// `[general]` too, so only a key inside it has one new name.
pub(in crate::config) const OLD_TABLES: &[Rename] = &[
    rename("project", "general"),
    rename("defaults", "test"),
    rename("rust.test-profile", "rust.test.profile"),
    global("builds", "ram"),
];

/// The parts of a dotted key from these tables.
pub(in crate::config) fn parts(dotted: &'static str) -> Vec<&'static str> {
    dotted.split('.').collect()
}

/// The old Rust builds cleanup's switch, and the key that took its place, where 0 turns the
/// cleanup off.
pub(in crate::config) const OLD_BUILDS_SWITCH: (&str, &str) = (
    "retention.clean-old-builds",
    "retention.old-builds-after-days",
);

/// Every old key with the one that took its place, but for the `[testing]` spelling of `[test]`.
fn moved() -> impl Iterator<Item = (&'static str, &'static str)> {
    let renamed = RENAMES.iter().map(|rename| (rename.old, rename.new));
    renamed.chain([OLD_BUILDS_SWITCH])
}

/// The older names that a file may still hold in place of the dotted `key`.
pub(in crate::config) fn older_names(key: &str) -> Vec<String> {
    let testing = key.strip_prefix("test.");
    let testing = testing.map(|rest| format!("testing.{rest}"));
    let moved = moved().filter(|(_, new)| *new == key);
    let number = key.strip_suffix(numbers::NEW);
    let number = number.map(|table| format!("{table}{}", numbers::OLD));
    moved
        .map(|(old, _)| old.to_owned())
        .chain(testing)
        .chain(number.filter(|old| canonical_key(old).as_deref() == Some(key)))
        .collect()
}

/// Maps a legacy dotted key (or `[testing]` spelling) to its canonical dotted key, when one exists.
pub(crate) fn canonical_key(key: &str) -> Option<String> {
    if let Some(rest) = key.strip_prefix("testing.") {
        let key = format!("test.{rest}");
        return Some(numbers::today(&key).unwrap_or(key));
    }
    if let Some(key) = numbers::today(key) {
        return Some(key);
    }
    if key == "testing" {
        return Some("test".into());
    }
    let tables = OLD_TABLES.iter().filter(|table| table.old != "defaults");
    moved()
        .chain(tables.map(|table| (table.old, table.new)))
        .find(|(old, _)| *old == key)
        .map(|(_, new)| new.to_owned())
}
