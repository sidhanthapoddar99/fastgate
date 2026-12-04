//! The scheduler process. Its caller owns one scope around this process and every case.

mod inventory;
mod recording;
pub(super) mod runtime;

use inventory::{Build, with_setup};
pub(super) use inventory::{Setup, discover};
use recording::{case_groups, finish_recording};

use super::super::capacity;
use super::{collector::Collector, producer, results, subset, wire};
use crate::{
    contract::{CasePriority, RustCaseMode},
    folder::Folder,
};
use fastgate_process::process::capture::{CaseGroups, MAX_OUTPUT};
use nextest_runner::ReportUuid;
use nextest_runner::config::core::EvaluatableProfile;
use nextest_runner::config::elements::{
    FlakyResult, MaxFail, RetryPolicy, TestThreads, ThreadsRequired,
};
use nextest_runner::helpers::force_or_new_run_id;
use nextest_runner::input::InputHandlerKind;
use nextest_runner::list::{HistoryOrder, TestExecuteContext, TestList};
use nextest_runner::managed::Managed;
use nextest_runner::runner::{TestRunner, TestRunnerBuilder};
use nextest_runner::signal::SignalHandlerKind;
use std::collections::BTreeMap;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

pub fn dispatch() -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    let command = args.next()?;
    if command == capacity::PROBE {
        return Some(capacity::capability(args));
    }
    if command != wire::COMMAND && command != producer::COMMAND {
        return None;
    }
    let result = match (args.next(), args.next()) {
        (Some(folder), None) if command == producer::COMMAND => {
            producer::dispatch(Path::new(&folder))
        }
        (Some(folder), None) => launch(Path::new(&folder)),
        _ => Err("the native runner needs one private input folder".into()),
    };
    Some(match result {
        Ok(exit) => ExitCode::from(exit as u8),
        Err(why) => {
            eprintln!("fastgate native nextest: {why}");
            ExitCode::from(125)
        }
    })
}

fn launch(path: &Path) -> Result<i32, String> {
    let folder = Folder::open_private(path)?;
    let request: wire::Request = wire::read(&folder, wire::REQUEST)?;
    fastgate_process::process::tree::become_subreaper()?;
    let mut reply = match case_groups(&request) {
        Ok(groups) => prepared(&folder, &request, groups)
            .unwrap_or_else(|reason| wire::Reply::Unavailable { reason }),
        Err(reply) => reply,
    };
    use fastgate_process::process::{Retire, retire, tree};
    if tree::no_children() != Ok(true) {
        let (end, detail) = retire::tree(std::time::Duration::from_secs(2), || {});
        if end != Retire::Clean {
            reply = wire::Reply::Incomplete {
                reason: detail
                    .unwrap_or_else(|| "the native runner left an unretired child".into()),
            };
        }
    }
    wire::write(&folder, wire::REPLY, &reply)?;
    Ok(reply.exit())
}

fn prepared(
    folder: &Folder,
    request: &wire::Request,
    groups: CaseGroups,
) -> Result<wire::Reply, String> {
    let deadline = request
        .deadline
        .instant()
        .ok_or("native deadline does not fit this clock")?;
    if request.width == 0 || request.deadline.expired() {
        return Err("the native runner has no available capacity or time".into());
    }
    let run_id = force_or_new_run_id();
    if let Some(recording) = &request.case_recording {
        let group = groups.recorder().cloned();
        let result = match recording.mode {
            RustCaseMode::TracedProducer => {
                try_recorded(folder, request, groups, recording, run_id, deadline)
            }
            RustCaseMode::RetiredExecutables => {
                runtime::attempt(folder, request, groups, recording, run_id, deadline)
            }
        };
        if let Some(group) = group {
            let completed = matches!(result, Ok(Ok(wire::Reply::Completed { .. })));
            recording::measure(folder, &group, completed);
        }
        return match result {
            Ok(executed) => executed,
            Err(reason) => Ok(wire::Reply::RecordingUnavailable { reason }),
        };
    }
    PreparedRun::new(folder, request, groups, deadline)?.ordinary(run_id)
}

