//! Resolve the disks an individual job or a serial run can write to.

use crate::frame::spec::Failure;
#[cfg(target_os = "linux")]
use crate::frame::worker::TargetJob;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_workspace::config::{Loaded, Run, RunKind};
use std::path::{Path, PathBuf};

pub(super) fn logs<'a>(
    loaded: &'a Loaded,
    named: Option<&'a Path>,
) -> impl Iterator<Item = PathBuf> + 'a {
    loaded
        .config
        .log
        .dir
        .iter()
        .cloned()
        .chain(named.map(Path::to_path_buf))
}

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

#[cfg(target_os = "linux")]
pub(super) fn job(loaded: &Loaded, job: &TargetJob) -> Result<Vec<PathBuf>, Failure> {
    let mut paths = vec![loaded.root.clone()];
    let name = job.part.as_ref().unwrap_or(&job.target);
    let run = loaded.config.runs.get(name).ok_or_else(|| {
        Diagnostic::error(&code::CANNOT_START, format!("unknown job target `{name}`"))
    })?;
    add_run(loaded, run, &mut paths)?;
    add_steps(loaded, &run.needs, &mut paths);
    if job.part.is_some()
        && let Some(parent) = loaded.config.runs.get(&job.target)
    {
        add_steps(loaded, &parent.needs, &mut paths);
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
