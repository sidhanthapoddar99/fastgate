//! Keep Fastgate's existing parity adapter and oracle on the grouped test grant.

use super::super::{
    DRIVER, PARITY, Suite, cancelled_by_wrapper, ctl, evidence, keep_oracle, prepare_suite,
    write_json,
};
use super::{CheckResult, Execution, FailureId, Log, cancelled, fault, io_fault, read, run_fault};
use crate::commands::land::parity_admission;
use fastgate_config::{Loaded, RunKind};
use fastgate_diag::Result;
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::Path;
use std::process::Command;

pub(super) fn handles(loaded: &Loaded, name: &str) -> bool {
    if name != "parity" || !loaded.root.join("tools/parity/Cargo.toml").is_file() {
        return false;
    }
    loaded.config.runs.get(name).is_some_and(|run| {
        matches!(
            &run.kind,
            RunKind::Command { argv, junit: false, threads: None, .. }
                if argv == &["bash", "scripts/test/parity.sh", "--gate-payload"]
        ) && run.wrap.is_empty()
            && run.env.is_empty()
            && run.needs.is_empty()
            && run.cwd.is_none()
            && run.budget == Some(std::time::Duration::from_secs(300))
            && run.timeout == std::time::Duration::from_secs(600)
    })
}

pub(super) fn wanted(loaded: &Loaded, only: Option<&BTreeSet<FailureId>>) -> bool {
    crate::runview::automatic_tests(loaded).any(|name| handles(loaded, name))
        && only.is_none_or(|ids| ids.iter().any(|id| id.suite == Suite::Parity))
}

pub(super) fn launch(
    checkout: &Path,
    reports: &Path,
    execution: Execution<'_>,
    only: Option<&BTreeSet<FailureId>>,
    log: &mut Log,
    argv: &[OsString],
) -> Result<(String, i32)> {
    std::fs::write(reports.join("driver.sh"), DRIVER).map_err(io_fault)?;
    std::fs::write(reports.join("parity.sh"), PARITY).map_err(io_fault)?;
    prepare_suite(reports, Suite::Parity, only)?;
    let mut command = ctl(checkout, execution.home);
    if let Some(oracle) = evidence::oracle(execution.workspace)? {
        command.env("FASTGATE_PARITY_STUDIO", oracle);
    }
    command
        .env("FG_LANDING_POSTSUBMIT_DIR", reports)
        .env("FG_LANDING_POSTSUBMIT", "1")
        .env(parity_admission::ENV, reports)
        .env(fastgate_run::builds::SEED_ENV, "0")
        .args(["gate-queue", "run", "--"])
        .args(argv);
    if execution.protected {
        command.env(parity_admission::PROTECTED, "1");
    }
    let status = log.run(&mut command).map_err(io_fault)?.code();
    if matches!(status, Some(2 | 3 | 130)) {
        parity_admission::check(reports, reports.join("parity-lease.json").exists())?;
    }
    if cancelled_by_wrapper(reports, status) {
        return Err(cancelled(false));
    }
    super::super::tool_evidence::require(reports)?;
    keep_oracle(reports, execution.workspace)?;
    let lease = read(&reports.join("parity-lease.json"))?;
    Ok((lease, status.unwrap_or(3)))
}

pub(super) fn run(reports: &Path, protected: bool) -> Result<()> {
    let home = fastgate_home::Home::open(&fastgate_home::locate()?)?;
    let (mut queue, _) = crate::commands::queue::open_for(&home).map_err(run_fault)?;
    let lease = queue
        .enclosing_for_run(false)?
        .filter(|lease| crate::commands::run::postsubmit::matches_grant(lease, protected))
        .ok_or_else(|| fault("parity needs the verified postsubmit grant"))?;
    write_json(&reports.join("parity-lease.json"), &lease.run())?;
    let exit = Command::new("/usr/bin/bash")
        .arg(reports.join("parity.sh"))
        .status()
        .map_err(io_fault)?
        .code();
    evidence::check_status(exit)
}

pub(super) fn collect(reports: &Path, only: Option<&BTreeSet<FailureId>>) -> Result<CheckResult> {
    if let Some(only) = only {
        let wanted = only
            .iter()
            .filter(|id| id.suite == Suite::Parity)
            .cloned()
            .collect();
        return evidence::replay_suite(reports, Suite::Parity, &wanted);
    }
    let mut result = evidence::full_suite(reports, Suite::Parity)?;
    if evidence::aggregate_failed(reports, "parity-docs", "parity doctests")? {
        result.aggregate_failures.push("parity doctests".to_owned());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_adapter_applies_to_the_existing_parity_recipe() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(4)
            .unwrap();
        let options = fastgate_config::LoadOptions::files_only(fastgate_config::Find::File(
            root.join(fastgate_config::PROJECT_FILE),
        ));
        let mut loaded = fastgate_config::load(&options).unwrap();
        assert!(handles(&loaded, "parity"));
        assert!(!handles(&loaded, "fastgate"));
        loaded
            .config
            .runs
            .get_mut("parity")
            .unwrap()
            .wrap
            .push("wrapper".into());
        assert!(!handles(&loaded, "parity"));
    }
}
