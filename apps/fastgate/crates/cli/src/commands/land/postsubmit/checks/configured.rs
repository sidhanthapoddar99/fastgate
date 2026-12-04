//! Postsubmit runs the checked commit's tests under one preemptible lease.

mod parity;
mod verdict;

use super::{CheckResult, FailureId, capture::Log, fault, io_fault};
use crate::commands::gate::{Admission, Lane};
use crate::commands::run::postsubmit::{ARG, Evidence, LIMIT};
use fastgate_config::{Find, LoadOptions, Loaded, PROJECT_FILE};
use fastgate_diag::{Diagnostic, Result, codes::queue as code};
use fastgate_queue::launch::Interrupt;
use fastgate_queue::{Cap, Class, Ended, Launch, RunId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::Path;
use std::process::Command;

pub(in crate::commands::land) const WORKER: &str = "__land-postsubmit-run";

#[derive(Serialize, Deserialize)]
struct Plan {
    native: Vec<Selection>,
    parity: bool,
}

#[derive(Serialize, Deserialize)]
struct Selection {
    targets: Vec<String>,
    case: Option<String>,
}

pub(super) fn run(
    checkout: &Path,
    home: &Path,
    reports: &Path,
    context: &Path,
    only: Option<&BTreeSet<FailureId>>,
    log: &mut Log,
) -> Result<CheckResult> {
    let loaded = load(checkout, home)?;
    let parity = parity::wanted(&loaded, only);
    let selected: Vec<_> = crate::runview::automatic_tests(&loaded)
        .filter(|name| !parity::handles(&loaded, name))
        .cloned()
        .collect();
    let native_ids = only.map(|wanted| {
        wanted
            .iter()
            .filter(|id| !parity || id.suite != super::Suite::Parity)
            .cloned()
            .collect()
    });
    let plan = Plan {
        native: verdict::plan(&selected, native_ids.as_ref(), parity)?,
        parity,
    };
    let head = fastgate_git::Repo::open(checkout)?
        .head()?
        .ok_or_else(|| fault("postsubmit has no checked commit"))?;
    let config = crate::commands::run::postsubmit::config_digest(&loaded).map_err(run_fault)?;
    let run = RunId::generate();
    let (lease, status) = if parity {
        parity::launch(checkout, home, reports, context, only, log, &plan)?
    } else {
        launch_run(&loaded, home, reports, &plan, &run, log)?
    };
    let legacy = parity.then(|| parity::collect(reports, only));
    let retired = verdict::Retired {
        head: &head,
        config: &config,
        lease: &lease,
        status,
    };
    verdict::check(reports, retired, &plan.native, only, legacy, log)
}

fn load(checkout: &Path, home: &Path) -> Result<Loaded> {
    let mut options = LoadOptions::files_only(Find::File(checkout.join(PROJECT_FILE)));
    options.home = Some(home.to_owned());
    fastgate_config::load(&options).map_err(|faults| {
        faults
            .into_iter()
            .find(|diag| diag.severity == fastgate_diag::Severity::Error)
            .map_or_else(
                || fault("postsubmit could not load the checked config"),
                Box::new,
            )
    })
}

fn launch_run(
    loaded: &Loaded,
    home: &Path,
    reports: &Path,
    plan: &Plan,
    run: &RunId,
    log: &mut Log,
) -> Result<(String, i32)> {
    let targets = plan
        .native
        .iter()
        .flat_map(|item| item.targets.iter().cloned())
        .collect::<Vec<_>>();
    let picked = crate::runview::named(loaded, &targets).map_err(run_fault)?;
    let home = fastgate_home::Home::open(&fastgate_home::locate_from(Some(home.into()), None)?)?;
    let (mut queue, mut warnings) = crate::commands::queue::open_for(&home).map_err(run_fault)?;
    queue.check_speculative_capacity(run)?;
    let admission = Admission {
        lane: Lane::Test,
        cap: Cap::default(),
        landing: false,
    };
    let project = crate::runview::project_id(loaded).map_err(run_fault)?;
    let mut request = crate::commands::run::gate_request(
        &queue,
        loaded,
        &project,
        &picked,
        run,
        admission,
        &mut warnings,
    )
    .map_err(run_fault)?;
    request.class = Class::Speculative;
    request.target = "postsubmit".to_owned();
    queue.check_postsubmit_capacity(&request)?;
    queue.prepare_speculative()?;
    for warning in warnings {
        log.line(&warning.to_string()).map_err(io_fault)?;
    }
    let budget = fastgate_run::session::start_budget(&loaded.config, &picked.targets);
    let (wait, startup) = queue.prepare_exec(false, budget.min(super::super::CAPACITY_POLL))?;
    let interrupt = Interrupt::catch().map_err(io_fault)?;
    let mut lease = queue.admit_observed(request, wait, &interrupt, &mut |_| {})?;
    if !lease.is_speculative() || lease.is_inherited() {
        return Err(fault("postsubmit requires its own speculative grant"));
    }
    let id = lease.run().to_string();
    let status = wait_for_plan(
        &mut lease,
        startup,
        &interrupt,
        &loaded.root,
        reports,
        plan,
        log,
    )?;
    Ok((id, status))
}

fn wait_for_plan(
    lease: &mut fastgate_queue::Lease,
    startup: fastgate_queue::launch::StartWait,
    interrupt: &Interrupt,
    checkout: &Path,
    reports: &Path,
    plan: &Plan,
    log: &mut Log,
) -> Result<i32> {
    let request = reports.join("requests.json");
    super::write_json(&request, &plan)?;
    let argv = [
        std::env::current_exe().map_err(io_fault)?.into_os_string(),
        WORKER.into(),
        request.into_os_string(),
    ];
    let (stdout, stderr) = log.streams().map_err(io_fault)?;
    let launched = lease.launch_observed(&argv, startup, interrupt, |cmd| {
        cmd.current_dir(checkout)
            .env(fastgate_run::builds::SEED_ENV, "0")
            .stdin(std::process::Stdio::null())
            .stdout(stdout)
            .stderr(stderr);
    })?;
    let Launch::Started(started) = launched else {
        return Err(cancelled());
    };
    let ended = started.wait_observed(interrupt, |_| {})?;
    match ended.ended {
        Ended::Exited(status) if ended.left == 0 && !ended.hard_memory_limit => {
            Ok(status.code().unwrap_or(3))
        }
        Ended::Cancelled(_) => Err(cancelled()),
        _ => Err(fault("the postsubmit lease could not prove a complete run")),
    }
}

fn cancelled() -> Box<Diagnostic> {
    Diagnostic::error(
        &code::CANCELLED,
        "foreground work preempted this postsubmit attempt",
    )
    .into()
}

fn run_fault(failure: crate::frame::spec::Failure) -> Box<Diagnostic> {
    failure
        .0
        .into_iter()
        .find(|diag| diag.severity == fastgate_diag::Severity::Error)
        .map_or_else(
            || fault("could not run the configured postsubmit tests"),
            Box::new,
        )
}

pub(in crate::commands::land) fn dispatch(args: &[OsString]) -> Result<()> {
    let [file] = args else {
        return Err(fault("postsubmit needs a private request"));
    };
    let file = Path::new(file);
    let reports = file
        .parent()
        .ok_or_else(|| fault("postsubmit has no evidence folder"))?;
    let plan: Plan = read(file)?;
    let exe = std::env::current_exe().map_err(io_fault)?;
    let parity = if plan.parity {
        parity::run(reports)
    } else {
        Ok(())
    };
    let mut incomplete = None;
    for (index, selection) in plan.native.iter().enumerate() {
        if let Err(why) = run_selection(&exe, reports, index, selection) {
            crate::frame::emit::write_diagnostic(&why);
            incomplete = Some(why);
        }
    }
    parity.and(incomplete.map_or(Ok(()), Err))
}

fn run_selection(exe: &Path, reports: &Path, index: usize, selection: &Selection) -> Result<()> {
    let output = reports.join(format!("test-{index}.json"));
    if selection.targets.is_empty() {
        return Err(fault("postsubmit selection is empty"));
    }
    let mut cmd = Command::new(exe);
    cmd.args([
        "run",
        "--json",
        "--no-cache",
        "--no-fail-fast",
        "--config",
        PROJECT_FILE,
    ])
    .arg(format!("--{ARG}"))
    .arg(&output);
    if let Some(case) = &selection.case {
        cmd.arg("--case").arg(case);
    }
    let status = cmd
        .arg("--")
        .args(&selection.targets)
        .status()
        .map_err(io_fault)?;
    let evidence: Evidence = read(&output)?;
    if Some(i32::from(evidence.exit)) != status.code() {
        return Err(fault(
            "postsubmit test evidence disagrees with the runner's exit",
        ));
    }
    Ok(())
}

fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let bytes = fastgate_home::regular::read(path, LIMIT)
        .map_err(|why| fault(format!("cannot read {}: {why:?}", path.display())))?
        .ok_or_else(|| fault(format!("postsubmit evidence {} is missing", path.display())))?;
    serde_json::from_slice(&bytes).map_err(|why| fault(format!("{}: {why}", path.display())))
}
