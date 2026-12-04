//! Validate the per-leaf documents and assemble one report for the original selection.

use super::{Ctx, Diagnostic, Failure, Outcome, RunId, Work, fault, output_fault};
use crate::frame::TargetJob;
use crate::frame::emit::{self, JOB_REPORT_LIMIT, JobPacket, JobTimings, Printed};
use crate::frame::usage_error::quote;
use fastgate_home::{Area, Home, ProjectId};
use fastgate_queue::jobs::lifecycle::Verdict;
use fastgate_queue::launch::TempUsage;
use fastgate_run::session::StopReason;
use serde_json::{Value, json};
use std::fs::File;
use std::path::Path;

pub(super) struct Packet {
    pub(super) worker: JobPacket,
    pub(super) exit: u8,
    pub(super) bytes: usize,
    pub(super) temp: Option<TempUsage>,
    pub(super) timing: Option<(crate::runview::record::Pending, usize)>,
}

impl Packet {
    pub(super) fn read(
        report: File,
        (run, target): (&RunId, &str),
        exit: u8,
        mut warnings: Vec<Diagnostic>,
        temp: Option<TempUsage>,
        cap_at_peak: Option<u64>,
        root: Option<&Path>,
    ) -> Result<Self, Failure> {
        let (mut worker, packet_bytes) = emit::read_job_packet(report).map_err(output_fault)?;
        let doc = &mut worker.document;
        if doc["command"] != "run" || doc["ok"] != (exit == 0) || doc["exit_code"] != exit {
            return Err(fault("the leaf report contradicts the verified exit"));
        }
        // A command-level refusal can have no target row. Any execution claims in a
        // report, including a zero exit, require the exact job.
        let refused = exit >= 2
            && doc["run_id"].is_null()
            && doc["targets"].is_null()
            && doc["cases"].is_null();
        let expected = exact_job(doc, run, target);
        if !expected && !refused {
            return Err(fault(format!(
                "the worker did not report its exact job for {target}"
            )));
        }
        if !doc["stopped"].is_null() && !doc["stopped"].is_object() {
            return Err(fault("the leaf report has an invalid stop record"));
        }
        if exit == 0 && !valid_pass(doc) {
            return Err(fault(format!(
                "the leaf cannot certify a pass for {target}"
            )));
        }
        worker.rust_cases = worker
            .rust_cases
            .take()
            .filter(|_| expected && exit == 0)
            .and_then(|recorded| recorded.bind_retired(root?, run.as_str(), target));
        if !expected && let Some(evidence) = worker.evidence.as_mut() {
            evidence.applied_subset = None;
            evidence.subset_cases.clear();
        }
        warnings.extend(crate::runview::cap::note(doc, exit, cap_at_peak));
        let timing = match std::mem::take(&mut worker.timings) {
            JobTimings::Pending(rows) => Some(*rows),
            JobTimings::Omitted => {
                warnings.extend(crate::runview::record::omission_warnings(
                    doc,
                    "worker report limit",
                ));
                None
            }
            JobTimings::None => None,
        };
        let timing_matched = timing
            .as_ref()
            .is_some_and(|row| expected && row.matches(doc));
        let report_bytes = if timing.is_some() {
            emit::bounded_json(&worker, JOB_REPORT_LIMIT)
                .map_err(output_fault)?
                .len()
        } else {
            packet_bytes
        };
        let timing = timing
            .filter(|_| timing_matched)
            .map(|row| (row, packet_bytes.saturating_sub(report_bytes)));
        let doc = &mut worker.document;
        append_warnings(doc, &mut worker.diagnostics, warnings)?;
        if let Some(temp) = &temp {
            let usage = json!(temp);
            if expected && temp.has_unmeasured_root() {
                doc["targets"][0]["tmpfs"] = usage.clone();
            }
            doc["tmpfs"] = usage;
        }
        Ok(Self {
            worker,
            exit,
            bytes: report_bytes,
            temp,
            timing,
        })
    }

