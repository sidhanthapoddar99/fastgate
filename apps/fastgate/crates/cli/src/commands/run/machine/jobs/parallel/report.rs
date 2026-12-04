//! Assemble a compound target from the verified outcome of each selected part.

use super::super::{Delivery, Driver, Failure, fault, reports};
use super::{Batch, Publication, Settled};
use crate::frame::emit::{self, JOB_REPORT_LIMIT, JobPacket};
use crate::runview::record;
use fastgate_config::JobId;
use fastgate_diag::{Diagnostic, Severity, codes::run as code};
use fastgate_run::folder::Folder;
use fastgate_run::session::StopReason;
use fastgate_timings::{CaseRow, Completion, TargetRow};
use reports::Absence;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::time::Duration;

pub(super) fn render_selection(
    driver: &Driver<'_, '_, '_>,
    dir: &Folder,
    mut batch: Batch,
    mut warnings: Vec<Diagnostic>,
    producers: &BTreeMap<JobId, String>,
) -> Result<Delivery, Failure> {
    let stop = batch
        .graph
        .stopped()
        .map(|(id, reason)| (id.clone(), reason));
    for id in producers.keys() {
        if let Some(Settled::Unjudged(failure)) = batch.results.remove(id) {
            warnings.extend(failure.0);
        }
    }
    let steps = std::mem::take(&mut batch.steps);
    let publication = match &mut batch.publication {
        Publication::Complete => None,
        Publication::Incomplete { id, failure, .. } => {
            let (target, part) = label(id, producers)?;
            for diagnostic in &mut failure.0 {
                if stop
                    .as_ref()
                    .is_some_and(|(_, reason)| *reason == StopReason::CaseFailure)
                    || driver.interrupt.requested()
                {
                    diagnostic.severity = Severity::Warning;
                }
            }
            warnings.append(&mut failure.0);
            Some(json!({"status": "incomplete", "target": target, "part": part}))
        }
    };
    let mut reports = reports::Reports::new(driver.work);
    for target in &driver.work.picked.targets {
        if let Some(parts) = driver.parts(target) {
            let packet = render(driver, target, parts, dir, &mut batch)?;
            if packet.worker.document["targets"][0]["state"]
                .as_str()
                .is_some_and(|state| {
                    matches!(
                        state,
                        "blocked" | "not_started" | "fail_fast_before_exec" | "expired_before_exec"
                    )
                })
            {
                reports.untouched(target);
            }
            reports.push(packet);
        } else {
            add_leaf(
                &mut reports,
                target,
                &mut batch,
                stop.as_ref(),
                &mut warnings,
            )?;
        }
    }
    let stop = stop.as_ref().map(|(id, reason)| {
        let target: &str = match id {
            JobId::Target(name) | JobId::Part { parent: name, .. } => name,
            _ => &producers[id],
        };
        (target, *reason)
    });
    if !batch.results.is_empty() {
        return Err(fault("the receipts do not cover the exact selection"));
    }
    driver.keep_timings(reports.take_timings());
    warnings.extend(crate::runview::cache::retain(dir, &reports.cache_notes()));
    reports
        .finish(driver.ctx, dir.path(), warnings, steps, stop, publication)
        .map(Delivery::Complete)
}

fn label<'a>(
    id: &'a JobId,
    producers: &'a BTreeMap<JobId, String>,
) -> Result<(&'a str, Option<&'a str>), Failure> {
    match id {
        JobId::Target(name) => Ok((name, None)),
        JobId::Part { parent, name } => Ok((parent, Some(name))),
        JobId::Prepare(_) => producers
            .get(id)
            .map(|target| (target.as_str(), None))
            .ok_or_else(|| fault("the prepare has no owning target")),
        JobId::Step(_) => Err(fault("the report has an ungrouped prepare")),
    }
}

