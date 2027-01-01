//! The run as an agent reads it: one start line, a heartbeat only after a minute with no line,
//! and at the end one verdict line, what stopped a target before its cases, each failure in at most
//! six lines, one more where its headline folded a value and one where its case left a process
//! running, `next`, and the log's path. Plain text with short words and unpadded numbers, so it costs the fewest tokens. The
//! log takes the same lines, and the headless mode prints none of them.

use super::RunLimits;
use super::seen::CaseSeen;
use crate::frame::emit::Printed;
use crate::runview::failures::Failure;
use crate::runview::model::Model;
use crate::runview::model::human::{count, millis, ordinal};
use crate::runview::model::{Snapshot, TargetSnapshot};
use crate::runview::{rows, verdict::single_line};
use crate::warnings;
use fastgate_base::progress::{Late, State, longest_late, waits_for_room};
use fastgate_base::wait_for::WaitFor;
use fastgate_workspace::git::Place;
use serde_json::Value;
use std::time::Instant;

/// The cause lines one failure shows beside its first.
const MORE_CAUSE: usize = 2;

/// `fastgate run: 14 checks · about 1,203 cases · about 1m40s`, with the queue wait if any.
pub(super) fn start_line(command: &str, snap: &Snapshot, limits: RunLimits) -> String {
    let expected = snap.cases.expected.map_or_else(
        || "cases unknown".to_owned(),
        |n| format!("about {}", cases(n)),
    );
    let time = snap.finish_ms.map_or_else(
        || "time unknown".to_owned(),
        |ms| format!("about {}", millis(Some(ms))),
    );
    // A gate counts only its tests here, not its lint, format and type checks.
    let kind = if command == "gate" { " with tests" } else { "" };
    let mut line = match snap.targets_total {
        0 => format!("fastgate {command}: no tests · {time}"),
        n => format!(
            "fastgate {command}: {}{kind} · {expected} · {time}",
            checks(n)
        ),
    };
    if let Some(queue) = &snap.queue {
        line.push_str(&format!(" · {}", wait_text(&queue.wait, queue.start_ms)));
    }
    for note in limits.notes() {
        line.push_str(" · ");
        line.push_str(&note);
    }
    line
}

pub(super) fn checks(n: usize) -> String {
    match n {
        1 => "1 check".into(),
        n => format!("{} checks", count(n)),
    }
}

pub(super) fn cases(n: usize) -> String {
    match n {
        1 => "1 case".into(),
        n => format!("{} cases", count(n)),
    }
}

/// `waiting for the queue: 2nd of 3, needs 4 cores and 6 GiB, about 35s, behind 2 runs`.
fn wait_text(wait: &fastgate_status::wait::QueueWait, start_ms: Option<u64>) -> String {
    let place = place(wait);
    let start = start_ms.map_or_else(
        || "start unknown".to_owned(),
        |ms| format!("about {}", millis(Some(ms))),
    );
    let behind = match wait.holders.len() {
        0 => String::new(),
        1 => ", behind 1 run".into(),
        n => format!(", behind {n} runs"),
    };
    format!(
        "waiting for the queue: {place}, needs {} cores and {}, {start}{behind}",
        wait.threads,
        wait.memory_text()
    )
}

/// The run's place in the queue: `next`, or `2nd of 3`.
pub(super) fn place(wait: &fastgate_status::wait::QueueWait) -> String {
    if wait.place == 0 {
        "next".to_owned()
    } else {
        // The two are counted a moment apart, and the run itself always waits.
        let waiting = wait.waiting.max(wait.place);
        format!("{} of {waiting}", ordinal(wait.place))
    }
}

/// The queue's line in the log.
pub(super) fn queue_text(model: &Model, now: Instant) -> String {
    let snap = model.snapshot(now);
    snap.queue.as_ref().map_or_else(
        || "queue: admitted".to_owned(),
        |q| {
            let mut text = wait_text(&q.wait, q.start_ms);
            text.push_str(&format!(" ({})", single_line(&q.wait.why)));
            for h in &q.wait.holders {
                text.push_str(&format!(
                    "; {} {} {} of {}",
                    h.project,
                    h.target,
                    millis(Some(h.running_ms)),
                    millis(h.usual_ms)
                ));
            }
            text
        },
    )
}