    pub(super) fn omit_timings(&mut self, limit: &str) -> Result<(), Failure> {
        self.timing = None;
        let warnings = crate::runview::record::omission_warnings(&self.worker.document, limit);
        append_warnings(
            &mut self.worker.document,
            &mut self.worker.diagnostics,
            warnings,
        )
    }

    pub(super) fn omit_failure_output(&mut self) -> usize {
        let freed = crate::runview::failure_output::omit(&mut self.worker.document).min(self.bytes);
        self.bytes -= freed;
        freed
    }

    pub(super) fn observe(&self, ctx: &Ctx<'_>) {
        if let Some(live) = ctx.live
            && live.accepts_failures()
            && let Some(failure) = crate::runview::failures::first_reported(&self.worker.document)
        {
            live.failure(self.worker.document["run_id"].as_str(), None, failure);
        }
    }

    pub(super) fn has_target(&self) -> bool {
        self.worker.document["targets"].is_array()
    }

    pub(super) fn unmeasured_temp(&self) -> Option<&TempUsage> {
        self.temp
            .as_ref()
            .filter(|usage| usage.has_unmeasured_root())
    }

    pub(super) fn filter_missed(&self) -> bool {
        self.exit == 2
            && self
                .worker
                .evidence
                .as_ref()
                .is_some_and(|evidence| evidence.filter_missed)
    }

    fn spare_filter_miss(&mut self) -> Result<(), Failure> {
        let doc = &mut self.worker.document;
        let code = &fastgate_diag::codes::run::FILTER_MATCHES_NOTHING;
        let diagnostics = doc["diagnostics"]
            .as_array_mut()
            .ok_or_else(|| fault("the filtered leaf has no diagnostics list"))?;
        diagnostics.retain(|entry| {
            if entry["code"] != code.id {
                return true;
            }
            if let Some(text) = entry["rendered"].as_str() {
                self.worker.diagnostics = self.worker.diagnostics.replacen(text, "", 1);
            }
            false
        });
        let name = doc["targets"][0]["name"].as_str().unwrap_or("target");
        let warning =
            Diagnostic::warning(code, format!("target `{name}` matched no selected case"));
        append_warnings(doc, &mut self.worker.diagnostics, vec![warning])?;
        self.exit = 0;
        doc["targets"][0]["status"] = json!("no_tests");
        Ok(())
    }

    pub(super) fn with_unknown_case_counts(mut self) -> Self {
        let doc = &mut self.worker.document;
        doc["cases"] = empty_counts();
        doc["failures"] = json!([]);
        doc["width"] = json!(0);
        doc["machine"] = json!({"load_max": null, "over_full": false});
        self
    }

    fn with_absence(mut self, target: &str, absence: Absence<'_>) -> Self {
        use std::fmt::Write;
        let mut row = json!({
            "name": target, "status": "not_run", "tool": null, "wall_ms": 0,
            "peak_bytes": null, "peak_scope": "none", "write_bytes": null,
            "write_source": "unknown", "write_reason": "no verified execution",
            "build_placement": null, "build_placement_reason": null,
            "log": null, "cases": null,
        });
        absence.apply(&mut row);
        let _ = write!(
            self.worker.text,
            "  not_run  {target} ({})",
            absence.state()
        );
        if let Absence::Blocked(need) = absence {
            let _ = write!(self.worker.text, " by {need}");
        }
        self.worker.text.push('\n');
        self.worker.document["targets"] = json!([row]);
        self
    }

    pub(super) fn render(mut self, json: bool) -> Result<Outcome, Failure> {
        if json {
            return Ok(Outcome::supervised(Printed {
                signal: None,
                run_document: None,
                stdout: emit::bounded_run_json(&mut self.worker.document, JOB_REPORT_LIMIT)
                    .map_err(output_fault)?,
                stderr: String::new(),
                exit: self.exit,
            }));
        }
        if let Some(usage) = self.temp {
            self.worker.text.push_str(&usage.summary());
            self.worker.text.push('\n');
        }
        Ok(Outcome::supervised(Printed {
            signal: None,
            run_document: Some(self.worker.document),
            stdout: self.worker.text,
            stderr: self.worker.diagnostics,
            exit: self.exit,
        }))
    }
}