fn add_leaf(
    reports: &mut reports::Reports<'_>,
    target: &str,
    batch: &mut Batch,
    stop: Option<&(JobId, StopReason)>,
    warnings: &mut Vec<Diagnostic>,
) -> Result<(), Failure> {
    let id = JobId::Target(target.into());
    let fail_fast =
        stop.is_some_and(|(trigger, reason)| *trigger != id && *reason == StopReason::CaseFailure);
    match batch.take(&id)? {
        Some(Settled::Judged(packet)) if packet.has_target() => reports.push(*packet),
        Some(Settled::Judged(packet)) => reports.refused(target, *packet),
        Some(result) => {
            if let Settled::Unjudged(failure) = result {
                warnings.extend(failure.0);
                reports.missing(target, Absence::Unjudged);
            } else {
                let absence = missing(&result, fail_fast)?;
                reports.missing(target, absence);
                if matches!(absence, Absence::Expired | Absence::Stopped)
                    || (absence == Absence::NotStarted
                        && stop.is_none_or(|(trigger, _)| *trigger == id))
                {
                    warnings.push(Diagnostic::error(
                        &code::CANNOT_START,
                        missing_note(target, &result, absence),
                    ));
                }
            }
        }
        None => return Err(fault(format!("there is no worker result for `{target}`"))),
    }
    Ok(())
}

fn missing(result: &Settled, fail_fast: bool) -> Result<Absence<'_>, Failure> {
    Ok(match result {
        Settled::Blocked(need) => Absence::Blocked(match need {
            JobId::Prepare(_) => "prepare",
            JobId::Step(name) | JobId::Target(name) | JobId::Part { name, .. } => name,
        }),
        Settled::Expired(_) => Absence::Expired,
        Settled::NotRun(_) if fail_fast => Absence::CancelledBeforeExec,
        Settled::NotRun(_) => Absence::NotStarted,
        Settled::Stopped(_) if fail_fast => Absence::CancelledAfterExec,
        Settled::Stopped(_) => Absence::Stopped,
        _ => return Err(fault("an unavailable leaf supplied an incompatible result")),
    })
}

fn missing_note(name: &str, result: &Settled, absence: Absence<'_>) -> String {
    let why = match result {
        Settled::NotRun(why) | Settled::Stopped(why) | Settled::Expired(why) => why.as_str(),
        _ => absence.description(),
    };
    format!("`{name}`: {why}")
}

