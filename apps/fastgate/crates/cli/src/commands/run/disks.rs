//! Resolve the disks an individual job or a serial run can write to.

use crate::frame::spec::Failure;
use crate::frame::worker::{StagingJob, TargetJob};
use fastgate_config::{Loaded, Run, RunKind};
use fastgate_diag::{Diagnostic, codes::run as code};
use std::path::PathBuf;

pub(super) fn selection(loaded: &Loaded, names: &[String]) -> Result<Vec<PathBuf>, Failure> {
    // The project file can be below the checkout whose share the lease charges.
    let mut paths = vec![loaded.root.clone()];
    add_selection(loaded, names, &mut paths)?;
    Ok(paths)
}

fn add_selection(
    loaded: &Loaded,
    names: &[String],
    paths: &mut Vec<PathBuf>,
) -> Result<(), Failure> {
    for run in names.iter().filter_map(|name| loaded.config.runs.get(name)) {
        add_run(loaded, run, paths)?;
        add_steps(loaded, &run.needs, paths);
        if let RunKind::Parts(parts) = &run.kind {
            add_selection(loaded, parts, paths)?;
        }
    }
    Ok(())
}

pub(super) fn job(loaded: &Loaded, job: &TargetJob) -> Result<Vec<PathBuf>, Failure> {
    let mut paths = vec![loaded.root.clone()];
    if let Some(StagingJob::Produce { steps, .. }) = job.staging.as_deref() {
        add_steps(loaded, steps, &mut paths);
        return Ok(paths);
    }
    let name = job.part.as_ref().unwrap_or(&job.target);
    let run = loaded.config.runs.get(name).ok_or_else(|| {
        Diagnostic::error(&code::CANNOT_START, format!("unknown job target `{name}`"))
    })?;
    add_run(loaded, run, &mut paths)?;
    if matches!(job.staging.as_deref(), Some(StagingJob::Read { .. })) {
        paths.extend(
            run.reader_build_cache
                .iter()
                .map(|path| loaded.root.join(path)),
        );
    } else {
        add_steps(loaded, &run.needs, &mut paths);
        // A part runs its parent's prepare steps in its own worker.
        if job.part.is_some()
            && let Some(parent) = loaded.config.runs.get(&job.target)
        {
            add_steps(loaded, &parent.needs, &mut paths);
        }
    }
    Ok(paths)
}

fn add_run(loaded: &Loaded, run: &Run, paths: &mut Vec<PathBuf>) -> Result<(), Failure> {
    paths.extend(
        fastgate_run::builds::disk_paths(&loaded.root, run)
            .map_err(|error| Diagnostic::error(&code::CANNOT_START, error))?,
    );
    Ok(())
}

fn add_steps(loaded: &Loaded, names: &[String], paths: &mut Vec<PathBuf>) {
    for step in names
        .iter()
        .filter_map(|name| loaded.config.steps.get(name))
    {
        paths.extend(
            step.outputs
                .iter()
                .map(|output| loaded.root.join(&output.glob)),
        );
        paths.extend(fastgate_run::builds::output_env(&loaded.root, |key| {
            step.env.get(key).map(std::ffi::OsString::from)
        }));
    }
}
