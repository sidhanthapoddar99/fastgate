//! Size compile-capable native gate leaves from verified, ceiling-funded passes.

use super::{Draft, Driver, Failure, Work, digest};
use crate::frame::{LogDirectory, TargetJob, emit};
use fastgate_config::RunKind;
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_home::{Area, Home, ProjectId};
use fastgate_queue::history::{MeasuredRun, WorkloadHistory, retry_at_ceiling};
use fastgate_queue::{Ended, Finished, Request, RunId};
use std::fs::File;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::FileExt;
use std::time::Instant;

pub(super) fn eligible(work: &Work<'_>, plan: &TargetJob) -> bool {
    kind(work, plan).is_some()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CompileKind {
    Rust,
    Parity,
}

fn kind(work: &Work<'_>, plan: &TargetJob) -> Option<CompileKind> {
    if work.worker_command.is_none()
        || work.filter.is_some()
        || work.prepare_audit
        || plan.staging.is_some()
        || plan.subset.is_some()
    {
        return None;
    }
    let name = plan.part.as_ref().unwrap_or(&plan.target);
    match &work.loaded.config.runs[name].kind {
        RunKind::Nextest(_) | RunKind::CargoTest(_) => Some(CompileKind::Rust),
        RunKind::Command {
            argv, junit: false, ..
        } if argv.as_slice() == ["bash", "scripts/test/parity.sh", "--gate-payload"] => {
            Some(CompileKind::Parity)
        }
        _ => None,
    }
}

pub(super) enum Completion {
    Rust,
    Parity(tempfile::NamedTempFile),
}

impl Completion {
    pub(super) fn configure(&self, command: &mut std::process::Command) {
        if let Self::Parity(report) = self {
            command.env("FG_NATIVE_PARITY_COMPLETION", report.path());
        }
    }

    pub(super) fn present(&self) -> bool {
        let Self::Parity(report) = self else {
            return true;
        };
        const EXPECTED: &[u8] = b"fastgate-parity-complete-v1\n";
        let mut bytes = [0; EXPECTED.len() + 1];
        report
            .as_file()
            .read_at(&mut bytes, 0)
            .is_ok_and(|read| read == EXPECTED.len() && &bytes[..read] == EXPECTED)
    }
}

pub(super) struct Sizing {
    history: WorkloadHistory,
    kind: CompileKind,
    ceiling: Request,
    ceiling_only: bool,
}

impl Sizing {
    pub(super) fn at_ceiling(&self, granted: u64) -> bool {
        granted == self.ceiling.ask.memory
    }

    pub(super) fn completion(
        &self,
        home: &Home,
        project: &ProjectId,
        plan: &TargetJob,
    ) -> Option<Completion> {
        if self.kind == CompileKind::Rust {
            return Some(Completion::Rust);
        }
        let (LogDirectory::Invocation(identity) | LogDirectory::GraphJob(identity)) = plan.logs
        else {
            return None;
        };
        let path = home
            .path(Area::Runs)
            .join(project.folder_name())
            .join(plan.invocation.run.as_str());
        let folder = fastgate_run::folder::Folder::reopen_claim(&path, identity).ok()?;
        tempfile::NamedTempFile::new_in(folder.path())
            .ok()
            .map(Completion::Parity)
    }

    pub(super) fn record_censor(&self, granted: u64) -> fastgate_diag::Result<()> {
        self.history.record_censored_cap(granted)
    }

    pub(super) fn apply(
        driver: &Driver<'_, '_, '_>,
        plan: &TargetJob,
        request: &mut Request,
        ceiling_only: bool,
    ) -> Result<Option<Self>, Failure> {
        let Some(kind) = kind(driver.work, plan) else {
            return Ok(None);
        };
        let (max_threads, max_memory) = driver.queue.stable_capacity(request)?;
        request.ask.threads_max = max_threads.min(request.ask.threads_max);
        request.ask.memory = max_memory.min(request.ask.memory);
        let Some(key) = digest(
            driver.work,
            &(
                request.worktree.as_os_str().as_bytes(),
                request.ask.threads_min,
                request.ask.threads_max,
            ),
        ) else {
            return Ok(None);
        };
        let target = format!("{}:native-rebuild-v1:{key}", request.target);
        let history =
            driver
                .queue
                .store
                .workload_history(&request.project, &target, request.class)?;
        let ceiling = request.clone();
        if !ceiling_only && let Some(estimate) = history.rebuild_estimate() {
            let minimum = if kind == CompileKind::Rust {
                fastgate_run::machine::RUST_CASE_BYTES
            } else {
                0
            };
            estimate.apply(request, minimum);
        }
        Ok(Some(Self {
            history,
            kind,
            ceiling,
            ceiling_only,
        }))
    }

    pub(super) fn retry(
        &self,
        finished: &Finished,
        granted: u64,
        plan: &TargetJob,
        deadline: Instant,
        report: &File,
    ) -> Result<Option<Retry>, Failure> {
        if self.ceiling_only
            || finished.left != 0
            || retry_at_ceiling(finished, granted, self.ceiling.ask.memory).is_none()
        {
            return Ok(None);
        }
        let expected = (
            &self.ceiling.run,
            plan.target.as_str(),
            plan.part.as_deref(),
        );
        if Instant::now() >= deadline || !retryable(self.kind, finished, report, expected) {
            return Ok(None);
        }
        let run = RunId::generate();
        let mut request = self.ceiling.clone();
        request.run = run.clone();
        let reason = format!(
            "the first job hit its learned memory cap of {} without proving completion",
            fastgate_queue::bytes(granted),
        );
        let warning = format!(
            "{reason}. This attempt used the {} ceiling",
            fastgate_queue::bytes(request.ask.memory)
        );
        let mut plan = plan.clone();
        if let LogDirectory::Invocation(identity) = plan.logs {
            plan.logs = LogDirectory::GraphJob(identity);
        }
        let draft = Draft {
            plan,
            rust_cut: None,
            run,
            deadline,
            history: None,
            rebuild_ceiling: true,
            warnings: vec![Diagnostic::warning(&code::NOT_MEASURED, warning)],
        };
        Ok(Some(Retry {
            request,
            draft,
            reason,
        }))
    }

    pub(super) fn record(&self, sample: MeasuredRun, threads: u32, memory: u64) {
        if threads == self.ceiling.ask.threads_max {
            let _ = self
                .history
                .record_compile_pass(sample, memory == self.ceiling.ask.memory);
        }
    }
}

fn retryable(
    kind: CompileKind,
    finished: &Finished,
    report: &File,
    (run, target, part): (&RunId, &str, Option<&str>),
) -> bool {
    let exit = match finished.ended {
        Ended::Retired(_) => match finished.payload_status {
            Some(status) if status.code().is_none() => return false,
            status => status.and_then(|status| status.code()),
        },
        Ended::Exited(status) if matches!(status.code(), Some(1 | 3)) => status.code(),
        _ => return false,
    };
    if !matches!(exit, None | Some(0 | 1 | 3)) {
        return false;
    }
    let packet = report
        .try_clone()
        .ok()
        .and_then(|report| emit::read_job_packet(report).ok());
    let Some((packet, _)) = packet else {
        // The exact retired launcher still proved a local cap stop.
        // A missing report cannot overturn a worker's red exit.
        return exit != Some(1);
    };
    let doc = &packet.document;
    let Some(report_exit) = doc["exit_code"].as_i64() else {
        return false;
    };
    let exact = doc["command"] == "run"
        && doc["run_id"] == run.as_str()
        && matches!(report_exit, 0 | 1 | 3)
        && exit.is_none_or(|code| i64::from(code) == report_exit)
        && doc["ok"] == (report_exit == 0)
        && doc["targets"].as_array().is_some_and(|rows| {
            rows.len() == 1
                && rows[0]["name"] == target
                && match part {
                    Some(part) => rows[0]["parts"]
                        .as_array()
                        .is_some_and(|parts| parts.len() == 1 && parts[0]["name"] == part),
                    None => rows[0]["parts"].as_array().is_none_or(Vec::is_empty),
                }
        });
    let Some(evidence) = packet.evidence.as_ref().filter(|_| exact) else {
        return false;
    };
    let failed = doc["cases"]["failed"]
        .as_u64()
        .is_some_and(|count| count > 0);
    let reported_failure = match kind {
        CompileKind::Rust => failed,
        CompileKind::Parity => failed && report_exit == 1,
    };
    if reported_failure {
        // A real recorded assertion can coexist with cap pressure. The replacement must
        // never turn that attempt green.
        return false;
    }
    exit != Some(1)
        || (kind == CompileKind::Rust
            && report_exit == 1
            && doc["cases"]["selected"] == 0
            && evidence.reason == Some(fastgate_run::session::StopReason::BuildFailure))
}

pub(super) struct Retry {
    pub(super) request: Request,
    pub(super) draft: Draft,
    pub(super) reason: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::process::ExitStatusExt;
    use std::process::ExitStatus;

    fn at_cap(exit: i32) -> Finished {
        Finished {
            ended: Ended::Exited(ExitStatus::from_raw(exit << 8)),
            payload_status: Some(ExitStatus::from_raw(exit << 8)),
            wall_ms: 100,
            payload_timing: None,
            measured: None,
            kernel_memory_peak: Some(256 << 20),
            left: 0,
            warnings: Vec::new(),
            cap_at_peak: Some(256 << 20),
            hard_memory_limit: true,
            memory_max_events: 0,
            temp: None,
            handoff_wait: None,
            unmeasured: None,
        }
    }

    fn exact_report(run: &RunId, exit: i32, failed: u32) -> File {
        let mut report = tempfile::tempfile().unwrap();
        serde_json::to_writer(
            &mut report,
            &json!({
                "document": {
                    "command": "run",
                    "ok": false,
                    "exit_code": exit,
                    "run_id": run.as_str(),
                    "targets": [{ "name": "parity" }],
                    "cases": { "selected": 1, "failed": failed },
                },
                "text": "",
                "diagnostics": "",
                "evidence": { "reason": null, "filter_missed": false, "cases": [] },
            }),
        )
        .unwrap();
        report
    }

    #[test]
    fn a_proved_local_max_does_not_replay_an_authentic_red() {
        let finished = at_cap(1);
        let run = RunId::new("test").unwrap();
        let report = exact_report(&run, 1, 1);
        assert_eq!(
            retry_at_ceiling(&finished, 256 << 20, 1024 << 20),
            Some(1024 << 20)
        );
        assert!(!retryable(
            CompileKind::Parity,
            &finished,
            &report,
            (&run, "parity", None)
        ));
        let retired = Finished {
            ended: Ended::Retired("own cap".into()),
            ..finished
        };
        assert!(!retryable(
            CompileKind::Parity,
            &retired,
            &report,
            (&run, "parity", None)
        ));
    }

    #[test]
    fn a_proved_local_max_can_replay_an_incomplete_exit_only_above_its_old_grant() {
        let finished = at_cap(3);
        let run = RunId::new("test").unwrap();
        let report = exact_report(&run, 3, 1);
        assert!(retryable(
            CompileKind::Parity,
            &finished,
            &report,
            (&run, "parity", None)
        ));
        assert!(!retryable(
            CompileKind::Rust,
            &finished,
            &report,
            (&run, "parity", None)
        ));
        assert_eq!(
            retry_at_ceiling(&finished, 256 << 20, 1024 << 20),
            Some(1024 << 20)
        );
        assert_eq!(retry_at_ceiling(&finished, 1024 << 20, 1024 << 20), None);
    }

    #[test]
    fn a_missing_report_allows_a_proved_stop_to_retry_but_a_foreign_report_does_not() {
        let finished = at_cap(3);
        let run = RunId::new("test").unwrap();
        let empty = tempfile::tempfile().unwrap();
        assert!(retryable(
            CompileKind::Rust,
            &finished,
            &empty,
            (&run, "parity", None)
        ));
        let other = exact_report(&RunId::new("other").unwrap(), 3, 0);
        assert!(!retryable(
            CompileKind::Rust,
            &finished,
            &other,
            (&run, "parity", None)
        ));
        for (status, allowed) in [
            (Some(ExitStatus::from_raw(1 << 8)), false),
            (Some(ExitStatus::from_raw(9)), false),
            (None, true),
        ] {
            let retired = Finished {
                ended: Ended::Retired("the kernel recorded an OOM kill".into()),
                payload_status: status,
                ..at_cap(1)
            };
            assert_eq!(
                retryable(
                    CompileKind::Parity,
                    &retired,
                    &empty,
                    (&run, "parity", None)
                ),
                allowed
            );
        }
    }
}
