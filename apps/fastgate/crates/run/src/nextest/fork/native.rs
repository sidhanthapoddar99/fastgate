//! The scheduler process. Its caller owns one scope around this process and every case.

mod inventory;

use inventory::Setup;
use inventory::{Build, with_setup};

use super::{results, wire};
use crate::{contract::CasePriority, folder::Folder};
use fastgate_process::process::capture::{CaseGroups, MAX_OUTPUT};
use nextest_runner::ReportUuid;
use nextest_runner::config::core::EvaluatableProfile;
use nextest_runner::config::elements::{FlakyResult, MaxFail, RetryPolicy, TestThreads};
use nextest_runner::helpers::force_or_new_run_id;
use nextest_runner::input::InputHandlerKind;
use nextest_runner::list::{HistoryOrder, TestExecuteContext, TestList};
use nextest_runner::managed::Managed;
use nextest_runner::runner::{TestRunner, TestRunnerBuilder};
use nextest_runner::signal::SignalHandlerKind;
use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

pub fn dispatch() -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    let command = args.next()?;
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
    let request: wire::Request = wire::read(&folder, wire::REQUEST)?;
    fastgate_process::process::tree::become_subreaper()?;
    let mut reply = match CaseGroups::open() {
        Ok(groups) => prepared(&folder, &request, groups)
            .unwrap_or_else(|reason| wire::Reply::Unavailable { reason }),
        Err(error) => wire::Reply::Incomplete {
            reason: format!("the target scope cannot host separate case cgroups: {error}"),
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
    PreparedRun::new(folder, request, groups, deadline).ordinary(run_id)
}

struct PreparedRun<'a> {
    folder: &'a Folder,
    request: &'a wire::Request,
    managed: Managed,
    deadline: Instant,
}

impl<'a> PreparedRun<'a> {
    fn new(
        folder: &'a Folder,
        request: &'a wire::Request,
        groups: CaseGroups,
        deadline: Instant,
    ) -> Self {
        let managed = Managed::new(
            deadline,
            request.case_cap,
            MAX_OUTPUT,
            std::env::var(fastgate_queue::LEASE_ENV).ok(),
            groups,
        );
        Self {
            folder,
            request,
            managed,
            deadline,
        }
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
                self.request.width,
                &self.managed,
            )?;
            execute(self, setup, cases)
        })
    }
}

fn execute<'a>(
    prepared: &PreparedRun<'_>,
    setup: Setup<'a>,
    mut cases: TestList<'a>,
) -> Result<wire::Reply, String> {
    let PreparedRun {
        folder, request, ..
    } = *prepared;
    let managed = prepared.managed.clone();
    let selected: Vec<_> = cases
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
    ))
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