/// `pass t::a 0.12s`.
pub(super) fn case_line(case: &CaseSeen) -> String {
    let time = case
        .ms
        .map(|ms| format!(" {}", millis(Some(ms))))
        .unwrap_or_default();
    let name = match &case.part {
        Some(part) => format!("{part}::{}", case.case),
        None => case.case.clone(),
    };
    format!(
        "{} {} {}{time}",
        case.outcome.word(),
        case.target,
        single_line(&name)
    )
}

/// The log's progress line: cases done, time spent and time left.
pub(super) fn progress_line(snap: &Snapshot) -> String {
    format!("progress {}", status(snap))
}

/// The agent's line after a minute with no other line.
pub(super) fn heartbeat(snap: &Snapshot) -> String {
    format!("… {}", status(snap))
}

fn status(snap: &Snapshot) -> String {
    let spent = millis(Some(snap.spent_ms));
    if let Some(queue) = &snap.queue {
        return format!("{spent} · {}", wait_text(&queue.wait, queue.start_ms));
    }
    let expected = snap
        .cases
        .expected
        .map(|n| format!(" of about {}", count(n)))
        .unwrap_or_default();
    let failed = match snap.cases.failed {
        0 => String::new(),
        n => format!(", {} failed", count(n)),
    };
    let more = [units(snap), waits(snap), late(all_late(snap), snap)];
    let more = more.into_iter().flatten();
    let more: String = more.map(|more| format!(" · {more}")).collect();
    if snap.targets_total == 0 {
        return format!("{spent}{more}");
    }
    format!(
        "{spent} · {} of {} done · {} cases{expected}{failed} · {} left{more}",
        snap.targets_ended,
        checks(snap.targets_total),
        count(snap.cases.done),
        millis(snap.left_ms),
    )
}

/// `lint clippy runs for 58s`: the units of a gate's own rungs that go on now.
fn units(snap: &Snapshot) -> Option<String> {
    let running = |t: &&TargetSnapshot| t.unit && t.state == State::Running;
    let running = snap.targets.iter().filter(running);
    let said: Vec<_> = running
        .map(|t| format!("{} runs for {}", t.name, millis(Some(t.spent_ms))))
        .collect();
    (!said.is_empty()).then(|| single_line(&said.join(", ")))
}

/// The one that has gone on longest of what is `late`, and how many more are.
pub(super) fn late<'l>(
    late: impl Iterator<Item = (&'l str, &'l Late)>,
    snap: &Snapshot,
) -> Option<String> {
    let said = longest_late(late, snap.spent_ms, |ms| millis(Some(ms)));
    said.map(|said| single_line(&said))
}

/// What is late of every target.
pub(super) fn all_late(snap: &Snapshot) -> impl Iterator<Item = (&str, &Late)> {
    let named = snap.targets.iter().map(|t| (t.name.as_str(), &t.late));
    named.flat_map(|(name, late)| late.iter().map(move |late| (name, late)))
}

/// Which target waits for room to start a command, and what the machine lacks.
pub(super) fn waits(snap: &Snapshot) -> Option<String> {
    let mut waiting = snap
        .targets
        .iter()
        .filter_map(|t| Some((&t.name, t.waits.as_ref()?)));
    let Some((name, why)) = waiting.next() else {
        let target = snap.targets.iter().find(|t| t.waiting_for_build)?;
        return Some(format!("{} waits for the build", target.name));
    };
    let mut said = waits_for_room(name, why);
    match waiting.count() {
        0 => {}
        1 => said.push_str(", and so does 1 more check"),
        n => said.push_str(&format!(", and so do {} more checks", count(n))),
    }
    Some(said)
}

/// One failure in at most six lines: its place and first cause, two more cause lines, the cases
/// that failed the same way, and the command that reruns it. A first cause the headline folded
/// stands whole as one more, and so does what the case left running.
pub(super) fn failure_block(f: &Failure) -> Vec<String> {
    let mark = if f.status == fastgate_run::CaseStatus::Failed {
        "✗"
    } else {
        "?"
    };
    let mut lines = vec![single_line(&format!("{mark} {} {}", f.target, headline(f)))];
    lines.extend(more_cause(f).map(|l| format!("  {}", single_line(l.trim()))));
    lines.extend(
        f.left_running
            .as_ref()
            .map(|left| format!("  {}", left.said("the case"))),
    );
    if f.same_cause_count > 0 {
        lines.push(format!(
            "  same cause in {} more",
            count(f.same_cause_count)
        ));
    }
    lines.push(format!("  rerun: {}", single_line(&f.rerun)));
    lines
}