/// The outer result stops at discovery. Once execution begins there is no retry.
fn try_recorded(
    folder: &Folder,
    request: &wire::Request,
    groups: CaseGroups,
    recording: &wire::RecordCases,
    run_id: ReportUuid,
    outer_deadline: Instant,
) -> Result<Result<wire::Reply, String>, String> {
    let cwd = std::env::current_dir().map_err(|why| why.to_string())?;
    let until = recording
        .deadline
        .instant()
        .filter(|deadline| *deadline < outer_deadline)
        .ok_or("the Rust producer has no separate recording deadline")?;
    let group = groups
        .recorder()
        .ok_or("the optional recorder has no memory cgroup")?
        .clone();
    let _pressure = group
        .watch_pressure()
        .map_err(|why| format!("could not watch Rust recorder memory pressure: {why}"))?;
    let product = Arc::new(producer::record(
        folder, recording, &cwd, run_id, until, &group,
    )?);
    let prepared = product
        .prepared
        .as_ref()
        .ok_or("the traced producer has no prepared inventory")?;
    let metadata = prepared.metadata.clone();
    with_setup(folder, request, &metadata, run_id, |setup| {
        let cases = Build::from_messages(&prepared.messages, &setup)?
            .replay(&setup, &prepared.inventory)?;
        let proof = ProvedProduct::new(&setup, &cases, Arc::clone(&product), recording, until)?;
        let verdict_deadline = Instant::now()
            .checked_add(recording.verdict_timeout)
            .filter(|deadline| *deadline <= outer_deadline)
            .ok_or("the separate Rust verdict window no longer fits")?;
        let run = PreparedRun::new(folder, request, groups, verdict_deadline)?;
        Ok(execute(&run, setup, cases, Some(proof)).map(|reply| finish_recording(reply, &group)))
    })
}

struct ProvedProduct {
    product: Arc<producer::Product>,
    environments: subset::Environments,
    cohorts: BTreeMap<String, [u8; 32]>,
    runtime_budget: Option<runtime::budget::Budget>,
}

impl ProvedProduct {
    fn new(
        setup: &Setup<'_>,
        cases: &TestList<'_>,
        product: Arc<producer::Product>,
        recording: &wire::RecordCases,
        until: Instant,
    ) -> Result<Self, String> {
        let lease = std::env::var(fastgate_queue::LEASE_ENV).ok();
        let environments = subset::Environments::predict(setup, cases, lease.as_deref(), until)
            .ok_or("the current Rust case environments could not be predicted within the recording budget")?;
        let cohorts =
            subset::cohort_digests(&recording.root, cases, &product, until, &environments);
        if Instant::now() >= until {
            return Err("the Rust executable cohorts exceeded the recording budget".into());
        }
        Ok(Self {
            product,
            environments,
            cohorts,
            runtime_budget: None,
        })
    }
}

struct PreparedRun<'a> {
    folder: &'a Folder,
    request: &'a wire::Request,
    managed: Managed,
    listing_width: usize,
    deadline: Instant,
}

impl<'a> PreparedRun<'a> {
    fn new(
        folder: &'a Folder,
        request: &'a wire::Request,
        groups: CaseGroups,
        deadline: Instant,
    ) -> Result<Self, String> {
        let managed = Managed::new(
            deadline,
            request.case_cap,
            MAX_OUTPUT,
            std::env::var(fastgate_queue::LEASE_ENV).ok(),
            groups,
        );
        let (managed, listing_width) = resizable(managed, request)?;
        Ok(Self {
            folder,
            request,
            managed,
            listing_width,
            deadline,
        })
    }

