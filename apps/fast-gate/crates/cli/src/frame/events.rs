//! Only the outer frame writes public events. Wait and case callbacks enqueue bounded evidence
//! without waiting for stdout or holding the machine's admission lock. One progress model of the
//! run takes every observation, so the log, the agent's lines and every other view draw the same
//! numbers.

mod agent;
mod foreground;
mod live;
mod log;
mod observe;
pub(crate) mod seen;
mod wire;
pub(crate) mod worker;
pub(super) use foreground::Foreground;
pub use log::{Place as LogPlace, report_text};
pub use observe::Plan;

use super::emit::{self, Printed};
use crate::runview::{
    failures::{self, Failure},
    verdict::{self, Action},
};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex, mpsc},
    thread::JoinHandle,
    time::Instant,
};
use wire::{base, json_document, print_summary, write_live};

const MAX_WAITS: usize = 64;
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

    pub fn finish(self, mut printed: Printed) -> Printed {
        let mut doc = if self.live.mode.json() {
            match serde_json::from_str(&printed.stdout) {
                Ok(doc) => doc,
                Err(_) => unreadable(&mut printed),
            }
        } else {
            printed
                .run_document
                .take()
                .unwrap_or_else(|| unreadable(&mut printed))
        };
        if let Some(failure) = failures::first_reported(&doc) {
            self.live.failure(doc["run_id"].as_str(), None, failure);
        }
        let elapsed_ms = self.live.elapsed_ms();
        self.live.announce_late();
        // The end waits for room, because a dropped end would leave the writer waiting forever;
        // the writer drains the queue even when its outputs stopped taking lines.
        if let Some(output) = &self.live.output {
            let _ = output.send(Line::End);
        }
        let written = self
            .writer
            .and_then(|writer| writer.join().ok())
            .unwrap_or_default();
        let mut state = self
            .live
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        verdict::add(
            &mut printed,
            &mut doc,
            elapsed_ms,
            state.first.as_ref(),
            self.live.max_output.saturating_sub(state.early_lines),
            self.live.mode,
        );
        if let Some(retention) = state.retention.take() {
            retain(retention, &mut doc, &mut printed, self.live.mode);
        }
        state.progress.describe(&mut doc, elapsed_ms);
        agree_with_exit(&mut doc, printed.exit);
        let fault = written.log_fault.as_deref().or(state.progress.log_fault());
        let kept = log::keep(
            written.log,
            fault.map(str::to_owned).as_deref(),
            &mut doc,
            &mut printed,
            self.live.mode.json(),
        );
        match self.live.mode {
            Mode::Events => print_summary(&mut printed, written.seq, elapsed_ms, doc),
            Mode::Json => printed.stdout = json_document(&doc),
            Mode::Quiet => {}
            Mode::Text => log::name_in_text(&mut printed, &doc),
            Mode::Live => live::end(&mut printed, &doc, state.progress.scheme(), kept.as_deref()),
            Mode::Agent => agent::end(&mut printed, &doc, self.live.max_output, kept.as_deref()),
            Mode::Headless => agent::silent(&mut printed, kept.as_deref()),
        }
        printed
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

/// The document says what the process returns, whatever path built it, because it becomes the
/// printed report, `report.json` and the log, and none may say green for a run that was not.
fn agree_with_exit(doc: &mut Value, exit: u8) {
    if doc.is_object() {
        doc["ok"] = json!(exit == 0);
        doc["exit_code"] = json!(exit);
    }
}

fn unreadable(printed: &mut Printed) -> Value {
    use fast_gate_diag::{Diagnostic, codes::cli as code};
    let failed = emit::failed(
        true,
        "run",
        &[Diagnostic::error(
            &code::INTERNAL,
            "the run has no final report",
        )],
        3,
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
    use fast_gate_diag::{Diagnostic, codes::home, render};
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
