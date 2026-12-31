//! Assemble a compound target from the verified outcome of each selected part.

use super::super::{Driver, Failure, Outcome, Work, fault, reports};
use super::{Batch, Settled};
use crate::frame::worker::LeafEvidence;
use crate::frame::{emit::JobPacket, usage_error::quote};
use crate::runview::{facts::Facts, listed::Cases, record};
use fastgate_analytics::timings::{CaseRow, Completion, TargetRow};
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_run::session::StopReason;
use fastgate_workspace::config::JobId;
use reports::{Absence, Left};
use serde_json::{Value, json};
use std::fmt::Write;
use std::time::Duration;

impl Settled {
    /// Copy only the checked report for a forced stop. The final render owns
    /// the timings and trace, and may still get a later worker's receipt.
    pub(super) fn for_stop(&self) -> Self {
        match self {
            Self::Judged(packet) => Self::Judged(Box::new(reports::Packet {
                worker: JobPacket {
                    document: packet.worker.document.clone(),
                    diagnostics: packet.worker.diagnostics.clone(),
                    evidence: packet.worker.evidence.clone(),
                    ..JobPacket::default()
                },
                exit: packet.exit,
                bytes: packet.bytes,
                timing: None,
                untimed: Vec::new(),
            })),
            Self::NotRun(why) => Self::NotRun(why.clone()),
            Self::Expired(why) => Self::Expired(why.clone()),
            Self::Stopped(why) => Self::Stopped(why.clone()),
            Self::Unjudged(why) => Self::Unjudged(Failure(why.0.clone())),
        }
    }
}

pub(super) fn render_selection(
    driver: &Driver<'_, '_>,
    dir: &Folder,
    batch: &mut Batch,
) -> Result<Outcome, Failure> {
    let _report = fastgate_base::trace::span("report");
    // An interrupt skips the final input check. A worker may have
    // overwritten what a reused leaf read. Withhold it in both the
    // cooperative report and the signal writer's copy, before folding parts.
    if batch.interrupted {
        for (id, result) in &mut batch.results {
            if result.reused() {
                let why = format!(
                    "the run stopped before it could recheck the inputs of `{}`",
                    id.run_name()
                );
                *result = Settled::Unjudged(Diagnostic::error(&code::INTERRUPTED, why).into());
            }
        }
    }
    let stop = batch
        .graph
        .stopped()
        .map(|(id, reason)| (id.clone(), reason));
    let (steps, mut warnings) = if batch.checkpoint() {
        (batch.steps.clone(), batch.warnings.clone())
    } else {
        (
            std::mem::take(&mut batch.steps),
            std::mem::take(&mut batch.warnings),
        )
    };
    // Folding part packets into the parent's report consumes their individual
    // build evidence. Collect the same warning for every leaf before that fold.
    let stale_shared: Vec<_> = batch
        .results
        .iter()
        .filter_map(|(id, result)| {
            let Settled::Judged(packet) = result else {
                return None;
            };
            let stale = packet.worker.leaf()?.stale_shared_build.as_ref()?;
            Some((id.run_name().to_owned(), stale.clone()))
        })
        .collect();
    let mut reports = reports::Reports::new(driver.work, driver.lease);
    for target in driver.work.selection {
        if let Some(parts) = driver.parts(target) {
            let (packet, left) = render(driver, target, parts, dir, batch)?;
            if let Some(left) = left {
                reports.leave(target, left);
            }
            reports.push(packet);
        } else {
            add_leaf(&mut reports, target, batch, stop.as_ref(), &mut warnings)?;
        }
    }
    if !stale_shared.is_empty() {
        warnings.push(crate::commands::run::stale_shared_warning(&stale_shared));
    }
    let stop = stop.as_ref().map(|(id, reason)| (id.names().0, *reason));
    if !batch.checkpoint() && !batch.results.is_empty() {
        return Err(fault("the receipts do not cover the exact selection"));
    }
    let overlap = reports.overlap();
    let timing = timings(driver.work, batch.peak_width, reports.take_timings());
    let mut outcome = reports.finish(
        dir.path(),
        warnings,
        steps,
        stop,
        &overlap,
        batch.peak_width,
    )?;
    if batch.interrupted {
        let printed = outcome.supervised_output().expect("the combined report");
        printed.exit = 130;
        if let Some(doc) = &mut printed.run_document {
            doc["exit_code"] = json!(130);
            doc["ok"] = json!(false);
        }
    }
    if let Some(timing) = timing {
        outcome = outcome.job_timings(timing);
    }
    Ok(outcome)
}

