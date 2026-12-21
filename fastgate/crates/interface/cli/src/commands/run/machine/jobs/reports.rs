//! Validate the per-leaf documents and assemble one report for the original selection.

use super::{Diagnostic, Failure, Outcome, RunId, Work, fault, output_fault};
use crate::frame::emit::{self, JOB_REPORT_LIMIT, JobPacket, JobTimings, Printed};
use crate::frame::folder;
use crate::frame::usage_error::quote;
use crate::runview::overlap;
use fastgate_analytics::timings::CaseRow;
use fastgate_run::session::StopReason;
use serde_json::{Value, json};
use std::fs::File;
use std::path::Path;
use std::time::Duration;

pub(super) struct Packet {
    pub(super) worker: JobPacket,
    pub(super) exit: u8,
    pub(super) bytes: usize,
    pub(super) timing: Option<(crate::runview::record::Pending, usize)>,
    /// The case rows of a target whose time is not kept, because some of its parts reused a pass.
    pub(super) untimed: Vec<CaseRow>,
}

impl Packet {
    pub(super) fn read(report: File, job: (&RunId, &str), exit: u8) -> Result<Self, Failure> {
        let read = emit::read_job_packet(report).map_err(output_fault)?;
        Self::checked(read, job, exit)
    }

    /// The job report a worker would have written as `encoded`, checked as a worker's is.
    pub(super) fn parse(encoded: &str, job: (&RunId, &str), exit: u8) -> Result<Self, Failure> {
        let parsed = emit::parse_job_packet(encoded.as_bytes()).map_err(output_fault)?;
        Self::checked(parsed, job, exit)
    }