fn exact_job(doc: &Value, run: &RunId, target: &str) -> bool {
    doc["run_id"] == run.as_str()
        && doc["targets"]
            .as_array()
            .is_some_and(|rows| rows.len() == 1 && rows[0]["name"] == target)
}

pub(super) fn exact_leaf(worker: &JobPacket, part: Option<&str>, exit: u8) -> bool {
    let rows = worker.document["targets"][0]["parts"].as_array();
    let expected = match part {
        Some(name) => rows.is_some_and(|rows| rows.len() == 1 && rows[0]["name"] == name),
        None => rows.is_none_or(Vec::is_empty),
    };
    expected
        && worker.evidence.as_ref().is_some_and(|evidence| {
            exit != 0 || (!evidence.filter_missed && evidence.reason.is_none())
        })
}

pub(super) fn proves_completion(
    report: &File,
    run: &RunId,
    plan: &TargetJob,
    home: &Home,
    project: &ProjectId,
) -> bool {
    let Some((worker, _)) = report
        .try_clone()
        .ok()
        .and_then(|file| emit::read_job_packet(file).ok())
    else {
        return false;
    };
    let doc = &worker.document;
    doc["command"] == "run"
        && doc["ok"] == true
        && doc["exit_code"] == 0
        && exact_job(doc, run, &plan.target)
        && valid_pass(doc)
        && exact_leaf(&worker, plan.part.as_deref(), 0)
        && doc["diagnostics"]
            .as_array()
            .is_some_and(|rows| rows.iter().all(|row| row["severity"] != "error"))
        && !reported_stop(&worker.diagnostics)
        && clean_payload_log(
            doc,
            run,
            plan,
            &home.path(Area::Runs).join(project.folder_name()),
        )
}

fn clean_payload_log(doc: &Value, run: &RunId, plan: &TargetJob, runs: &Path) -> bool {
    const LIMIT: usize = 4 << 20;
    let target = &doc["targets"][0];
    let log = if plan.part.is_some() {
        &target["parts"][0]["log"]
    } else {
        &target["log"]
    };
    let Ok(folder) = crate::commands::run::worker_log_folder(runs, run.as_str(), plan, false)
    else {
        return false;
    };
    let name = format!("{}.log", plan.part.as_deref().unwrap_or(&plan.target));
    if log.as_str().map(Path::new) != Some(folder.path().join(&name).as_path()) {
        return false;
    }
    folder
        .read_bounded(&name, LIMIT)
        .ok()
        .flatten()
        .is_some_and(|bytes| !reported_stop(&String::from_utf8_lossy(&bytes)))
}

fn reported_stop(text: &str) -> bool {
    crate::runview::cap::allocation_failed(text)
        || text.contains("signal: 9 (SIGKILL)")
        || text.contains("was killed by signal 9")
        || text.contains("was killed by a signal")
}

pub(super) fn verdict(packet: &Result<Packet, Failure>) -> Verdict {
    match packet.as_ref().map(|report| report.exit) {
        Ok(0) => Verdict::Pass,
        Ok(1) => Verdict::Fail,
        _ => Verdict::Unjudged("no matching judged worker report".into()),
    }
}