    fn ordinary(&self, run_id: ReportUuid) -> Result<wire::Reply, String> {
        let metadata = String::from_utf8(self.request.cargo.metadata(self.deadline)?)
            .map_err(|why| why.to_string())?;
        with_setup(self.folder, self.request, &metadata, run_id, |setup| {
            let binaries = match self.request.cargo.binaries(self.deadline) {
                Ok(binaries) => binaries,
                Err(reply) => return Ok(reply),
            };
            let cases = Build::from_messages(binaries, &setup)?.list(
                &setup,
                self.listing_width,
                &self.managed,
            )?;
            execute(self, setup, cases, None)
        })
    }
}

fn execute<'a>(
    prepared: &PreparedRun<'_>,
    setup: Setup<'a>,
    mut cases: TestList<'a>,
    mut proof: Option<ProvedProduct>,
) -> Result<wire::Reply, String> {
    let PreparedRun {
        folder,
        request,
        listing_width,
        deadline,
        ..
    } = *prepared;
    let managed = prepared.managed.clone();
    let retained = proof
        .is_none()
        .then_some(request.artifact_root.as_ref())
        .flatten();
    let (managed, collector) =
        if let (Some(proof), Some(recording)) = (&mut proof, &request.case_recording) {
            let root = recording.root.clone();
            Collector::attach(
                managed,
                root,
                Arc::clone(&proof.product),
                proof.cohorts.clone(),
                std::mem::take(&mut proof.environments.cases),
                proof.runtime_budget.take(),
            )
        } else {
            (managed, None)
        };
    if let Some(root) = retained {
        let paths = cases
            .iter()
            .flat_map(|suite| {
                std::iter::once(&suite.binary_path)
                    .chain(suite.non_test_binaries.iter().map(|(_, path)| path))
            })
            .map(|path| path.as_std_path().to_owned())
            .collect();
        if let Some(stamps) = crate::process::executable_stamps(root, paths, deadline) {
            let _ = wire::write(folder, wire::EXECUTABLES, &stamps);
        }
    }
    let mut selected: Vec<_> = cases
        .iter_tests()
        .filter(|test| test.test_info.filter_match.is_match())
        .map(|test| results::case_id(test.id()))
        .collect();
    let subset = proof.as_ref().and_then(|proof| {
        subset::approved(
            request,
            &setup,
            &cases,
            &proof.product,
            &selected,
            &proof.cohorts,
        )
    });
    if let Some(subset) = &subset {
        selected.retain(|id| subset.runs(id));
    } else if request.subset.is_some() {
        eprintln!(
            "Rust case selection was not proved for this producer; running the whole inventory"
        );
    }
    cases.restrict(|id| {
        let id = results::case_id(id);
        request
            .filter
            .as_ref()
            .is_none_or(|filter| filter.matches(&id))
            && request
                .around
                .as_ref()
                .is_none_or(|cases| cases.contains(&id))
            && subset.as_ref().is_none_or(|plan| plan.runs(&id))
    });
    let history = case_order(folder);
    if request.capacity.is_some() {
        verify_case_widths(&cases, setup.profile, listing_width)?;
    }
    let runner = runner(
        setup.profile,
        setup.launch,
        &cases,
        request,
        managed.clone(),
        history,
    )?;
    // Reap orphans during execution, since a case can wait for a detached child to disappear.
    let _reaper = fastgate_process::process::reaper::Reaper::start()?;
    let mut reply = results::run(
        runner,
        setup.profile,
        managed,
        selected,
        subset.as_ref(),
        setup.warning,
        collector.as_deref().map(|collector| (collector, folder)),
    );
    if let (true, Some(plan), Some(proof), Some(root)) = (
        reply.exit() == 0
            || proof
                .as_ref()
                .is_some_and(|proof| proof.product.mode == RustCaseMode::RetiredExecutables),
        subset.as_ref(),
        proof.as_ref(),
        request
            .case_recording
            .as_ref()
            .map(|recording| recording.root.as_path()),
    ) && !subset::omissions_unchanged(
        plan,
        &cases,
        &proof.product,
        root,
        request.deadline.instant().unwrap_or(deadline),
        &proof.environments,
    ) && let wire::Reply::Completed {
        subset_applied: Some(applied),
        case_evidence,
        ..
    } = &mut reply
    {
        applied.refuse_omissions();
        *case_evidence = None;
    }
    Ok(reply)
}