/// A failure as the run's log keeps it: its block, then the runner's log, which holds the whole
/// output from when the case ended.
pub(super) fn logged_failure(f: &Failure) -> Vec<String> {
    let mut lines = failure_block(f);
    if !f.log.is_empty() {
        lines.push(format!("  log: {}", f.log));
    }
    lines
}

/// A failure in one line: its case, where it failed, and its kind and gist as every view says
/// them, with long values folded.
pub(super) fn headline(f: &Failure) -> String {
    let mut line = f.case.clone();
    if let Some(at) = &f.location {
        line.push(' ');
        line.push_str(at);
    }
    if let Some(said) = said(f) {
        line.push(' ');
        line.push_str(&said);
    }
    single_line(&line)
}

/// `assertion: create returns 201`. The kind is left out where it says nothing that `✗` does not.
fn said(f: &Failure) -> Option<String> {
    use fastgate_diag::cause::Kind;
    let read = read(f);
    let gist = read.gist?;
    Some(match read.kind {
        Kind::Failed | Kind::NotRun => gist,
        kind => format!("{}: {gist}", kind.word()),
    })
}

fn read(f: &Failure) -> fastgate_diag::cause::Read {
    let why = f.why.map(|w| w.name());
    fastgate_diag::cause::read(&f.cause, Some(f.status.name()), why)
}

/// The `MORE_CAUSE` cause lines after the headline's own: from the second, or from the first,
/// and then one more, when the headline folded a value of it, so an agent loses no value the
/// headline left out and still reads the lines after it, such as a comparison's two sides.
fn more_cause(f: &Failure) -> impl Iterator<Item = &String> {
    let folded = read(f).folded;
    let said = f.cause.iter().filter(|l| !l.trim().is_empty());
    said.skip(usize::from(!folded))
        .take(MORE_CAUSE + usize::from(folded))
}

/// The agent's end: the open warnings, the verdict line, the failures that fit under `max` lines with
/// the start line counted, `next`, the log, and the question about a fault of fastgate itself. The
/// warnings and the question take no room from the failures. Diagnostics stay on stderr only when no
/// log keeps them.
pub(super) fn end(
    printed: &mut Printed,
    doc: &Value,
    max: usize,
    kept: Option<&str>,
    limits: RunLimits,
) {
    if kept.is_some() {
        printed.stderr.clear();
    }
    let mut text = warnings::of_document(doc).join("\n");
    if !text.is_empty() {
        text.push('\n');
    }
    // With a log kept, stderr is cleared, so an error's notes are printed here; without one, stderr
    // prints every error whole.
    let says = Says {
        log: kept,
        notes: kept.is_some(),
        warnings: false,
    };
    text.push_str(&with_limits(doc, max, says, limits));
    if let Some(ask) = crate::fault::for_agent(doc) {
        text.push_str(&ask);
        text.push('\n');
    }
    printed.stdout = text;
}

/// What a result says beside its verdict and its failures.
#[derive(Clone, Copy, Default)]
pub(crate) struct Says<'a> {
    /// The log, when one was kept.
    pub(crate) log: Option<&'a str>,
    /// The notes of an error, which often hold its cause.
    pub(crate) notes: bool,
    /// The warnings, of a command that has no block of its own for them.
    pub(crate) warnings: bool,
}

/// What `end` prints under the warnings. `gate` shows the same for its test step.
pub(crate) fn result(doc: &Value, max: usize, says: Says<'_>) -> String {
    let cores = doc
        .get("cores")
        .and_then(|v| serde_json::from_value(v.clone()).ok());
    with_limits(
        doc,
        max,
        says,
        RunLimits {
            cores,
            serial: None,
        },
    )
}