fn valid_pass(doc: &Value) -> bool {
    let counts = &doc["cases"];
    doc["targets"][0]["status"] == "passed"
        && doc["targets"][0]["cases"] == *counts
        && doc["stopped"].is_null()
        && doc["failures"].as_array().is_some_and(Vec::is_empty)
        && counts["skipped"].is_u64()
        && counts["passed"]
            .as_u64()
            .is_some_and(|n| n > 0 && counts["selected"] == n)
        && ["failed", "not_run", "unjudged"]
            .iter()
            .all(|status| counts[*status] == 0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Absence<'a> {
    Blocked(&'a str),
    NotStarted,
    Expired,
    CancelledBeforeExec,
    CancelledAfterExec,
    Stopped,
    Unjudged,
}

impl Absence<'_> {
    pub(super) fn state(self) -> &'static str {
        match self {
            Self::Blocked(_) => "blocked",
            Self::NotStarted => "not_started",
            Self::Expired => "expired_before_exec",
            Self::CancelledBeforeExec => "fail_fast_before_exec",
            Self::CancelledAfterExec => "fail_fast_after_exec",
            Self::Stopped => "stopped",
            Self::Unjudged => "unjudged",
        }
    }

    pub(super) fn description(self) -> &'static str {
        match self {
            Self::Blocked(_) => "blocked",
            Self::NotStarted => "not started",
            Self::Expired => "expired before exec",
            Self::CancelledBeforeExec => "cancelled by fail-fast before exec",
            Self::CancelledAfterExec => "cancelled by fail-fast after exec",
            Self::Stopped => "stopped after exec",
            Self::Unjudged => "unjudged",
        }
    }

    pub(super) fn apply(self, row: &mut Value) {
        row["state"] = json!(self.state());
        if let Self::Blocked(name) = self {
            row["blocked_by"] = json!(name);
        }
    }
}

pub(super) struct Reports<'a> {
    work: &'a Work<'a>,
    packets: Vec<Packet>,
    untouched: Vec<String>,
    unsettled: Vec<String>,
    stopped: Vec<String>,
}

impl<'a> Reports<'a> {
    pub(super) fn new(work: &'a Work<'a>) -> Self {
        Self {
            work,
            packets: Vec::new(),
            untouched: Vec::new(),
            unsettled: Vec::new(),
            stopped: Vec::new(),
        }
    }

    pub(super) fn push(&mut self, leaf: Packet) {
        self.packets.push(leaf);
    }

