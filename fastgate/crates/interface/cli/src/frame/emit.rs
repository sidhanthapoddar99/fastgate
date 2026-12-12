//! Printing: text for a person, or one JSON document. Under `--json` stdout holds the document and
//! nothing else. Admission progress is written separately to stderr.

use super::spec::{Failure, Outcome};
use crate::frame::render;
use fastgate_diag::{Diagnostic, codes::cli as code};
use serde_json::{Map, Value, json};
use std::io::{self, Seek, Write};

mod bounded;
pub(crate) use bounded::Bounded;
use bounded::Counted;
pub(crate) use bounded::read_at_most;

/// The version of the document shape. From the first published release, fields are only ever
/// added, and a removal or a renamed field raises it; before it, nothing has been published that a
/// client could depend on, so the shape may still change under 1.
pub(crate) const SCHEMA_VERSION: u32 = 1;

pub(crate) const JOB_REPORT_LIMIT: usize = 4 << 20;
// Fixed-size omission markers (timings and trace) fit even when the report itself uses the full budget.
const JOB_PACKET_LIMIT: usize = JOB_REPORT_LIMIT + 128;

#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(tag = "state", content = "rows", rename_all = "snake_case")]
pub(crate) enum JobTimings {
    #[default]
    None,
    Pending(Box<crate::runview::record::Pending>),
    Omitted,
}

impl JobTimings {
    fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct JobPacket {
    pub document: Value,
    pub text: String,
    pub diagnostics: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<super::worker::JobEvidence>,
    #[serde(default, skip_serializing_if = "JobTimings::is_none")]
    pub timings: JobTimings,
    #[serde(
        default,
        skip_serializing_if = "fastgate_base::trace::TracePacket::is_empty"
    )]
    pub trace: fastgate_base::trace::TracePacket,
}

pub(crate) fn job_result(command: &str, result: Result<Outcome, Failure>) -> Printed {
    pack_job_result(command, result, false)
}

pub(crate) fn job_result_with_trace(command: &str, result: Result<Outcome, Failure>) -> Printed {
    pack_job_result(command, result, true)
}

fn worker_trace(attach_trace: bool) -> fastgate_base::trace::TracePacket {
    if attach_trace {
        fastgate_base::trace::snapshot_exit()
    } else {
        fastgate_base::trace::TracePacket::default()
    }
}

fn pack_job_result(command: &str, result: Result<Outcome, Failure>, attach_trace: bool) -> Printed {
    let packed = match result {
        Ok(mut outcome) => {
            let timings = outcome.timings.take();
            let evidence = outcome.evidence.take();
            outcome.into_output(
                |outcome| {
                    let (text, json) = {
                        let _span = attach_trace.then(|| fastgate_base::trace::span("report"));
                        (
                            render_outcome(false, command, outcome, JOB_REPORT_LIMIT)?,
                            render_outcome(true, command, outcome, JOB_REPORT_LIMIT)?,
                        )
                    };
                    pack_job(
                        text,
                        json,
                        evidence.as_ref(),
                        timings.as_ref(),
                        worker_trace(attach_trace),
                    )
                },
                |mut printed| {
                    let document = printed.run_document.take().ok_or_else(|| {
                        io::Error::other("the delegated worker did not supply a combined report")
                    })?;
                    pack_document(
                        printed,
                        document,
                        evidence.as_ref(),
                        timings.as_ref(),
                        worker_trace(attach_trace),
                    )
                },
            )
        }
        Err(failure) => {
            return job_failed_with_trace(
                command,
                &failure.diagnostics(),
                failure.exit_code(),
                worker_trace(attach_trace),
            );
        }
    };
    unpacked(command, packed)
}

/// A worker's job report that ends in `diags` with `exit`, such as a stop by a signal.
pub(crate) fn job_failed(command: &str, diags: &[Diagnostic], exit: u8) -> Printed {
    job_failed_with_trace(
        command,
        diags,
        exit,
        fastgate_base::trace::TracePacket::default(),
    )
}

fn job_failed_with_trace(
    command: &str,
    diags: &[Diagnostic],
    exit: u8,
    trace: fastgate_base::trace::TracePacket,
) -> Printed {
    let packed = pack_job(
        failed(false, command, diags, exit),
        failed(true, command, diags, exit),
        None,
        None,
        trace,
    );
    unpacked(command, packed)
}