fn render(
    driver: &Driver<'_, '_, '_>,
    target: &str,
    names: &[String],
    dir: &Folder,
    batch: &mut Batch,
) -> Result<reports::Packet, Failure> {
    let wall = own_wall(batch, target, names);
    let mut warnings = Vec::new();
    let mut merged = Merge::default();
    let stop = batch
        .graph
        .stopped()
        .map(|(id, reason)| (id.clone(), reason));
    let cause = stop.as_ref().map(|(_, reason)| *reason);
    let trigger = stop.as_ref().map(|(id, _)| id);
    for name in names {
        let id = JobId::Part {
            parent: target.into(),
            name: name.clone(),
        };
        let stopped_peer = trigger.is_some_and(|trigger| trigger != &id);
        merged.add(name, batch.take(&id)?, stopped_peer, cause, &mut warnings)?;
    }
    reports::drop_repeated(&mut merged.packets)?;
    let filter_missed = merged.packets.is_empty()
        && !merged.incomplete
        && merged.untouched.is_empty()
        && merged.exit == 0;
    if filter_missed {
        merged.exit = 2;
        warnings.push(Diagnostic::error(
            &code::FILTER_MATCHES_NOTHING,
            format!("target `{target}`: no part matches the requested case"),
        ));
    }
    let log_name = format!("{target}.log");
    dir.replace(&log_name, merged.lines.as_bytes())
        .map_err(fault)?;
    let log = dir.path().join(log_name);
    let counts = reports::counts(&merged.packets)?;
    let stopped = merged.stopped(driver, target, trigger);
    let status = match merged.exit {
        0 if merged.incomplete || !merged.untouched.is_empty() => "not_run",
        0 => "passed",
        1 => "failed",
        2 => "no_tests",
        _ => "not_run",
    };
    let mut document = json!({
        "schema_version": emit::SCHEMA_VERSION, "command": "run",
        "ok": merged.exit == 0, "exit_code": merged.exit,
        "root": driver.work.loaded.root,
        "run_id": driver.work.run_id,
        "run_dir": dir.path(), "base": driver.work.picked.base,
        "no_work": null, "stopped": stopped,
        "queue": "machine", "width": 0, "machine": {"load_max": null, "over_full": false},
        "targets": [{
            "name": target, "status": status, "tool": null, "cases": counts,
            "wall_ms": wall.as_secs_f64() * 1000.0, "log": log,
            "peak_bytes": null, "peak_scope": "none",
            "write_bytes": null, "write_source": "unknown",
            "write_reason": "parallel parts have separate write counters",
            "build_placement": merged.placement().0,
            "build_placement_reason": merged.placement().1,
            "parts": merged.rows,
        }],
        "cases": counts, "failures": reports::collect(&merged.packets, "failures")?,
        "diagnostics": reports::collect(&merged.packets, "diagnostics")?,
        "steps": [],
        "left_out": driver.work.picked.left_out.iter().map(|(target, why)|
            json!({"target": target, "why": why})).collect::<Vec<_>>(),
        "next": [],
    });
    let seeds = merged
        .packets
        .iter()
        .filter_map(|packet| packet.worker.document["targets"][0]["build_seed"].as_array())
        .flatten()
        .cloned()
        .collect::<Vec<_>>();
    if !seeds.is_empty() {
        document["targets"][0]["build_seed"] = json!(seeds);
    }
    if merged.packets.iter().all(|packet| !packet.has_target()) && !filter_missed {
        document["targets"][0]["cases"] = Value::Null;
        let mut absent = merged.rows.iter().filter(|row| row["state"].is_string());
        if let Some(first) = absent.next()
            && absent.all(|row| {
                row["state"] == first["state"] && row["blocked_by"] == first["blocked_by"]
            })
        {
            document["targets"][0]["state"] = first["state"].clone();
            if first["blocked_by"].is_string() {
                document["targets"][0]["blocked_by"] = first["blocked_by"].clone();
            }
        }
    }
    measured(&mut document["targets"][0], &merged, wall);
    reports::merge_measurements(&mut document, &merged.packets)?;
    reports::bound_failures(&mut document, &merged.packets)?;
    let target_row = TargetRow {
        target: target.into(),
        status: status.into(),
        completion: if merged.untouched.is_empty()
            && !merged.incomplete
            && !merged.has_cached_parts()
            && (stopped.is_null() || stopped["not_run"].as_array().is_some_and(Vec::is_empty))
        {
            Completion::Complete
        } else {
            Completion::Stopped
        },
        wall,
        tool: None,
        peak_bytes: None,
        peak_scope: Some("none".into()),
        log: Some(log.display().to_string()),
    };
    let aggregate_id = fastgate_queue::RunId::generate();
    let history_id = if driver.work.picked.targets.len() == 1 {
        driver.work.run_id
    } else {
        aggregate_id.as_str()
    };
    let timing = record::Timing {
        commit: driver.work.commit.map(str::to_owned),
        started: driver.work.started,
        width: document["width"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0),
        load_max: document["machine"]["load_max"].as_f64(),
        over_full: document["machine"]["over_full"] == true,
        filter: driver.work.filter.map(|filter| {
            fastgate_run::session::run_redactor(&driver.work.loaded.config, Some(filter))
                .apply(filter.text())
        }),
    };
    if !wall.is_zero() {
        driver.keep_timings([record::Pending {
            id: history_id.to_owned(),
            timing,
            targets: vec![target_row],
            cases: std::mem::take(&mut merged.cases),
            memory: None,
        }]);
    }
    if let Some(rerun) = document["stopped"]["rerun"].as_str().map(str::to_owned) {
        document["next"] = json!([rerun]);
    } else if let Some(rerun) = document["failures"][0]["rerun"].as_str().map(str::to_owned) {
        document["next"] = json!([rerun]);
    }
    if driver.work.result_reuse
        && let Some(note) = merged.cache_note(target)
    {
        document["cache"] = json!([note]);
    }
    let text = merged.text(driver, status, target, &document);
    let mut diagnostics = merged
        .packets
        .iter()
        .map(|p| p.worker.diagnostics.as_str())
        .collect::<String>();
    reports::append_warnings(&mut document, &mut diagnostics, warnings)?;
    Ok(reports::Packet {
        worker: JobPacket {
            document,
            text,
            diagnostics,
            evidence: Some(crate::frame::worker::JobEvidence {
                cache: None,
                artifacts: Vec::new(),
                applied_subset: None,
                subset_cases: Vec::new(),
                file_failures: Vec::new(),
                reason: cause,
                filter_missed,
                cases: Vec::new(),
            }),
            tree: None,
            rust_cases: None,
            timings: Default::default(),
        },
        exit: merged.exit,
        bytes: merged.bytes,
        temp: None,
        timing: None,
    })
}

