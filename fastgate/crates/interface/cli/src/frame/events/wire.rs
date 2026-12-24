//! Serialize event records and keep public writes off the execution and admission paths.

use super::{Line, Mode, emit};
use fastgate_base::sync::lock;
use fastgate_queue::store::Board;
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

pub(super) const SUMMARY_LIMIT: usize = emit::JOB_REPORT_LIMIT + 64 * 1024;

pub(super) fn summary_with_limit(
    seq: u64,
    elapsed_ms: u64,
    run_id: Option<&str>,
    doc: &Value,
    limit: usize,
) -> io::Result<String> {
    #[derive(serde::Serialize)]
    struct Summary<'a> {
        #[serde(flatten)]
        event: Value,
        report: &'a Value,
    }
    let mut event = base("summary", elapsed_ms, run_id);
    event["seq"] = json!(seq);
    let mut out = emit::Bounded::new(limit);
    serde_json::to_writer(&mut out, &Summary { event, report: doc }).map_err(io::Error::other)?;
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
        started: Instant,
    ) -> Self {
        Self {
            state,
            mode,
            started,
        }
    }

    fn tick(&self, now: Instant) -> Vec<Line> {
        let mut state = lock(&self.state);
        super::observe::tick(&mut state, self.mode, self.started, now)
    }

    /// Writes what the run does now. A write that fails only leaves the file as it was.
    fn show(&self, board: Option<&Board>) {
        let Some(board) = board else { return };
        let doing = lock(&self.state).progress.shown();
        let _ = doing.map(|doing| board.write(&doing));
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
    // Dropped, and so removed, when the run's lines end.
    let mut board = None;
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
            match line {
                Line::Board(new) => ticker.show(Some(board.insert(new))),
                Line::Targets => ticker.show(board.as_ref()),
                line => write_one(line, &mut written, &mut writable),
            }
        }
    }
    if let Some(screen) = screen.as_mut() {
        screen.end(&ticker.state);
    }
    written
}

fn write_one(line: Line, written: &mut Written, writable: &mut bool) {
    let result = match line {
        Line::End | Line::Board(_) | Line::Targets => return,
        Line::Event(mut event) => {
            event["seq"] = json!(written.seq);
            written.seq += 1;
            writable.then(|| write_line(io::stdout().lock(), &json_line(&event)))
        }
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
