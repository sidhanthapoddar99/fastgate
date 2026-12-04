//! Only the outer frame writes public events. Wait and case callbacks enqueue bounded evidence
//! without waiting for stdout or holding the machine's admission lock. One progress model of the
//! run takes every observation, so the log, the agent's lines and every other view draw the same
//! numbers.

mod agent;
mod foreground;
mod insights;
mod live;
mod log;
mod observe;
pub(crate) mod seen;
mod wire;
#[cfg(target_os = "linux")]
pub(crate) mod worker;
#[cfg(not(target_os = "linux"))]
pub(crate) mod worker {
    #[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
    pub struct Address;
}
pub(super) use foreground::Foreground;
pub use log::{Place as LogPlace, report_text};
pub use observe::Plan;

use super::emit::{self, Printed};
use crate::runview::{
    failures::{self, Failure},
    verdict::{self, Action},
};
use fastgate_diag::{Diagnostic, codes::cli as code, render};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex, mpsc},
    thread::JoinHandle,
    time::Instant,
};
use wire::{base, json_document, write_live};

const MAX_WAITS: usize = 64;
const INTERRUPTED: u8 = 130;
/// The lines waiting for the writer: every case of a busy run goes to the log, and a line that
/// does not fit is dropped rather than holding the run.
const QUEUED_LINES: usize = 1 << 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The live view, the default on a terminal: lines that redraw in place, then a coloured
    /// result.
    Live,
    /// Every line as plain text: `--verbose`.
    Text,
    Quiet,
    Json,
    Events,
    /// A compact summary for an agent: the default through a pipe.
    Agent,
    /// Nothing printed: the log holds everything and the exit code carries the verdict.
    Headless,
}

impl Mode {
    pub fn json(self) -> bool {
        matches!(self, Self::Json | Self::Events)
    }

    fn streams(self) -> bool {
        matches!(self, Self::Live | Self::Text | Self::Events)
    }
}

#[derive(Debug)]
pub struct Stream {
    pub live: Live,
    writer: Option<JoinHandle<wire::Written>>,
}

#[derive(Clone, Debug)]
pub struct Live {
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
    early_lines: usize,
    waits: usize,
    retention: Option<crate::runview::explain::Retention>,
    timings: Option<crate::runview::record::History>,
    show_insights: bool,
    progress: observe::Progress,
}

#[derive(Debug)]
enum Line {
    Event(Value),
    /// A line on stderr.
    Text(String),
    /// A line on stdout, in the agent mode.
    Out(String),
    /// A line in the run's log.
    Log(String),
    OpenLog(Box<log::LogFile>),
    End,
}