fn with_limits(doc: &Value, max: usize, says: Says<'_>, limits: RunLimits) -> String {
    let (kept, noted) = (says.log, says.notes);
    let mut lines = stale_guard_lines(doc);
    lines.push(verdict_line(doc, limits));
    if noted {
        lines.extend(crate::runview::faults::verdict_notes(doc));
    }
    lines.extend(crate::runview::skip_list::lines(doc));
    lines.extend(crate::runview::untested::lines(doc));
    if says.warnings {
        lines.extend(warning_lines(doc));
    }
    lines.extend(cache_information(doc));
    lines.extend(crate::runview::faults::lines(doc, noted));
    lines.extend(crate::runview::costs::chain_line(doc));
    lines.extend(crate::runview::costs::queue_wait_line(doc));
    lines.extend(crate::runview::costs::run_notice_lines(doc));
    lines.extend(crate::runview::waited::lines(doc));
    lines.extend(not_run_line(doc));
    if let Some(line) = doc["only_when_asked"]["line"].as_str() {
        lines.push(line.to_owned());
    }
    let packages = doc["vulnerabilities"]["line"].as_str();
    lines.extend(packages.map(str::to_owned));
    let before = lines.len();
    let next = doc["next_action"].as_object().map(|_| next_line(doc));
    let fixed = 1 + before + usize::from(next.is_some()) + usize::from(kept.is_some());
    lines.extend(failure_lines(doc, max.saturating_sub(fixed)));
    lines.extend(next);
    lines.extend(kept.map(|log| format!("log: {log}")));
    lines.join("\n") + "\n"
}

/// The targets that did not run because the run stopped before or in them, and the command that
/// runs what is left.
fn not_run_line(doc: &Value) -> Option<String> {
    const NAMED: usize = 5;
    let stopped = &doc["stopped"];
    let cut_off = ["untouched_targets", "stopped_targets"]
        .into_iter()
        .flat_map(|list| rows(stopped, list))
        .filter_map(Value::as_str);
    let mut names: Vec<&str> = rows(doc, "targets")
        .filter(|target| target["status"] == "not_run" && target["state"].is_string())
        .filter_map(|target| target["name"].as_str())
        .chain(cut_off)
        .collect();
    names.sort_unstable();
    names.dedup();
    let more = names.len().saturating_sub(NAMED);
    names.truncate(NAMED);
    let mut line = match names.as_slice() {
        [] => return None,
        names => format!("not run: {}", names.join(", ")),
    };
    if more > 0 {
        line.push_str(&format!(" and {} more", count(more)));
    }
    if let Some(rerun) = stopped["rerun"].as_str() {
        line.push_str(&format!(" · {rerun}"));
    }
    Some(single_line(&line))
}

/// Run-level warnings that must appear in the compact plain-text report even when a log is kept.
fn stale_guard_lines(doc: &Value) -> Vec<String> {
    rows(doc, "targets")
        .filter_map(|target| {
            let guard = target.get("stale_build_guard")?.as_object()?;
            let name = target["name"].as_str().unwrap_or("check");
            let units = guard
                .get("units")?
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            let files = guard
                .get("files")?
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            let total_units = guard.get("total_units").and_then(Value::as_u64).unwrap_or(0);
            let total_files = guard.get("total_files").and_then(Value::as_u64).unwrap_or(0);
            Some(single_line(&format!(
                "stale-build guard ({name}): rebuilt {total_units} unit(s) ({units}) for {total_files} file(s) ({files})"
            )))
        })
        .collect()
}

/// The warnings that a command of its own, such as `lint`, tells under its verdict.
fn warning_lines(doc: &Value) -> Vec<String> {
    use fastgate_diag::codes::config::SKIP_OVER;
    use fastgate_diag::codes::run::{
        BUILDS_NOT_SHARED, OPEN_HANDLES, OVER_BUDGET, PROGRAM_REPLACED, RUN_LEAVES_INPUT,
        RUN_WRITES_INPUT, SHARED_BUILD_CHANGED, SKIP_MATCHES_NOTHING, STORED_PASS_WRONG,
    };
    use fastgate_diag::codes::select::{COMPUTED_PROGRAM, TOOL_UNANSWERED, WRAPPER_UNSEEN};
    const SHOWN: [&str; 14] = [
        COMPUTED_PROGRAM.id,
        TOOL_UNANSWERED.id,
        WRAPPER_UNSEEN.id,
        OVER_BUDGET.id,
        OPEN_HANDLES.id,
        PROGRAM_REPLACED.id,
        SHARED_BUILD_CHANGED.id,
        BUILDS_NOT_SHARED.id,
        STORED_PASS_WRONG.id,
        RUN_WRITES_INPUT.id,
        RUN_LEAVES_INPUT.id,
        SKIP_MATCHES_NOTHING.id,
        SKIP_OVER.id,
        fastgate_diag::codes::queue::DISK_LOW.id,
    ];
    doc["diagnostics"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| Some((d["code"].as_str()?, d["cause"].as_str()?)))
        .filter(|(code, _)| SHOWN.contains(code))
        .map(|(code, cause)| format!("warning[{code}]: {}", single_line(cause)))
        .collect()
}

