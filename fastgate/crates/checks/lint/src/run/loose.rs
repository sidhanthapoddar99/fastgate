//! Decides which candidate files are *loose* — ignored files seen only by `Discovery::ProjectFile`
//! units whose tool discovers files by walking (not tools whose whole inputs are known, such as
//! Clippy), that Git does not list, no config names, and no compiled reader matches.

use super::{CommandBaseline, Control, whole_inputs_known};
use fastgate_workspace::check::{Discovery, Tool, Unit};
use fastgate_workspace::config::{Check, Loaded};
use fastgate_workspace::select::Compiled;
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// Whether `tool` walks the project for `Discovery::ProjectFile` candidates rather than knowing
/// its whole inputs (such as Clippy from Cargo metadata).
pub fn has_loose_candidates(tool: Tool) -> bool {
    tool.discovery() == Discovery::ProjectFile && !whole_inputs_known(tool)
}

/// Context for deciding whether a native candidate path is loose.
#[derive(Clone, Copy, Default)]
pub struct Loose<'a> {
    pub files: &'a [String],
    pub tracked: &'a [String],
    pub configuration: Option<&'a BTreeSet<String>>,
    pub compiled: Option<&'a Compiled>,
    pub checks: Option<&'a BTreeMap<String, Check>>,
    /// Cached set of project-walk paths already known to be unlisted by Git, not in
    /// `configuration`, and matched by no compiled reader.
    pub unlisted_unread: Option<&'a HashSet<String>>,
}

impl<'a> Loose<'a> {
    pub fn of(
        loaded: &'a Loaded,
        files: &'a [String],
        tracked: &'a [String],
        configuration: &'a BTreeSet<String>,
    ) -> Self {
        Self {
            files,
            tracked,
            configuration: Some(configuration),
            compiled: Some(&loaded.compiled),
            checks: Some(&loaded.config.checks),
            unlisted_unread: None,
        }
    }

    pub fn with_cached(mut self, cached: &'a HashSet<String>) -> Self {
        self.unlisted_unread = Some(cached);
        self
    }

    pub(super) fn from_unit(files: &'a [String], control: &Control<'a>) -> Self {
        if control.loose.compiled.is_some()
            || control.loose.configuration.is_some()
            || control.loose.checks.is_some()
        {
            control.loose
        } else {
            Self {
                files,
                ..Self::default()
            }
        }
    }

    /// Whether `path` is unlisted by Git, not in `configuration`, and matched by no compiled reader.
    pub(super) fn is_unlisted_unread(&self, path: &str) -> bool {
        if let Some(cached) = self.unlisted_unread
            && cached.contains(path)
        {
            return true;
        }
        self.check_unlisted_unread(path)
    }

    pub(super) fn check_unlisted_unread(&self, path: &str) -> bool {
        let listed = |sorted: &[String]| {
            sorted
                .binary_search_by(|entry| entry.as_str().cmp(path))
                .is_ok()
        };
        if listed(self.files) || listed(self.tracked) {
            return false;
        }
        if self.configuration.is_some_and(|cfg| cfg.contains(path))
            || self
                .compiled
                .is_some_and(|compiled| compiled.readers(path).next().is_some())
        {
            return false;
        }
        true
    }

    /// Whether `path` is a loose candidate: seen only by `Discovery::ProjectFile` units whose tool
    /// walks for files, not listed by Git (`files` or `tracked`), not a config of any unit or of
    /// the project, and with no compiled reader.
    pub fn is_loose(
        &self,
        path: &str,
        baseline: Option<&CommandBaseline>,
        unit: Option<(&Unit, &BTreeSet<String>)>,
    ) -> bool {
        if unit.is_some_and(|(_, configs)| configs.contains(path)) {
            return false;
        }
        if let Some(baseline) = baseline {
            if baseline.configs.values().any(|set| set.contains(path)) {
                return false;
            }
            let mut seen = false;
            for (name, set) in &baseline.units {
                if set.contains(path) {
                    seen = true;
                    if !self.is_loose_unit(name, unit.map(|(u, _)| u)) {
                        return false;
                    }
                }
            }
            if !seen && !unit.is_some_and(|(u, _)| has_loose_candidates(u.tool)) {
                return false;
            }
        } else if !unit.is_some_and(|(u, _)| has_loose_candidates(u.tool)) {
            return false;
        }
        self.is_unlisted_unread(path)
    }

