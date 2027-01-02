//! The recipes behind the units of a check, which run before anything looks for a unit's pass.

use super::reuse::Scoped;
use crate::commands::recipes::Kitchen;
use crate::frame::spec::Failure;
use fastgate_diag::blocked::{Blocked, Failed};
use fastgate_diag::findings::UnitResult;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_lint::Job;
use fastgate_run::session::{StepReport, run_redactor};
use fastgate_workspace::config::{Loaded, Reuse};
use std::collections::{BTreeMap, BTreeSet};

/// What the recipes behind some units did.
#[derive(Default)]
pub(super) struct Made {
    pub(super) steps: Vec<StepReport>,
    /// The units that cannot run, because a recipe that they need failed.
    pub(super) blocked: Vec<UnitResult>,
    /// What the recipes behind each of the others make.
    pub(super) files: BTreeMap<String, BTreeSet<String>>,
}

/// Runs what the recipes behind `jobs` must make, and with `ahead` also those behind every other
/// native unit of the project. A look without a grant starts nothing.
pub(super) fn make(
    loaded: &Loaded,
    jobs: &[Job<'_>],
    (scope, ahead): (Scoped<'_>, bool),
) -> Result<Made, Failure> {
    let recipes = &loaded.config.recipes;
    let own = jobs.iter().map(|job| job.unit.name.as_str());
    let others = loaded.config.checks.keys().filter(|_| ahead);
    let names: BTreeSet<&str> = own.chain(others.map(String::as_str)).collect();
    let mut names = names
        .into_iter()
        .filter(|name| !recipes.of(name).is_empty())
        .peekable();
    let Some(lease) = scope.lease.filter(|_| names.peek().is_some()) else {
        return Ok(Made::default());
    };
    let kitchen = Kitchen {
        retryable: false,
        loaded,
        home: scope.home,
        project: scope.project,
        lease,
        dir: None,
        redactor: &run_redactor(&loaded.config, None),
        fresh: loaded.config.reuse == Reuse::Nothing,
        stopped: &|| false,
        threads: lease.threads(),
    };
    let made = kitchen.make(names, &|_, _| {})?;
    let blocked = jobs.iter().filter_map(|job| {
        let by = made.blocked.get(&job.unit.name)?;
        let log = by.log.to_string_lossy();
        let failed = Failed {
            step: &by.block,
            why: by.why.as_deref(),
            log: Some(&log),
        };
        let target = &job.unit.name;
        let why = Blocked { target, by: failed }.to_string();
        let unit = UnitResult::new(target, job.unit.tool.name());
        Some(unit.not_run(Diagnostic::error(&code::STEP_FAILED, why)))
    });
    Ok(Made {
        blocked: blocked.collect(),
        steps: made.steps,
        files: jobs
            .iter()
            .filter_map(|job| made.files.get_key_value(&job.unit.name))
            .map(|(name, files)| (name.clone(), files.iter().cloned().collect()))
            .collect(),
    })
}