/// The packed job report, or the fault that kept it from being encoded.
fn unpacked(command: &str, packed: io::Result<Printed>) -> Printed {
    packed.unwrap_or_else(|e| {
        failed(
            true,
            command,
            &[Diagnostic::error(
                &code::INTERNAL,
                format!("the leaf report could not be encoded: {e}"),
            )],
            3,
        )
    })
}

fn pack_job(
    text: Printed,
    json: Printed,
    evidence: Option<&super::worker::JobEvidence>,
    timings: Option<&crate::runview::record::Pending>,
    trace: fastgate_base::trace::TracePacket,
) -> io::Result<Printed> {
    if text.exit != json.exit {
        return Err(io::Error::other(
            "the text and structured leaf reports disagree",
        ));
    }
    let document = serde_json::from_str(&json.stdout).map_err(io::Error::other)?;
    pack_document(text, document, evidence, timings, trace)
}

fn pack_document(
    text: Printed,
    document: Value,
    evidence: Option<&super::worker::JobEvidence>,
    timings: Option<&crate::runview::record::Pending>,
    trace: fastgate_base::trace::TracePacket,
) -> io::Result<Printed> {
    let mut packet = JobPacket {
        document,
        text: text.stdout,
        diagnostics: text.stderr,
        evidence: evidence.cloned(),
        timings: timings
            .cloned()
            .map_or(JobTimings::None, |rows| JobTimings::Pending(Box::new(rows))),
        trace,
    };
    let stdout = encode_job(&mut packet)?;
    Ok(Printed {
        signal: None,
        run_document: None,
        stdout,
        stderr: String::new(),
        exit: text.exit,
    })
}

fn encode_job(packet: &mut JobPacket) -> io::Result<String> {
    encode_job_with_limit(packet, JOB_REPORT_LIMIT, JOB_PACKET_LIMIT)
}

fn encode_job_with_limit(
    packet: &mut JobPacket,
    report_limit: usize,
    packet_limit: usize,
) -> io::Result<String> {
    let first = bounded_json(packet, report_limit);
    if first.is_ok() {
        return first;
    }
    let trace_dropped = !packet.trace.is_empty();
    if trace_dropped {
        packet.trace = fastgate_base::trace::TracePacket::default();
        if let Ok(encoded) = bounded_json(packet, report_limit) {
            return Ok(mark_trace_omitted_if_fits(packet, encoded, packet_limit));
        }
    }
    if crate::runview::failure_output::omit(&mut packet.document) > 0
        && let Ok(encoded) = bounded_json(packet, report_limit)
    {
        return Ok(if trace_dropped {
            mark_trace_omitted_if_fits(packet, encoded, packet_limit)
        } else {
            encoded
        });
    }
    if matches!(packet.timings, JobTimings::Pending(_)) {
        packet.timings = JobTimings::None;
        if bounded_json_len(packet, report_limit).is_ok() {
            packet.timings = JobTimings::Omitted;
            let encoded = bounded_json(packet, packet_limit)?;
            return Ok(if trace_dropped {
                mark_trace_omitted_if_fits(packet, encoded, packet_limit)
            } else {
                encoded
            });
        }
    }
    first
}

fn mark_trace_omitted_if_fits(packet: &mut JobPacket, encoded: String, limit: usize) -> String {
    packet.trace = fastgate_base::trace::TracePacket::omitted_only();
    match bounded_json(packet, limit) {
        Ok(marked) => marked,
        Err(_) => {
            packet.trace = fastgate_base::trace::TracePacket::default();
            encoded
        }
    }
}

/// An oversized optional failure transcript must not replace a judged result with an I/O fault.
pub(crate) fn bounded_run_json(doc: &mut Value, limit: usize) -> io::Result<String> {
    match bounded_json(doc, limit) {
        Err(_) if crate::runview::failure_output::omit(doc) > 0 => bounded_json(doc, limit),
        result => result,
    }
}

pub(crate) fn read_job_packet(mut file: std::fs::File) -> io::Result<(JobPacket, usize)> {
    file.rewind()?;
    let Some(bytes) = read_at_most(file, JOB_PACKET_LIMIT)? else {
        return Err(io::Error::other("the worker report exceeded its limit"));
    };
    parse_job_packet(&bytes)
}

/// A job report from its encoded bytes, and how many of them count against the combined report
/// limit (excluding trace data and omission markers).
pub(crate) fn parse_job_packet(bytes: &[u8]) -> io::Result<(JobPacket, usize)> {
    parse_job_packet_with_limit(bytes, JOB_REPORT_LIMIT, JOB_PACKET_LIMIT)
}