/// A split target's CPU time and effective width. Its parts run in separate cgroups at once, so
/// no counter says when none of them ran: its waiting time and share stay unknown, while their
/// CPU times add up.
fn measured(target: &mut Value, merged: &Merge, wall: Duration) {
    crate::runview::output::busy_fields(target, merged.cpu(), None, wall.as_secs_f64() * 1000.0);
}

/// A split target's own wall time: from its first part's grant to its last part's end, or to now
/// for a part with no end yet, not the whole batch's, because the batch may run other targets
/// before or after it. Zero when no part started.
fn own_wall(batch: &Batch, target: &str, names: &[String]) -> Duration {
    let now = std::time::Instant::now();
    names
        .iter()
        .filter_map(|name| {
            batch.spans.get(&JobId::Part {
                parent: target.into(),
                name: name.clone(),
            })
        })
        .map(|&(start, end)| (start, end.unwrap_or(now)))
        .reduce(|(a, b), (c, d)| (a.min(c), b.max(d)))
        .map_or(Duration::ZERO, |(first, last)| {
            last.saturating_duration_since(first)
        })
}

#[derive(Default)]
struct Merge {
    rows: Vec<Value>,
    packets: Vec<reports::Packet>,
    cases: Vec<CaseRow>,
    untouched: Vec<String>,
    lines: String,
    exit: u8,
    bytes: usize,
    incomplete: bool,
    /// The CPU time of the parts that ran, and whether one of them had no measurement.
    cpu_ms: u64,
    measured: bool,
    unmeasured: bool,
}

impl Merge {
    fn has_cached_parts(&self) -> bool {
        self.packets
            .iter()
            .any(|packet| packet.worker.document["cache"][0]["decision"] == "hit")
    }

    fn add(
        &mut self,
        name: &str,
        result: Option<Settled>,
        sibling: bool,
        cause: Option<StopReason>,
        warnings: &mut Vec<Diagnostic>,
    ) -> Result<(), Failure> {
        let reason = cause.unwrap_or(StopReason::CouldNotRun);
        let row = match result {
            Some(Settled::Judged(packet)) if packet.has_target() => self.judged(*packet)?,
            Some(Settled::Judged(packet)) => {
                self.exit = self.exit.max(packet.exit);
                self.incomplete = true;
                self.packets.push(packet.with_unknown_case_counts());
                json!({"name": name, "status": "unjudged", "state": "unjudged", "reason": "could_not_run", "cases": null})
            }

            Some(Settled::Unjudged(fault)) => {
                self.exit = 3;
                self.incomplete = true;
                warnings.extend(fault.0);
                json!({"name": name, "status": "unjudged", "state": "unjudged", "reason": "could_not_run", "cases": null})
            }
            None => json!({"name": name, "status": "filtered", "cases": null}),
            Some(result) => {
                let fail_fast = sibling && cause == Some(StopReason::CaseFailure);
                let absence = missing(&result, fail_fast)?;
                let status = match absence {
                    Absence::Stopped | Absence::CancelledAfterExec => {
                        self.incomplete = true;
                        "stopped"
                    }
                    _ => {
                        self.untouched.push(name.into());
                        "not_run"
                    }
                };
                if absence == Absence::Expired || !sibling {
                    self.exit = 3;
                    warnings.push(Diagnostic::error(
                        &code::CANNOT_START,
                        missing_note(name, &result, absence),
                    ));
                }
                let mut row =
                    json!({"name": name, "status": status, "reason": reason, "cases": null});
                absence.apply(&mut row);
                row
            }
        };
        let _ = writeln!(
            self.lines,
            "  {:<10} {name}",
            row["status"].as_str().unwrap_or("unjudged")
        );
        if let Some(state) = row["state"].as_str() {
            let _ = write!(self.lines, "             {state}");
            if let Some(blocked) = row["blocked_by"].as_str() {
                let _ = write!(self.lines, " by {blocked}");
            }
            self.lines.push('\n');
        }
        self.rows.push(row);
        Ok(())
    }

