//! Only the outer frame writes public events. Wait and case callbacks enqueue bounded evidence
//! without waiting for stdout or holding the machine's admission lock. One progress model of the
//! run takes every observation, so the log, the agent's lines and every other view draw the same
//! numbers.

mod agent;
mod foreground;
mod limits;
mod live;
mod log;
mod observe;
pub(crate) mod seen;
mod wire;
pub(crate) mod worker;
pub(crate) use agent::skipped;
pub(super) use foreground::{Foreground, stopped};
pub(crate) use limits::RunLimits;
pub(crate) use log::{Place as LogPlace, report_text};
pub(crate) use observe::Plan;

use super::emit::{self, Printed};
use crate::commands::vulnerabilities::{self, Judged};
use crate::fault;
use crate::frame::render;
use crate::runview::{
    costs,
    failures::{self, Failure},
    kinds,
    settle::Leaves,
    verdict::{self, Action},
};
use crate::warnings;
use fastgate_analytics::insights::{Observation, track::Warned};
use fastgate_base::sync::lock;
use fastgate_base::widths::Widths;
use fastgate_diag::{Diagnostic, codes::cli as code};
use fastgate_queue::store::Board;
use fastgate_workspace::git::Place;
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex, mpsc},
    thread::JoinHandle,
    time::Instant,
};
use wire::{base, json_document, write_live};

const MAX_WAITS: usize = 64;
/// The most lines of failures a report shows when `--max-output` does not say.
pub(crate) const MAX_OUTPUT: usize = 30;
pub(crate) const INTERRUPTED: u8 = 130;
/// The lines waiting for the writer: every case of a busy run goes to the log, and a line that
/// does not fit is dropped rather than holding the run.
const QUEUED_LINES: usize = 1 << 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    /// The live view, the default on a terminal: lines that redraw in place, then a coloured
    /// result.
    Live,
    /// Text diagnostics for a run whose arguments failed to parse.
    Usage,
    Json,
    Events,
    /// A compact summary for an agent: the default through a pipe.
    Agent,
    /// Nothing printed: the log holds everything and the exit code carries the verdict.
    Headless,
}

impl Mode {
    /// Without a flag that says it: a terminal gets the live view, and a pipe, where agents read,
    /// gets the agent's compact lines.
    pub(crate) fn of_output(json: bool) -> Self {
        use std::io::IsTerminal;
        if json {
            Self::Json
        } else if std::io::stdout().is_terminal() {
            Self::Live
        } else {
            Self::Agent
        }
    }

    pub(crate) fn json(self) -> bool {
        matches!(self, Self::Json | Self::Events)
    }
}

#[derive(Debug)]
pub(crate) struct Stream {
    pub live: Live,
    writer: Option<JoinHandle<wire::Written>>,
}

#[derive(Clone, Debug)]
pub(crate) struct Live {
    mode: Mode,
    started: Instant,
    max_output: usize,
    state: Arc<Mutex<State>>,
    output: Option<mpsc::SyncSender<Line>>,
    /// The log is open, so log lines are worth queueing.
    logging: Arc<std::sync::atomic::AtomicBool>,
}

#[derive(Debug, Default)]
struct State {
    run_id: Option<String>,
    first: Option<Failure>,
    waits: usize,
    retention: Option<crate::runview::explain::Retention>,
    timings: Option<crate::runview::record::History>,
    origin: Option<costs::Origin>,
    /// The look for a newer fastgate beside a person's run.
    daily: Option<crate::commands::update::daily::Daily>,
    /// The newer fastgate that is installed, for the report.
    newer: Option<Value>,
    /// The check of the project's packages beside the run.
    packages: Option<JoinHandle<Judged>>,
    /// What the run measured beside the times of its tests.
    seen: Observation,
    progress: observe::Progress,
}

#[derive(Debug)]
enum Line {
    Event(Value),
    /// A line on stdout, in the agent mode.
    Out(String),
    /// A line in the run's log.
    Log(String),
    OpenLog(Box<log::LogFile>),
    /// The file that shows the run's targets to the queue's readers, which starts here.
    Board(Board),
    /// A target's state changed since that file was written.
    Targets,
    End,
}

impl Stream {
    pub(crate) fn start(mode: Mode, max_output: usize) -> Self {
        Self::since(Instant::now(), mode, max_output)
    }

