//! Select the changed units and widen the selection when the Cargo graph can add work.

use super::{ConfigInputs, Kind, UnitPick, UnitScope, failure};
use crate::frame::spec::Failure;
use fastgate_lang_rust::cargo::Widen;
use fastgate_workspace::config::Loaded;
use fastgate_workspace::git::Repo;
use fastgate_workspace::select::{
    Changes, Plan, Planned, Reason, SelectionKind, Unseen, UnverifiedInput, Why, every_automatic,
    for_rung_with_inputs_and_configs, with_unseen,
};
use std::collections::{BTreeMap, BTreeSet};

/// What the changes select on one rung: the native units, and the command units, which the gate
/// runs through the test runner and a lone `fastgate lint` or `typecheck` cannot run.
#[derive(Default)]
pub(super) struct Selected {
    pub(super) units: Vec<UnitPick>,
    pub(super) commands: Vec<String>,
}

/// What reaches units besides Git's changed paths: inputs with no trustworthy earlier state, each
/// target with the reason a file Git never lists gives it, and the targets whose records show no
/// such file changed.
#[derive(Clone, Copy)]
pub(super) struct Unlisted<'a> {
    pub(super) unverified: &'a [UnverifiedInput],
    pub(super) unseen: &'a [(String, Reason)],
    pub(super) settled: &'a BTreeSet<String>,
}

/// The units of `kind` the changes select. `widen` keeps the Cargo graphs one snapshot of changes
/// reads, so every rung selected from that snapshot asks Cargo once.
#[allow(clippy::too_many_arguments)]
pub(super) fn selected<'a>(
    kind: Kind,
    loaded: &'a Loaded,
    changes: &'a Changes,
    repo: &Repo,
    unsure: Option<&Reason>,
    unlisted: Unlisted<'_>,
    configs: &ConfigInputs,
    widen: &mut Option<Widen<'a>>,
) -> Result<Selected, Failure> {
    if !super::has_units(kind, loaded) {
        return Err(failure(format!(
            "the config declares no {} unit",
            kind.label()
        )));
    }
    let compiled = &loaded.compiled;
    let select =
        |plan: Option<&Plan>| select_rungs(kind, loaded, changes, unsure, unlisted, configs, plan);
    if unsure.is_some() {
        return select(None);
    }
    let plan = fastgate_workspace::select::select(compiled, changes)?;
    if changes.paths.len() == 1
        && changes.outside.is_empty()
        && let Ok(picks) = select(Some(&plan))
        && includes_all_units(kind, loaded, &picks.units)
    {
        return Ok(picks);
    }
    let widened = widen
        .get_or_insert_with(|| Widen::new(loaded, changes, Some(&repo.top)))
        .plan(plan, false);
    select(Some(&widened))
}

fn includes_all_units(kind: Kind, loaded: &Loaded, picks: &[UnitPick]) -> bool {
    // Cargo can add consumers. Its unavailable-graph reason can only widen
    // Clippy, whose scope is already full, so all units here means the same work.
    let native = loaded
        .compiled
        .model()
        .targets
        .iter()
        .filter(|(name, target)| {
            kind.rungs().contains(&target.rung)
                && target.selection != SelectionKind::OptIn
                && loaded.config.checks.contains_key(*name)
        });
    picks.len() == native.count()
}

fn select_rungs(
    kind: Kind,
    loaded: &Loaded,
    changes: &Changes,
    unsure: Option<&Reason>,
    unlisted: Unlisted<'_>,
    configs: &ConfigInputs,
    plan: Option<&Plan>,
) -> Result<Selected, Failure> {
    let compiled = &loaded.compiled;
    let mut selected = Selected::default();
    for &rung in kind.rungs() {
        if !compiled
            .model()
            .targets
            .values()
            .any(|target| target.rung == rung)
        {
            continue;
        }
        let lane = match (unsure, plan) {
            (Some(reason), _) => every_automatic(compiled, changes, rung, reason.clone())?,
            (_, Some(plan)) => for_rung_with_inputs_and_configs(
                compiled,
                plan.clone(),
                rung,
                unlisted.unverified,
                &configs.changed,
            )?,
            (None, None) => return Err(failure("no project selection was verified")),
        };
        // The files Git never lists reach their readers and the units that follow them, as the
        // test plan's do, so a native unit that follows such a reader checks its whole scope.
        let unseen = unlisted.unseen.to_vec();
        let lane = with_unseen(compiled, lane, (rung, None), unseen, unlisted.settled);
        let (units, commands) = runnable(kind, loaded, lane, &configs.global);
        selected.units.extend(units);
        selected.commands.extend(commands);
    }
    selected.commands.sort();
    selected.commands.dedup();
    Ok(selected)
}

