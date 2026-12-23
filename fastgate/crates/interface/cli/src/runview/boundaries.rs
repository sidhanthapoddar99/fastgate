//! A command-line scope is a union of exact target names and the test targets in each named
//! boundary. A change set can narrow that union, never expand it.

use super::{Failure, Picked, from_changed, named};
use crate::selection::unseen::Sight;
use fastgate_diag::{Diagnostic, codes::run::UNKNOWN_TARGET};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::select::{Outcome, Plan, Rung, SelectionKind};
use std::collections::BTreeSet;

pub(super) fn explicit(
    loaded: &Loaded,
    opened: &crate::commands::queue::project::Checkout,
    names: &[String],
    (changed, sight): (Option<&str>, Sight<'_>),
) -> Result<Picked, Failure> {
    let mut selected = Vec::new();
    for name in names {
        if !loaded.project.boundary.contains_key(name) {
            selected.push(name.clone());
            continue;
        }
        let old = selected.len();
        selected.extend(
            loaded
                .config
                .runs
                .keys()
                .filter(|target| {
                    crate::selection::boundaries::of(loaded, target) == Some(name.as_str())
                })
                .cloned(),
        );
        if selected.len() == old {
            let cause = format!("boundary `{name}` has no test target");
            return Err(Diagnostic::error(&UNKNOWN_TARGET, cause).into());
        }
    }
    let scope = named(loaded, &selected)?;
    let Some(base) = changed else {
        return Ok(scope);
    };
    let made = crate::commands::plan::changed(
        loaded,
        base,
        Rung::Test,
        opened.repo()?,
        (Some(&scope.targets), sight),
    )?;
    Ok(from_changed(loaded, made))
}

pub(crate) fn restrict(loaded: &Loaded, plan: &mut Plan, names: &[String]) {
    let limit: BTreeSet<_> = names.iter().collect();
    plan.run.retain(|target| limit.contains(&target.name));
    // When the covering target is outside the requested scope the covered test has to run.
    for covered in std::mem::take(&mut plan.covered) {
        if limit.contains(&covered.target.name) {
            if limit.contains(&covered.by) {
                plan.covered.push(covered);
            } else {
                plan.run.push(covered.target);
            }
        }
    }
    // A named opt-in target runs when a changed path reached it, or built or served its test
    // database, which reaches no target and so is not in `reached`.
    let opted = names
        .iter()
        .filter(|name| loaded.config.model.targets[*name].selection == SelectionKind::OptIn);
    for name in opted {
        let databases = plan.paths.iter().flat_map(|path| path.database_reasons());
        let reasons: Vec<_> = databases
            .filter(|(target, _)| target == name)
            .map(|(_, reason)| reason)
            .collect();
        if plan.reached.contains_key(name) || !reasons.is_empty() {
            let name = name.clone();
            plan.run
                .push(fastgate_workspace::select::Planned { name, reasons });
        }
    }
    plan.run.sort_by(|a, b| a.name.cmp(&b.name));
    plan.run.dedup_by(|a, b| a.name == b.name);
    if plan.run.is_empty() && plan.outcome != Outcome::NothingChanged {
        plan.outcome = Outcome::AllIgnored;
    } else if !plan.run.is_empty() {
        plan.outcome = Outcome::Selected;
    }
}