    /// The same for a command that `started` before.
    fn since(started: Instant, mode: Mode, max_output: usize) -> Self {
        let (send, receive) = mpsc::sync_channel(QUEUED_LINES);
        let state: Arc<Mutex<State>> = Arc::default();
        let ticker = wire::Ticker::new(state.clone(), mode, started);
        let writer = std::thread::spawn(move || write_live(&receive, &ticker));
        let live = Live {
            mode,
            started,
            max_output,
            state,
            output: Some(send),
            logging: Arc::default(),
        };
        if mode == Mode::Events {
            live.enqueue(Line::Event(base("start", 0, None)));
        }
        Self {
            live,
            writer: Some(writer),
        }
    }

    pub(crate) fn finish(self, printed: Printed) -> u8 {
        self.finish_with(printed, emit::deliver)
    }

    fn finish_with(
        mut self,
        mut printed: Printed,
        deliver: impl FnOnce(&Printed) -> fastgate_diag::Result<()>,
    ) -> u8 {
        let mut doc = run_document(&mut printed);
        if let Some(failure) = failures::first_reported(&doc) {
            self.live.failure(doc["run_id"].as_str(), None, failure);
        }
        let packages = self.live.lock().packages.take();
        // Nobody waits for more after an interrupt.
        let packages = packages.filter(|_| printed.exit != 130);
        let packages = packages.and_then(|check| check.join().ok());
        if let Some(judged) = &packages
            && doc["command"] == "run"
        {
            doc["vulnerabilities"] = judged.document.clone();
        }
        let elapsed_ms = self.live.elapsed_ms();
        let written = {
            let _report = fastgate_base::trace::span("report");
            self.close_writer()
        };
        let (costs, warned) = self.prepare_report(&mut printed, &mut doc, &written, elapsed_ms);
        let (timings, daily, seen) = {
            let mut state = self.live.lock();
            let seen = std::mem::take(&mut state.seen);
            (state.timings.take(), state.daily.take(), seen)
        };
        if self.live.mode == Mode::Live {
            for line in kinds::beside(&doc) {
                printed.stdout.push_str(&line);
                printed.stdout.push('\n');
            }
        }
        if let Some(daily) = daily {
            let release = daily.finish(printed.exit);
            // The newer fastgate that is installed already comes first.
            if doc["newer_fastgate"].is_null() {
                printed.stdout.push_str(&release);
            }
        }
        if matches!(self.live.mode, Mode::Live | Mode::Agent)
            && let Some(line) = kinds::narrowed(&doc)
        {
            printed.stdout.push_str(&line);
            printed.stdout.push('\n');
        }
        let leaves = Leaves {
            history: timings,
            costs,
            warned: Some(warned),
            seen,
        };
        finish_report(printed, doc, written.log, elapsed_ms, leaves, deliver)
    }