fn parse_job_packet_with_limit(
    bytes: &[u8],
    report_limit: usize,
    packet_limit: usize,
) -> io::Result<(JobPacket, usize)> {
    if bytes.len() > packet_limit {
        return Err(io::Error::other("the worker report exceeded its limit"));
    }
    let mut packet: JobPacket = serde_json::from_slice(bytes).map_err(io::Error::other)?;
    let timings_omitted = matches!(packet.timings, JobTimings::Omitted);
    if bytes.len() > report_limit && !timings_omitted && !packet.trace.omitted {
        return Err(io::Error::other("the worker report exceeded its limit"));
    }
    let report_bytes = if timings_omitted || !packet.trace.is_empty() {
        let trace = std::mem::take(&mut packet.trace);
        if timings_omitted {
            packet.timings = JobTimings::None;
        }
        let report_bytes = bounded_json_len(&packet, report_limit);
        packet.trace = trace;
        if timings_omitted {
            packet.timings = JobTimings::Omitted;
        }
        report_bytes?
    } else {
        bytes.len()
    };
    Ok((packet, report_bytes))
}

/// What the frame prints for one invocation.
#[derive(Debug)]
pub(crate) struct Printed {
    pub run_document: Option<Value>,
    pub stdout: String,
    pub stderr: String,
    pub exit: u8,
    /// The signal to die by after printing.
    pub signal: Option<i32>,
}

/// The output of a finished command: `result`, for the command path `command`.
pub(crate) fn result(json: bool, command: &str, result: Result<Outcome, Failure>) -> Printed {
    match result {
        Ok(outcome) => outcome.into_output(
            |outcome| outcome_output(json, command, outcome),
            |printed| printed,
        ),
        Err(failure) => failed(json, command, &failure.diagnostics(), failure.exit_code()),
    }
}

/// The output of a command that stopped with these diagnostics and this exit code.
pub(crate) fn failed(json: bool, command: &str, diags: &[Diagnostic], exit: u8) -> Printed {
    if json {
        Printed {
            signal: None,
            run_document: None,
            stdout: document(command, exit, &Map::new(), diags, &[]),
            stderr: String::new(),
            exit,
        }
    } else {
        Printed {
            signal: None,
            run_document: (command == "run")
                .then(|| envelope(command, exit, &Map::new(), diags, &[])),
            stdout: String::new(),
            stderr: diags.iter().map(render::text).collect(),
            exit,
        }
    }
}

fn outcome_output(json: bool, command: &str, outcome: &Outcome) -> Printed {
    render_outcome(json, command, outcome, usize::MAX).expect("rendering a command report")
}

/// One document: the envelope, then the command's fields.
pub(crate) fn document(
    command: &str,
    exit: u8,
    fields: &Map<String, Value>,
    diags: &[Diagnostic],
    next: &[String],
) -> String {
    let mut text = serde_json::to_string_pretty(&envelope(command, exit, fields, diags, next))
        .expect("a JSON value serializes");
    text.push('\n');
    text
}

fn envelope(
    command: &str,
    exit: u8,
    fields: &Map<String, Value>,
    diags: &[Diagnostic],
    next: &[String],
) -> Value {
    let mut doc = Map::new();
    doc.insert("schema_version".into(), json!(SCHEMA_VERSION));
    doc.insert("command".into(), json!(command));
    doc.insert("ok".into(), json!(exit == 0));
    doc.insert("exit_code".into(), json!(exit));
    for (k, v) in fields {
        doc.insert(k.clone(), v.clone());
    }
    let diags: Vec<_> = diags.iter().map(render::json).collect();
    doc.insert("diagnostics".into(), json!(diags));
    doc.insert("next".into(), json!(next));
    Value::Object(doc)
}

/// Serializes a report directly into a writer with a fixed capacity.
pub(crate) fn bounded_json(doc: &impl serde::Serialize, limit: usize) -> io::Result<String> {
    #[cfg(test)]
    texts::built();
    let mut writer = Bounded::new(limit);
    serde_json::to_writer_pretty(&mut writer, doc).map_err(io::Error::other)?;
    writer.write_all(b"\n")?;
    writer.finish()
}

/// The length of what [`bounded_json`] would return, with the same refusal, for a caller that needs
/// only the size: no report-sized text is kept.
pub(crate) fn bounded_json_len(doc: &impl serde::Serialize, limit: usize) -> io::Result<usize> {
    let mut writer = Counted::new(limit);
    serde_json::to_writer_pretty(&mut writer, doc).map_err(io::Error::other)?;
    writer.write_all(b"\n")?;
    Ok(writer.len())
}

