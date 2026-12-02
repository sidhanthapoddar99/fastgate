//! Use the ordinary test coordinator inside the ladder's machine grant.

use super::{cache, machine};
use crate::frame::spec::{Ctx, Failure, Outcome};
use crate::runview::Picked;
use clap::ArgMatches;
use fast_gate_config::Loaded;
use fast_gate_home::{Home, ProjectId};
use fast_gate_queue::{Lease, Queue, Request, RunId};
use std::ffi::OsString;
use std::time::SystemTime;

pub(in crate::commands) fn gate_request(
    queue: &Queue,
    loaded: &Loaded,
    project: &ProjectId,
    picked: &Picked,
    run: &RunId,
    warnings: &mut Vec<fast_gate_diag::Diagnostic>,
) -> Result<Request, Failure> {
    let work = work(loaded, project, picked, run);
    let (mut request, _) = machine::request(queue, &work, Some("gate".into()), None, warnings)?;
    machine::serial_width(&work, &mut request.ask);
    if picked.targets.is_empty() {
        request.class = fast_gate_queue::Class::Edit;
        request.ask.threads_max = 1;
    } else {
        if machine::selected_leaves(&loaded.config, &picked.targets)
            .take(2)
            .count()
            > 1
        {
            request.ask.threads_max = u32::MAX;
        }
        // The worker stays resident while a test target uses its share.
        let ceiling = machine::memory_ceiling(queue, request.cap, request.checkout_cap)?;
        request.ask.memory = request.ask.memory.saturating_add(256 << 20).min(ceiling);
    }
    warnings.extend(queue.fit_default_memory(&mut request)?);
    Ok(request)
}

#[allow(clippy::too_many_arguments)]
pub(in crate::commands) fn gate_tests(
    ctx: &Ctx<'_>,
    args: &ArgMatches,
    loaded: &Loaded,
    picked: &Picked,
    home: &Home,
    project: &ProjectId,
    mut queue: Queue,
    lease: &Lease,
    reuse: bool,
) -> Result<Outcome, Failure> {
    queue.gate_jobs(lease)?;
    let command = test_command(args, picked, reuse);
    let m = ctx
        .root
        .clone()
        .try_get_matches_from(
            std::iter::once(OsString::from("fast-gate")).chain(command.iter().cloned()),
        )
        .map_err(machine::output_fault)?;
    let run_args = m
        .subcommand_matches("run")
        .expect("the test rung runs `run`");
    let run = RunId::generate();
    let guard = fast_gate_run::guard::Guard::from_env()?;
    let work = machine::Work {
        matches: Some(run_args),
        result_reuse: reuse
            && matches!(guard, fast_gate_run::guard::Guard::Required)
            && cache::bypass(run_args).is_none(),
        worker_command: Some(&command),
        ..work(loaded, project, picked, &run)
    };
    let coordinator = Ctx {
        run_worker: None,
        path: vec!["run".into()],
        json: true,
        ..ctx.clone()
    };
    machine::launch(&coordinator, home, &queue, Vec::new(), work)
}

fn test_command(args: &ArgMatches, picked: &Picked, reuse: bool) -> Vec<OsString> {
    let mut words = vec![OsString::from("run"), OsString::from("--json")];
    if !reuse {
        words.push("--no-cache".into());
    }
    let config = args.get_one::<std::path::PathBuf>("config");
    if let Some(config) = config {
        words.extend([OsString::from("--config"), config.as_os_str().to_owned()]);
    }
    for option in fast_gate_config::OPTIONS {
        if let Some(value) = args.get_one::<String>(option.key) {
            words.extend([OsString::from(option.flag), OsString::from(value)]);
        }
    }
    words.push("--".into());
    words.extend(picked.targets.iter().map(OsString::from));
    words
}

fn work<'a>(
    loaded: &'a Loaded,
    project: &'a ProjectId,
    picked: &'a Picked,
    run: &'a RunId,
) -> machine::Work<'a> {
    machine::Work {
        loaded,
        project,
        picked,
        filter: None,
        run_id: run.as_str(),
        started: SystemTime::now(),
        rerun: "fast-gate gate",
        result_reuse: false,
        matches: None,
        fail_fast: loaded.config.fail_fast,
        quiet: false,
        prepare_audit: false,
        cache_notes: &[],
        explain_cache: false,
        worker_command: None,
    }
}