    fn prepare_report(
        &self,
        printed: &mut Printed,
        doc: &mut Value,
        written: &wire::Written,
        elapsed_ms: u64,
    ) -> (Option<costs::Costs>, Warned) {
        let report_span = fastgate_base::trace::span("report");
        let mut state = self.live.lock();
        kinds::describe(doc);
        verdict::add(
            printed,
            doc,
            elapsed_ms,
            state.first.as_ref(),
            self.live.mode,
        );
        // The run's own unit can stand outside the limit that its starter has.
        if doc["targets"].is_array()
            && let Some(limit) = state.progress.limits.cores
        {
            doc["cores"] = json!(limit);
        }
        if let Some(retention) = state.retention.take() {
            retain(retention, doc, printed, self.live.mode);
        }
        if let Some(newer) = state.newer.take() {
            doc["newer_fastgate"] = newer;
        }
        state.progress.describe(doc, elapsed_ms);
        if printed.exit == INTERRUPTED {
            state.progress.name_running(doc);
        }
        agree_with_exit(doc, printed.exit);
        let fault = written.log_fault.as_deref().or(state.progress.log_fault());
        let log_path = log::describe(
            written.log.as_ref(),
            fault,
            doc,
            printed,
            self.live.mode.json(),
        );
        if let Some(root) = doc["root"].as_str() {
            doc["checkout"] = json!(Place::of(root.as_ref()));
        }
        let scheme = state.progress.scheme();
        let limits = state.progress.limits;
        let origin = state.origin.take();
        drop(state);
        drop(report_span);
        let trace = fastgate_base::trace::snapshot();
        if doc["targets"].is_array() {
            doc["stages"] = serde_json::json!(trace.stages);
            doc["counts"] = serde_json::json!(trace.counts);
            if trace.omitted {
                doc["stages_omitted"] = serde_json::json!(true);
            }
        }
        // Taken before the output is made, because a long report drops fields to fit its limit.
        let place = match (&origin, doc["root"].as_str()) {
            (Some(origin), _) => Some(warnings::Place::of(origin)),
            (None, root) => root.map(|root| warnings::Place::at(root.as_ref())),
        };
        let costs = self.costs(origin, doc, trace, (elapsed_ms, printed.exit));
        if let Some(costs) = &costs {
            costs.describe(doc);
        }
        let command = costs.as_ref().map(|costs| &costs.command);
        let warned = warnings::after(doc, place.as_ref(), command);
        let end = fault::End {
            kept: doc["log"]["report"].is_string(),
            read: !matches!(self.live.mode, Mode::Headless | Mode::Usage),
        };
        fault::add(doc, costs.as_ref(), end);
        if matches!(self.live.mode, Mode::Live | Mode::Agent) {
            warnings::untold(&mut printed.stderr, doc);
        }
        match self.live.mode {
            Mode::Events => event_summary(printed, doc, written.seq, elapsed_ms),
            Mode::Json => printed.stdout = json_document(doc),
            Mode::Usage => {}
            Mode::Live => live::end(printed, doc, scheme, log_path.as_deref()),
            Mode::Agent => agent::end(
                printed,
                doc,
                self.live.max_output,
                log_path.as_deref(),
                limits,
            ),
            Mode::Headless => agent::silent(printed, log_path.as_deref()),
        }
        fault::told(doc);
        (costs, warned)
    }

    /// What the run cost. A command line the parser refused never was a run.
    fn costs(
        &self,
        origin: Option<costs::Origin>,
        doc: &Value,
        trace: fastgate_base::trace::TracePacket,
        (elapsed_ms, exit): (u64, u8),
    ) -> Option<costs::Costs> {
        let origin = match self.live.mode {
            Mode::Usage => origin,
            _ => costs::Origin::of_ended(origin, exit),
        };
        costs::of_run(origin?, doc, trace, (elapsed_ms, exit))
    }

    fn close_writer(&mut self) -> wire::Written {
        self.live.announce_late();
        // Wait for room to send the end even if the writer has stopped taking output.
        if let Some(output) = &self.live.output {
            let _ = output.send(Line::End);
        }
        self.writer
            .take()
            .and_then(|writer| writer.join().ok())
            .unwrap_or_default()
    }
}

impl Live {
    pub(crate) fn event_waits(&self) -> bool {
        self.mode == Mode::Events
    }

    /// Whether this mode prints the queue's waits as lines of its own: not the live view, whose
    /// board shows the queue, not the agent's compact lines, and nothing at all when headless.
    pub(crate) fn prints_waits(&self) -> bool {
        !matches!(self.mode, Mode::Live | Mode::Agent | Mode::Headless)
    }

    /// Whether the live view draws the run, and so wants its colour theme.
    pub(crate) fn draws(&self) -> bool {
        self.mode == Mode::Live
    }

    pub(crate) fn headless(&self) -> bool {
        self.mode == Mode::Headless
    }

    pub(crate) fn remember(&self, retention: crate::runview::explain::Retention) {
        self.lock().retention = Some(retention);
    }

    pub(crate) fn keep_timings(&self, timings: crate::runview::record::History) {
        let mut state = self.lock();
        state.timings = Some(match state.timings.take() {
            Some(first) => first.then(timings),
            None => timings,
        });
    }

    /// What the run measured beside the times of its tests, for whoever looks for suggestions.
    pub(crate) fn seen(&self, seen: Observation) {
        self.lock().seen = seen;
    }

    /// Where the run's costs are kept once it settles. A run that begins again keeps what its
    /// grants held before.
    pub(crate) fn origin(&self, mut origin: costs::Origin) {
        let mut state = self.lock();
        let before = state.origin.take().and_then(|origin| origin.widths);
        origin.widths = before.or(origin.widths);
        state.origin = Some(origin);
    }