    fn judged(&mut self, mut packet: reports::Packet) -> Result<Value, Failure> {
        self.measure(&packet);
        let missed = packet.filter_missed();
        let evidence = packet
            .worker
            .evidence
            .take()
            .ok_or_else(|| fault("the part supplied no case evidence"))?;
        let mut row = packet.worker.document["targets"][0]["parts"][0].clone();
        if missed {
            return Ok(row);
        }
        if packet.exit == 3 && evidence.filter_missed {
            row["status"] = json!("unjudged");
            row["reason"] = json!("could_not_run");
        }
        if let Some(usage) = packet.unmeasured_temp() {
            row["tmpfs"] = json!(usage);
            let name = row["name"].as_str().unwrap_or_default();
            let _ = writeln!(self.lines, "    part {name}: {}", usage.summary());
        }
        self.exit = self.exit.max(packet.exit);
        self.bytes = self
            .bytes
            .checked_add(packet.bytes)
            .filter(|n| *n <= JOB_REPORT_LIMIT)
            .ok_or_else(|| fault("the parts exceeded the combined report memory limit"))?;
        self.cases.extend(evidence.cases);
        self.packets.push(packet);
        Ok(row)
    }

    /// Adds a part's CPU time, which a part that matched no case also spent.
    fn cache_note(&self, target: &str) -> Option<Value> {
        let decisions: Vec<_> = self
            .packets
            .iter()
            .filter_map(|packet| {
                let note = &packet.worker.document["cache"][0];
                let part = packet.worker.document["targets"][0]["parts"][0]["name"].as_str()?;
                Some((part, note["decision"].as_str()?, note["why"].as_str()?))
            })
            .collect();
        if decisions.is_empty() {
            return None;
        }
        let decision = if self.rows.len() == decisions.len()
            && decisions.iter().all(|(_, decision, _)| *decision == "hit")
        {
            "hit"
        } else if decisions
            .iter()
            .any(|(_, decision, _)| *decision == "unkeyable")
        {
            "unkeyable"
        } else {
            "miss"
        };
        let why = decisions
            .iter()
            .map(|(part, _, why)| format!("{part}: {why}"))
            .collect::<Vec<_>>()
            .join("; ");
        Some(json!({"target": target, "decision": decision, "why": why}))
    }

    fn measure(&mut self, packet: &reports::Packet) {
        match packet.worker.document["targets"][0]["cpu_ms"].as_u64() {
            Some(ms) => {
                self.cpu_ms = self.cpu_ms.saturating_add(ms);
                self.measured = true;
            }
            None => self.unmeasured = true,
        }
    }

    /// The parts' CPU time summed; `None` when a part that ran was not measured or did not
    /// report, because the sum would leave its CPU out.
    fn cpu(&self) -> Option<u64> {
        (self.measured && !self.unmeasured && !self.incomplete).then_some(self.cpu_ms)
    }

    fn placement(&self) -> (Value, Value) {
        let Some(first) = self
            .packets
            .first()
            .map(|p| &p.worker.document["targets"][0])
        else {
            return (json!("disk"), json!("no workload started"));
        };
        let name = &first["build_placement"];
        if self
            .packets
            .iter()
            .all(|p| p.worker.document["targets"][0]["build_placement"] == *name)
        {
            (name.clone(), first["build_placement_reason"].clone())
        } else {
            (json!("mixed"), json!(null))
        }
    }

