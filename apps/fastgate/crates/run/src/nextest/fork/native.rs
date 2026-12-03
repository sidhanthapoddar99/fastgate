//! The scheduler process. Its caller owns one scope around this process and every case.

mod inventory;

pub(super) use inventory::discover;
use inventory::{Build, Setup, with_setup};

use super::super::capacity;
use super::{collector::Collector, producer, results, wire};
use crate::{contract::CasePriority, folder::Folder};
use fastgate_process::process::capture::{CaseGroups, MAX_OUTPUT, has_closed_case_descriptors};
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
    let mut request: wire::Request = wire::read(&folder, wire::REQUEST)?;
    if request.case_recording.is_some() && !has_closed_case_descriptors() {
        request.case_recording = None;
        eprintln!("Rust case recording requires a closed inherited descriptor table");
    }
    fastgate_process::process::tree::become_subreaper()?;
    let mut reply = match CaseGroups::open() {
        Ok(groups) => prepared(&folder, &request, groups)
            .unwrap_or_else(|reason| wire::Reply::Unavailable { reason }),
        Err(why) => wire::Reply::Incomplete {
            reason: format!("the target scope cannot host separate case cgroups: {why}"),
        },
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
    let product = request
        .case_recording
        .as_ref()
        .and_then(|root| recorded(folder, root, run_id, deadline));
    let metadata = match &product {
        Some(product) => product.prepared.metadata.clone(),
        None => {
            String::from_utf8(request.cargo.metadata(deadline)?).map_err(|why| why.to_string())?
        }
    };
    with_setup(folder, request, &metadata, run_id, |setup| {
        execute(folder, request, groups, setup, product, deadline)
    })
}

fn recorded(
    folder: &Folder,
    root: &Path,
    run_id: ReportUuid,
    until: Instant,
) -> Option<Arc<producer::Product>> {
    let cwd = std::env::current_dir().ok()?;
    match producer::record(folder, root, &cwd, run_id, until) {
        Ok(product) => Some(Arc::new(product)),
        Err(why) => {
            eprintln!("Rust producer evidence unavailable: {why}");
            None
        }
    }
}

fn execute(
    folder: &Folder,
    request: &wire::Request,
    groups: CaseGroups,
    setup: Setup<'_>,
    product: Option<Arc<producer::Product>>,
    deadline: Instant,
) -> Result<wire::Reply, String> {
    let managed = Managed::new(
        deadline,
        request.case_cap,
        MAX_OUTPUT,
        std::env::var(fastgate_queue::LEASE_ENV).ok(),
        groups,
    );
    let (managed, listing_width) = resizable(managed, request)?;
    let retained = product
        .is_none()
        .then_some(request.artifact_root.as_ref())
        .flatten();
    let (mut cases, managed, collector) = if let Some(product) = product {
        let cases = Build::from_messages(&product.prepared.messages, &setup)?
            .replay(&setup, &product.prepared.inventory)?;
        let root = request
            .case_recording
            .clone()
            .ok_or("missing Rust producer root")?;
        let (managed, collector) = Collector::attach(managed, root, product);
        (cases, managed, collector)
    } else {
        let binaries = match request.cargo.binaries(deadline) {
            Ok(binaries) => binaries,
            Err(reply) => return Ok(reply),
        };
        let cases =
            Build::from_messages(binaries, &setup)?.list(&setup, listing_width, &managed)?;
        (cases, managed, None)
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
    let selected = cases
        .iter_tests()
        .filter(|test| test.test_info.filter_match.is_match())
        .map(|test| results::case_id(test.id()))
        .collect();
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
    Ok(results::run(
        runner,
        setup.profile,
        managed,
        selected,
        setup.warning,
        collector.as_deref().map(|collector| (collector, folder)),
    ))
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
