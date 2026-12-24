//! Assemble comparable samples from the retained timing rows and settled reports.

mod output;

use super::cache::Observations;
use super::detect::{Case, Gate, Input, Own, Ran, Target, UnitKind};
use super::{Configured, MemorySample};
use crate::timings::insights as records;
use fastgate_store::{Area, ProjectId};
use std::{path::Path, time::Instant};

pub(super) fn history(
    home: &Path,
    project: &ProjectId,
    observed: &Observations,
    current: &[records::CurrentRun<'_>],
    deadline: Instant,
    checkpointed_only: bool,
) -> fastgate_diag::Result<Input> {
    let records = records::read(home, project.as_str(), deadline, checkpointed_only, current)?;
    let logs = Area::Logs.path(home).join(project.folder_name());
    let mut output = output::Reports::new(&logs, deadline);
    let mut targets: Vec<Target> = records
        .targets
        .into_iter()
        .map(|target| measured(target, &mut output))
        .collect();
    targets.extend(observed.native_units.iter().map(|unit| Target {
        wall_ms: unit.wall_ms.clone(),
        own: Own::exact(&unit.wall_ms),
        ..empty(unit.name.clone(), unit.kind)
    }));
    for memory in &observed.memory {
        assign(&mut targets, &memory.sample);
    }
    let gates = observed
        .gates
        .iter()
        .map(|gate| Gate {
            wall_ms: gate.wall_ms,
            targets: gate.targets.clone(),
        })
        .collect();
    if Instant::now() >= deadline {
        return Err(fastgate_diag::Diagnostic::error(
            &fastgate_diag::codes::home::STORE_OPEN,
            "insight evidence could not be collected within its budget",
        )
        .into());
    }
    Ok(Input { gates, targets })
}

fn measured(target: records::Target, output: &mut output::Reports<'_>) -> Target {
    let binary_cases = target
        .runs
        .first()
        .and_then(|run| run.tool.as_deref())
        .is_some_and(|tool| {
            tool == "fastgate rust"
                || tool.starts_with("fastgate nextest ")
                || tool.starts_with("cargo-nextest ")
        });
    let log_bytes = target
        .log_runs
        .iter()
        .filter_map(|run| output.target_bytes(&target.name, run))
        .collect();
    let mut case_logs = output.case_bytes(&target.name, &target.log_runs);
    let mut cases: Vec<Case> = target
        .cases
        .into_iter()
        .map(|case| Case {
            program: binary_cases
                .then(|| binary(&case.name))
                .flatten()
                .map(str::to_owned),
            log_bytes: case_logs.remove(&case.name).unwrap_or_default(),
            name: case.name,
            timings_ms: case.millis,
        })
        .collect();
    cases.extend(case_logs.into_iter().map(|(name, log_bytes)| Case {
        name,
        log_bytes,
        program: None,
        timings_ms: Vec::new(),
    }));
    let ran = |run: records::Run| Ran {
        started_ms: run.started_ms,
        tests: run.tests,
    };
    Target {
        width: target.width,
        wall_ms: target.runs.iter().map(|run| run.wall_ms).collect(),
        own: Own::of(target.runs.iter().map(|run| (run.wall_ms, run.waits))),
        cases,
        case_runs: target.case_runs,
        log_bytes,
        runs: target.runs.into_iter().map(ran).collect(),
        red: target.red,
        record: target.record,
        ..empty(target.name, UnitKind::Test)
    }
}

fn binary(case: &str) -> Option<&str> {
    let (binary, _) = case.split_once(' ')?;
    (!binary.is_empty()).then_some(binary)
}

fn empty(name: String, kind: UnitKind) -> Target {
    Target {
        name,
        kind,
        wall_ms: Vec::new(),
        own: Own::default(),
        width: None,
        cases: Vec::new(),
        case_runs: 0,
        log_bytes: Vec::new(),
        memory: None,
        database: None,
        runs: Vec::new(),
        red: false,
        record: None,
        settings: None,
    }
}

/// Gives each measured test target what the project's config says of it.
pub(super) fn configure(targets: &mut [Target], configured: Configured) {
    let Configured {
        databases,
        targets: mut settings,
    } = configured;
    for target in targets.iter_mut().filter(|t| t.kind == UnitKind::Test) {
        let mut databases = databases.iter();
        target.database = databases.find(|d| d.target == target.name).cloned();
        target.settings = settings.remove(&target.name);
    }
}

fn assign(targets: &mut Vec<Target>, sample: &MemorySample) {
    let memory = Some(sample.clone());
    if let Some(target) = targets
        .iter_mut()
        .find(|t| t.name == sample.target && t.kind == sample.kind)
    {
        target.memory = memory;
    } else {
        targets.push(Target {
            memory,
            ..empty(sample.target.clone(), sample.kind)
        });
    }
}
