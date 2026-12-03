//! Use the ordinary test coordinator inside the ladder's machine grant.

mod hits;
pub(in crate::commands) use hits::{TestCredit, gate_test_hits};

use super::{cache, machine};
use crate::commands::gate::{Admission, Lane, Samples};
use crate::frame::spec::{Ctx, Failure, Outcome};
use crate::runview::Picked;
use clap::ArgMatches;
use fastgate_config::Loaded;
use fastgate_home::{Home, ProjectId};
use fastgate_queue::{Lease, Priority, Queue, Request, RunId};
use std::ffi::OsString;
use std::time::SystemTime;

pub(in crate::commands) fn gate_request(
    queue: &Queue,
    loaded: &Loaded,
    project: &ProjectId,
    picked: &Picked,
    run: &RunId,
    admission: Admission,
    warnings: &mut Vec<fastgate_diag::Diagnostic>,
) -> Result<Request, Failure> {
    let work = work(loaded, project, picked, run);
    let (mut request, _) = machine::request(queue, &work, None, None, warnings)?;
    let Admission { lane, cap, landing } = admission;
    request.class = lane.class();
    request.target = lane.target().into();
    request.checkout_cap = request.checkout_cap.strictest(cap);
    if landing {
        request.priority = Priority::Landing;
    }
    if lane == Lane::Suite {
        size_suite(queue, &work, &mut request)?;
    }
    warnings.extend(queue.fit_default_memory(&mut request)?);
    Ok(request)
}

fn size_suite(
    queue: &Queue,
    work: &machine::Work<'_>,
    request: &mut Request,
) -> Result<(), Failure> {
    if work.picked.targets.is_empty() {
        request.ask.threads_max = 1;
        return Ok(());
    }
    machine::serial_width(work, &mut request.ask);
    let leaves = machine::selected_leaves(&work.loaded.config, &work.picked.targets).count();
    if leaves > 1 {
        request.ask.threads_max = u32::MAX;
    }
    let (threads, memory) = queue.stable_capacity(request)?;
    let lanes = (leaves as u64).min(u64::from(threads)).max(1);
    // The queue charges each running child against the lane grant, with room for the coordinator.
    request.ask.memory = request
        .ask
        .memory
        .saturating_mul(lanes)
        .saturating_add(256 << 20)
        .min(memory);
    Ok(())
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
    bypass: Option<&'static str>,
    gate_samples: Option<&Samples>,
) -> Result<Outcome, Failure> {
    queue.gate_jobs(lease)?;
    let command = test_command(args, picked, bypass.is_none(), ctx.landing);
    let m = ctx
        .root
        .clone()
        .try_get_matches_from(
            std::iter::once(OsString::from("fastgate")).chain(command.iter().cloned()),
        )
        .map_err(machine::output_fault)?;
    let run_args = m
        .subcommand_matches("run")
        .expect("the test rung runs `run`");
    let run = RunId::generate();
    let commit = super::head_of(&loaded.root);
    let (cache_notes, result_reuse) = reuse(bypass, ctx.landing, run_args, picked, loaded)?;
    let tree_samples = gate_samples.map(|samples| {
        samples
            .test_tree
            .iter()
            .map(|(key, selected)| (fastgate_tree::Digest(*key), *selected))
            .collect()
    });
    let work = machine::Work {
        commit: commit.as_deref(),
        matches: Some(run_args),
        cache_notes: &cache_notes,
        result_reuse,
        tree_samples: tree_samples.as_ref(),
        gate_samples: gate_samples.map(|samples| &samples.named),
        fail_fast: !ctx.landing && loaded.config.fail_fast,
        // The gate's test rung has traced a target with no declared inputs from the start.
        trace_undeclared: true,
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

/// The test rung's cache notes, and whether it may reuse a pass. The gate's own reason wins, because
/// the inner run's `--no-cache` would only say that reuse was bypassed by request.
fn reuse<'a>(
    bypass: Option<&'static str>,
    landing: bool,
    run_args: &ArgMatches,
    picked: &'a Picked,
    loaded: &Loaded,
) -> Result<(Vec<cache::Note<'a>>, bool), Failure> {
    let guard = fastgate_run::guard::Guard::from_env()?;
    let off = cache::Off::first([(
        !matches!(guard, fastgate_run::guard::Guard::Required),
        cache::Off::Guard,
    )]);
    let bypass = bypass.or_else(|| cache::bypass(run_args, landing));
    let notes = cache::notes(bypass, run_args, picked, &loaded.config.runs, off);
    Ok((notes, bypass.is_none() && off.is_none()))
}

fn test_command(args: &ArgMatches, picked: &Picked, reuse: bool, landing: bool) -> Vec<OsString> {
    let mut words = vec![OsString::from("run"), OsString::from("--json")];
    if !reuse {
        words.push("--no-cache".into());
    }
    if landing {
        words.push("--no-fail-fast".into());
    }
    let config = args.get_one::<std::path::PathBuf>("config");
    if let Some(config) = config {
        words.extend([OsString::from("--config"), config.as_os_str().to_owned()]);
    }
    for option in fastgate_config::OPTIONS {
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
        commit: None,
        started: SystemTime::now(),
        rerun: "fastgate gate",
        result_reuse: false,
        tree_samples: None,
        gate_samples: None,
        trace_undeclared: false,
        // The gate's supervisor holds the checkout for its lanes.
        checkout: None,
        matches: None,
        fail_fast: loaded.config.fail_fast,
        quiet: false,
        prepare_audit: false,
        cache_notes: &[],
        explain_cache: false,
        worker_command: None,
    }
}