    /// The memory and the threads the run was granted, once it was, and the most threads it may
    /// ever get, when that is known.
    pub(crate) fn granted(&self, memory: u64, threads: u32, maximum: Option<u32>) {
        if let Some(origin) = &mut self.lock().origin {
            origin.granted(memory, threads, maximum);
        }
    }

    /// What its own grant held, once its work ended.
    pub(crate) fn held(&self, widths: Option<Widths>) {
        if let Some(origin) = &mut self.lock().origin {
            origin.held(widths);
        }
    }

    pub(crate) fn daily(&self, daily: Option<crate::commands::update::daily::Daily>) {
        self.lock().daily = daily;
    }

    pub(crate) fn newer(&self, newer: Option<Value>) {
        self.lock().newer = newer;
    }

    /// Checks the project's packages beside the run.
    pub(crate) fn packages(&self, project: vulnerabilities::Project) {
        let check = move || project.judge(None);
        let started = std::thread::Builder::new().name("packages".into());
        self.lock().packages = started.spawn(check).ok();
    }

    pub(crate) fn run_id(&self, run_id: &str) {
        self.lock().run_id = Some(run_id.into());
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        lock(&self.state)
    }

    pub(crate) fn failure(&self, run_id: Option<&str>, part: Option<&str>, failure: Failure) {
        let mut state = self.lock();
        self.first_failure(&mut state, run_id, part, failure);
    }

    fn first_failure(
        &self,
        state: &mut State,
        run_id: Option<&str>,
        part: Option<&str>,
        failure: Failure,
    ) {
        if state.first.is_some() {
            return;
        }
        match self.mode {
            Mode::Events => {
                let mut record = base(
                    "first_failure",
                    self.elapsed_ms(),
                    state.run_id.as_deref().or(run_id),
                );
                record["observed"] = json!(true);
                if let Some(part) = part {
                    record["part"] = json!(part);
                }
                record["failure"] = json!(failure);
                record["next_action"] = json!(Action::failure(&failure));
                self.enqueue(Line::Event(record));
            }
            Mode::Usage | Mode::Json => return,
            Mode::Live | Mode::Agent | Mode::Headless => {}
        }
        state.first = Some(failure);
    }

    pub(crate) fn wait(&self, ticket: &str, target: &str, place: usize, reason: &str) {
        let mut state = self.lock();
        if state.waits == MAX_WAITS {
            return;
        }
        state.waits += 1;
        let mut record = base("wait", self.elapsed_ms(), state.run_id.as_deref());
        record["ticket"] = json!(ticket);
        record["target"] = json!(target);
        record["place"] = json!(place);
        record["next_action"] = json!(Action::Wait { reason });
        self.enqueue(Line::Event(record));
    }

    /// Whether the writer will see `line`.
    fn enqueue(&self, line: Line) -> bool {
        self.output
            .as_ref()
            .is_some_and(|output| output.try_send(line).is_ok())
    }

    fn elapsed_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }
}

fn run_document(printed: &mut Printed) -> Value {
    let whole = printed.run_document.take();
    let doc = whole.or_else(|| serde_json::from_str(&printed.stdout).ok());
    doc.unwrap_or_else(|| unreadable(printed))
}

fn finish_report(
    mut printed: Printed,
    mut doc: Value,
    mut log: Option<log::LogFile>,
    elapsed_ms: u64,
    mut leaves: Leaves,
    deliver: impl FnOnce(&Printed) -> fastgate_diag::Result<()>,
) -> u8 {
    // Its exit is fixed, so keep the interrupt report even if the output blocks.
    if printed.exit == INTERRUPTED {
        log::keep(log.take(), &doc);
    }
    if let Err(fault) = deliver(&printed) {
        refuse(&mut printed, &mut doc, elapsed_ms, &fault);
        emit::write_diagnostic(&fault);
    }
    leaves.history = leaves.history.map(|rows| rows.after(printed.exit));
    if let Some(costs) = &leaves.costs {
        costs.tell_end(printed.exit);
    }
    leaves.settle(printed.exit);
    log::keep(log, &doc);
    printed.exit
}