    pub(super) fn take_timings(
        &mut self,
    ) -> impl Iterator<Item = crate::runview::record::Pending> + '_ {
        self.packets
            .iter_mut()
            .filter_map(|packet| packet.timing.take().map(|(row, _)| row))
    }

    pub(super) fn cache_notes(&self) -> Vec<Value> {
        let decisions: std::collections::BTreeMap<_, _> = self
            .packets
            .iter()
            .filter_map(|packet| packet.worker.document["cache"].as_array())
            .flatten()
            .filter_map(|note| Some((note["target"].as_str()?, note)))
            .collect();
        self.work
            .cache_notes
            .iter()
            .map(|note| {
                decisions
                    .get(note.target)
                    .map_or_else(|| json!(note), |value| (*value).clone())
            })
            .collect()
    }

    pub(super) fn refused(&mut self, target: &str, leaf: Packet) {
        self.unsettled.push(target.into());
        self.push(
            leaf.with_unknown_case_counts()
                .with_absence(target, Absence::Unjudged),
        );
    }

    pub(super) fn missing(&mut self, target: &str, absence: Absence<'_>) {
        match absence {
            Absence::Unjudged => self.unsettled.push(target.into()),
            Absence::Stopped | Absence::CancelledAfterExec => self.stopped.push(target.into()),
            _ => self.untouched.push(target.into()),
        }
        self.push(
            Packet {
                worker: JobPacket {
                    document: json!({
                        "cases": empty_counts(),
                        "failures": [],
                        "width": 0,
                        "machine": {"load_max": null, "over_full": false},
                        "diagnostics": [],
                    }),
                    diagnostics: String::new(),
                    text: String::new(),
                    evidence: None,
                    tree: None,
                    rust_cases: None,
                    timings: Default::default(),
                },
                exit: 0,
                bytes: 0,
                temp: None,
                timing: None,
            }
            .with_absence(target, absence),
        );
    }

    pub(super) fn untouched(&mut self, target: &str) {
        self.untouched.push(target.into());
    }

    pub(super) fn finish(
        mut self,
        ctx: &Ctx<'_>,
        dir: &Path,
        warnings: Vec<Diagnostic>,
        steps: Vec<Value>,
        stop: Option<(&str, StopReason)>,
        publication: Option<Value>,
    ) -> Result<Outcome, Failure> {
        self.normalize_filter_misses()?;
        drop_repeated(&mut self.packets)?;
        let floor = match stop {
            Some((_, StopReason::CouldNotRun)) => 3,
            Some(_) => 1,
            None if !self.unsettled.is_empty() => 3,
            None => 0,
        };
        let exit = self
            .packets
            .iter()
            .map(|packet| packet.exit)
            .max()
            .unwrap_or(0)
            .max(floor)
            .max(fastgate_diag::exit_code(&warnings));
        let mut doc = self.document(dir, steps)?;
        if let Some(publication) = publication {
            doc["publication"] = publication;
        }
        doc["ok"] = json!(exit == 0);
        doc["exit_code"] = json!(exit);
        self.merge_stop(&mut doc, stop);
        bound_failures(&mut doc, &self.packets)?;
        let mut diagnostics = String::new();
        append_warnings(&mut doc, &mut diagnostics, warnings)?;
        let printed = if ctx.json {
            Printed {
                signal: None,
                run_document: None,
                exit,
                stderr: String::new(),
                stdout: emit::bounded_run_json(&mut doc, JOB_REPORT_LIMIT).map_err(output_fault)?,
            }
        } else {
            for packet in &self.packets {
                diagnostics.push_str(&packet.worker.diagnostics);
            }
            Printed {
                exit,
                stderr: diagnostics,
                stdout: self.text(&doc, dir),
                signal: None,
                run_document: Some(doc),
            }
        };
        Ok(Outcome::supervised(printed))
    }

    fn normalize_filter_misses(&mut self) -> Result<(), Failure> {
        if self.work.filter.is_some()
            && self.packets.iter().any(|packet| {
                packet.worker.document["targets"][0]["cases"].is_object() && !packet.filter_missed()
            })
        {
            for packet in self
                .packets
                .iter_mut()
                .filter(|packet| packet.filter_missed())
            {
                packet.spare_filter_miss()?;
            }
        }
        Ok(())
    }

    fn document(&self, dir: &Path, steps: Vec<Value>) -> Result<Value, Failure> {
        let mut doc = json!({
            "schema_version": emit::SCHEMA_VERSION,
            "command": "run",
            "root": self.work.loaded.root,
            "run_id": self.work.run_id,
            "run_dir": dir,
            "base": self.work.picked.base,
            "no_work": null,
            "queue": "machine",
            "targets": self.packets.iter().flat_map(|packet| {
                packet.worker.document["targets"].as_array().into_iter().flatten().cloned()
            }).collect::<Vec<_>>(),
            "cache": self.cache_notes(),
            "failures": collect(&self.packets, "failures")?,
            "diagnostics": collect(&self.packets, "diagnostics")?,
            "cases": counts(&self.packets)?,
            "steps": steps,
            "left_out": self.work.picked.left_out.iter().map(|(target, why)|
                json!({"target": target, "why": why})).collect::<Vec<_>>(),
            "stopped": null,
            "next": [],
        });
        if let Some(usage) = self.packets.iter().find_map(|packet| packet.temp.as_ref()) {
            doc["tmpfs"] = json!(usage);
        }
        merge_measurements(&mut doc, &self.packets)?;
        Ok(doc)
    }

    fn merge_stop(&self, doc: &mut Value, stop: Option<(&str, StopReason)>) {
        if let Some((target, _)) = stop {
            let worker = self
                .packets
                .iter()
                .find(|packet| packet.worker.document["targets"][0]["name"] == target);
            let mut stopped = worker
                .map(|p| p.worker.document["stopped"].clone())
                .unwrap_or_default();
            if stopped.is_null() {
                stopped = json!({
                    "target": target,
                    "first_case": worker.map(|p| p.worker.document["failures"][0]["case"].clone()),
                    "not_run": null,
                    "neighbourhood": [],
                    "rerun": self.rerun_stopped(&[target.to_owned()]),
                });
            }
            let pending = self
                .untouched
                .iter()
                .chain(&self.stopped)
                .filter(|name| *name != target)
                .cloned()
                .collect::<Vec<_>>();
            if let Some(rerun) = stopped["rerun"].as_str() {
                stopped["rerun"] = json!(with_targets(rerun.to_owned(), &pending));
            } else if !pending.is_empty() {
                stopped["rerun"] = json!(self.rerun_stopped(&pending));
            }
            stopped["untouched_targets"] = json!(self.untouched);
            if !self.stopped.is_empty() {
                stopped["stopped_targets"] = json!(self.stopped);
            }
            if stopped["rerun"].is_string() {
                doc["next"] = json!([stopped["rerun"]]);
            }
            if let Some(first) = stopped["first_case"].as_str()
                && let Some(failures) = doc["failures"].as_array_mut()
                && let Some(index) = failures
                    .iter()
                    .position(|failure| failure["target"] == target && failure["case"] == first)
            {
                failures[..=index].rotate_right(1);
            }
            doc["stopped"] = stopped;
        }
        if !self.unsettled.is_empty() {
            let pending = self
                .work
                .picked
                .targets
                .iter()
                .filter(|name| {
                    self.unsettled.contains(name)
                        || self.untouched.contains(name)
                        || self.stopped.contains(name)
                })
                .cloned()
                .collect::<Vec<_>>();
            doc["next"] = json!([with_targets(self.work.rerun.to_owned(), &pending)]);
        } else if doc["next"][0].is_null()
            && let Some(rerun) = doc["failures"][0]["rerun"].as_str()
        {
            doc["next"] = json!([rerun]);
        }
    }

    fn rerun_stopped(&self, targets: &[String]) -> String {
        let mut rerun = format!("{} --no-fail-fast", self.work.rerun);
        if let Some(filter) = self.work.filter {
            let redactor =
                fastgate_run::session::run_redactor(&self.work.loaded.config, Some(filter));
            if redactor.apply(filter.text()) == filter.text() {
                rerun.push_str(&format!(" {} {}", filter.flag(), quote(filter.text())));
            }
        }
        with_targets(rerun, targets)
    }

    fn text(&self, doc: &Value, dir: &Path) -> String {
        use std::fmt::Write;
        let mut out = format!("fastgate run: {}\n", self.work.picked.header);
        for packet in &self.packets {
            for line in packet.worker.text.lines() {
                if ![
                    "fastgate run:",
                    "summary:",
                    "left out:",
                    "machine:",
                    "  cache ",
                    "run the remaining selection with",
                ]
                .iter()
                .any(|prefix| line.starts_with(prefix))
                {
                    let _ = writeln!(out, "{line}");
                }
            }
            if let Some(usage) = packet.unmeasured_temp() {
                let _ = writeln!(out, "{}", usage.summary());
            }
        }
        if let Some(target) = doc["publication"]["target"].as_str() {
            let _ = write!(out, "queue ticket publication incomplete for {target}");
            if let Some(part) = doc["publication"]["part"].as_str() {
                let _ = write!(out, "::{part}");
            }
            out.push('\n');
        }
        if let Some(names) = doc["stopped"]["untouched_targets"]
            .as_array()
            .filter(|list| !list.is_empty())
        {
            let names = names
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            let _ = writeln!(out, "untouched targets: {names}");
        }
        if let Some(rerun) = doc["stopped"]["rerun"].as_str() {
            let _ = writeln!(out, "run the remaining selection with {rerun}");
        }
        if !self.stopped.is_empty() {
            let _ = writeln!(
                out,
                "targets stopped after starting, case counts unknown: {}",
                self.stopped.join(", ")
            );
        }
        if !self.unsettled.is_empty() {
            let _ = writeln!(out, "no result shown for {}", self.unsettled.join(", "));
            if let Some(rerun) = doc["next"][0].as_str() {
                let _ = writeln!(out, "rerun: {rerun}");
            }
        }
        if self.work.explain_cache || !self.work.quiet {
            for note in doc["cache"].as_array().into_iter().flatten() {
                if let (Some(name), Some(why)) = (note["target"].as_str(), note["why"].as_str()) {
                    let _ = writeln!(out, "  cache {name} — {why}");
                }
            }
        }
        let count = |status| {
            self.packets
                .iter()
                .filter(|p| p.worker.document["targets"][0]["status"] == status)
                .count()
        };
        let c = &doc["cases"];
        let _ = writeln!(
            out,
            "summary: {} target(s) selected: {} passed, {} failed, {} not run, {} no tests; cases: {} selected, {} passed, {} failed, {} not run, {} unjudged, {} skipped",
            self.work.picked.targets.len(),
            count("passed"),
            count("failed"),
            count("not_run"),
            count("no_tests"),
            c["selected"],
            c["passed"],
            c["failed"],
            c["not_run"],
            c["unjudged"],
            c["skipped"],
        );
        let _ = writeln!(
            out,
            "machine: queue machine, width {}; logs: {}",
            doc["width"],
            dir.display()
        );
        out
    }
}