/// How many texts [`bounded_json`] has built on this thread, so a test can tell a size check from
/// a render.
#[cfg(test)]
pub(crate) mod texts {
    use std::cell::Cell;

    thread_local! {
        static BUILT: Cell<usize> = const { Cell::new(0) };
    }

    pub(super) fn built() {
        BUILT.with(|n| n.set(n.get() + 1));
    }

    pub(crate) fn count() -> usize {
        BUILT.with(Cell::get)
    }
}

pub(crate) fn bounded_result(
    json: bool,
    command: &str,
    outcome: Outcome,
    limit: usize,
) -> io::Result<Printed> {
    outcome.into_output(
        |outcome| render_outcome(json, command, outcome, limit),
        |printed| {
            if printed.stdout.len() >= limit || printed.stderr.len() >= limit {
                return Err(io::Error::other("the rendered report exceeded its limit"));
            }
            Ok(printed)
        },
    )
}

fn render_outcome(
    json: bool,
    command: &str,
    outcome: &Outcome,
    limit: usize,
) -> io::Result<Printed> {
    let exit = outcome.exit_code(json);
    let (text, fields, next) = outcome.parts();
    let diags = outcome.all_diagnostics(json);
    if json {
        let mut document = envelope(command, exit, fields, &diags, next);
        let stdout = bounded_run_json(&mut document, limit)?;
        return Ok(Printed {
            signal: None,
            run_document: None,
            stdout,
            stderr: String::new(),
            exit,
        });
    }
    let mut stdout = Bounded::new(limit);
    let mut stderr = Bounded::new(limit);
    stdout.write_all(text.as_bytes())?;
    if !text.is_empty() && !text.ends_with('\n') {
        stdout.write_all(b"\n")?;
    }
    if exit == 0 {
        for n in next {
            writeln!(stdout, "next: {n}")?;
        }
    }
    for d in &diags {
        stderr.write_all(render::text(d).as_bytes())?;
    }
    Ok(Printed {
        signal: outcome.signal(json),
        run_document: (command == "run").then(|| envelope(command, exit, fields, &diags, next)),
        stdout: stdout.finish()?,
        stderr: stderr.finish()?,
        exit,
    })
}

/// `fastgate --version`: `fastgate <version>`, or a document with the program and its version.
pub(crate) fn version(json: bool) -> Printed {
    let Some(version) = crate::version::read() else {
        return failed(
            json,
            "--version",
            &[Diagnostic::error(
                &code::INTERNAL,
                "the fastgate product version could not be read",
            )],
            3,
        );
    };
    let stdout = if json {
        let mut fields = Map::new();
        fields.insert("program".into(), json!("fastgate"));
        fields.insert("version".into(), json!(version));
        document("--version", 0, &fields, &[], &[])
    } else {
        format!("fastgate {version}\n")
    };
    Printed {
        signal: None,
        run_document: None,
        stdout,
        stderr: String::new(),
        exit: 0,
    }
}

/// Writes the output. A closed pipe, such as `| head`, on stdout or stderr is not an error: the
/// reader chose to stop, so fastgate ends quietly with the exit code it already decided, never a
/// panic. Any other write error exits 3 with a diagnostic on stderr. Nothing in the frame prints
/// with `print!`, which panics on a closed pipe.
pub(crate) fn write(printed: &Printed) -> u8 {
    match deliver(printed) {
        Ok(()) => printed.exit,
        Err(d) => {
            write_diagnostic(&d);
            d.exit_code()
        }
    }
}

pub(super) fn deliver(printed: &Printed) -> fastgate_diag::Result<()> {
    let out = write_all(&mut io::stdout().lock(), &printed.stdout);
    let err = write_all(&mut io::stderr().lock(), &printed.stderr);
    match out.and(err) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        Err(e) => {
            Err(Diagnostic::error(&code::OUTPUT, format!("writing the output failed: {e}")).into())
        }
    }
}

pub(crate) fn write_diagnostic(diagnostic: &Diagnostic) {
    let _ = io::stderr().write_all(render::text(diagnostic).as_bytes());
}

fn write_all(w: &mut impl Write, text: &str) -> io::Result<()> {
    if text.is_empty() {
        return Ok(());
    }
    w.write_all(text.as_bytes())?;
    w.flush()
}

#[cfg(test)]
mod tests;