/// The run's one history row, made of its workers' rows. It names the commit the coordinator read
/// before any target started, because a target worker reads none.
fn timings(
    work: &Work<'_>,
    width: u32,
    rows: impl Iterator<Item = record::Pending>,
) -> Option<record::Pending> {
    let mut rows: Vec<_> = rows.collect();
    // One with a target of its own says what the machine did.
    rows.sort_by_key(|row| row.targets.is_empty());
    let mut rows = rows.into_iter();
    let mut combined = rows.next()?;
    combined.id = work.run_id.to_owned();
    combined.timing.width = width;
    combined.timing.commit = work.commit.map(str::to_owned);
    for row in rows {
        combined.targets.extend(row.targets);
        combined.cases.extend(row.cases);
        combined.listed.extend(row.listed);
    }
    Some(combined)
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
        Some(Settled::Judged(packet)) if packet.has_target() => {
            reports.push(*packet);
        }
        Some(Settled::Judged(packet)) => reports.refused(target, *packet),
        Some(result) => {
            if let Settled::Unjudged(failure) = result {
                warnings.extend(failure.0);
                reports.missing(target, Absence::Unjudged, Duration::ZERO);
            } else {
                let (absence, why) = missing(&result, fail_fast)?;
                // One that was stopped at work did work, so it is not reported as 0.
                let wall = match absence.left() {
                    Left::Stopped => wall_of(batch, std::iter::once(id.clone())),
                    _ => Duration::ZERO,
                };
                reports.missing(target, absence, wall);
                if matches!(absence, Absence::Expired | Absence::Stopped)
                    || (absence == Absence::NotStarted
                        && stop.is_none_or(|(trigger, _)| *trigger == id))
                {
                    warnings.push(absent(batch.interrupted, target, absence, why));
                }
            }
        }
        None => return Err(fault(format!("there is no worker result for `{target}`"))),
    }
    Ok(())
}

/// How a leaf with no report was left, and why.
fn missing(result: &Settled, fail_fast: bool) -> Result<(Absence, &str), Failure> {
    Ok(match result {
        Settled::Expired(why) => (Absence::Expired, why),
        Settled::NotRun(why) if fail_fast => (Absence::CancelledBeforeExec, why),
        Settled::NotRun(why) => (Absence::NotStarted, why),
        Settled::Stopped(why) if fail_fast => (Absence::CancelledAfterExec, why),
        Settled::Stopped(why) => (Absence::Stopped, why),
        _ => return Err(fault("an unavailable leaf supplied an incompatible result")),
    })
}

/// Why the leaf `name` left no report. After an interrupt the stop kept it from one, and not its
/// program, unless its time to start was over before.
fn absent(interrupted: bool, name: &str, absence: Absence, why: &str) -> Diagnostic {
    let code = if interrupted && absence != Absence::Expired {
        &code::INTERRUPTED
    } else {
        &code::CANNOT_START
    };
    Diagnostic::error(code, format!("`{name}`: {why}"))
        .next(format!("fastgate run {}", quote(name)))
}

fn render(
    driver: &Driver<'_, '_>,
    target: &str,
    names: &[String],
    dir: &Folder,
    batch: &mut Batch,
) -> Result<(reports::Packet, Option<Left>), Failure> {
    let wall = own_wall(batch, target, names);
    let mut warnings = Vec::new();
    let mut merged = Merge {
        interrupted: batch.interrupted,
        ..Merge::default()
    };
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
    for packet in &mut merged.packets {
        fastgate_base::trace::merge(std::mem::take(&mut packet.worker.trace));
    }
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
    let unmatched = merged.left_over(driver.work.filter);
    let log_name = format!("{target}.log");
    let log = if batch.checkpoint() {
        None
    } else {
        dir.replace(&log_name, merged.lines.as_bytes())
            .map_err(fault)?;
        Some(dir.path().join(log_name))
    };
    let counts = reports::counts(&merged.packets)?;
    let stopped = merged.stopped(driver, target, trigger);
    let left = merged.left(trigger.is_some_and(|id| id.names().0 == target));
    let status = match merged.exit {
        0 if merged.incomplete || !merged.untouched.is_empty() => "not_run",
        0 => "passed",
        1 => "failed",
        2 => "no_tests",
        _ => "not_run",
    };
    let mut document = json!({
        "stopped": stopped, "width": 0, "machine": {"load_max": null, "over_full": false},
        "targets": [{
            "name": target, "status": status, "tool": null, "cases": counts,
            "wall_ms": wall.as_secs_f64() * 1000.0, "log": log,
            "peak_bytes": null, "average_bytes": null, "peak_scope": "none",
            "build_placement": merged.placement().0,
            "build_placement_reason": merged.placement().1,
            "parts": merged.rows,
        }],
        "cases": counts, "failures": reports::collect(&merged.packets, "failures")?,
        "diagnostics": reports::collect(&merged.packets, "diagnostics")?,
    });
    if let Some(settings) = driver.work.loaded.target_settings_report(target) {
        document["targets"][0]["settings"] = json!(settings);
    }
    if driver.work.explain_cache
        && let Some(detail) = crate::runview::cache::detail(target, &driver.work.loaded.config.runs)
    {
        document["targets"][0]["build_cache"] = json!(detail);
    }
    if merged.packets.iter().all(|packet| !packet.has_target()) && !filter_missed {
        document["targets"][0]["cases"] = Value::Null;
        let states = merged.rows.iter().map(|row| &row["state"]);
        let mut absent = states.filter(|state| state.is_string());
        if let Some(first) = absent.next()
            && absent.all(|state| state == first)
        {
            document["targets"][0]["state"] = first.clone();
        }
    }
    if let Some(reused) = reused_whole(&merged) {
        document["targets"][0]["reused"] = reused;
    }
    let workers = merged.packets.iter().map(|packet| &packet.worker.document);
    let programs: u64 = workers
        .clone()
        .filter_map(|worker| worker["targets"][0]["reused_program_cases"].as_u64())
        .sum();
    if programs > 0 {
        document["targets"][0]["reused_program_cases"] = json!(programs);
    }
    let cached = workers.map(|worker| &worker["targets"][0]["cached_by_go"]);
    if let Some(cached) = crate::runview::cached::joined(cached) {
        document["targets"][0]["cached_by_go"] = cached;
    }
    let facts = merged.facts();
    facts.write_waits(&mut document["targets"][0]);
    facts.write_used(&mut document["targets"][0], wall.as_secs_f64() * 1000.0);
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
        // The parts ran side by side, so no counter says when all of them waited.
        waits: Default::default(),
        // Each part says it only of its own tests.
        tests: Default::default(),
        tool: None,
        peak_bytes: None,
        peak_scope: Some("none".into()),
        log: log.map(|path| path.display().to_string()),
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
        filter: driver
            .work
            .filter
            .map(|filter| fastgate_run::session::kept_filter(&driver.work.loaded.config, filter))
            .map(|filter| filter.shown(str::to_owned))
            .or_else(|| {
                names
                    .iter()
                    .any(|name| driver.work.picked.rust_scopes.contains_key(name))
                    .then(|| "Cargo selection scope".into())
            }),
    };
    // A time that leaves out a part which reused its pass says little about the next fresh run.
    let reused = merged.rows.iter().any(|row| !row["reused"].is_null());
    let timed = !wall.is_zero() && !reused;
    let mut untimed = std::mem::take(&mut merged.cases);
    let listed = std::mem::take(&mut merged.listed);
    let timing = (!batch.checkpoint() && (timed || !listed.is_empty())).then(|| {
        let (targets, cases) = match timed {
            true => (vec![target_row], std::mem::take(&mut untimed)),
            false => Default::default(),
        };
        let row = record::Pending {
            id: driver.work.run_id.to_owned(),
            timing,
            targets,
            cases,
            listed,
            memory: None,
        };
        (row, 0)
    });
    let mut diagnostics = merged
        .packets
        .iter()
        .map(|p| p.worker.diagnostics.as_str())
        .collect::<String>();
    reports::append_warnings(&mut document, &mut diagnostics, warnings)?;
    let packet = reports::Packet {
        worker: JobPacket {
            document,
            diagnostics,
            evidence: Some(LeafEvidence {
                reason: cause,
                filter_missed,
                unmatched,
                ..LeafEvidence::default()
            }),
            ..JobPacket::default()
        },
        exit: merged.exit,
        bytes: 0,
        timing,
        untimed,
    };
    Ok((packet, left))
}

