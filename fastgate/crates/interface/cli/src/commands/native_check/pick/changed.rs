//! What the changes select of one kind: every check of it, or those that the command line names.

use super::{Kind, Pick, native, on_rung, picks};
use crate::frame::spec::Failure;
use crate::selection::asked::Asked;
use crate::selection::step::Step;
use crate::selection::unseen::Sight;
use fastgate_workspace::config::Loaded;
use fastgate_workspace::git::{Changed, Inventory, Repo};
use fastgate_workspace::select::SelectionKind;

pub(in crate::commands) fn changed(
    kind: Kind,
    asked: &Asked,
    place: (&Loaded, &Repo, Sight<'_>),
    changed: &Changed,
    inventory: &Inventory,
) -> Result<Pick, Failure> {
    let loaded = place.0;
    let targets = &loaded.config.model.targets;
    let by_itself = |name: &&String| targets[*name].selection != SelectionKind::OptIn;
    let (reached, by_name): (Vec<_>, Vec<_>) = native(kind, asked, loaded).partition(by_itself);
    let lent = reached.iter().any(|name| !on_rung(kind, loaded, name));
    let own = reached.iter().any(|name| on_rung(kind, loaded, name));
    // A kind borrows a pass only from one that runs too, and only then must each changed file
    // have one.
    let both = asked.whole(Step::Lint) && asked.whole(Step::Typecheck);
    let pick = |kind: Kind, name: Option<&str>, borrows: bool| {
        let ([mut pick], _) = picks([kind], place, changed, inventory, name, borrows)?;
        if name.is_none() {
            pick.units.retain(|unit| reached.contains(&&unit.name));
        }
        Ok::<_, Failure>(pick)
    };
    let mut parts = Vec::new();
    if own || (asked.names.is_none() && !lent) {
        parts.push(pick(kind, None, both)?);
    }
    if lent {
        parts.push(pick(Kind::Lint, None, false)?);
    }
    for name in by_name {
        parts.push(pick(kind, Some(name), false)?);
    }
    let mut parts = parts.into_iter();
    let mut whole = parts.next().expect("a check of the kind");
    whole.kind = kind;
    for more in parts {
        whole.join(more);
    }
    match both {
        true => whole.require_gate_coverage(loaded),
        false => Ok(whole),
    }
}

impl Pick {
    /// Takes the units of `other` too, with the files and configs they need.
    fn join(&mut self, other: Self) {
        self.units.extend(other.units);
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