impl Stream {
    pub fn start(mode: Mode, max_output: usize) -> Self {
        let (send, receive) = mpsc::sync_channel(QUEUED_LINES);
        let state: Arc<Mutex<State>> = Arc::default();
        let ticker = wire::Ticker::new(state.clone(), mode);
        let writer = std::thread::spawn(move || write_live(&receive, &ticker));
        let live = Live {
            mode,
            started: Instant::now(),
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

    pub fn finish(self, printed: Printed) -> u8 {
        self.finish_with(printed, emit::deliver)
    }

    fn finish_with(
        mut self,
        mut printed: Printed,
        deliver: impl FnOnce(&Printed) -> fastgate_diag::Result<()>,
    ) -> u8 {
        let mut doc = run_document(self.live.mode, &mut printed);
        if let Some(failure) = failures::first_reported(&doc) {
            self.live.failure(doc["run_id"].as_str(), None, failure);
        }
        let elapsed_ms = self.live.elapsed_ms();
        let written = self.close_writer();
        let (timings, show_insights) = {
            let mut state = self.live.lock();
            (state.timings.take(), state.show_insights)
        };
        let advice = insights::after_work(
            timings.as_ref(),
            self.live.mode,
            show_insights,
            printed.exit,
            &mut doc,
        );
        self.prepare_report(&mut printed, &mut doc, &written, elapsed_ms);
        printed.stdout.push_str(&advice);
        finish_report(printed, doc, written.log, elapsed_ms, timings, deliver)
    }

    fn prepare_report(
        &self,
        printed: &mut Printed,
        doc: &mut Value,
        written: &wire::Written,
        elapsed_ms: u64,
    ) {
        let mut state = self.live.lock();
        verdict::add(
            printed,
            doc,
            elapsed_ms,
            state.first.as_ref(),
            self.live.max_output.saturating_sub(state.early_lines),
            self.live.mode,
        );
        if let Some(retention) = state.retention.take() {
            retain(retention, doc, printed, self.live.mode);
        }
        state.progress.describe(doc, elapsed_ms);
        agree_with_exit(doc, printed.exit);
        let fault = written.log_fault.as_deref().or(state.progress.log_fault());
        let log_path = log::describe(
            written.log.as_ref(),
            fault,
            doc,
            printed,
            self.live.mode.json(),
        );
        let scheme = state.progress.scheme();
        drop(state);
        match self.live.mode {
            Mode::Events => event_summary(printed, doc, written.seq, elapsed_ms),
            Mode::Json => printed.stdout = json_document(doc),
            Mode::Quiet => {}
            Mode::Text => log::name_in_text(printed, doc),
            Mode::Live => live::end(printed, doc, scheme, log_path.as_deref()),
            Mode::Agent => agent::end(printed, doc, self.live.max_output, log_path.as_deref()),
            Mode::Headless => agent::silent(printed, log_path.as_deref()),
        }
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
    pub fn accepts_failures(&self) -> bool {
        self.mode.streams()
    }

    pub fn event_waits(&self) -> bool {
        self.mode == Mode::Events
    }

    /// Whether this mode prints the queue's waits as lines of its own: not the live view, whose
    /// board shows the queue, not the agent's compact lines, and nothing at all when headless.
    pub fn prints_waits(&self) -> bool {
        !matches!(self.mode, Mode::Live | Mode::Agent | Mode::Headless)
    }

    /// Whether the live view draws the run, and so wants its colour theme.
    pub fn draws(&self) -> bool {
        self.mode == Mode::Live
    }

    pub fn headless(&self) -> bool {
        self.mode == Mode::Headless
    }

    pub fn remember(&self, retention: crate::runview::explain::Retention) {
        self.lock().retention = Some(retention);
    }

    pub fn keep_timings(&self, timings: crate::runview::record::History) {
        self.lock().timings = Some(timings);
    }

    pub fn show_insights(&self, enabled: bool) {
        self.lock().show_insights = enabled;
    }

    pub fn run_id(&self, run_id: &str) {
        self.lock().run_id = Some(run_id.into());
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn failure(&self, run_id: Option<&str>, part: Option<&str>, failure: Failure) {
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
            Mode::Text if self.max_output > 0 => {
                state.early_lines = 1;
                self.enqueue(Line::Text(verdict::reported_line(&failure)));
            }
            Mode::Quiet | Mode::Json => return,
            Mode::Live | Mode::Text | Mode::Agent | Mode::Headless => {}
        }
        state.first = Some(failure);
    }

    pub fn wait(&self, ticket: &str, target: &str, place: usize, reason: &str) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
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

    fn enqueue(&self, line: Line) {
        if let Some(output) = &self.output {
            let _ = output.try_send(line);
        }
    }

    fn elapsed_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }
}

fn run_document(mode: Mode, printed: &mut Printed) -> Value {
    let doc = if mode.json() {
        serde_json::from_str(&printed.stdout).ok()
    } else {
        printed.run_document.take()
    };
    doc.unwrap_or_else(|| unreadable(printed))
}

fn finish_report(
    mut printed: Printed,
    mut doc: Value,
    mut log: Option<log::LogFile>,
    elapsed_ms: u64,
    timings: Option<crate::runview::record::History>,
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
    if let Some(timings) = timings {
        timings.settle(printed.exit);
    }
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

fn event_summary(printed: &mut Printed, doc: &mut Value, seq: u64, elapsed_ms: u64) {
    let summary = |doc: &Value| wire::summary(seq, elapsed_ms, doc["run_id"].as_str(), doc);
    let mut encoded = summary(doc);
    if encoded.is_err()
        && doc
            .as_object_mut()
            .is_some_and(|fields| fields.remove("insights").is_some())
    {
        encoded = summary(doc);
    }
    let encoded = match encoded {
        Err(_) if crate::runview::failure_output::omit(doc) > 0 => summary(doc),
        result => result,
    };
    printed.stdout = match encoded {
        Ok(summary) => summary,
        Err(_) => {
            let fault =
                Diagnostic::error(&code::OUTPUT, "the final event exceeds its report limit");
            refuse(printed, doc, elapsed_ms, &fault);
            let fallback = emit::failed(true, "run", &[fault], printed.exit);
            let mut report = serde_json::from_str(&fallback.stdout).expect("a diagnostic envelope");
            verdict::add(printed, &mut report, elapsed_ms, None, 0, Mode::Events);
            wire::summary(seq, elapsed_ms, doc["run_id"].as_str(), &report)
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
    verdict::add(printed, doc, elapsed_ms, None, 0, Mode::Json);
    agree_with_exit(doc, printed.exit);
}

fn unreadable(printed: &mut Printed) -> Value {
    use fastgate_diag::{Diagnostic, codes::cli as code};
    let exit = if printed.exit == INTERRUPTED {
        INTERRUPTED
    } else {
        3
    };
    let failed = emit::failed(
        true,
        "run",
        &[Diagnostic::error(
            &code::INTERNAL,
            "the run has no final report",
        )],
        exit,
    );
    printed.exit = failed.exit;
    serde_json::from_str(&failed.stdout).expect("the diagnostic envelope serializes")
}

fn retain(
    retention: crate::runview::explain::Retention,
    doc: &mut Value,
    printed: &mut Printed,
    mode: Mode,
) {
    use fastgate_diag::{Diagnostic, codes::home, render};
    if let Err(error) = retention.save(doc) {
        let warning = Diagnostic::warning(
            &home::HOME_IO,
            format!("the target explanation could not be kept: {error}"),
        );
        if let Some(diagnostics) = doc["diagnostics"].as_array_mut() {
            diagnostics.push(json!(render::json(&warning)));
        }
        if !mode.json() {
            printed.stderr.push_str(&render::text(&warning));
        }
    }
}

#[cfg(test)]
mod tests;