    fn checked(
        (mut worker, packet_bytes): (JobPacket, usize),
        (run, target): (&RunId, &str),
        exit: u8,
    ) -> Result<Self, Failure> {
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
        let mut warnings = Vec::new();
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
            let trace = std::mem::take(&mut worker.trace);
            let bytes = emit::bounded_json_len(&worker, JOB_REPORT_LIMIT).map_err(output_fault)?;
            worker.trace = trace;
            bytes
        } else {
            packet_bytes
        };
        let timing = timing
            .filter(|_| timing_matched)
            .map(|row| (row, packet_bytes.saturating_sub(report_bytes)));
        let doc = &mut worker.document;
        append_warnings(doc, &mut worker.diagnostics, warnings)?;
        Ok(Self {
            worker,
            exit,
            bytes: report_bytes,
            timing,
            untimed: Vec::new(),
        })
    }

    /// The IDs of the cases its runner judged in this run. `None` when its rows do not name all of
    /// those that the report counts, as when they were too many to keep.
    fn judged(&self) -> Option<Vec<&str>> {
        let timed = self.timing.as_ref().map(|(row, _)| row.cases.as_slice());
        let ids: Vec<_> = timed
            .unwrap_or(&self.untimed)
            .iter()
            .filter(|row| row.attempt == 1 && matches!(row.status.as_str(), "passed" | "failed"))
            .map(|row| row.case_id.as_str())
            .collect();
        let target = &self.worker.document["targets"][0];
        let number = |value: &Value| value.as_u64().unwrap_or(0);
        let counted = number(&target["cases"]["passed"]) + number(&target["cases"]["failed"]);
        let parts = target["parts"].as_array().into_iter().flatten();
        let reused = match number(&target["reused"]["passed"]) {
            0 => parts.map(|part| number(&part["reused"]["passed"])).sum(),
            whole => whole,
        };
        let cached = number(&target["cached_by_go"]["cases"]);
        (ids.len() as u64 + reused + cached >= counted).then_some(ids)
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

    pub(super) fn has_target(&self) -> bool {
        self.worker.document["targets"].is_array()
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

    fn with_absence(mut self, target: &str, absence: Absence, wall: Duration) -> Self {
        let row = json!({
            "name": target, "status": "not_run", "tool": null, "wall_ms": wall.as_secs_f64() * 1000.0,
            "peak_bytes": null, "average_bytes": null, "peak_scope": "none", "write_bytes": null,
            "write_source": "unknown", "write_reason": "no verified execution",
            "build_placement": null, "build_placement_reason": null,
            "log": null, "cases": null, "state": absence.state(),
        });
        self.worker.document["targets"] = json!([row]);
        self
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
pub(super) enum Absence {
    NotStarted,
    Expired,
    CancelledBeforeExec,
    CancelledAfterExec,
    Stopped,
    Unjudged,
}

impl Absence {
    pub(super) fn state(self) -> &'static str {
        match self {
            Self::NotStarted => "not_started",
            Self::Expired => "expired_before_exec",
            Self::CancelledBeforeExec => "fail_fast_before_exec",
            Self::CancelledAfterExec => "fail_fast_after_exec",
            Self::Stopped => "stopped",
            Self::Unjudged => "unjudged",
        }
    }
}

/// What the shared steps' worker said, as rows and as text, which the run's report carries beside
/// what its leaves said, because the steps run for no leaf of their own.
#[derive(Clone, Default)]
pub(super) struct Said {
    pub(super) rows: Vec<Value>,
    pub(super) text: String,
}

pub(super) struct Reports<'a> {
    lease: &'a fastgate_queue::Lease,
    work: &'a Work<'a>,
    packets: Vec<Packet>,
    untouched: Vec<String>,
    unsettled: Vec<String>,
    stopped: Vec<String>,
}

impl<'a> Reports<'a> {
    pub(super) fn new(work: &'a Work<'a>, lease: &'a fastgate_queue::Lease) -> Self {
        Self {
            lease,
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

    /// The cases that more than one target judged. Asked before the timings are taken, whose rows
    /// name the cases.
    pub(super) fn overlap(&self) -> overlap::Found {
        let ran = self.packets.iter().filter_map(|packet| {
            Some(overlap::Ran {
                target: packet.worker.document["targets"][0]["name"].as_str()?,
                cases: packet.judged(),
            })
        });
        let loaded = self.work.loaded;
        overlap::count(&loaded.config.runs, &loaded.root, &ran.collect::<Vec<_>>())
    }

    pub(super) fn take_timings(
        &mut self,
    ) -> impl Iterator<Item = crate::runview::record::Pending> + '_ {
        self.packets
            .iter_mut()
            .filter_map(|packet| packet.timing.take().map(|(row, _)| row))
    }

    pub(super) fn refused(&mut self, target: &str, leaf: Packet) {
        self.unsettled.push(target.into());
        self.push(leaf.with_unknown_case_counts().with_absence(
            target,
            Absence::Unjudged,
            Duration::ZERO,
        ));
    }

    /// `wall`: how long a target worked that was stopped at work, else zero.
    pub(super) fn missing(&mut self, target: &str, absence: Absence, wall: Duration) {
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
                    ..JobPacket::default()
                },
                exit: 0,
                bytes: 0,
                timing: None,
                untimed: Vec::new(),
            }
            .with_absence(target, absence, wall),
        );
    }

    pub(super) fn untouched(&mut self, target: &str) {
        self.untouched.push(target.into());
    }

    pub(super) fn finish(
        mut self,
        dir: &Path,
        mut warnings: Vec<Diagnostic>,
        (steps, said): (Vec<Value>, Said),
        stop: Option<(&str, StopReason)>,
        overlap: &overlap::Found,
    ) -> Result<Outcome, Failure> {
        warnings.extend(self.missed_texts());
        self.normalize_filter_misses()?;
        drop_repeated(&mut self.packets)?;
        for packet in &mut self.packets {
            fastgate_base::trace::merge(std::mem::take(&mut packet.worker.trace));
        }
        let floor = match stop {
            Some((_, StopReason::CouldNotRun)) => 3,
            Some(_) => 1,
            None if !self.unsettled.is_empty() || steps.iter().any(|s| s["passed"] != true) => 3,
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
        let (mut targets, mut cases) = (doc["targets"].take(), doc["cases"].take());
        overlap::note(&mut targets, &mut cases, overlap);
        (doc["targets"], doc["cases"]) = (targets, cases);
        doc["ok"] = json!(exit == 0);
        doc["exit_code"] = json!(exit);
        self.merge_stop(&mut doc, stop);
        bound_failures(&mut doc, &self.packets)?;
        let mut diagnostics = String::new();
        append_warnings(&mut doc, &mut diagnostics, warnings)?;
        doc["diagnostics"]
            .as_array_mut()
            .ok_or_else(|| fault("the run report has no diagnostics"))?
            .extend(said.rows);
        diagnostics.push_str(&said.text);
        for packet in &self.packets {
            diagnostics.push_str(&packet.worker.diagnostics);
        }
        Ok(Outcome::supervised(Printed {
            run_document: Some(doc),
            ..Printed::new(exit, String::new(), diagnostics)
        }))
    }

    /// The error of each text of a filter of several that no target took. A target that gave no
    /// evidence, or did not run, learnt nothing of its cases, so it excuses every text.
    fn missed_texts(&self) -> Vec<Diagnostic> {
        let Some(filter) = self.work.filter else {
            return Vec::new();
        };
        let judged = |packet: &&Packet| packet.has_target() && packet.worker.evidence.is_some();
        let leaves: Vec<&Packet> = self.packets.iter().filter(judged).collect();
        let named = |packet: &&Packet, target: &str| {
            packet.worker.document["targets"][0]["name"].as_str() == Some(target)
        };
        let every = (self.work.picked.targets.iter())
            .all(|target| leaves.iter().any(|packet| named(packet, target)));
        if !every {
            return Vec::new();
        }
        let leaves = leaves.into_iter().map(|packet| {
            let unmatched = packet
                .worker
                .evidence
                .as_ref()
                .map(|e| e.unmatched.as_slice());
            (packet.filter_missed(), unmatched.unwrap_or_default())
        });
        let show = fastgate_run::session::run_redactor(&self.work.loaded.config, Some(filter));
        filter.missed_everywhere(leaves, |text| show.apply(text))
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
            "admission": crate::runview::output::admission(self.lease),
            "reserve": crate::runview::output::reserve(&self.work.loaded.reserve.effective),
            "targets": self.packets.iter().flat_map(|packet| {
                packet.worker.document["targets"].as_array().into_iter().flatten().cloned()
            }).collect::<Vec<_>>(),
            "failures": collect(&self.packets, "failures")?,
            "diagnostics": diagnostics(&self.packets)?,
            "cases": counts(&self.packets)?,
            "steps": steps,
            "left_out": self.work.picked.left_out.iter().map(|(target, why)|
                json!({"target": target, "why": why})).collect::<Vec<_>>(),
            "stopped": null,
            "next": [],
        });
        let set_overrides = self.work.loaded.options.set_args();
        if !set_overrides.is_empty() {
            doc["set"] = json!(set_overrides);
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
            doc["next"] = json!([with_targets(
                folder::command(self.work.rerun).into_owned(),
                &pending
            )]);
        } else if doc["next"][0].is_null()
            && let Some(rerun) = doc["failures"][0]["rerun"].as_str()
        {
            doc["next"] = json!([rerun]);
        }
    }

    fn rerun_stopped(&self, targets: &[String]) -> String {
        let mut rerun = format!("{} --no-fail-fast", folder::command(self.work.rerun));
        if let Some(filter) = self.work.filter {
            let redactor =
                fastgate_run::session::run_redactor(&self.work.loaded.config, Some(filter));
            // A text with a secret in it cannot be given again, so the rerun runs every case.
            if filter
                .texts()
                .iter()
                .all(|text| redactor.apply(text) == *text)
            {
                rerun.push_str(&format!(" {}", filter.shown(quote)));
            }
        }
        with_targets(rerun, targets)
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

/// Every leaf's diagnostics, each with the target whose worker reported it. Their words cannot say
/// it: one can name another target, or a package with a target's name.
fn diagnostics(packets: &[Packet]) -> Result<Vec<Value>, Failure> {
    let mut all = Vec::new();
    for packet in packets {
        let mut own = collect(std::slice::from_ref(packet), "diagnostics")?;
        if let [target] = packet.worker.document["targets"]
            .as_array()
            .map_or(&[][..], Vec::as_slice)
        {
            for diagnostic in &mut own {
                diagnostic["target"] = target["name"].clone();
            }
        }
        all.append(&mut own);
    }
    Ok(all)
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
        diagnostics
            .push(serde_json::to_value(crate::frame::render::json(warning)).map_err(output_fault)?);
        text.push_str(&crate::frame::render::text(warning));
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
