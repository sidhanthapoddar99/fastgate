//! Each old check beside the new one that took its place: the same tool, the same tests, the same
//! limits. A check that got lost stops the migration, because nobody would miss it later.

use super::super::NewForm;
use super::super::plan::cover::folder;
use super::super::plan::role::{Role, role};
use super::facts::changes;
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
    let mut met = BTreeSet::new();
    let mut all = Vec::new();
    let old = before.project.target.iter();
    for (name, target) in old.filter(|(_, target)| target.value.runner != Runner::Parts) {
        let wanted = form.names.get(name);
        let found = match role(&target.value) {
            Role::Check(_) => units(&target.value, wanted, &new.project),
            _ => groups(wanted, &new.project),
        };
        met.extend(found.iter().cloned());
        let changes = found
            .iter()
            .flat_map(|found| changes(before, name, new, found));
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

/// The runs of a tool that check the boundaries which the old one read. Several boundaries may
/// share one, which then follows each of them. Of several runs the one with the old flags counts.
fn units(old: &TargetDef, wanted: Option<&Vec<String>>, new: &ProjectFile) -> Vec<String> {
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
    let found: Vec<_> = new
        .target
        .iter()
        .filter(|(_, target)| of(&target.value))
        .collect();
    let flags = |def: &TargetDef| {
        let words = def.args.iter().map(|word| word.value.clone());
        words.collect::<BTreeSet<_>>()
    };
    let root = |def: &TargetDef| folder(def.root.as_ref().map_or("", |root| &root.value));
    let same_flags = |to: &TargetDef| flags(to) == flags(old);
    let tries: [&dyn Fn(&TargetDef) -> bool; 4] = [
        &|to| same_flags(to) && root(to) == root(old) && to.rung == old.rung,
        &|to| same_flags(to) && root(to) == root(old),
        &same_flags,
        &|_| true,
    ];
    let mut chosen = tries.iter().map(|fits| {
        let fitting = found.iter().filter(|(_, to)| fits(&to.value));
        fitting.map(|(name, _)| (*name).clone()).collect::<Vec<_>>()
    });
    chosen.find(|names| !names.is_empty()).unwrap_or_default()
}