/// The pass of a split target that ran no part: the first pass's origin, and all the cases that the
/// parts passed.
fn reused_whole(merged: &Merge) -> Option<Value> {
    if merged.missed {
        return None;
    }
    let rows = merged.rows.iter().filter(|row| row["status"] != "filtered");
    let passes: Vec<&Value> = rows.map(|row| &row["reused"]).collect();
    let passed: Option<Vec<u64>> = passes.iter().map(|pass| pass["passed"].as_u64()).collect();
    let origin = passes.first()?["origin"].as_str()?;
    let passed = passed?.iter().sum();
    Some(crate::runview::reused::document(origin, passed))
}

/// A split target's own wall time: from its first part's grant to its last part's end, or to now
/// for a part with no end yet, not the whole batch's, because the batch may run other targets
/// before or after it. Zero when no part started.
fn own_wall(batch: &Batch, target: &str, names: &[String]) -> Duration {
    let parts = names.iter().map(|name| JobId::Part {
        parent: target.into(),
        name: name.clone(),
    });
    wall_of(batch, parts)
}

/// From the first grant among these jobs to the last end, or to now for one with no end yet.
fn wall_of(batch: &Batch, jobs: impl Iterator<Item = JobId>) -> Duration {
    let now = std::time::Instant::now();
    jobs.filter_map(|id| batch.spans.get(&id))
        .map(|span| (span.start, span.end.unwrap_or(now)))
        .reduce(|(a, b), (c, d)| (a.min(c), b.max(d)))
        .map_or(Duration::ZERO, |(first, last)| {
            last.saturating_duration_since(first)
        })
}

#[derive(Default)]
struct Merge {
    /// Whether somebody interrupted the run.
    interrupted: bool,
    rows: Vec<Value>,
    packets: Vec<reports::Packet>,
    cases: Vec<CaseRow>,
    listed: Vec<Cases>,
    untouched: Vec<String>,
    lines: String,
    exit: u8,
    incomplete: bool,
    /// Whether one of the incomplete parts could not be judged.
    unjudged: bool,
    /// What each part that ran waited for and used.
    worked: Vec<Facts>,
    /// The texts of a filter of several that each judged part left over.
    unmatched: Vec<Vec<String>>,
    /// Whether a part ran and has none of the chosen cases.
    missed: bool,
}

impl Merge {
    /// How the whole target was left, for the list that names it. A failed target has its verdict,
    /// and one that `caused` the stop is named by the stop itself.
    fn left(&self, caused: bool) -> Option<Left> {
        if self.unjudged {
            return Some(Left::Unsettled);
        }
        if self.exit == 1 || (!self.incomplete && self.untouched.is_empty()) {
            return None;
        }
        if self.packets.is_empty() && !self.incomplete {
            return Some(Left::Untouched);
        }
        (!caused).then_some(Left::Stopped)
    }