/// The document says what the process returns, whatever path built it, because it becomes the
/// printed report, `report.json` and the log, and none may say green for a run that was not.
fn agree_with_exit(doc: &mut Value, exit: u8) {
    if doc.is_object() {
        doc["ok"] = json!(exit == 0);
        doc["exit_code"] = json!(exit);
    }
}

fn strip_trace_fields(doc: &mut Value) -> bool {
    let Some(fields) = doc.as_object_mut() else {
        return false;
    };
    let stages = fields.remove("stages").is_some();
    let counts = fields.remove("counts").is_some();
    let omitted = fields.remove("stages_omitted").is_some();
    stages || counts || omitted
}

fn mark_stages_omitted_if_fits(
    doc: &mut Value,
    encoded: String,
    encode: impl Fn(&Value) -> std::io::Result<String>,
) -> String {
    let Some(fields) = doc.as_object_mut() else {
        return encoded;
    };
    fields.insert("stages_omitted".into(), json!(true));
    if let Ok(marked) = encode(doc) {
        return marked;
    }
    if let Some(fields) = doc.as_object_mut() {
        fields.remove("stages_omitted");
    }
    encoded
}

fn event_summary(printed: &mut Printed, doc: &mut Value, seq: u64, elapsed_ms: u64) {
    event_summary_with_limit(printed, doc, seq, elapsed_ms, wire::SUMMARY_LIMIT);
}

fn event_summary_with_limit(
    printed: &mut Printed,
    doc: &mut Value,
    seq: u64,
    elapsed_ms: u64,
    limit: usize,
) {
    let summary =
        |doc: &Value| wire::summary_with_limit(seq, elapsed_ms, doc["run_id"].as_str(), doc, limit);
    let mut encoded = summary(doc);
    let trace_dropped = encoded.is_err() && strip_trace_fields(doc);
    if trace_dropped {
        encoded = summary(doc);
    }
    if encoded.is_err() && crate::runview::failure_output::omit(doc) > 0 {
        encoded = summary(doc);
    }
    let encoded = encoded.map(|ok| {
        if trace_dropped {
            mark_stages_omitted_if_fits(doc, ok, summary)
        } else {
            ok
        }
    });
    printed.stdout = match encoded {
        Ok(summary) => summary,
        Err(_) => {
            let fault =
                Diagnostic::error(&code::OUTPUT, "the final event exceeds its report limit");
            refuse(printed, doc, elapsed_ms, &fault);
            let mut report = emit::diagnostics_envelope("run", &[fault], printed.exit);
            verdict::add(printed, &mut report, elapsed_ms, None, Mode::Events);
            wire::summary_with_limit(seq, elapsed_ms, doc["run_id"].as_str(), &report, limit)
                .expect("the refusal fits the event limit")
        }
    };
    printed.stderr.clear();
}

fn refuse(printed: &mut Printed, doc: &mut Value, elapsed_ms: u64, fault: &Diagnostic) {
    // An interruption owns its exit even when output cannot be delivered.
    if printed.exit != INTERRUPTED {
        printed.exit = fault.exit_code();
    }
    if let Some(diagnostics) = doc["diagnostics"].as_array_mut() {
        diagnostics.push(json!(render::json(fault)));
    }
    verdict::add(printed, doc, elapsed_ms, None, Mode::Json);
    agree_with_exit(doc, printed.exit);
}

fn unreadable(printed: &mut Printed) -> Value {
    if printed.exit != INTERRUPTED {
        printed.exit = 3;
    }
    let fault = Diagnostic::error(&code::INTERNAL, "the run has no final report");
    emit::diagnostics_envelope("run", &[fault], printed.exit)
}

fn retain(
    retention: crate::runview::explain::Retention,
    doc: &mut Value,
    printed: &mut Printed,
    mode: Mode,
) {
    if let Err(error) = retention.save(doc) {
        let cause = format!("the explanation of the checks could not be kept: {error}");
        log::warn(doc, printed, mode.json(), cause);
    }
}

/// The agent's end, for a test that renders a whole report the way an agent reads it. Those
/// tests render every platform's profile through the fake backend, which runs on Linux.
#[cfg(test)]
#[allow(dead_code, reason = "only the Linux-only test modules read it")]
pub(crate) fn agent_end(printed: &mut Printed, doc: &Value, max: usize, kept: Option<&str>) {
    agent::end(printed, doc, max, kept, RunLimits::default());
}

#[cfg(test)]
mod tests;