fn empty_counts() -> Value {
    json!({"selected": 0, "passed": 0, "failed": 0, "not_run": 0, "unjudged": 0, "skipped": 0})
}

pub(super) fn counts(packets: &[Packet]) -> Result<Value, Failure> {
    let mut totals = serde_json::Map::new();
    for name in [
        "selected", "passed", "failed", "not_run", "unjudged", "skipped",
    ] {
        let mut total = 0_u64;
        for packet in packets {
            total = packet.worker.document["cases"][name]
                .as_u64()
                .and_then(|count| total.checked_add(count))
                .ok_or_else(|| fault(format!("a worker's {name} case count could not be read")))?;
        }
        totals.insert(name.into(), json!(total));
    }
    Ok(Value::Object(totals))
}

fn with_targets(mut command: String, targets: &[String]) -> String {
    use std::fmt::Write;
    for target in targets {
        let _ = write!(command, " {}", quote(target));
    }
    command
}

/// Drops each diagnostic a worker repeats word for word from an earlier one, from its list and from
/// its printed text, so the run tells it once. Every worker sweeps the same scratch and reads the
/// same home, so a warning about either would otherwise print once for each target. The printed
/// text is rebuilt from the kept entries, and only when it is exactly the entries' text joined;
/// otherwise that worker's diagnostics stay whole, because cutting text could split another one.
pub(super) fn drop_repeated(packets: &mut [Packet]) -> Result<(), Failure> {
    let mut seen = std::collections::HashSet::new();
    for packet in packets {
        let JobPacket {
            document,
            diagnostics: printed,
            ..
        } = &mut packet.worker;
        let list = document["diagnostics"]
            .as_array_mut()
            .ok_or_else(|| fault("a leaf report has no diagnostics list"))?;
        let rendered: Option<Vec<String>> = list
            .iter()
            .map(|entry| entry["rendered"].as_str().map(str::to_owned))
            .collect();
        let Some(rendered) = rendered.filter(|all| all.concat() == *printed) else {
            seen.extend(
                list.iter()
                    .filter_map(|e| e["rendered"].as_str().map(str::to_owned)),
            );
            continue;
        };
        let keep: Vec<bool> = rendered.iter().map(|r| seen.insert(r.clone())).collect();
        if keep.iter().all(|kept| *kept) {
            continue;
        }
        *printed = rendered
            .iter()
            .zip(&keep)
            .filter_map(|(text, kept)| kept.then_some(text.as_str()))
            .collect();
        let mut kept = keep.into_iter();
        list.retain(|_| kept.next().unwrap_or(true));
    }
    Ok(())
}

