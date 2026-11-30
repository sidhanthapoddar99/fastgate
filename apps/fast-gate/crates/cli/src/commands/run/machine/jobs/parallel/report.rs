//! Assemble a compound target from the verified outcome of each selected part.

use super::super::{Driver, Failure, fault, output_fault, reports};
use super::{Batch, Settled};
use crate::frame::emit::{self, JOB_REPORT_LIMIT, JobPacket};
use crate::runview::{failures, record};
use fast_gate_config::JobId;
use fast_gate_diag::{Diagnostic, Severity, codes::run as code};
use fast_gate_run::folder::Folder;
use fast_gate_run::session::StopReason;
use fast_gate_timings::{CaseRow, Completion, TargetRow};
use serde_json::{Value, json};
use std::fmt::Write;
use std::time::Duration;

pub(super) fn render(
    driver: &Driver<'_, '_>,
    target: &str,
    names: &[String],
    dir: &Folder,
    mut batch: Batch,
    mut warnings: Vec<Diagnostic>,
    wall: Duration,
) -> Result<reports::Packet, Failure> {
    let mut merged = Merge::default();
    let cause = batch.graph.stopped().map(|(_, reason)| reason);
    let trigger = batch.graph.stopped().map(|(id, _)| id);
    let prepare = batch.results.remove(&JobId::Prepare);
    match prepare {
        Some(Settled::Unjudged(failure)) => {
            merged.exit = 3;
            merged.incomplete = true;
            warnings.extend(failure.0);
        }
        Some(Settled::NotRun(_) | Settled::Stopped(_)) if trigger == Some(&JobId::Prepare) => {
            merged.exit = 3;
            merged.incomplete = true;
        }
        _ => {}
    }
    for name in names {
        let id = JobId::Part {
            parent: target.into(),
            name: name.clone(),
        };
        let stopped_peer = trigger.is_some_and(|trigger| trigger != &id);
        let result = batch
            .results
            .remove(&id)
            .or_else(|| match batch.graph.state(&id) {
                Some(
                    fast_gate_run::session::graph::State::Blocked(_)
                    | fast_gate_run::session::graph::State::NotRun(_),
                ) => Some(Settled::NotRun(
                    "its graph stopped before submission".into(),
                )),
                _ => None,
            });
        if result.is_none() && batch.graph.state(&id).is_some() {
            return Err(fault(format!("there is no receipt for part `{name}`")));
        }
        merged.add(name, result, stopped_peer, cause, &mut warnings)?;
    }
    if !batch.results.is_empty() {
        return Err(fault("the part receipts do not cover the exact selection"));
    }
    let filter_missed = merged.packets.is_empty() && merged.exit == 0;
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
        "steps": batch.steps,
        "left_out": driver.work.picked.left_out.iter().map(|(target, why)|
            json!({"target": target, "why": why})).collect::<Vec<_>>(),
        "next": [],
    });
    reports::merge_measurements(&mut document, &merged.packets)?;
    reports::bound_failures(&mut document, &merged.packets)?;
    let target_row = TargetRow {
        target: target.into(),
        status: status.into(),
        completion: if merged.untouched.is_empty()
            && !merged.incomplete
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
    let aggregate_id = fast_gate_queue::RunId::generate();
    let history_id = if driver.work.picked.targets.len() == 1 {
        driver.work.run_id
    } else {
        aggregate_id.as_str()
    };
    let history = record::Details {
        root: &driver.work.loaded.root,
        commit: crate::commands::run::head_of(&driver.work.loaded.root),
        id: history_id,
        width: document["width"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0),
        load_max: document["machine"]["load_max"].as_f64(),
        over_full: document["machine"]["over_full"] == true,
        filter: driver.work.filter.map(|filter| {
            fast_gate_run::session::run_redactor(&driver.work.loaded.config, Some(filter))
                .apply(filter.text())
        }),
    };
    if let Err(fault) = record::save(
        driver.home,
        driver.work.project,
        history,
        &[target_row],
        &merged.cases,
    ) {
        warnings.push(Diagnostic {
            severity: Severity::Warning,
            ..*fault
        });
    }
    if let Some(rerun) = document["stopped"]["rerun"].as_str().map(str::to_owned) {
        document["next"] = json!([rerun]);
    } else if let Some(rerun) = document["failures"][0]["rerun"].as_str().map(str::to_owned) {
        document["next"] = json!([rerun]);
    }
    let text = merged.text(driver, status, target, &document)?;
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
                reason: cause,
                filter_missed,
                cases: Vec::new(),
            }),
        },
        exit: merged.exit,
        bytes: merged.bytes,
        temp: None,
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
}