    fn stopped(&self, driver: &Driver<'_, '_, '_>, target: &str, trigger: Option<&JobId>) -> Value {
        let name = match trigger {
            Some(JobId::Part { parent, name }) if parent == target => name.as_str(),
            _ => return Value::Null,
        };
        let mut stop = self
            .packets
            .iter()
            .find(|p| p.worker.document["targets"][0]["parts"][0]["name"] == name)
            .map(|p| p.worker.document["stopped"].clone())
            .unwrap_or_default();
        let rerun = format!("{} --no-fail-fast {target}", driver.work.rerun);
        if stop.is_null() {
            stop = json!({"target": target, "first_case": null, "not_run": null,
                "neighbourhood": [], "untouched_targets": [], "rerun": rerun});
        }
        if !self.untouched.is_empty() {
            stop["untouched_parts"] = json!(self.untouched);
        }
        stop
    }

    fn text(&self, driver: &Driver<'_, '_, '_>, status: &str, target: &str, doc: &Value) -> String {
        let mut text = format!("fastgate run: {}\n", driver.work.picked.header);
        if let Some(why) = doc["cache"][0]["why"].as_str() {
            let _ = writeln!(text, "  cache {target} — {why}");
        }
        if !driver.work.quiet {
            let _ = writeln!(text, "  {status:<8} {target}");
            text.push_str(&self.lines);
        }
        if driver.work.explain_cache
            && let Some(seeds) = doc["targets"][0]["build_seed"].as_array()
        {
            for seed in seeds.iter().filter_map(Value::as_str) {
                let _ = writeln!(text, "  build seed {target} — {seed}");
            }
        }
        if !self.untouched.is_empty() {
            let _ = writeln!(text, "untouched parts: {}", self.untouched.join(", "));
        }
        let c = &doc["cases"];
        let _ = writeln!(
            text,
            "summary: target {target} {status}; cases: {} selected, {} passed, {} failed, {} not run, {} unjudged, {} skipped",
            c["selected"], c["passed"], c["failed"], c["not_run"], c["unjudged"], c["skipped"]
        );
        let _ = writeln!(
            text,
            "machine: queue machine, width {}; logs: {}",
            doc["width"], doc["run_dir"]
        );
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(exit: u8, missed: bool, passed: u64) -> reports::Packet {
        reports::Packet {
            exit,
            bytes: 1,
            temp: None,
            timing: None,
            worker: JobPacket {
                text: String::new(),
                diagnostics: String::new(),
                document: json!({
                    "targets": [{"parts": [{"status": if missed { "filtered" } else { "passed" }}]}],
                    "cases": {
                        "selected": passed, "passed": passed, "failed": 0,
                        "not_run": 0, "unjudged": 0, "skipped": 0,
                    },
                    "diagnostics": if exit == 3 {
                        json!([{"cause": "the part's scope did not prove retirement"}])
                    } else { json!([]) },
                }),
                evidence: Some(crate::frame::worker::JobEvidence {
                    cache: None,
                    artifacts: Vec::new(),
                    applied_subset: None,
                    subset_cases: Vec::new(),
                    file_failures: Vec::new(),
                    reason: None,
                    filter_missed: missed,
                    cases: Vec::new(),
                }),
                tree: None,
                rust_cases: None,
                timings: Default::default(),
            },
        }
    }

    fn report_batch() -> Batch {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("fastgate.toml");
        std::fs::write(
            &file,
            "[target.t]\nrunner = 'command'\ncommand = ['true']\n",
        )
        .unwrap();
        let config = fastgate_config::load(&fastgate_config::load::LoadOptions::files_only(
            fastgate_config::load::Find::File(file),
        ))
        .unwrap()
        .config;
        Batch {
            graph: super::super::Graph::select(&config.graph, &["t".into()], None, true).unwrap(),
            gate_threads: None,
            frozen: Default::default(),
            stages: BTreeMap::new(),
            steps: Vec::new(),
            registrations: Default::default(),
            waiting: Default::default(),
            results: Default::default(),
            rebuild_causes: Default::default(),
            cache: Default::default(),
            report_bytes: 0,
            timing_bytes: 0,
            publication: Publication::Complete,
            spans: BTreeMap::new(),
        }
    }

    #[test]
    fn a_new_receipt_cannot_displace_settled_results_at_the_report_budget() {
        let mut batch = report_batch();
        let mut first = part(0, false, 1);
        first.bytes = JOB_REPORT_LIMIT;
        let first = batch.retain_report(Settled::Judged(Box::new(first)));
        assert!(matches!(first, Settled::Judged(_)));
        assert!(matches!(
            batch.retain_report(Settled::Judged(Box::new(part(0, false, 1)))),
            Settled::Unjudged(_)
        ));
        assert_eq!(batch.report_bytes, JOB_REPORT_LIMIT);
    }

    #[test]
    fn failure_output_can_make_room_for_a_judged_receipt() {
        let mut batch = report_batch();
        let id = JobId::Target("t".into());
        let mut first = part(1, false, 0);
        first.bytes = JOB_REPORT_LIMIT;
        first.worker.document["failure_output"] = json!({
            "cases": [{"target": "t", "case": "case", "text": "retained details"}],
            "bytes_dropped": 0
        });
        let settled = batch.retain_report(Settled::Judged(Box::new(first)));
        batch.results.insert(id.clone(), settled);
        assert!(matches!(
            batch.retain_report(Settled::Judged(Box::new(part(0, false, 1)))),
            Settled::Judged(_)
        ));
        let Settled::Judged(first) = &batch.results[&id] else {
            panic!("settled report was displaced")
        };
        assert_eq!(first.worker.document["failure_output"]["bytes_dropped"], 16);
    }

    #[test]
    fn four_parts_at_once_add_their_cpu_and_leave_the_waiting_unknown() {
        // Four parts run together for 10 s, each busy 7.5 s and idle 2.5 s.
        let measured_part = || {
            let mut packet = part(0, false, 1);
            let target = &mut packet.worker.document["targets"][0];
            target["cpu_ms"] = json!(7_500);
            target["waiting_ms"] = json!(2_500);
            packet
        };
        let mut merged = Merge::default();
        for _ in 0..4 {
            merged.judged(measured_part()).unwrap();
        }
        let mut target = json!({});
        measured(&mut target, &merged, Duration::from_secs(10));
        assert_eq!(target["cpu_ms"], 30_000);
        assert_eq!(target["effective_width"], 3.0);
        assert!(target["waiting_ms"].is_null(), "{target}");
        assert!(target["waiting_share"].is_null(), "not 100%: {target}");

        // A fifth part stopped after it started: its CPU is missing from the sum.
        merged.incomplete = true;
        measured(&mut target, &merged, Duration::from_secs(10));
        assert!(target["cpu_ms"].is_null() && target["effective_width"].is_null());
        // One part that ran unmeasured leaves the sum unknown too.
        let mut merged = Merge::default();
        merged.judged(measured_part()).unwrap();
        merged.judged(part(0, false, 1)).unwrap();
        assert_eq!(merged.cpu(), None);
    }

    #[test]
    fn a_scope_fault_after_a_filter_miss_dominates_a_passing_sibling() {
        let mut merged = Merge::default();
        merged.judged(part(0, false, 1)).unwrap();
        let missed = Settled::Judged(Box::new(part(3, true, 0)));
        assert_eq!(
            missed.completion(),
            fastgate_run::session::graph::Completion::Unjudged
        );
        let Settled::Judged(packet) = missed else {
            unreachable!()
        };
        let row = merged.judged(*packet).unwrap();
        assert_eq!(row["status"], "unjudged");
        assert_eq!(merged.exit, 3);
        assert_eq!(reports::counts(&merged.packets).unwrap()["passed"], 1);
        assert_eq!(
            reports::collect(&merged.packets, "diagnostics").unwrap()[0]["cause"],
            "the part's scope did not prove retirement",
        );
    }
}