pub(super) fn collect(packets: &[Packet], key: &str) -> Result<Vec<Value>, Failure> {
    let mut result = Vec::new();
    for packet in packets {
        let array = packet.worker.document[key]
            .as_array()
            .ok_or_else(|| fault(format!("a leaf report has no {key} list")))?;
        result.extend(array.iter().cloned());
    }
    Ok(result)
}

/// A run whose targets passed but that ended with `exit`, after an interrupt or a retirement the
/// queue could not verify: its document says it failed, with the exit code the process returns,
/// and keeps `diag` in every mode, because the document becomes the run's report and log, and a
/// report must never say green when the run was not.
pub(super) fn not_green(
    printed: &mut Printed,
    json: bool,
    exit: u8,
    diag: Option<Diagnostic>,
) -> Result<(), Failure> {
    printed.exit = exit;
    let diags: Vec<Diagnostic> = diag.into_iter().collect();
    if json {
        let mut doc: Value = serde_json::from_str(&printed.stdout).map_err(output_fault)?;
        doc["ok"] = false.into();
        doc["exit_code"] = exit.into();
        append_warnings(&mut doc, &mut printed.stderr, diags)?;
        printed.stdout =
            emit::bounded_run_json(&mut doc, JOB_REPORT_LIMIT).map_err(output_fault)?;
        printed.stderr.clear();
        return Ok(());
    }
    match &mut printed.run_document {
        Some(doc) => {
            doc["ok"] = false.into();
            doc["exit_code"] = exit.into();
            append_warnings(doc, &mut printed.stderr, diags)?;
        }
        None => {
            let text: String = diags.iter().map(fastgate_diag::render::text).collect();
            printed.stderr.push_str(&text);
        }
    }
    Ok(())
}