/// Coded notes and passes that matched in vain need a line on every run.
pub(super) fn cache_information(doc: &Value) -> impl Iterator<Item = String> + '_ {
    rows(doc, "targets")
        .flat_map(|target| std::iter::once(target).chain(rows(target, "parts")))
        .filter_map(|target| {
            let cache = &target["cache"];
            let why = cache["code"].as_str().and_then(|_| cache["why"].as_str())?;
            let name = target["name"].as_str()?;
            Some(format!("{name}: {}", single_line(why)))
        })
        .chain(crate::runview::cache::unused_passes(doc))
}

/// The headless end: nothing, unless no log could keep the result, when the diagnostics and why
/// stay on stderr, because they are then the only record.
pub(super) fn silent(printed: &mut Printed, kept: Option<&str>) {
    printed.stdout.clear();
    if kept.is_some() {
        printed.stderr.clear();
    }
}

fn verdict_line(doc: &Value, limits: RunLimits) -> String {
    let v = &doc["verdict"];
    let t = &v["targets"];
    let n = |key: &str| t[key].as_u64().unwrap_or(0) as usize;
    let tally = &doc["cases"];
    let selected = tally["selected"].as_u64().unwrap_or(0) as usize;
    let failed_cases = tally["failed"].as_u64().unwrap_or(0) as usize;
    let elapsed = millis(v["elapsed_ms"].as_u64());
    let mut parts = vec![match v["state"].as_str().unwrap_or("could_not_run") {
        "green" => "green".to_owned(),
        "red" => "red".to_owned(),
        "no_work" => "no work".to_owned(),
        _ => "could not run".to_owned(),
    }];
    let reason = v["reason"].as_str().unwrap_or_default();
    if v["state"] != "red" && !reason.is_empty() {
        parts.push(single_line(reason));
    }
    if n("failed") > 0 {
        parts.push(format!(
            "{} of {} failed",
            count(n("failed")),
            checks(n("selected"))
        ));
    } else {
        parts.push(checks(n("selected")));
    }
    let failed = (failed_cases > 0).then(|| format!("{} failed", count(failed_cases)));
    let said = [cases(selected)].into_iter().chain(failed);
    let said = said.chain(crate::runview::overlap::text(tally));
    parts.push(said.collect::<Vec<_>>().join(", "));
    parts.extend(skipped(tally));
    parts.extend(crate::runview::cached::text(
        doc["targets"].as_array().into_iter().flatten(),
    ));
    let reused = crate::runview::reused::text(&doc["targets"]);
    let ran = reused.is_none() || doc["width"].as_u64() != Some(0);
    parts.extend(reused);
    parts.push(elapsed);
    if n("not_run") > 0 {
        parts.push(format!("{} not run", count(n("not_run"))));
    }
    if ran && doc["targets"].as_array().is_some_and(|t| !t.is_empty()) {
        parts.push(busy_text(doc));
    }
    parts.extend(limits.notes());
    if let Ok(checkout) = serde_json::from_value::<Place>(doc["checkout"].clone()) {
        parts.push(single_line(&format!("in {checkout}")));
    }
    format!("fastgate run: {}", parts.join(" · "))
}

/// `2 skipped`, when the tool skipped a case: a green run does not prove that one.
pub(crate) fn skipped(tally: &Value) -> Option<String> {
    let skipped = tally["skipped"].as_u64().filter(|n| *n > 0)?;
    Some(format!("{} skipped", count(skipped as usize)))
}