impl Merge {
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
            Some(Settled::Judged(packet)) => self.judged(*packet)?,
            Some(Settled::Unjudged(fault)) => {
                self.exit = 3;
                self.incomplete = true;
                warnings.extend(fault.0);
                json!({"name": name, "status": "unjudged", "reason": "could_not_run", "cases": null})
            }
            Some(Settled::NotRun(why)) => {
                self.untouched.push(name.into());
                record_stop(name, &why, sibling, &mut self.exit, warnings);
                json!({"name": name, "status": "not_run", "reason": reason, "cases": null})
            }
            Some(Settled::Stopped(why)) => {
                self.incomplete = true;
                record_stop(name, &why, sibling, &mut self.exit, warnings);
                json!({"name": name, "status": "stopped", "reason": reason, "cases": null})
            }
            None => json!({"name": name, "status": "filtered", "cases": null}),
            Some(Settled::Prepared(_) | Settled::StageComplete) => {
                return Err(fault("a part was reported as preparation"));
            }
        };
        let _ = writeln!(
            self.lines,
            "  {:<10} {name}",
            row["status"].as_str().unwrap_or("unjudged")
        );
        self.rows.push(row);
        Ok(())
    }

    fn judged(&mut self, mut packet: reports::Packet) -> Result<Value, Failure> {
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

    fn stopped(&self, driver: &Driver<'_, '_>, target: &str, trigger: Option<&JobId>) -> Value {
        let name = match trigger {
            Some(JobId::Part { name, .. }) => name.as_str(),
            Some(JobId::Prepare) => "",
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

    fn text(
        &self,
        driver: &Driver<'_, '_>,
        status: &str,
        target: &str,
        doc: &Value,
    ) -> Result<String, Failure> {
        let mut text = format!("fast-gate run: {}\n", driver.work.picked.header);
        if !driver.work.quiet {
            let _ = writeln!(text, "  {status:<8} {target}");
            text.push_str(&self.lines);
            let mut failed: Vec<failures::Failure> =
                serde_json::from_value(doc["failures"].clone()).map_err(output_fault)?;
            if let Some(first) = doc["stopped"]["first_case"].as_str()
                && let Some(index) = failed.iter().position(|failure| failure.case == first)
            {
                failed[..=index].rotate_right(1);
            }
            text.push_str(&failures::text(&failed, driver.work.max_output).0);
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
        Ok(text)
    }
}

fn record_stop(
    name: &str,
    why: &str,
    sibling: bool,
    exit: &mut u8,
    warnings: &mut Vec<Diagnostic>,
) {
    if !sibling {
        *exit = 3;
        warnings.push(Diagnostic::error(
            &code::CANNOT_START,
            format!("part `{name}`: {why}"),
        ));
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
                    reason: None,
                    filter_missed: missed,
                    cases: Vec::new(),
                }),
            },
        }
    }

    #[test]
    fn a_scope_fault_after_a_filter_miss_dominates_a_passing_sibling() {
        let mut merged = Merge::default();
        merged.judged(part(0, false, 1)).unwrap();
        let missed = Settled::Judged(Box::new(part(3, true, 0)));
        assert_eq!(
            missed.completion(),
            fast_gate_run::session::graph::Completion::Unjudged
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
