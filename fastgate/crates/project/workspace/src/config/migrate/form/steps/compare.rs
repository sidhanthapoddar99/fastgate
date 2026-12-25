//! Each old check beside the new one that took its place: the same tool, the same tests, the same
//! limits. A check that got lost stops the migration, because nobody would miss it later.

use super::super::NewForm;
use super::super::plan::cover::folder;
use super::super::plan::role::{Role, role};
use super::super::plan::units::project;
use super::facts::{changes, flags};
use super::packages;
use crate::config::de::Sourced;
use crate::config::form::facts::Facts;
use crate::config::keys::project::ProjectFile;
use crate::config::keys::target::{Rung, Runner, TargetDef};
use crate::config::load::Loaded;
use fastgate_diag::{Diagnostic, codes};
use std::collections::BTreeSet;

/// What became of a check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Same,
    Changed,
    OnlyOld,
    OnlyNew,
}

impl Outcome {
    pub const fn word(self) -> &'static str {
        match self {
            Self::Same => "same",
            Self::Changed => "changed",
            Self::OnlyOld => "only-old",
            Self::OnlyNew => "only-new",
        }
    }
}

/// One setting that is another one now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub what: &'static str,
    pub old: String,
    pub new: String,
}

/// One old check and the new ones that do its work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Compared {
    pub old: Option<String>,
    pub new: Vec<String>,
    pub outcome: Outcome,
    pub changes: Vec<Change>,
    /// For a check that only the old config has: whether a note says so.
    pub said: bool,
}

pub(super) fn compare(form: &NewForm, new: &Loaded) -> Vec<Compared> {
    let Some(before) = &form.before else {
        return Vec::new();
    };
    let tree = Facts::new(&before.root);
    let mut met = BTreeSet::new();
    let mut all = Vec::new();
    let old = before.project.target.iter();
    for (name, target) in old.filter(|(_, target)| target.value.runner != Runner::Parts) {
        let wanted = form.names.get(name);
        let found = match role(&target.value) {
            Role::Check(_) => {
                let (found, all) = units((&target.value, &tree), wanted, &new.project);
                met.extend(all);
                found
            }
            _ => groups(wanted, &new.project),
        };
        met.extend(found.iter().flat_map(|name| parts(name, &new.project)));
        met.extend(found.iter().cloned());
        let changes = found
            .iter()
            .flat_map(|found| changes((before, &tree), name, new, found));
        let mut changes: Vec<Change> = changes.collect();
        changes.dedup();
        all.push(Compared {
            old: Some(name.clone()),
            outcome: match (found.is_empty(), changes.is_empty()) {
                (true, _) => Outcome::OnlyOld,
                (false, true) => Outcome::Same,
                (false, false) => Outcome::Changed,
            },
            said: wanted.is_some_and(Vec::is_empty),
            new: found,
            changes,
        });
    }
    let more = new
        .project
        .target
        .keys()
        .filter(|name| !met.contains(*name));
    all.extend(more.map(|name| Compared {
        old: None,
        new: vec![name.clone()],
        outcome: Outcome::OnlyNew,
        changes: Vec::new(),
        said: true,
    }));
    all
}

/// A check that would get lost, and that no note names, is a fault of the migration itself.
pub(super) fn refuse_lost(checks: &[Compared]) -> Result<(), Vec<Diagnostic>> {
    let lost = checks
        .iter()
        .filter(|check| check.outcome == Outcome::OnlyOld && !check.said);
    let names: Vec<_> = lost.filter_map(|check| check.old.as_deref()).collect();
    if names.is_empty() {
        return Ok(());
    }
    let why = format!(
        "`{}` would get lost, so nothing was written. This is a fault of fastgate: please report it",
        names.join("`, `")
    );
    Err(vec![Diagnostic::error(&codes::config::NOT_MIGRATED, why)])
}

/// The groups and commands that the old target became, as far as the new config has them.
fn groups(wanted: Option<&Vec<String>>, new: &ProjectFile) -> Vec<String> {
    let there = |name: &&String| new.target.contains_key(*name);
    wanted
        .into_iter()
        .flatten()
        .filter(there)
        .cloned()
        .collect()
}

/// The checks that one of several folders was split into.
fn parts(name: &str, new: &ProjectFile) -> Vec<String> {
    let parts = new
        .target
        .get(name)
        .and_then(|target| target.value.parts.as_ref());
    let parts = parts.into_iter().flat_map(|parts| &parts.value);
    parts.map(|part| part.value.clone()).collect()
}

/// The runs of a tool that check the boundaries which the old one read, first the ones that do most
/// as it did, then all. Several boundaries may share one, which then follows each of them.
fn units(
    (old, tree): (&TargetDef, &Facts<'_>),
    wanted: Option<&Vec<String>>,
    new: &ProjectFile,
) -> (Vec<String>, Vec<String>) {
    let names = wanted.into_iter().flatten();
    let boundaries: BTreeSet<&str> = names
        .filter_map(|name| Some(name.rsplit_once('.')?.0))
        .collect();
    // Clippy answers a type check of Rust, so its lint may stand for both.
    let clippy = old.runner == Runner::Clippy && old.rung == Rung::Typecheck;
    let of = |def: &TargetDef| {
        let mut owners = def.boundary.iter().chain(&def.follows);
        owners.any(|owner| boundaries.contains(owner.value.as_str()))
            && def.runner == old.runner
            && (def.rung == old.rung || (clippy && def.rung == Rung::Lint))
    };
    let targets = new.target.iter();
    let all: Vec<_> = targets.filter(|(_, target)| of(&target.value)).collect();
    // Of several runs for the packages of one boundary, the ones that name this package count.
    let own = packages::of(old, tree);
    let covers = |def: &TargetDef| !own.is_disjoint(&packages::of(def, tree));
    let mut found = all.clone();
    found.retain(|(_, target)| covers(&target.value));
    if found.is_empty() {
        found.clone_from(&all);
    }
    // A type check of another project does not do the work of this one.
    let projects = |def: &TargetDef| tree.projects(&Vec::from_iter(project(def, tree)));
    let looked = projects(old);
    let looks = |def: &TargetDef| projects(def).iter().any(|file| looked.contains(file));
    found.retain(|(_, target)| looked.is_empty() || looks(&target.value));
    let root = |def: &TargetDef| folder(def.root.as_ref().map_or("", |root| &root.value));
    let same_flags = |to: &TargetDef| flags(to) == flags(old);
    let tries: [&dyn Fn(&TargetDef) -> bool; 5] = [
        &|to| same_flags(to) && root(to) == root(old) && to.rung == old.rung,
        &|to| same_flags(to) && to.rung == old.rung,
        &|to| same_flags(to) && root(to) == root(old),
        &same_flags,
        &|_| true,
    ];
    let names = |found: Vec<&(&String, &Sourced<TargetDef>)>| -> Vec<String> {
        found.into_iter().map(|(name, _)| (*name).clone()).collect()
    };
    let mut chosen = tries
        .iter()
        .map(|fits| names(found.iter().filter(|(_, to)| fits(&to.value)).collect()));
    let chosen = chosen.find(|names| !names.is_empty()).unwrap_or_default();
    (chosen, names(all.iter().collect()))
}