pub(super) fn append_warnings(
    doc: &mut Value,
    text: &mut String,
    warnings: Vec<Diagnostic>,
) -> Result<(), Failure> {
    let diagnostics = doc["diagnostics"]
        .as_array_mut()
        .ok_or_else(|| fault("the leaf report has no diagnostics"))?;
    for warning in &warnings {
        diagnostics.push(
            serde_json::to_value(fastgate_diag::render::json(warning)).map_err(output_fault)?,
        );
        text.push_str(&fastgate_diag::render::text(warning));
    }
    Ok(())
}

pub(super) fn merge_measurements(doc: &mut Value, packets: &[Packet]) -> Result<(), Failure> {
    let mut width = 0;
    let mut load: Option<f64> = None;
    let mut over = false;
    for packet in packets {
        let leaf = &packet.worker.document;
        width = width.max(
            leaf["width"]
                .as_u64()
                .ok_or_else(|| fault("the leaf has no thread count"))?,
        );
        if let Some(peak) = leaf["machine"]["load_max"].as_f64() {
            load = Some(load.map_or(peak, |previous| previous.max(peak)));
        }
        over |= leaf["machine"]["over_full"]
            .as_bool()
            .ok_or_else(|| fault("the leaf has no machine pressure result"))?;
    }
    doc["width"] = json!(width);
    doc["machine"] = json!({"load_max": load, "over_full": over});
    Ok(())
}

pub(super) fn bound_failures(doc: &mut Value, packets: &[Packet]) -> Result<(), Failure> {
    let failures = doc["failures"]
        .as_array_mut()
        .ok_or_else(|| fault("the result has no failure list"))?;
    let truncated = failures.len() > crate::runview::failures::MAX_FAILURES
        || packets
            .iter()
            .any(|p| p.worker.document["truncated"] == true);
    failures.truncate(crate::runview::failures::MAX_FAILURES);
    doc["truncated"] = json!(truncated);
    let mut details = crate::runview::failure_output::Details::default();
    for packet in packets {
        details.merge(&packet.worker.document);
    }
    if let Some(details) = details.field() {
        doc["failure_output"] = details;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
