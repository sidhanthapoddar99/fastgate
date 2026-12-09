//! Assemble comparable samples from the retained timing rows and settled reports.

mod output;

use super::cache::{Memory as Receipt, Observations};
use super::detect::{Case, Gate, Input, Memory, Target, UnitKind};
use fastgate_store::timings::insights as records;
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
    let path = |area: Area| area.path(home).join(project.folder_name());
    let current_logs = path(Area::Logs);
    let historical_logs = path(Area::Runs);
    let mut output = output::Reports::new(&current_logs, deadline).historical(&historical_logs);
    let mut targets: Vec<Target> = records
        .targets
        .into_iter()
        .map(|target| measured(target, &mut output))
        .collect();
    targets.extend(observed.native_units.iter().map(|unit| Target {
        wall_ms: unit.wall_ms.clone(),
        ..empty(unit.name.clone(), unit.kind)
    }));
    for receipt in &observed.memory {
        assign(&mut targets, receipt);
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
            group: None,
            log_bytes: case_logs.remove(&case.name).unwrap_or_default(),
            name: case.name,
            timings_ms: case.millis,
        })
        .collect();
    cases.extend(case_logs.into_iter().map(|(name, log_bytes)| Case {
        name,
        log_bytes,
        group: None,
        program: None,
        timings_ms: Vec::new(),
    }));
    Target {
        name: target.name,
        kind: UnitKind::Test,
        width: target.width,
        wall_ms: target.runs.iter().map(|run| run.wall_ms).collect(),
        cases,
        log_bytes,
        memory: None,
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
        width: None,
        cases: Vec::new(),
        log_bytes: Vec::new(),
        memory: None,
    }
}

fn assign(targets: &mut Vec<Target>, receipt: &Receipt) {
    let memory = Some(Memory {
        peak_bytes: receipt.peak_bytes,
        grant_bytes: receipt.grant_bytes,
        tmpdir_peak_bytes: receipt.tmpdir_peak_bytes,
        tmpdir_limit_bytes: receipt.tmpdir_limit_bytes,
        scratch_peak_bytes: receipt.scratch_peak_bytes,
        scratch_limit_bytes: receipt.scratch_limit_bytes,
        shmem_peak_bytes: receipt.shmem_peak_bytes,
    });
    if let Some(target) = targets
        .iter_mut()
        .find(|t| t.name == receipt.name && t.kind == receipt.kind)
    {
        target.memory = memory;
    } else {
        targets.push(Target {
            memory,
            ..empty(receipt.name.clone(), receipt.kind)
        });
    }
}
