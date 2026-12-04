//! A speculative test job is always a bounded cohort of affected per-file commands.

mod launch;
#[cfg(test)]
mod tests;

use super::{gate, machine, ordinary_cache, per_file};
use crate::frame::spec::Failure;
use fastgate_cache::declared::SelectionMemo;
use fastgate_config::{Loaded, PerFile, RunKind};
use fastgate_diag::{Diagnostic, codes::run::CANNOT_START};
use fastgate_home::{Home, ProjectId};
use fastgate_queue::{Lease, Queue};
use fastgate_run::guard::Guard;
use fastgate_select::{Rung, SelectionKind, Tier};
use serde::{Deserialize, Serialize};

const MAX_EDITS: usize = 128;
pub(super) const MAX_INVENTORY: usize = 256;
pub(super) const MAX_COHORT: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::commands) struct Job {
    pub target: String,
    pub files: Vec<String>,
    pub(super) edited: Vec<String>,
}

pub(in crate::commands) fn candidates(
    loaded: &Loaded,
    selected: &[String],
    edited: &[String],
) -> Vec<Job> {
    if !machine::tree::enabled(loaded) {
        return Vec::new();
    }
    eligible_candidates(loaded, selected, edited)
}

fn eligible_candidates(loaded: &Loaded, selected: &[String], edited: &[String]) -> Vec<Job> {
    if !valid_edits(edited) {
        return Vec::new();
    }
    selected
        .iter()
        .filter_map(|target| {
            let settings = eligible(loaded, target)?;
            let files =
                fastgate_run::command::per_file::inventory(&loaded.root, edited, settings).ok()?;
            Some(Job {
                target: target.clone(),
                files,
                edited: edited.to_vec(),
            })
        })
        .collect()
}

fn valid_edits(edited: &[String]) -> bool {
    !edited.is_empty()
        && edited.len() <= MAX_EDITS
        && edited.windows(2).all(|pair| pair[0] < pair[1])
        && edited.iter().all(|path| {
            !path.is_empty()
                && !fastgate_tree::forbidden(std::path::Path::new(path))
                && fastgate_tree::Label::new(fastgate_tree::Root::Checkout, path.as_bytes()).is_ok()
        })
}

fn eligible<'a>(loaded: &'a Loaded, target: &str) -> Option<&'a PerFile> {
    let row = loaded.config.model.targets.get(target)?;
    let run = loaded.config.runs.get(target)?;
    let RunKind::PerFile(settings) = &run.kind else {
        return None;
    };
    (row.rung == Rung::Test
        && row.tier == Tier::Fast
        && row.selection != SelectionKind::OptIn
        && run.kind.command_width().is_none_or(|width| width <= 2)
        && run.needs.is_empty()
        && run.wrap.is_empty()
        && run.prepare_output.is_none()
        && run.reader_build_cache.is_empty()
        && !run.env.contains_key("TMPDIR")
        && !run.env.contains_key("FG_TEMP_CONTROL")
        && loaded.config.result_cache_clock_ttl.is_none())
    .then_some(settings)
}

pub(in crate::commands) fn execute(
    loaded: &Loaded,
    home: &Home,
    project: &ProjectId,
    queue: &Queue,
    lease: Lease,
    job: &Job,
) -> Result<(), Failure> {
    if !lease.is_speculative() || !machine::tree::enabled(loaded) || !valid_edits(&job.edited) {
        return Err(fault("the per-file speculative request was not verified"));
    }
    let Some(settings) = eligible(loaded, &job.target) else {
        return Ok(());
    };
    let inputs = per_file::inventory(loaded, &job.target).map_err(fault)?;
    if inputs.is_empty() {
        return Ok(());
    }
    let direct = fastgate_run::command::per_file::inventory(&loaded.root, &job.edited, settings)
        .map_err(fault)?;
    if direct != job.files || !direct.iter().all(|file| inputs.binary_search(file).is_ok()) {
        return Ok(());
    }
    let picked = crate::runview::named(loaded, std::slice::from_ref(&job.target))?;
    machine::verify_scope(queue, &lease, loaded, project, &picked.targets, false)?;
    let run_id = lease.run().clone();
    let registration = lease.registration();
    let runner = machine::Reserved::new(lease, Guard::Required, false)?;
    let work = machine::Work {
        result_reuse: true,
        ..gate::work(loaded, project, &picked, &run_id)
    };
    let memo = SelectionMemo::default();
    let source = machine::ordinary_lookup::Source::batch(
        &work,
        home,
        &memo,
        ordinary_cache::tree_environment().collect(),
    );
    machine::tree::speculative_files(
        &source,
        job,
        &inputs,
        |files| launch::run(&work, home, &runner, job, files),
        |writer| {
            if still_current(loaded, job, &inputs) {
                crate::commands::pregate::publish_in(queue, &registration, || writer.publish())?;
            }
            Ok(())
        },
    )
}

fn still_current(loaded: &Loaded, job: &Job, inputs: &[String]) -> bool {
    let current = crate::commands::pregate::work::load(&loaded.root);
    current.is_ok_and(|current| {
        machine::tree::enabled(&current)
            && current.config == loaded.config
            && current.consulted_files == loaded.consulted_files
            && per_file::inventory(&current, &job.target).is_ok_and(|files| files == inputs)
    })
}

pub(super) fn fault(why: impl Into<String>) -> Failure {
    Diagnostic::error(&CANNOT_START, why.into()).into()
}
