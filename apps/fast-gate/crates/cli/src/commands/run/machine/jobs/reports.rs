//! Validate the per-leaf documents and assemble one report for the original selection.

use super::{
    Ctx, Delivery, Diagnostic, Failure, LeafOutcome, Outcome, RunId, Work, fault, output_fault,
};
use crate::frame::emit::{self, JOB_REPORT_LIMIT, JobPacket, Printed};
use crate::frame::usage_error::quote;
use fast_gate_queue::jobs::lifecycle::Verdict;
use fast_gate_queue::launch::TempUsage;
use serde_json::{Value, json};
use std::fs::File;
use std::io::{Read, Seek};
use std::path::Path;

pub(super) struct Packet {
    pub(super) worker: JobPacket,
    pub(super) exit: u8,
    pub(super) bytes: usize,
    pub(super) temp: Option<TempUsage>,
}

impl Packet {
    pub(super) fn read(
        mut report: File,
        run: &RunId,
        target: &str,
        exit: u8,
        warnings: Vec<Diagnostic>,
        temp: Option<TempUsage>,
    ) -> Result<Self, Failure> {
        report.rewind().map_err(output_fault)?;
        let mut bytes = Vec::new();
        report
            .take((JOB_REPORT_LIMIT + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(output_fault)?;
        if bytes.len() > JOB_REPORT_LIMIT {
            return Err(fault("the leaf report exceeded its memory limit"));
        }
        let mut worker: JobPacket = serde_json::from_slice(&bytes).map_err(output_fault)?;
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
        let expected = doc["run_id"] == run.as_str()
            && doc["targets"]
                .as_array()
                .is_some_and(|rows| rows.len() == 1 && rows[0]["name"] == target);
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
            bytes: bytes.len(),
            temp,
        })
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
        let code = &fast_gate_diag::codes::run::FILTER_MATCHES_NOTHING;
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

    pub(super) fn render(mut self, json: bool) -> Result<Outcome, Failure> {
        if json {
            return Ok(Outcome::supervised(Printed {
                stdout: emit::bounded_json(&self.worker.document, JOB_REPORT_LIMIT)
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
            stdout: self.worker.text,
            stderr: self.worker.diagnostics,
            exit: self.exit,
        }))
    }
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

/// Collect verified leaves until the selection ends or only a partial report can be shown.
pub(super) fn assemble(
    ctx: &Ctx<'_>,
    work: &Work<'_>,
    dir: &Path,
    warnings: Vec<Diagnostic>,
    interrupted: impl Fn() -> bool,
    mut next_leaf: impl FnMut(&str) -> Result<LeafOutcome, Failure>,
) -> Result<Delivery, Failure> {
    let mut reports = Reports::new(work);
    let targets = &work.picked.targets;
    for (index, target) in targets.iter().enumerate() {
        let stopped = match next_leaf(target) {
            Ok(LeafOutcome::Report(leaf)) => match reports.push(leaf, &targets[index + 1..]) {
                Ok(true) => break,
                Ok(false) => continue,
                Err(failure) => Err(failure),
            },
            Ok(LeafOutcome::Abort(outcome)) => Ok(outcome),
            Err(failure) => Err(failure),
        };
        let printed = if interrupted() {
            emit::failed(
                ctx.json,
                "run",
                &stopped.err().map(|failure| failure.0).unwrap_or_default(),
                130,
            )
        } else {
            emit::result(ctx.json, "run", stopped)
        };
        return reports
            .finish(ctx, dir, warnings, Some(printed))
            .map(Delivery::Incomplete);
    }
    reports
        .finish(ctx, dir, warnings, None)
        .map(Delivery::Complete)
}

struct Reports<'a> {
    work: &'a Work<'a>,
    packets: Vec<Packet>,
    bytes: usize,
}

impl<'a> Reports<'a> {
    fn new(work: &'a Work<'a>) -> Self {
        Self {
            work,
            packets: Vec::new(),
            bytes: 0,
        }
    }

    fn push(&mut self, mut leaf: Packet, remaining: &[String]) -> Result<bool, Failure> {
        self.bytes = self
            .bytes
            .checked_add(leaf.bytes)
            .filter(|total| *total <= JOB_REPORT_LIMIT)
            .ok_or_else(|| fault("the selected jobs exceeded the combined report memory limit"))?;
        let stopped = !leaf.worker.document["stopped"].is_null();
        if stopped {
            let doc = &mut leaf.worker.document;
            doc["stopped"]["untouched_targets"] = json!(remaining);
            if !remaining.is_empty() {
                let base = doc["stopped"]["rerun"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("{} --no-fail-fast", self.work.rerun));
                let rerun = with_targets(base, remaining);
                doc["stopped"]["rerun"] = json!(rerun);
                doc["next"] = json!([rerun]);
            }
        }
        self.packets.push(leaf);
        Ok(stopped)
    }

    fn finish(
        mut self,
        ctx: &Ctx<'_>,
        dir: &Path,
        warnings: Vec<Diagnostic>,
        stopped: Option<Printed>,
    ) -> Result<Outcome, Failure> {
        if self.work.filter.is_some() && self.packets.iter().any(|packet| !packet.filter_missed()) {
            for packet in self
                .packets
                .iter_mut()
                .filter(|packet| packet.filter_missed())
            {
                packet.spare_filter_miss()?;
            }
        }
        let Some(first) = self.packets.first() else {
            return stopped
                .map(Outcome::supervised)
                .ok_or_else(|| fault("the invocation has no worker receipts"));
        };
        let exit = self
            .packets
            .iter()
            .map(|p| p.exit)
            .chain(stopped.iter().map(|output| output.exit))
            .max()
            .unwrap_or(3);
        let mut doc = first.worker.document.clone();
        doc["run_id"] = json!(self.work.run_id);
        doc["run_dir"] = json!(dir);
        doc["ok"] = json!(exit == 0);
        doc["exit_code"] = json!(exit);
        doc["targets"] = json!(collect(&self.packets, "targets")?);
        doc["failures"] = json!(collect(&self.packets, "failures")?);
        doc["diagnostics"] = json!(collect(&self.packets, "diagnostics")?);
        doc["cases"] = counts(&self.packets)?;
        merge_measurements(&mut doc, &self.packets)?;
        if let Some(last) = self.packets.last() {
            doc["stopped"] = last.worker.document["stopped"].clone();
            if last.exit != 0 {
                doc["next"] = last.worker.document["next"].clone();
            }
        }
        let omitted = doc["stopped"]["untouched_targets"]
            .as_array()
            .map_or(0, Vec::len);
        if stopped.is_none() && self.packets.len() + omitted != self.work.picked.targets.len() {
            return Err(fault(
                "the worker receipts do not cover the exact selection",
            ));
        }
        bound_failures(&mut doc, &self.packets)?;
        let mut diagnostics = String::new();
        append_warnings(&mut doc, &mut diagnostics, warnings)?;
        let unsettled = self.attach_stop(ctx, &mut doc, &mut diagnostics, stopped)?;
        let printed = if ctx.json {
            Printed {
                exit,
                stderr: String::new(),
                stdout: emit::bounded_json(&doc, JOB_REPORT_LIMIT).map_err(output_fault)?,
            }
        } else {
            for packet in &self.packets {
                diagnostics.push_str(&packet.worker.diagnostics);
            }
            Printed {
                exit,
                stderr: diagnostics,
                stdout: self.text(&doc, dir, omitted, unsettled),
            }
        };
        Ok(Outcome::supervised(printed))
    }

    fn attach_stop(
        &self,
        ctx: &Ctx<'_>,
        doc: &mut Value,
        diagnostics: &mut String,
        stopped: Option<Printed>,
    ) -> Result<&[String], Failure> {
        let Some(stopped) = stopped else {
            return Ok(&[]);
        };
        let unsettled = &self.work.picked.targets[self.packets.len()..];
        doc["next"] = json!([with_targets(self.work.rerun.to_owned(), unsettled)]);
        if ctx.json {
            let report: Value = serde_json::from_str(&stopped.stdout).map_err(output_fault)?;
            let earlier = doc["diagnostics"]
                .as_array_mut()
                .ok_or_else(|| fault("the invocation has no diagnostics list"))?;
            let added = report["diagnostics"]
                .as_array()
                .ok_or_else(|| fault("the stopped job has no diagnostics list"))?;
            earlier.extend(added.iter().cloned());
            if let Some(usage) = report.get("tmpfs") {
                doc["tmpfs"] = usage.clone();
            }
        } else {
            diagnostics.push_str(&stopped.stderr);
        }
        Ok(unsettled)
    }

    fn text(&self, doc: &Value, dir: &Path, omitted: usize, unsettled: &[String]) -> String {
        use std::fmt::Write;
        let mut out = format!("fast-gate run: {}\n", self.work.picked.header);
        for packet in &self.packets {
            for line in packet.worker.text.lines() {
                if ![
                    "fast-gate run:",
                    "summary:",
                    "left out:",
                    "machine:",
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
        if !unsettled.is_empty() {
            let _ = writeln!(out, "no result shown for {}", unsettled.join(", "));
            if let Some(rerun) = doc["next"][0].as_str() {
                let _ = writeln!(out, "rerun: {rerun}");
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
            count("not_run") + omitted,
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
            serde_json::to_value(fast_gate_diag::render::json(warning)).map_err(output_fault)?,
        );
        text.push_str(&fast_gate_diag::render::text(warning));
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
    Ok(())
}

#[cfg(test)]
mod tests;