    fn is_loose_unit(&self, name: &str, current: Option<&Unit>) -> bool {
        if let Some(checks) = self.checks {
            checks
                .get(name)
                .is_some_and(|check| has_loose_candidates(check.unit.tool))
        } else {
            current.is_some_and(|u| u.name == name && has_loose_candidates(u.tool))
        }
    }
}

pub(crate) fn same_non_loose_sets(
    a: &BTreeSet<String>,
    b: &BTreeSet<String>,
    skip_a: impl Fn(&str) -> bool,
    skip_b: impl Fn(&str) -> bool,
) -> bool {
    first_non_loose_set_diff(a, b, skip_a, skip_b).is_none()
}

pub(super) fn baseline_matches(
    baseline: &CommandBaseline,
    unit: &Unit,
    configs: &BTreeSet<String>,
    names: &BTreeSet<String>,
    before: &crate::inputs::snapshot::Snapshot,
    loose: &Loose<'_>,
) -> bool {
    let skip = |p: &str| loose.is_loose(p, Some(baseline), Some((unit, configs)));
    let units_match = baseline
        .units
        .get(&unit.name)
        .is_some_and(|expected| same_non_loose_sets(expected, names, skip, skip));
    units_match
        && !before
            .changed_since(&baseline.identities)
            .into_iter()
            .any(|p| !skip(p))
}

fn first_non_loose_set_diff<'a>(
    a: &'a BTreeSet<String>,
    b: &'a BTreeSet<String>,
    skip_a: impl Fn(&str) -> bool,
    skip_b: impl Fn(&str) -> bool,
) -> Option<&'a str> {
    if let Some(only_a) = a.iter().find(|p| !b.contains(*p) && !skip_a(p)) {
        return Some(only_a.as_str());
    }
    b.iter()
        .find(|p| !a.contains(*p) && !skip_b(p))
        .map(String::as_str)
}

fn first_map_set_diff(
    a: &BTreeMap<String, BTreeSet<String>>,
    b: &BTreeMap<String, BTreeSet<String>>,
) -> Option<String> {
    for (unit, set_a) in a {
        let Some(set_b) = b.get(unit) else {
            return Some(format!("config of `{unit}`"));
        };
        if let Some(path) = set_a.symmetric_difference(set_b).next() {
            return Some(format!("`{path}`"));
        }
    }
    b.keys()
        .find(|unit| !a.contains_key(*unit))
        .map(|unit| format!("config of `{unit}`"))
}

impl CommandBaseline {
    /// The first non-loose file or config that differs between `self` and `other`, or `None` when
    /// both agree on every non-loose input.
    pub fn first_non_loose_diff(&self, other: &Self, loose: &Loose<'_>) -> Option<String> {
        if self.configs != other.configs {
            return first_map_set_diff(&self.configs, &other.configs)
                .or_else(|| Some("unit configuration".to_owned()));
        }
        if self.units.len() != other.units.len() {
            return Some("selected units".to_owned());
        }
        for (name, before) in &self.units {
            let Some(after) = other.units.get(name) else {
                return Some(format!("unit `{name}`"));
            };
            if let Some(path) = first_non_loose_set_diff(
                before,
                after,
                |p| loose.is_loose(p, Some(self), None),
                |p| loose.is_loose(p, Some(other), None),
            ) {
                return Some(format!("`{path}`"));
            }
        }
        if let Some(path) = other
            .identities
            .changed_since(&self.identities)
            .into_iter()
            .find(|p| !loose.is_loose(p, Some(other), None))
        {
            return Some(format!("`{path}`"));
        }
        if let Some(path) = self
            .identities
            .changed_since(&other.identities)
            .into_iter()
            .find(|p| !loose.is_loose(p, Some(self), None))
        {
            return Some(format!("`{path}`"));
        }
        None
    }
}
