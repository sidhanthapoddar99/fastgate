//! Reports from one queued postsubmit worker, or an exact replay of its failed cases.

mod evidence;

use super::super::{capture, fault, io_fault, launch};
use evidence::{RequestCase, fixture_report, full_rust, replay_rust};
use fastgate_diag::Result;
use fastgate_queue::landing::PostsubmitVerdict;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

const DRIVER: &str = include_str!("../../../../../../../../scripts/test/_landing-postsubmit.sh");
const PARITY: &str = include_str!("../../../../../../../../scripts/test/parity.sh");

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Suite {
    Cli,
    Parity,
}

impl Suite {
    fn name(self) -> &'static str {
        match self {
            Self::Cli => "cli",
            Self::Parity => "parity",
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
    pub aggregate_failures: Vec<&'static str>,
}

pub(super) fn run(
    checkout: &Path,
    home: &Path,
    case_report_parent: &Path,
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
        .tempdir_in(case_report_parent)
        .map_err(io_fault)?;
    let reports = reports.path();
    std::fs::set_permissions(reports, std::fs::Permissions::from_mode(0o700)).map_err(io_fault)?;
    if checkout.join("apps/fastgate/Cargo.toml").is_file() {
        rust(checkout, home, reports, case_report_parent, only, log)
    } else if !checkout.join("Cargo.toml").exists()
        && !checkout.join("tools/parity/Cargo.toml").exists()
    {
        fixture(checkout, home, reports, only, log)
    } else {
        Err(fault(
            "the checkout does not contain the fastgate CLI and parity workspaces",
        ))
    }
}

fn rust(
    checkout: &Path,
    home: &Path,
    reports: &Path,
    context: &Path,
    only: Option<&BTreeSet<FailureId>>,
    log: &mut capture::Log,
) -> Result<CheckResult> {
    std::fs::write(reports.join("driver.sh"), DRIVER).map_err(io_fault)?;
    std::fs::write(reports.join("parity.sh"), PARITY).map_err(io_fault)?;
    for suite in [Suite::Cli, Suite::Parity] {
        prepare_suite(reports, suite, only)?;
    }
    let mode = if only.is_some() { "replay" } else { "full" };
    let mut command = ctl(checkout, home);
    if let Some(oracle) = evidence::oracle(context)? {
        command.env("FASTGATE_PARITY_STUDIO", oracle);
    }
    let status = log.run(command
        .env("FG_LANDING_POSTSUBMIT_DIR", reports)
        .env("FG_LANDING_POSTSUBMIT", "1")
        .args(["gate-queue", "run", "--", "/usr/bin/bash", "-c"])
        .arg("set -euo pipefail; source \"$FG_LANDING_POSTSUBMIT_DIR/driver.sh\"; fg_postsubmit_main \"$1\"")
        .args(["postsubmit", mode]))
        .map_err(io_fault)?.code();
    if status.is_some_and(|status| matches!(status, 3 | 130))
        && fastgate_home::regular::read(&reports.join("queue-preempted"), 64)
            .ok()
            .flatten()
            .as_deref()
            == Some(b"cancelled\n")
    {
        return Err(fastgate_diag::Diagnostic::error(
            &fastgate_diag::codes::queue::CANCELLED,
            "foreground work preempted this postsubmit attempt",
        )
        .into());
    }
    keep_oracle(reports, context)?;
    rust_verdict(reports, only, status, log)
}

fn rust_verdict(
    reports: &Path,
    only: Option<&BTreeSet<FailureId>>,
    status: Option<i32>,
    log: &mut capture::Log,
) -> Result<CheckResult> {
    if status == Some(3) {
        return interrupted_rust(reports, only, log);
    }
    evidence::check_status(status)?;
    let result = match only {
        Some(ids) => replay_rust(reports, ids),
        None => full_rust(reports),
    }
    .and_then(|result| {
        evidence::reconcile_exit(status, &result)?;
        Ok(result)
    });
    match result {
        Ok(result) => Ok(result),
        Err(why) => {
            log.line(&why.to_string()).map_err(io_fault)?;
            interrupted_rust(reports, only, log)
        }
    }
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

fn interrupted_rust(
    reports: &Path,
    only: Option<&BTreeSet<FailureId>>,
    log: &mut capture::Log,
) -> Result<CheckResult> {
    let result = evidence::partial_rust(reports, only);
    log.line("postsubmit could not run every selected suite")
        .map_err(io_fault)?;
    for suite in &result.aggregate_failures {
        log.line(&format!("recorded red suite: {suite}"))
            .map_err(io_fault)?;
    }
    for id in &result.failures {
        log.line(&format!(
            "recorded red case: {} {} {}",
            id.suite.name(),
            id.binary,
            id.case
        ))
        .map_err(io_fault)?;
    }
    Ok(result)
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
