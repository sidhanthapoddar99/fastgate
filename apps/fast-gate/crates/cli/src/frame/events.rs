//! Only the outer frame writes public events. Wait and case callbacks enqueue bounded evidence
//! without waiting for stdout or holding the machine's admission lock.

mod foreground;
mod wire;
pub(crate) mod worker;
pub(super) use foreground::Foreground;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Text,
    Quiet,
    Json,
    Events,
}

impl Mode {
    pub fn json(self) -> bool {
        matches!(self, Self::Json | Self::Events)
    }

    fn streams(self) -> bool {
        matches!(self, Self::Text | Self::Events)
    }
}

#[derive(Debug)]
pub struct Stream {
    pub live: Live,
    writer: Option<JoinHandle<u64>>,
}

#[derive(Clone, Debug)]
pub struct Live {
    mode: Mode,
    started: Instant,
    max_output: usize,
    state: Arc<Mutex<State>>,
    output: Option<mpsc::SyncSender<Line>>,
}

#[derive(Debug, Default)]
struct State {
    run_id: Option<String>,
    first: Option<Failure>,
    early_lines: usize,
    waits: usize,
    retention: Option<crate::runview::explain::Retention>,
}

#[derive(Debug)]
enum Line {
    Event(Value),
    Text(String),
    End,
}

impl Stream {
    pub fn start(mode: Mode, max_output: usize) -> Self {
        let (send, receive) = mpsc::sync_channel(MAX_WAITS + 3);
        let writer = mode
            .streams()
            .then(|| std::thread::spawn(move || write_live(&receive)));
        let live = Live {
            mode,
            started: Instant::now(),
            max_output,
            state: Arc::default(),
            output: writer.as_ref().map(|_| send),
        };
        if mode == Mode::Events {
            live.enqueue(Line::Event(base("start", 0, None)));
        }
        Self { live, writer }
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
        self.live.enqueue(Line::End);
        let seq = self
            .writer
            .and_then(|writer| writer.join().ok())
            .unwrap_or(1);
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
        match self.live.mode {
            Mode::Events => print_summary(&mut printed, seq, elapsed_ms, doc),
            Mode::Json => printed.stdout = json_document(&doc),
            Mode::Quiet | Mode::Text => {}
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

    pub fn remember(&self, retention: crate::runview::explain::Retention) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.retention = Some(retention);
    }

    pub fn run_id(&self, run_id: &str) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.run_id = Some(run_id.into());
    }

    pub fn failure(&self, run_id: Option<&str>, part: Option<&str>, failure: Failure) {
        if !self.accepts_failures() {
            return;
        }
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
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
            Mode::Text => {}
            Mode::Quiet | Mode::Json => unreachable!(),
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