    /// The texts of a filter of several that no part of the target took. A text one part took is
    /// not left over by the target, and a part that did not run could have taken any text, so a
    /// target with such a part leaves nothing over.
    fn left_over(&self, filter: Option<&fastgate_run::contract::Filter>) -> Vec<String> {
        if self.incomplete || !self.untouched.is_empty() {
            return Vec::new();
        }
        let parts = self.unmatched.iter().map(|left| (false, left.as_slice()));
        filter.map_or_else(Vec::new, |f| f.left_over_everywhere(parts))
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
                self.unjudged = true;
                self.packets.push(packet.with_unknown_case_counts());
                json!({"name": name, "status": "unjudged", "state": "unjudged", "reason": "could_not_run", "cases": null})
            }

            Some(Settled::Unjudged(fault)) => {
                self.exit = 3;
                self.incomplete = true;
                self.unjudged = true;
                warnings.extend(fault.0);
                json!({"name": name, "status": "unjudged", "state": "unjudged", "reason": "could_not_run", "cases": null})
            }
            None => json!({"name": name, "status": "filtered", "cases": null}),
            Some(result) => {
                let fail_fast = sibling && cause == Some(StopReason::CaseFailure);
                let (absence, why) = missing(&result, fail_fast)?;
                let status = match absence.left() {
                    Left::Stopped => {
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
                    warnings.push(absent(self.interrupted, name, absence, why));
                }
                json!({"name": name, "status": status, "reason": reason, "cases": null, "state": absence.state()})
            }
        };
        let _ = writeln!(
            self.lines,
            "  {:<10} {name}",
            row["status"].as_str().unwrap_or("unjudged")
        );
        if let Some(state) = row["state"].as_str() {
            let _ = writeln!(self.lines, "             {state}");
        }
        self.rows.push(row);
        Ok(())
    }

    fn judged(&mut self, mut packet: reports::Packet) -> Result<Value, Failure> {
        self.measure(&packet);
        let missed = packet.filter_missed();
        let Some(evidence) = packet.worker.evidence.take() else {
            return Err(fault("the part supplied no case evidence"));
        };
        let mut row = packet.worker.document["targets"][0]["parts"][0].clone();
        if missed {
            self.missed = true;
            return Ok(row);
        }
        self.unmatched.push(evidence.unmatched);
        if packet.exit == 3 && evidence.filter_missed {
            row["status"] = json!("unjudged");
            row["reason"] = json!("could_not_run");
        }
        self.exit = self.exit.max(packet.exit);
        self.cases.extend(evidence.cases);
        self.listed.extend(evidence.listed);
        self.packets.push(packet);
        Ok(row)
    }

    fn measure(&mut self, packet: &reports::Packet) {
        let target = &packet.worker.document["targets"][0];
        if packet.exit != 0 || !crate::runview::reused::idle_split(target) {
            self.worked.push(Facts::read(target));
        }
    }

    /// The whole target's waits and use. What the parts that ran used is unknown when a part that
    /// started gave no report.
    fn facts(&self) -> Facts {
        let told = |packet: &reports::Packet| Facts::read(&packet.worker.document["targets"][0]);
        let told: Vec<Facts> = self.packets.iter().map(told).collect();
        Facts::joined(&told, &self.worked, !self.incomplete)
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::emit::JOB_REPORT_LIMIT;
    use fastgate_analytics::timings::Dispatch;
    use std::collections::BTreeMap;

    fn part(exit: u8, missed: bool, passed: u64) -> reports::Packet {
        reports::Packet {
            exit,
            bytes: 1,
            timing: None,
            untimed: Vec::new(),
            worker: JobPacket {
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
                evidence: Some(LeafEvidence {
                    filter_missed: missed,
                    ..LeafEvidence::default()
                }),
                ..JobPacket::default()
            },
        }
    }

    /// The one check of each boundary here.
    const CHECK: &str = "fixture.t";
    const COMMAND: &str = "custom:\n  t: { type: test, run: ['true'], reads: [] }\n";
    const JEST: &str = "language: typescript\ntest:\n  t: { tool: jest }\n";

    fn report_batch() -> Batch {
        with_check(COMMAND).0
    }

    /// The project whose one boundary has `check`, with a file for the tests of each language.
    fn loaded(check: &str) -> (tempfile::TempDir, fastgate_workspace::config::Loaded) {
        use fastgate_workspace::config::{Find, LoadOptions, load, test_project};
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("src")).unwrap();
        let manifest = "[package]\nname = 'a'\nversion = '0.1.0'\nedition = '2024'\n";
        for (file, text) in [
            ("Cargo.toml", manifest),
            ("src/lib.rs", ""),
            ("go.mod", "module a\n"),
            ("a.test.ts", ""),
        ] {
            std::fs::write(root.path().join(file), text).unwrap();
        }
        let boundary = format!("paths: ['**']\n{check}");
        test_project::write(root.path(), &[("boundaries/fixture.yaml", &boundary)]);
        let find = Find::Upward(root.path().to_owned());
        let loaded = load(&LoadOptions::files_only(find)).unwrap();
        (root, loaded)
    }

    fn with_check(check: &str) -> (Batch, fastgate_workspace::config::Config) {
        let config = loaded(check).1.config;
        let batch = Batch {
            services: Default::default(),
            width: 1,
            most: 1,
            peak_width: 1,
            capacity_changed: false,
            graph: super::super::Graph::select(&config.graph, &[CHECK.into()], None, true).unwrap(),
            steps: Vec::new(),
            recipes: Default::default(),
            results: Default::default(),
            report_bytes: 0,
            timing_bytes: 0,
            trace_stages: 0,
            spans: BTreeMap::new(),
            active: BTreeMap::new(),
            waits: BTreeMap::new(),
            suites: Default::default(),
            turns: Default::default(),
            places: BTreeMap::new(),
            held: Default::default(),
            interrupted: false,
            stopping: Default::default(),
            sampled: Default::default(),
            handoff: None,
            waited: Default::default(),
            starts: Default::default(),
            builds: crate::frame::worker::BuildFolder::Disk("no budget".into()),
            allowance: None,
            ooms: None,
            warnings: Vec::new(),
            counts: super::super::Counts {
                times: BTreeMap::new(),
                pieces: BTreeMap::new(),
            },
        };
        (batch, config)
    }

    #[test]
    fn a_lone_case_in_a_pool_with_spare_slots_does_not_ask_for_growth() {
        use fastgate_queue::run_table::Place;
        use fastgate_schedule::run_table::{Allowance, Next, Takes};

        let (mut batch, config) = with_check("language: rust\ntest:\n  t: { programs: [lib] }\n");
        let dir = tempfile::tempdir().unwrap();
        let run = Folder::claim(&dir.path().join("run")).unwrap();
        let place = Place {
            run: &run,
            memory: None,
        };
        let allowance = Allowance {
            memory: 40 << 30,
            most: None,
        };
        batch.width = 7;
        batch.suites.open(place, allowance, batch.width).unwrap();
        let worker = fastgate_base::RunId::generate();
        batch
            .graph
            .submit_ready_where(|_| true, |_| Ok::<_, ()>(worker.clone()))
            .unwrap();
        let turns = batch.suites.table().unwrap();
        let next = Next::Case {
            failed: false,
            takes: Takes::Unknown,
        };
        let case = turns
            .launch((worker.as_str(), 1), next, (1 << 30, None))
            .unwrap()
            .unwrap();
        batch.active.insert(JobId::Target(CHECK.into()), worker);
        let wanted = super::super::charge::runnable(&config, &batch, 0);
        case.end().unwrap();
        assert!(wanted <= batch.width, "a single case asked for {wanted}");
    }

    #[test]
    fn several_successors_can_grow_together_after_their_predecessor() {
        let mut check = COMMAND.to_owned();
        let mut names = vec![CHECK.to_owned()];
        for name in ["b", "c", "d"] {
            names.push(format!("fixture.{name}"));
            check.push_str(&format!(
                "  {name}: {{ type: test, run: ['true'], reads: [], after: [fixture.t] }}\n"
            ));
        }
        let (mut batch, config) = with_check(&check);
        batch.graph = super::super::Graph::select(&config.graph, &names, None, true).unwrap();
        batch.width = 3;
        let retained = super::super::charge::demand(&config, &batch);
        assert!(retained >= 3, "permanently narrowed to {retained}");
    }

    #[test]
    fn ready_pool_keeps_the_grant_before_the_first_submission() {
        let (mut batch, config) =
            with_check("language: rust\ntest:\n  t: { programs: [lib], parallel: false }\n");
        batch.width = 8;
        assert!(batch.active.is_empty());
        assert!(super::super::charge::demand(&config, &batch) >= 8);
    }

    fn seen(wall: u64, cases: u32) -> BTreeMap<String, Dispatch> {
        let hint = Dispatch {
            wall: std::time::Duration::from_secs(wall),
            work: std::time::Duration::from_secs(wall),
            tests: None,
            parts: BTreeMap::new(),
            cases: std::num::NonZeroU32::new(cases),
        };
        [(CHECK.to_owned(), hint)].into()
    }

    /// What a suite cannot use goes to the other runs of the machine, also before it starts.
    #[test]
    fn a_run_asks_for_no_more_threads_than_its_last_suite_has_tests() {
        const ONE_THREAD: &str =
            "language: typescript\ntest:\n  t: { tool: jest, parallel: false }\n";
        const GO: &str = "language: go\ntest:\n  t: {}\n";
        let demand = |check: &str, cases: u32| {
            let (mut batch, config) = with_check(check);
            batch.width = 8;
            batch.counts.times = seen(5, cases);
            super::super::charge::demand(&config, &batch)
        };
        assert_eq!(demand(JEST, 3), 3);
        assert_eq!(demand(JEST, 0), u32::MAX, "never counted");
        assert_eq!(demand(ONE_THREAD, 3), 1);
        assert_eq!(demand(GO, 3), u32::MAX, "it builds first");
    }

    #[test]
    fn a_wait_wins_nothing_where_no_thread_will_come_free() {
        let (mut batch, _) = with_check(JEST);
        let id = JobId::Target(CHECK.into());
        let ends = |batch: &Batch, first, times| {
            super::super::order::ends_first(batch, (&id, first), times, &Default::default())
        };
        assert!(ends(&batch, None, 8), "nothing runs, so it starts now");
        assert!(!ends(&batch, Some(&id), 8), "one starts beside it");
        batch.counts.times = seen(5, 3);
        assert!(ends(&batch, Some(&id), 1), "both end together");
        assert!(!ends(&batch, Some(&id), 2), "it would end after the other");
        // Recipes hold threads, and nobody knows until when.
        batch.recipes = super::super::recipes::Awaited::beside();
        assert!(!ends(&batch, None, 2));
        assert!(ends(&batch, None, 1));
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
    fn trace_bytes_never_unjudge_a_passing_leaf() {
        let mut batch = report_batch();
        let run = fastgate_base::RunId::new("2026-12-12T00-00-00Z-aaaa").unwrap();
        let make_leaf = |target: &str| {
            let packet = JobPacket {
                document: json!({
                    "command": "run",
                    "ok": true,
                    "exit_code": 0,
                    "run_id": run.as_str(),
                    "targets": [{
                        "name": target,
                        "status": "passed",
                        "cases": {
                            "selected": 1, "passed": 1, "failed": 0,
                            "not_run": 0, "unjudged": 0, "skipped": 0,
                        },
                    }],
                    "cases": {
                        "selected": 1, "passed": 1, "failed": 0,
                        "not_run": 0, "unjudged": 0, "skipped": 0,
                    },
                    "stopped": null,
                    "failures": [],
                    "diagnostics": [],
                    "steps": [],
                }),
                diagnostics: "x".repeat(JOB_REPORT_LIMIT / 2 - 4096),
                trace: fastgate_base::trace::TracePacket {
                    stages: (0..200)
                        .map(|i| fastgate_base::trace::StageSpan {
                            name: format!("stage_{i}"),
                            process: fastgate_base::trace::ProcessRole::Worker,
                            target: Some(target.into()),
                            start_ms: 0.0,
                            end_ms: 1.0,
                            total_ms: None,
                            calls: None,
                        })
                        .collect(),
                    counts: fastgate_base::trace::Counts::default(),
                    exited_us: None,
                    omitted: false,
                },
                ..JobPacket::default()
            };
            let encoded = serde_json::to_string_pretty(&packet).unwrap() + "\n";
            reports::Packet::parse(&encoded, (&run, target), 0).unwrap()
        };
        let first = batch.retain_report(Settled::Judged(Box::new(make_leaf("a"))));
        let second = batch.retain_report(Settled::Judged(Box::new(make_leaf("b"))));
        assert!(matches!(first, Settled::Judged(_)));
        assert!(matches!(second, Settled::Judged(_)));
    }

    /// A leaf that never started because the processes of another one were not shown gone settles as
    /// not run with the reason; one that was shown gone stops nobody.
    #[test]
    fn an_unretired_leaf_leaves_the_rest_not_run() {
        let mut batch = report_batch();
        let waiting = JobId::Target(CHECK.into());
        batch.suites.end("retired", None).unwrap();
        assert!(
            batch.take(&waiting).is_err(),
            "nothing explains a ready leaf yet"
        );

        let why = Some("the slice stayed populated");
        batch.suites.end("unretired", why).unwrap();
        let Ok(Some(Settled::NotRun(why))) = batch.take(&waiting) else {
            panic!("a ready leaf behind one that may live on settles as not run")
        };
        assert!(
            why.contains("the run stopped") && why.contains("stayed populated"),
            "{why}"
        );
    }

    /// Only a capture that returned before its retirement proof strands its leaf's width; a fault
    /// after the proof, or any other ending, gives none.
    #[test]
    fn only_an_unproved_incomplete_capture_strands_its_leaf() {
        use super::super::super::{Failed, ObservedExit, ObservedRun, Retired};
        let run = |exit, retired| ObservedRun {
            exit,
            wall: None,
            retired,
        };
        let incomplete = || Err(Failed::Incomplete("the census could not be read".into()));
        assert_eq!(
            super::super::launch::strand_reason(&run(incomplete(), Retired::Unproved)).as_deref(),
            Some("the census could not be read")
        );
        for ended in [
            run(incomplete(), Retired::Proved),
            run(Ok(ObservedExit::Exited(Some(0))), Retired::Proved),
            run(Ok(ObservedExit::Stopped), Retired::Proved),
            run(Err(Failed::Start("no launcher".into())), Retired::Unproved),
            run(
                Err(Failed::Timeout(std::time::Duration::ZERO)),
                Retired::Unproved,
            ),
        ] {
            assert_eq!(
                super::super::launch::strand_reason(&ended),
                None,
                "{ended:?}"
            );
        }
    }

    #[test]
    fn a_part_that_did_not_run_excuses_every_text_its_siblings_left_over() {
        let filter = fastgate_run::contract::Filter::holds(vec!["foo".into(), "bar".into()])
            .expect("two texts");
        let ran = || Merge {
            unmatched: vec![vec!["bar".to_owned()]],
            ..Merge::default()
        };
        assert_eq!(ran().left_over(Some(&filter)), ["bar"]);
        let mut warnings = Vec::new();
        let mut stopped = ran();
        let gone = Settled::Stopped("the run stopped first".into());
        stopped
            .add(
                "b",
                Some(gone),
                true,
                Some(StopReason::CaseFailure),
                &mut warnings,
            )
            .unwrap();
        assert!(stopped.incomplete || !stopped.untouched.is_empty());
        assert!(stopped.left_over(Some(&filter)).is_empty());
        let untouched = Merge {
            untouched: vec!["b".into()],
            ..ran()
        };
        assert!(untouched.left_over(Some(&filter)).is_empty());
    }

    /// A person who pressed Ctrl-C has no program to install.
    #[test]
    fn after_an_interrupt_a_leaf_with_no_report_was_stopped() {
        let expired: fn() -> Settled = || Settled::Expired("no room in time".into());
        let waiting: fn() -> Settled = || Settled::NotRun("not started".into());
        let told = |interrupted, settled: fn() -> Settled| {
            let mut warnings = Vec::new();
            let mut merged = Merge {
                interrupted,
                ..Merge::default()
            };
            merged
                .add("p", Some(settled()), false, None, &mut warnings)
                .unwrap();
            assert_eq!(merged.exit, 3);
            warnings[0].code.id
        };
        assert_eq!(told(true, waiting), code::INTERRUPTED.id);
        assert_eq!(told(false, waiting), code::CANNOT_START.id);
        assert_eq!(told(true, expired), code::CANNOT_START.id);
    }

    /// The list that names a split target, by how its parts were left.
    #[test]
    fn a_split_target_is_left_as_its_parts_were() {
        type Part = fn() -> Settled;
        let passed: Part = || Settled::Judged(Box::new(part(0, false, 1)));
        let failed: Part = || Settled::Judged(Box::new(part(1, false, 0)));
        let could_not_run: Part = || Settled::Judged(Box::new(part(3, false, 0)));
        let unjudged: Part = || Settled::Unjudged(fault("the part's worker died"));
        let stopped: Part = || Settled::Stopped("the run stopped first".into());
        let waiting: Part = || Settled::NotRun("the run stopped first".into());
        let left = |parts: &[Part], caused: bool| {
            let mut merged = Merge::default();
            for settled in parts {
                let cause = Some(StopReason::CaseFailure);
                merged
                    .add("p", Some(settled()), true, cause, &mut Vec::new())
                    .unwrap();
            }
            merged.left(caused)
        };
        assert_eq!(left(&[passed, passed], false), None);
        assert_eq!(left(&[waiting, waiting], false), Some(Left::Untouched));
        for cut_off in [
            &[stopped, stopped][..],
            &[stopped, waiting],
            &[passed, waiting],
            &[passed, stopped],
        ] {
            assert_eq!(left(cut_off, false), Some(Left::Stopped));
        }
        assert_eq!(left(&[failed, waiting], true), None, "the failure tells it");
        assert_eq!(left(&[failed, stopped], false), None);
        assert_eq!(left(&[could_not_run, waiting], true), None);
        for caused in [false, true] {
            let parts = [passed, unjudged, stopped, waiting];
            assert_eq!(left(&parts, caused), Some(Left::Unsettled));
        }
    }

    #[test]
    fn failure_output_can_make_room_for_a_judged_receipt() {
        let mut batch = report_batch();
        let id = JobId::Target(CHECK.into());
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
    fn only_complete_part_counters_from_one_source_add_up() {
        let measured = |bytes: u64, source: &str| {
            let mut packet = part(0, false, 1);
            let target = &mut packet.worker.document["targets"][0];
            target["write_bytes"] = json!(bytes);
            target["write_source"] = json!(source);
            packet
        };
        let sum = |second, incomplete| {
            let mut merged = Merge::default();
            merged.judged(measured(512, "getrusage")).unwrap();
            merged.judged(second).unwrap();
            merged.incomplete = incomplete;
            let mut target = json!({});
            merged.facts().write_used(&mut target, 1_000.0);
            target
        };
        let known = sum(measured(4096, "getrusage"), false);
        assert_eq!(known["write_bytes"], 4608);
        assert_eq!(known["write_source"], "getrusage");
        assert!(known["write_reason"].is_null());
        for unknown in [
            sum(measured(4096, "getrusage"), true),
            sum(measured(u64::MAX, "getrusage"), false),
            sum(measured(4096, "io.stat"), false),
            sum(part(0, false, 1), false),
        ] {
            assert!(unknown["write_bytes"].is_null());
            assert_eq!(unknown["write_source"], "unknown");
            assert!(unknown["write_reason"].is_string());
        }
    }

    #[test]
    fn a_reused_part_does_not_hide_the_cpu_of_a_running_sibling() {
        let mut reused = part(0, false, 1);
        let target = &mut reused.worker.document["targets"][0];
        // The worker spends time looking up the receipt, but starts no workload.
        target["wall_ms"] = json!(12);
        target["parts"][0]["wall_ms"] = json!(0.0);
        target["status"] = json!("passed");
        target["reused"] = json!({"origin":"prior","passed":1});
        target["parts"][0]["reused"] = target["reused"].clone();
        let mut merged = Merge::default();
        merged.judged(reused).unwrap();
        assert_eq!(merged.facts().cpu_ms, None, "no work was measured");
        let mut fresh = part(0, false, 1);
        fresh.worker.document["targets"][0]["cpu_ms"] = json!(1_500);
        fresh.worker.document["targets"][0]["write_bytes"] = json!(0);
        fresh.worker.document["targets"][0]["write_source"] = json!("io.stat");
        merged.judged(fresh).unwrap();
        let mut row = json!({});
        merged.facts().write_used(&mut row, 2_000.0);
        assert_eq!(row["cpu_ms"], 1_500);
        assert_eq!(row["write_bytes"], 0);
        assert_eq!(row["effective_width"], 0.8);
        // Zero wall time by itself does not prove reuse.
        let mut unknown = part(0, false, 1);
        unknown.worker.document["targets"][0]["parts"][0]["wall_ms"] = json!(0.0);
        merged.judged(unknown).unwrap();
        assert_eq!(merged.facts().cpu_ms, None);
    }

    #[test]
    fn four_parts_at_once_add_their_cpu_and_leave_the_waiting_unknown() {
        // Four parts run together for 10 s, each busy 7.5 s and idle 2.5 s.
        let measured_part = || {
            let mut packet = part(0, false, 1);
            let target = &mut packet.worker.document["targets"][0];
            target["cpu_ms"] = json!(7_500);
            target["waiting_ms"] = json!(2_500);
            target["phases"] = json!({"build_ms": 1_000, "build_cpu_ms": 3_000, "test_ms": 8_000, "lock_wait_ms": 250});
            packet
        };
        let mut merged = Merge::default();
        for _ in 0..4 {
            merged.judged(measured_part()).unwrap();
        }
        let mut target = json!({});
        merged.facts().write_used(&mut target, 10_000.0);
        assert_eq!(target["cpu_ms"], 30_000);
        assert_eq!(target["effective_width"], 3.0);
        assert!(target["waiting_ms"].is_null(), "{target}");
        assert!(target["waiting_share"].is_null(), "not 100%: {target}");
        assert_eq!(
            target["phases"],
            json!({"build_ms": 4_000, "build_cpu_ms": 12_000, "test_ms": 32_000, "lock_wait_ms": 1_000}),
            "each part's phases add up: {target}"
        );

        // A fifth part stopped after it started: its CPU and its phases are missing from the sums.
        merged.incomplete = true;
        merged.facts().write_used(&mut target, 10_000.0);
        assert!(target["cpu_ms"].is_null() && target["effective_width"].is_null());
        assert!(target["phases"].is_null(), "unknown, never low: {target}");
        // One part that ran unmeasured, with no phases, leaves both sums unknown too.
        let mut merged = Merge::default();
        merged.judged(measured_part()).unwrap();
        merged.judged(part(0, false, 1)).unwrap();
        assert_eq!(merged.facts().cpu_ms, None);
        merged.facts().write_used(&mut target, 10_000.0);
        assert!(target["phases"].is_null(), "unknown, never low: {target}");
    }

    #[test]
    fn a_part_that_settled_unjudged_leaves_the_split_targets_phases_unknown() {
        let mut part_with_phases = part(0, false, 1);
        part_with_phases.worker.document["targets"][0]["phases"] = json!({"build_ms": 1_000, "build_cpu_ms": 3_000, "test_ms": 8_000, "lock_wait_ms": 250});
        let mut merged = Merge::default();
        let mut warnings = Vec::new();
        merged
            .add(
                "a",
                Some(Settled::Judged(Box::new(part_with_phases))),
                false,
                None,
                &mut warnings,
            )
            .unwrap();
        let mut target = json!({});
        merged.facts().write_used(&mut target, 10_000.0);
        assert_eq!(target["phases"]["build_ms"], 1_000, "{target}");
        merged
            .add(
                "b",
                Some(Settled::Unjudged(fault("the part's worker died"))),
                false,
                None,
                &mut warnings,
            )
            .unwrap();
        merged.facts().write_used(&mut target, 10_000.0);
        assert!(target["phases"].is_null(), "unknown, never low: {target}");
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

    /// A target worker's history row, read on `commit`.
    fn worker_row(commit: Option<&str>) -> record::Pending {
        record::Pending {
            id: "worker".into(),
            timing: record::Timing {
                commit: commit.map(str::to_owned),
                started: std::time::SystemTime::UNIX_EPOCH,
                width: 1,
                load_max: None,
                over_full: false,
                filter: None,
            },
            targets: Vec::new(),
            cases: Vec::new(),
            listed: Vec::new(),
            memory: None,
        }
    }

    /// The run's history row names the commit the coordinator read before any target started,
    /// never one a worker read later, and no commit when the coordinator could not read one.
    #[test]
    fn the_combined_history_row_names_the_coordinators_commit() {
        let (_root, loaded) = loaded(COMMAND);
        let picked = crate::runview::named(&loaded, &[CHECK.into()]).unwrap();
        let project = fastgate_store::ProjectId::explicit("fixture").unwrap();
        let run = fastgate_base::RunId::generate();
        let checkout = crate::commands::queue::project::Checkout::new(&loaded.root);
        let work = crate::commands::run::gate::work(&loaded, &project, &picked, &run, &checkout);
        let rows = || [worker_row(Some("later")), worker_row(None)].into_iter();

        let read = Work {
            commit: Some("c0ffee"),
            ..work
        };
        let combined = timings(&read, 2, rows()).expect("a combined row");
        assert_eq!(combined.timing.commit.as_deref(), Some("c0ffee"));
        assert_eq!(
            (combined.id.as_str(), combined.timing.width),
            (run.as_str(), 2)
        );

        let unread = Work {
            commit: None,
            ..read
        };
        let combined = timings(&unread, 2, rows()).expect("a combined row");
        assert_eq!(combined.timing.commit, None);
    }
}
