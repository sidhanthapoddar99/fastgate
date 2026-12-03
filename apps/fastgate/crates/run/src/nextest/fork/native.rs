//! The scheduler process. Its caller owns one scope around this process and every case.

use super::super::{args, capacity};
use super::{profile, results, wire};
use crate::{contract::CasePriority, folder::Folder};
use fastgate_config::project::RunIgnored;
use fastgate_process::process::capture::{CaseGroups, MAX_OUTPUT};
use nextest_runner::cargo_config::{CargoConfigs, EnvironmentMap, TargetTriple};
use nextest_runner::config::core::EvaluatableProfile;
use nextest_runner::config::elements::{
    FlakyResult, MaxFail, RetryPolicy, TestThreads, ThreadsRequired,
};
use nextest_runner::double_spawn::DoubleSpawnInfo;
use nextest_runner::filtering::{Filterset, FiltersetKind, KnownGroups, ParseContext};
use nextest_runner::helpers::force_or_new_run_id;
use nextest_runner::input::InputHandlerKind;
use nextest_runner::list::{
    BinaryList, HistoryOrder, RustTestArtifact, TestExecuteContext, TestList,
};
use nextest_runner::managed::Managed;
use nextest_runner::path_map::PathMapper;
use nextest_runner::platform::BuildPlatforms;
use nextest_runner::run_mode::NextestRunMode;
use nextest_runner::runner::{TestRunner, TestRunnerBuilder};
use nextest_runner::signal::SignalHandlerKind;
use nextest_runner::target_runner::TargetRunner;
use nextest_runner::test_filter::{FilterBound, TestFilter, TestFilterPatterns};
use nextest_runner::{PackageGraph, Utf8Path};
use std::io::Cursor;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

pub fn dispatch() -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    let command = args.next()?;
    if command == capacity::PROBE {
        return Some(capacity::capability(args));
    }
    if command != wire::COMMAND {
        return None;
    }
    let result = match (args.next(), args.next()) {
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
    let request = wire::read(&folder, wire::REQUEST)?;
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
    let cwd = std::env::current_dir().map_err(|why| why.to_string())?;
    let cwd = Utf8Path::from_path(&cwd).ok_or("the Cargo working directory is not UTF-8")?;
    let cargo =
        CargoConfigs::from_cwd(cwd, std::iter::empty::<&str>()).map_err(|why| why.to_string())?;
    let platforms = platforms(&cargo)?;
    let metadata =
        String::from_utf8(request.cargo.metadata(deadline)?).map_err(|why| why.to_string())?;
    let graph = PackageGraph::from_json(&metadata).map_err(|why| why.to_string())?;
    let parse = ParseContext::new(&graph);
    let (config, version_env_vars, warning) =
        profile::load(folder, graph.workspace().root(), &parse)?;
    let profile = config
        .profile(args::PROFILE)
        .map_err(|why| why.to_string())?;
    let filter = test_filter(request, &parse, &profile.known_groups())?;
    let profile = profile.apply_build_platforms(&platforms);
    let launch = TestExecuteContext {
        run_id: force_or_new_run_id(),
        version_env_vars: &version_env_vars,
        profile_name: args::PROFILE,
        double_spawn: &DoubleSpawnInfo::disabled(),
        target_runner: &TargetRunner::new(&cargo, &platforms).map_err(|why| why.to_string())?,
    };
    let managed = Managed::new(
        deadline,
        request.case_cap,
        MAX_OUTPUT,
        std::env::var(fastgate_queue::LEASE_ENV).ok(),
        groups,
    );
    let binaries = match request.cargo.binaries(deadline) {
        Ok(binaries) => binaries,
        Err(reply) => return Ok(reply),
    };
    let binaries = BinaryList::from_messages(Cursor::new(binaries), &graph, platforms)
        .map_err(|why| why.to_string())?;
    let (managed, listing_width) = resizable(managed, request)?;
    let mut cases = list(
        binaries,
        &graph,
        &profile,
        &launch,
        &filter,
        &cargo,
        listing_width,
        &managed,
    )?;
    if let Some(root) = &request.artifact_root {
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
        verify_case_widths(&cases, &profile, listing_width)?;
    }
    let runner = runner(&profile, &launch, &cases, request, managed.clone(), history)?;
    // Reap orphans during execution, since a case can wait for a detached child to disappear.
    let _reaper = fastgate_process::process::reaper::Reaper::start()?;
    Ok(results::run(runner, &profile, managed, selected, warning))
}

fn resizable(managed: Managed, request: &wire::Request) -> Result<(Managed, usize), String> {
    let Some(plan) = request.capacity.clone() else {
        return Ok((managed, request.width));
    };
    let width = u32::try_from(request.width).map_err(|_| "invalid gate worker width")?;
    let (initial, maximum) = plan.limits(width)?;
    if width != maximum {
        return Err("the gate worker plan does not match the native scheduler's width".into());
    }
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

#[allow(clippy::too_many_arguments)]
fn list<'a>(
    binaries: BinaryList,
    graph: &'a PackageGraph,
    profile: &EvaluatableProfile<'_>,
    launch: &TestExecuteContext<'_>,
    filter: &TestFilter,
    cargo: &CargoConfigs,
    width: usize,
    managed: &Managed,
) -> Result<TestList<'a>, String> {
    let binaries = Arc::new(binaries);
    let map = PathMapper::noop();
    let meta = binaries.rust_build_meta.map_paths(&map);
    let artifacts = RustTestArtifact::from_binary_list(graph, binaries, &meta, &map, None)
        .map_err(|why| why.to_string())?;
    TestList::new(
        launch,
        artifacts,
        meta,
        filter,
        None,
        graph.workspace().root().to_owned(),
        EnvironmentMap::new(cargo),
        profile,
        FilterBound::DefaultSet,
        width,
        managed,
    )
    .map_err(|why| match std::error::Error::source(&why) {
        Some(detail) => format!("could not list native test cases: {why} ({detail})"),
        None => format!("could not list native test cases: {why}"),
    })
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

fn platforms(cargo: &CargoConfigs) -> Result<BuildPlatforms, String> {
    let platforms = BuildPlatforms::new_with_no_target()
        .map_err(|why| format!("could not find the host platform: {why}"))?;
    if TargetTriple::find(cargo, None, &platforms.host.platform)
        .map_err(|why| format!("could not discover Cargo's target platform: {why}"))?
        .is_some()
    {
        return Err("the bundled runner requires a native Cargo build without build.target".into());
    }
    Ok(platforms)
}

fn test_filter(
    request: &wire::Request,
    parse: &ParseContext<'_>,
    groups: &KnownGroups,
) -> Result<TestFilter, String> {
    use nextest_runner::test_filter::RunIgnored as Vendored;
    let pattern = args::expression(request.config_filter.as_deref(), None);
    let expression = Filterset::parse(pattern, parse, FiltersetKind::Test, groups)
        .map_err(|why| format!("invalid nextest filterset: {why:?}"))?;
    let ignored = match request.run_ignored {
        RunIgnored::Default => Vendored::Default,
        RunIgnored::Only => Vendored::Only,
        RunIgnored::All => Vendored::All,
    };
    TestFilter::new(
        NextestRunMode::Test,
        ignored,
        TestFilterPatterns::default(),
        vec![expression],
    )
    .map_err(|why| why.to_string())
}
