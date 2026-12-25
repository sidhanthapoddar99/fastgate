//! What `fastgate lint` and `fastgate typecheck` run by themselves, for the whole project, for one
//! check or for one boundary.

use super::{Kind, Pick, on_rung, picks};
use crate::frame::spec::Failure;
use crate::selection::unseen::{Seen, Sight};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::git::{Changed, Inventory, Repo};
use fastgate_workspace::select::{Rung, SelectionKind};
use std::collections::BTreeSet;

pub(in crate::commands) fn pick(
    kind: Kind,
    place: (&Loaded, &Repo, Sight<'_>),
    changed: &Changed,
    inventory: &Inventory,
    target: Option<&str>,
) -> Result<(Pick, Option<Seen>), Failure> {
    let loaded = place.0;
    let own = |name: &str| {
        on_rung(kind, loaded, name)
            && (loaded.config.checks.contains_key(name) || loaded.config.runs.contains_key(name))
    };
    let boundary = target.filter(|name| !own(name));
    let names: BTreeSet<_> = match (target, boundary) {
        (Some(_), None) => BTreeSet::new(),
        _ => checks_of(kind, loaded, boundary),
    };
    if let (Some(_), Some(first)) = (boundary, names.first()) {
        let one = |name: &str| {
            let kind = if own(name) { kind } else { Kind::Lint };
            picks([kind], place, changed, inventory, Some(name), false)
        };
        let ([mut pick], seen) = one(first)?;
        pick.kind = kind;
        for name in names.iter().skip(1) {
            let ([more], _) = one(name)?;
            pick.join(more, |_| true);
        }
        return Ok((pick, seen));
    }
    // A lint that checks the types too stands for the type check of its code.
    let lints: BTreeSet<_> = names.into_iter().filter(|name| !own(name)).collect();
    if target.is_some() || lints.is_empty() {
        let ([pick], seen) = picks([kind], place, changed, inventory, target, false)?;
        return Ok((pick, seen));
    }
    let ([mut pick, lint], seen) =
        picks([kind, Kind::Lint], place, changed, inventory, None, true)?;
    pick.join(lint, |name| lints.contains(name));
    Ok((pick, seen))
}

/// The checks (built-in or `custom`) that do what `kind` asks for, for one boundary or for all.
fn checks_of<'a>(kind: Kind, loaded: &'a Loaded, boundary: Option<&'a str>) -> BTreeSet<&'a str> {
    let rungs = kind.rungs().iter();
    let mut found: BTreeSet<&'a str> = rungs
        .flat_map(|rung| loaded.checks_for(word(*rung), boundary))
        .filter(|name| loaded.config.checks.contains_key(*name))
        .collect();
    if let Some(boundary) = boundary {
        for (name, target) in &loaded.config.model.targets {
            if kind.rungs().contains(&target.rung)
                && target.selection != SelectionKind::OptIn
                && loaded.config.runs.contains_key(name)
                && crate::selection::boundaries::of(loaded, name) == Some(boundary)
            {
                found.insert(name.as_str());
            }
        }
    }
    found
}

/// The kind of a check in a boundary's own words.
fn word(rung: Rung) -> &'static str {
    match rung {
        Rung::Lint => "lint",
        Rung::Format => "format",
        Rung::Typecheck => "typecheck",
        Rung::Test => "test",
        Rung::Check => "check",
    }
}

impl Pick {
    /// Takes the units of `other` too that `wanted` names, with the files and configs they need.
    fn join(&mut self, other: Self, wanted: impl Fn(&str) -> bool) {
        let units = other.units.into_iter();
        self.units.extend(units.filter(|unit| wanted(&unit.name)));
        let commands = other.commands.into_iter();
        self.commands.extend(commands.filter(|name| wanted(name)));
        self.commands.sort();
        self.commands.dedup();
        self.configuration.extend(other.configuration);
        self.changed_configs.extend(other.changed_configs);
        self.paths.extend(other.paths);
        union(&mut self.files, other.files);
        union(&mut self.tracked, other.tracked);
    }
}

/// Puts what `more` has besides into `list`. Both are sorted.
fn union(list: &mut Vec<String>, more: Vec<String>) {
    if *list != more {
        list.extend(more);
        list.sort();
        list.dedup();
    }
}
