//! Serialize event records and keep public writes off the execution and admission paths.

use super::{Line, Mode, emit, verdict};
use crate::frame::emit::Printed;
use serde_json::{Value, json};
use std::{
    io::{self, Write},
    sync::mpsc,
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

pub(super) fn write_live(receive: &mpsc::Receiver<Line>) -> u64 {
    let mut seq = 1;
    let mut writable = true;
    for line in receive {
        let result = match line {
            Line::End => break,
            Line::Event(mut event) => {
                event["seq"] = json!(seq);
                seq += 1;
                writable.then(|| write_line(io::stdout().lock(), &json_line(&event)))
            }
            Line::Text(text) => writable.then(|| write_line(io::stderr().lock(), &text)),
        };
        if result.is_some_and(|result| result.is_err()) {
            writable = false;
        }
    }
    seq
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