/// How many threads a run was allowed and the part of them that it used, or the threads that a
/// target kept busy on average, as of a run that does not know what it was allowed. The CPU-idle
/// share is a lower bound. Cargo lock time can overlap active work.
pub(super) fn busy_text(measured: &Value) -> String {
    let width = measured["effective_width"].as_f64();
    let unmeasured = if measured["threads_used"].is_null() {
        ", used unknown"
    } else {
        ""
    };
    let threads = crate::runview::costs::threads_text(measured);
    let threads = threads.map(|threads| format!("{threads}{unmeasured}"));
    let mut text = threads.unwrap_or_else(|| match width {
        Some(width) => format!("width {width:.1}"),
        None => "width unknown".to_owned(),
    });
    if let Some(share) = measured["waiting_share"].as_f64() {
        text.push_str(&format!(" · idle {:.0}% of the time", share * 100.0));
    }
    if let Some(ms) = measured["phases"]["lock_wait_ms"]
        .as_u64()
        .filter(|ms| *ms > 0)
    {
        text.push_str(&format!(" · Cargo lock {}", millis(Some(ms))));
    }
    if let Some(lock) = file_lock(&measured["file_lock"]) {
        text.push_str(&lock);
    }
    if let Some((ms, why)) = delay(measured) {
        text.push_str(&format!(
            " · in-run queue {} ({})",
            millis(Some(ms)),
            WaitFor::said(why)
        ));
    } else if let Some((ms, why, name)) = rows(measured, "targets")
        .filter_map(|t| {
            let (ms, why) = delay(t)?;
            let own = [WaitFor::Setup.word(), WaitFor::Step.word()].contains(&why);
            (!own).then_some((ms, why, t["name"].as_str()?))
        })
        .max_by_key(|(ms, ..)| *ms)
    {
        text.push_str(&format!(
            " · longest in-run queue {} ({} {})",
            millis(Some(ms)),
            single_line(name),
            WaitFor::said(why)
        ));
    }
    text
}

fn file_lock(lock: &Value) -> Option<String> {
    let file = lock["device_inode"].as_str()?;
    let waiter = lock["waiter_pid"].as_u64()?;
    let holder = lock["holder_pid"].as_u64()?;
    let target = single_line(lock["holder_target"].as_str().unwrap_or("unknown"));
    Some(format!(
        " · file lock {file} (waiter PID {waiter}, holder PID {holder}, check {target})"
    ))
}

fn delay(target: &Value) -> Option<(u64, &str)> {
    Some((
        target["in_run_queue_ms"].as_u64()?,
        target["in_run_queue_reason"].as_str()?,
    ))
}

pub(super) fn next_line(doc: &Value) -> String {
    let action = &doc["next_action"];
    let text = match action["kind"].as_str() {
        Some("fix") => format!("fix {}", action["location"].as_str().unwrap_or_default()),
        Some("rerun") => format!("rerun {}", action["command"].as_str().unwrap_or_default()),
        Some("wait") => format!("wait for {}", action["reason"].as_str().unwrap_or_default()),
        _ => action["command"].as_str().unwrap_or_default().to_owned(),
    };
    match action["note"].as_str() {
        Some(note) => format!("next: {}. Then {}", single_line(note), single_line(&text)),
        None => format!("next: {}", single_line(&text)),
    }
}

/// Each failure, the verdict's first one first, whole or not at all, within `room` lines; the
/// last line says how many more the log holds.
fn failure_lines(doc: &Value, room: usize) -> Vec<String> {
    let mut failures = crate::runview::failures::from_document(doc);
    if let Some(first) = doc["verdict"]["first_failure"].as_object().and_then(|_| {
        serde_json::from_value::<Failure>(doc["verdict"]["first_failure"].clone()).ok()
    }) {
        failures.retain(|f| !(f.target == first.target && f.case == first.case));
        failures.insert(0, first);
    }
    let mut lines = Vec::new();
    for (shown, f) in failures.iter().enumerate() {
        let block = failure_block(f);
        let last = shown + 1 == failures.len();
        let space = if last { room } else { room.saturating_sub(1) };
        if lines.len() + block.len() > space {
            if room > lines.len() {
                lines.push(format!(
                    "… {} more failure(s) in the log",
                    failures.len() - shown
                ));
            }
            break;
        }
        lines.extend(block);
    }
    lines
}

#[cfg(test)]
mod tests;
