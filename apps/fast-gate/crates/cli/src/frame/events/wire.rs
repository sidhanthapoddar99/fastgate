//! Serialize event records and keep public writes off the execution and admission paths.

use super::{Line, Mode, emit, verdict};
use crate::frame::emit::Printed;
use serde_json::{Value, json};
use std::{
    io::{self, Write},
    sync::mpsc,
    time::{Duration, Instant},
};

pub(super) fn base(event: &str, elapsed_ms: u64, run_id: Option<&str>) -> Value {
    json!({
        "schema_version": 1,
        "event": event,
        "elapsed_ms": elapsed_ms,
        "command": "run",
        "run_id": run_id,
    })
}

pub(super) fn print_summary(printed: &mut Printed, seq: u64, elapsed_ms: u64, doc: Value) {
    let mut record = base("summary", elapsed_ms, doc["run_id"].as_str());
    record["seq"] = json!(seq);
    record["report"] = doc;
    printed.stdout = bounded_line(&record).unwrap_or_else(|_| {
        use fast_gate_diag::{Diagnostic, codes::cli as code};
        let diagnostic =
            Diagnostic::error(&code::OUTPUT, "the final event exceeds its report limit");
        *printed = emit::failed(true, "run", &[diagnostic], 3);
        let mut refusal: Value =
            serde_json::from_str(&printed.stdout).expect("a diagnostic envelope");
        verdict::add(printed, &mut refusal, elapsed_ms, None, 0, Mode::Events);
        record["report"] = refusal;
        json_line(&record)
    });
    printed.stderr.clear();
}

fn bounded_line(doc: &Value) -> io::Result<String> {
    const LIMIT: usize = emit::JOB_REPORT_LIMIT + 64 * 1024;
    let mut out = emit::Bounded::new(LIMIT);
    serde_json::to_writer(&mut out, doc).map_err(io::Error::other)?;
    out.write_all(b"\n")?;
    out.finish()
}

/// What the writer leaves when the run ends: the next event's number and the open log.
#[derive(Default)]
pub(super) struct Written {
    pub seq: u64,
    pub log: Option<super::log::LogFile>,
    /// Why the log stopped taking lines.
    pub log_fault: Option<String>,
}

/// The writer's own clock, for the lines no observation brings: the log's progress and the
/// agent's heartbeat.
pub(super) struct Ticker {
    state: std::sync::Arc<std::sync::Mutex<super::State>>,
    mode: super::Mode,
    started: Instant,
}

impl Ticker {
    pub(super) fn new(
        state: std::sync::Arc<std::sync::Mutex<super::State>>,
        mode: super::Mode,
    ) -> Self {
        Self {
            state,
            mode,
            started: Instant::now(),
        }
    }

    fn tick(&self, now: Instant) -> Vec<Line> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        super::observe::tick(&mut state, self.mode, self.started, now)
    }
}

const TICK: Duration = Duration::from_secs(1);

pub(super) fn write_live(receive: &mpsc::Receiver<Line>, ticker: &Ticker) -> Written {
    let mut written = Written {
        seq: 1,
        log: None,
        log_fault: None,
    };
    let mut writable = true;
    // The live view draws on its own clock, ten times a second; the log's progress and the
    // agent's heartbeat keep their own once-a-second and once-a-minute limits.
    let mut screen = (ticker.mode == Mode::Live).then(super::live::Screen::new);
    let every = screen.as_ref().map_or(TICK, super::live::Screen::every);
    let mut next_tick = Instant::now() + every;
    loop {
        let line = match receive.recv_timeout(next_tick.saturating_duration_since(Instant::now())) {
            Ok(Line::End) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Ok(line) => Some(line),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
        };
        let mut lines: Vec<Line> = line.into_iter().collect();
        let now = Instant::now();
        if now >= next_tick {
            lines.extend(ticker.tick(now));
            if let Some(screen) = screen.as_mut() {
                screen.frame(&ticker.state, now);
            }
            next_tick = now + every;
        }
        for line in lines {
            write_one(line, &mut written, &mut writable, screen.as_mut());
        }
    }
    if let Some(screen) = screen.as_mut() {
        screen.end(&ticker.state);
    }
    written
}

fn write_one(
    line: Line,
    written: &mut Written,
    writable: &mut bool,
    screen: Option<&mut super::live::Screen>,
) {
    let result = match line {
        Line::End => return,
        Line::Event(mut event) => {
            event["seq"] = json!(written.seq);
            written.seq += 1;
            writable.then(|| write_line(io::stdout().lock(), &json_line(&event)))
        }
        Line::Text(text) => match screen {
            Some(screen) => {
                screen.text(&text);
                return;
            }
            None => writable.then(|| write_line(io::stderr().lock(), &text)),
        },
        Line::Out(text) => writable.then(|| write_line(io::stdout().lock(), &format!("{text}\n"))),
        Line::OpenLog(log) => {
            written.log = Some(*log);
            return;
        }
        Line::Log(text) => {
            // A log that stops taking lines is dropped; the end names why.
            if let Some(log) = written.log.as_mut()
                && let Err(e) = log.line(&text)
            {
                written.log = None;
                written.log_fault = Some(format!("writing the log failed: {e}"));
            }
            return;
        }
    };
    if result.is_some_and(|result| result.is_err()) {
        *writable = false;
    }
}

fn write_line(mut out: impl Write, text: &str) -> io::Result<()> {
    out.write_all(text.as_bytes())?;
    out.flush()
}

fn json_line(doc: &Value) -> String {
    format!("{doc}\n")
}

pub(super) fn json_document(doc: &Value) -> String {
    serde_json::to_string_pretty(doc).expect("a JSON value serializes") + "\n"
}