/// The lane's native units, each with its scope, and apart from them its command units.
fn runnable(
    kind: Kind,
    loaded: &Loaded,
    lane: Plan,
    global: &BTreeSet<String>,
) -> (Vec<UnitPick>, Vec<String>) {
    let native = |name: &str| loaded.config.checks.contains_key(name);
    let mut commands = Vec::new();
    let mut run = BTreeMap::new();
    for unit in lane.run {
        if native(&unit.name) {
            let pick = planned(kind, loaded, unit, global);
            run.insert(pick.name.clone(), pick);
        } else {
            commands.push(unit.name);
        }
    }
    for covered in lane.covered {
        if !native(&covered.target.name) {
            // A cover is native evidence for native units only: a command unit stays selected,
            // so a rung that cannot run it says so rather than passing it unseen.
            commands.push(covered.target.name);
            continue;
        }
        let pick = planned(kind, loaded, covered.target, global);
        // A declared cover can only replace full native evidence when its own invocation
        // can establish the same check across the full set.
        if matches!(pick.scope, UnitScope::Full)
            && !run.get(&covered.by).is_some_and(|by: &UnitPick| {
                matches!(by.scope, UnitScope::Full)
                    && loaded.config.checks[&by.name]
                        .unit
                        .same_invocation(&loaded.config.checks[&pick.name].unit)
            })
        {
            run.insert(pick.name.clone(), pick);
        }
    }
    (run.into_values().collect(), commands)
}

/// A native unit's pick, with the scope its reasons call for.
fn planned(kind: Kind, loaded: &Loaded, unit: Planned, global: &BTreeSet<String>) -> UnitPick {
    let check = &loaded.config.checks[&unit.name].unit;
    let tool = check.tool;
    let full = kind.whole_unit()
        || tool == fastgate_workspace::check::Tool::Clippy
        || unit.reasons.iter().any(|r| match r.why {
            Why::Unseen {
                by: Unseen::NotGreen { .. },
                ..
            } => r.path.is_none(),
            Why::FullRun
            | Why::UnverifiedInput
            | Why::Unseen { .. }
            | Why::TrackedLinkChanged
            | Why::HiddenIndexEntry
            | Why::CargoGraphUnavailable => true,
            Why::ToolConfig => {
                tool != fastgate_workspace::check::Tool::Rustfmt
                    || r.path.as_ref().is_some_and(|path| global.contains(path))
            }
            Why::Reads { .. } => r.path.as_deref().is_some_and(|path| {
                !fastgate_workspace::check::paths::within_operands(check, path).unwrap_or(false)
            }),
            Why::Owner { .. }
            | Why::Database { .. }
            | Why::Selects { .. }
            | Why::Follows { .. }
            | Why::CargoGraph { .. }
            | Why::CargoReader { .. }
            | Why::CargoEvery { .. } => false,
        });
    let older = crate::selection::older::since(&unit.reasons);
    let mut pick = UnitPick::new(unit.name, full);
    pick.older = older;
    let files: BTreeSet<_> = unit.reasons.into_iter().filter_map(not_green_over).collect();
    if !full && !files.is_empty() {
        pick.scope = UnitScope::With(files);
    }
    pick
}

/// The file that a unit was not green over, when the reason says so.
fn not_green_over(reason: Reason) -> Option<String> {
    match reason.why {
        Why::Unseen {
            by: Unseen::NotGreen { .. },
            ..
        } => reason.path,
        _ => None,
    }
}
