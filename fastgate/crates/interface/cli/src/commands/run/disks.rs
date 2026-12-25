//! Resolve the disks an individual job or a serial run can write to.

use crate::frame::spec::Failure;
use crate::frame::worker::TargetJob;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_workspace::config::{Loaded, Run, RunKind};
use fastgate_workspace::select::chosen::taken;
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
    for (name, run) in names
        .iter()
        .filter_map(|name| loaded.config.runs.get_key_value(name))
    {
        add_run(loaded, run, paths)?;
        add_recipes(loaded, name, paths);
        add_steps(loaded, &run.needs, paths);
        if let RunKind::Parts(parts) = &run.kind {
            add_selection(loaded, parts, paths)?;
        }
    }
    Ok(())
}

pub(super) fn job(loaded: &Loaded, job: &TargetJob) -> Result<Vec<PathBuf>, Failure> {
    let mut paths = vec![loaded.root.clone()];
    let name = job.leaf();
    let run = loaded.config.runs.get(name).ok_or_else(|| {
        Diagnostic::error(&code::CANNOT_START, format!("unknown job target `{name}`"))
    })?;
    add_run(loaded, run, &mut paths)?;
    add_steps(loaded, &run.needs, &mut paths);
    add_recipes(loaded, name, &mut paths);
    if job.part.is_some()
        && let Some(parent) = loaded.config.runs.get(&job.target)
    {
        add_steps(loaded, &parent.needs, &mut paths);
    }
    Ok(paths)
}

/// The run's known disk outputs: its language's when it builds with Cargo, else the folders
/// Cargo's variables, its own folder and its Go build cache name.
fn add_run(loaded: &Loaded, run: &Run, paths: &mut Vec<PathBuf>) -> Result<(), Failure> {
    if let Some(native) = fastgate_lang_rust::builds::disk_paths(&loaded.root, run) {
        paths.extend(native.map_err(|error| Diagnostic::error(&code::CANNOT_START, error))?);
        return Ok(());
    }
    let cwd = run.cwd.as_deref().unwrap_or(&loaded.root);
    paths.extend(fastgate_lang_rust::builds::output_env(cwd, |key| {
        run.env.get(key).map(std::ffi::OsString::from)
    }));
    paths.extend(run.cwd.iter().cloned());
    if matches!(run.kind, fastgate_workspace::config::RunKind::Go(_)) {
        paths.extend(fastgate_lang_go::cache::Source::disk_path(cwd, &run.env));
    }
    Ok(())
}

/// Where the recipes behind `target` write.
fn add_recipes(loaded: &Loaded, target: &str, paths: &mut Vec<PathBuf>) {
    let recipes = &loaded.config.recipes;
    for name in recipes.needed([target]) {
        let block = &recipes.blocks[name];
        let writes = taken(&block.writes);
        paths.extend(writes.map(|output| loaded.root.join(&output.glob)));
        let cwd = match block.root.is_empty() {
            true => loaded.root.clone(),
            false => loaded.root.join(&block.root),
        };
        paths.extend(fastgate_lang_rust::builds::output_env(&cwd, |key| {
            block.env.get(key).map(std::ffi::OsString::from)
        }));
    }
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
        paths.extend(fastgate_lang_rust::builds::output_env(
            &loaded.root,
            |key| step.env.get(key).map(std::ffi::OsString::from),
        ));
    }
}