fn resizable(managed: Managed, request: &wire::Request) -> Result<(Managed, usize), String> {
    let Some(plan) = request.capacity.clone() else {
        return Ok((managed, request.width));
    };
    let (maximum, initial) = width_plan(request)?;
    eprintln!("Rust case slots: {initial} reserved, up to {maximum} as gate lanes retire");
    let last = AtomicU32::new(initial);
    let managed = managed.with_case_capacity(initial, maximum, move || {
        let next = plan.capacity()?;
        let previous = last.fetch_max(next, Ordering::Relaxed);
        if next > previous {
            eprintln!("Rust case slots: {previous} -> {next} after gate lane retirement");
        }
        Some(next)
    });
    Ok((managed, initial as usize))
}

fn width_plan(request: &wire::Request) -> Result<(u32, u32), String> {
    let width = u32::try_from(request.width).map_err(|_| "invalid gate worker width")?;
    if let Some(plan) = &request.capacity {
        let (initial, maximum) = plan.limits(width)?;
        if width != maximum {
            return Err("the gate worker plan does not match the native scheduler's width".into());
        }
        return Ok((maximum, initial));
    }
    Ok((width, width))
}

fn case_order(folder: &Folder) -> HistoryOrder {
    let entries = match wire::read_optional::<Vec<CasePriority>>(folder, wire::ORDER) {
        Ok(entries) => entries.unwrap_or_default(),
        Err(why) => {
            eprintln!("could not read case history: {why}");
            return HistoryOrder::new();
        }
    };
    entries
        .into_iter()
        .map(|entry| (entry.case.0, (entry.last_failed, entry.p95)))
        .collect()
}

fn runner<'a>(
    profile: &'a EvaluatableProfile<'a>,
    launch: &TestExecuteContext<'_>,
    cases: &'a TestList<'a>,
    request: &wire::Request,
    managed: Managed,
    history: HistoryOrder,
) -> Result<TestRunner<'a>, String> {
    if !profile.setup_scripts(cases).is_empty() {
        return Err("the bundled runner cannot execute configured nextest setup scripts".into());
    }
    let mut builder = TestRunnerBuilder::default();
    builder
        .set_test_threads(TestThreads::Count(request.width))
        .set_max_fail(MaxFail::from_fail_fast(request.fail_fast))
        .set_retries(RetryPolicy::new_without_delay(0))
        .set_flaky_result(FlakyResult::Fail)
        .set_history_order(history);
    builder
        .build(
            launch.run_id,
            launch.version_env_vars.clone(),
            cases,
            profile,
            Vec::new(),
            SignalHandlerKind::Noop,
            InputHandlerKind::Noop,
            *launch.double_spawn,
            launch.target_runner.clone(),
            managed,
        )
        .map_err(|why| why.to_string())
}

fn verify_case_widths(
    cases: &TestList<'_>,
    profile: &EvaluatableProfile<'_>,
    width: usize,
) -> Result<(), String> {
    for test in cases
        .iter_tests()
        .filter(|t| t.test_info.filter_match.is_match())
    {
        let required = profile
            .settings_for(cases.mode(), &test.to_test_query())
            .threads_required();
        if required == ThreadsRequired::NumTestThreads {
            continue;
        }
        let need = required.compute(width);
        if need > width {
            return Err(format!(
                "{} needs {need} slots, above the guaranteed Rust gate width of {width}",
                test.id()
            ));
        }
    }
    Ok(())
}
