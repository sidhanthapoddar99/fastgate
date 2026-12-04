//! Use the normal per-file runner with an exact subset and scratch-only output.

use super::{Job, fault};
use crate::commands::run::machine::{Reserved, Work};
use crate::frame::spec::Failure;
use fastgate_home::{Area, Home};
use fastgate_run::command::per_file::Plan;
use fastgate_run::folder::{Folder, Scratch};
use fastgate_run::guard::Guard;
use fastgate_run::session::{self, Observations, Report, Request};
use std::collections::BTreeMap;

pub(super) fn run(
    work: &Work<'_>,
    home: &Home,
    machine: &Reserved,
    job: &Job,
    mut files: Vec<String>,
) -> Result<Report, Failure> {
    let scratch = Scratch::start(home.root(), work.run_id, &mut Vec::new())?;
    machine.register_scratch(scratch.path())?;
    let folder = Folder::claim(&scratch.path().join("pregate-files"))
        .map_err(|why| fault(why.to_string()))?;
    files.sort();
    let plans = [(
        job.target.clone(),
        Plan {
            files,
            credited: Vec::new(),
        },
    )]
    .into();
    let observation = Observations {
        policy: fastgate_observe::Policy::project(work.loaded.root.clone()),
        targets: [(job.target.clone(), None)].into(),
        audit: false,
        result_cache: true,
        narrow: true,
        stable_temp_home: Some(home.root().to_owned()),
    };
    Ok(session::run(
        &Request {
            root: &work.loaded.root,
            config: &work.loaded.config,
            targets: &work.picked.targets,
            part: None,
            file_cases: Some(&plans),
            staging: None,
            dir: &folder,
            run_id: work.run_id,
            observation: Some(&observation),
            cache_artifacts: false,
            record_rust_cases: false,
            rust_case_mode: Default::default(),
            subset: None,
            checkout_builds: None,
            filter: None,
            priorities: &BTreeMap::new(),
            machine,
            case_key: &|_| None,
            scratch: &scratch,
            build_cache: Err("speculative file commands have no build cache"),
            go_cache: &|| {
                Err(fastgate_diag::Diagnostic::error(
                    &fastgate_diag::codes::run::CANNOT_START,
                    "speculative file commands have no Go cache",
                )
                .into())
            },
            prepare_cache: &home.path(Area::Cache),
            prepare_cache_leased: false,
            guard: Guard::Required,
            fail_fast: false,
            close_on_failure: None,
            queue_job: true,
            threads: u32::MAX,
        },
        &mut |_| {},
    )?)
}
