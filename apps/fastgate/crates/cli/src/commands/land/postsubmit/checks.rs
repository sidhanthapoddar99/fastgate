//! Reports from one queued postsubmit worker, or an exact replay of its failed cases.

mod configured;
pub(in crate::commands::land) use configured::{
    WORKER as CONFIGURED_WORKER, dispatch as dispatch_configured,
};
mod evidence;
pub(super) mod tool_evidence;

use super::super::{capture, fault, io_fault, launch};
use evidence::{RequestCase, fixture_report};
use fastgate_diag::Result;
use fastgate_queue::landing::{PostsubmitVerdict, Receipt};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

const DRIVER: &str = include_str!("../../../../../../../../scripts/test/_landing-postsubmit.sh");
const PARITY: &str = include_str!("../../../../../../../../scripts/test/parity.sh");

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Suite {
    Parity,
    Target(String),
}

impl Suite {
    fn name(&self) -> &str {
        match self {
            Self::Parity => "parity",
            Self::Target(name) => name,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(super) struct FailureId {
    pub suite: Suite,
    pub binary: String,
    pub case: String,
}

#[derive(Debug)]
pub(super) struct CheckResult {
    pub verdict: PostsubmitVerdict,
    pub failures: BTreeSet<FailureId>,
    pub passed: BTreeSet<FailureId>,
    pub absent: BTreeSet<FailureId>,
    pub aggregate_failures: Vec<String>,
}

#[derive(Clone, Copy)]
pub(super) struct Execution<'a> {
    home: &'a Path,
    repository: &'a Path,
    workspace: &'a Path,
    protected: bool,
}

impl<'a> Execution<'a> {
    pub(super) fn new(receipt: &'a Receipt, workspace: &'a Path, protected: bool) -> Self {
        Self {
            home: &receipt.job.home,
            repository: &receipt.job.request.repository,
            workspace,
            protected,
        }
    }
}

pub(super) fn run(
    checkout: &Path,
    execution: Execution<'_>,
    only: Option<&BTreeSet<FailureId>>,
    log: &mut capture::Log,
) -> Result<CheckResult> {
    if only.is_some_and(BTreeSet::is_empty) {
        return Err(fault(
            "postsubmit replay needs at least one identified case",
        ));
    }
    let reports = tempfile::Builder::new()
        .prefix("postsubmit-evidence-")
        .tempdir_in(execution.workspace)
        .map_err(io_fault)?;
    let reports = reports.path();
    std::fs::set_permissions(reports, std::fs::Permissions::from_mode(0o700)).map_err(io_fault)?;
    if checkout.join(fastgate_config::PROJECT_FILE).is_file() {
        configured::run(checkout, reports, execution, only, log)
    } else if fastgate_queue::Store::uses_private_fixture()
        && !checkout.join("Cargo.toml").exists()
        && !checkout.join("tools/parity/Cargo.toml").exists()
    {
        fixture(checkout, execution.home, reports, only, log)
    } else {
        Err(fault("postsubmit requires a project fastgate.toml"))
    }
}

fn cancelled_by_wrapper(reports: &Path, status: Option<i32>) -> bool {
    status.is_some_and(|status| matches!(status, 3 | 130))
        && fastgate_home::regular::read(&reports.join("queue-preempted"), 64)
            .ok()
            .flatten()
            .as_deref()
            == Some(b"cancelled\n")
}

fn keep_oracle(reports: &Path, context: &Path) -> Result<()> {
    let Some(observed) = evidence::oracle(reports)? else {
        return Ok(());
    };
    match evidence::oracle(context)? {
        None => std::fs::write(context.join("parity.oracle"), observed).map_err(io_fault),
        Some(kept) if kept == observed => Ok(()),
        Some(_) => Err(fault(
            "the Studio parity oracle changed during the postsubmit batch",
        )),
    }
}

fn prepare_suite(reports: &Path, suite: Suite, only: Option<&BTreeSet<FailureId>>) -> Result<()> {
    let name = suite.name();
    let junit = reports.join(format!("{name}.xml"));
    let junit = junit
        .to_str()
        .ok_or_else(|| fault("the postsubmit report path is not UTF-8"))?;
    let junit = toml::Value::String(junit.to_owned());
    let config = format!(
        "[profile.fastgate-postsubmit.junit]\npath = {junit}\nstore-success-output = false\nstore-failure-output = true\nreport-skipped = \"ignored\"\n"
    );
    std::fs::write(reports.join(format!("{name}.toml")), config).map_err(io_fault)?;
    if let Some(ids) = only {
        let request = ids
            .iter()
            .filter(|id| id.suite == suite)
            .map(RequestCase::new)
            .collect::<Result<Vec<_>>>()?;
        if !request.is_empty() {
            write_json(&reports.join(format!("{name}.request.json")), &request)?;
        }
    }
    Ok(())
}

fn fixture(
    checkout: &Path,
    home: &Path,
    reports: &Path,
    only: Option<&BTreeSet<FailureId>>,
    log: &mut capture::Log,
) -> Result<CheckResult> {
    let output = reports.join("fixture-results.json");
    let input = reports.join("fixture-request.json");
    let mut command = ctl(checkout, home);
    command
        .args(["test", "parity"])
        .env("WORKTREE_ONLY", "0")
        .env("FG_LANDING_POSTSUBMIT_REPORT", &output);
    if let Some(ids) = only {
        if ids.iter().any(|id| id.suite != Suite::Parity) {
            return Err(fault("the parity-only checkout cannot replay CLI cases"));
        }
        write_json(&input, ids)?;
        command.env("FG_LANDING_POSTSUBMIT_REQUEST", &input);
    }
    let status = log.run(&mut command).map_err(io_fault)?.code();
    evidence::check_status(status)?;
    fixture_report(&output, only, status)
}

fn ctl(checkout: &Path, home: &Path) -> Command {
    let mut command = Command::new(checkout.join("ctl"));
    command
        .current_dir(checkout)
        .env_clear()
        .envs(launch::environment())
        .env(fastgate_home::HOME_ENV, home)
        .env("CTL_MERGE", "0")
        .env("GATE_REUSE", "0")
        .env("TEST_RESULTS_CACHE", "0");
    command
}

fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let bytes = serde_json::to_vec(value).map_err(|why| fault(why.to_string()))?;
    std::fs::write(path, bytes).map_err(io_fault)
}
