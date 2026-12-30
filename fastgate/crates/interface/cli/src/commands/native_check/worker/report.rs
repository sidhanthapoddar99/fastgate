//! Bound the report at the worker handoff, including what its file descriptors can hold.

use super::super::{Kind, comparison};
use super::{fault, report_fault};
use crate::frame::{
    emit::{self, Printed},
    spec::{Failure, Outcome},
};
use fastgate_diag::{Diagnostic, codes::lint as code};
use fastgate_exec::process::capture::MAX_OUTPUT;
use fastgate_link::{
    Link,
    report::{self as link, Taken},
};
use fastgate_lint::inputs::receipt::FileReceipt;
use std::fs::File;

pub(super) const LIMIT: usize = MAX_OUTPUT;

/// The private receipt cannot be mistaken for a public exit or report.
const EXIT_BASE: u8 = 64;
pub(super) const PROVISIONAL_PASS: i32 = EXIT_BASE as i32;
const PREFIX: &str = "fastgate provisional native check\n";

pub(in super::super) enum Publication<'a> {
    Public,
    Provisional(&'a Evidence),
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(in super::super) struct Evidence {
    pub live: FileReceipt,
    pub fresh_work: bool,
}

pub(super) fn open_provisional(
    status: u8,
    stdout: String,
    stderr: String,
) -> Result<(Printed, Evidence), Failure> {
    let exit = status
        .checked_sub(EXIT_BASE)
        .filter(|&exit| exit <= 3)
        .ok_or_else(|| {
            fault(format!(
                "the native check worker exited {status} without a provisional verdict"
            ))
        })?;
    let (receipt, body) = stdout
        .strip_prefix(PREFIX)
        .and_then(|data| data.split_once('\n'))
        .ok_or_else(|| fault("the native check worker supplied no provisional frame"))?;
    let receipt: Evidence = serde_json::from_str(receipt)
        .map_err(|_| fault("the native check worker supplied unreadable input evidence"))?;
    Ok((Printed::new(exit, body.to_owned(), stderr), receipt))
}

pub(in super::super) fn text(
    kind: Kind,
    results: &[fastgate_diag::findings::UnitResult],
    agent: bool,
) -> fastgate_diag::Result<String> {
    use fastgate_diag::findings::report;
    let mut writer = emit::Bounded::new(LIMIT);
    if agent {
        let max = crate::frame::events::MAX_OUTPUT;
        report::write_agent(&mut writer, results, kind.name(), max)
    } else {
        report::write_text(&mut writer, results, kind.name())
    }
    .map_err(|_| too_large().boxed())?;
    writer.finish().map_err(|_| too_large().boxed())
}

pub(in super::super) fn publish(
    kind: Kind,
    json: bool,
    reference: &str,
    base: Option<&str>,
    outcome: Outcome,
    publication: Publication<'_>,
) -> Outcome {
    let Publication::Provisional(receipt) = publication else {
        return Outcome::supervised(render(kind, json, reference, base, outcome, LIMIT));
    };
    let (mut text, outcome) = match encode_evidence(receipt) {
        Some(text) => (text, outcome),
        None => (
            encode_evidence(&Evidence::default()).expect("empty native evidence fits"),
            comparison(kind, reference, base, "").diagnostic(too_large()),
        ),
    };
    text.insert_str(0, PREFIX);
    text.push('\n');
    let mut printed = render(kind, json, reference, base, outcome, LIMIT - text.len());
    printed.stdout.insert_str(0, &text);
    printed.exit += EXIT_BASE;
    Outcome::supervised(printed)
}

fn encode_evidence(evidence: &Evidence) -> Option<String> {
    let mut writer = emit::Bounded::new(LIMIT / 2);
    serde_json::to_writer(&mut writer, evidence).ok()?;
    writer.finish().ok()
}

fn render(
    kind: Kind,
    json: bool,
    reference: &str,
    base: Option<&str>,
    outcome: Outcome,
    limit: usize,
) -> Printed {
    emit::bounded_result(json, kind.name(), outcome, limit).unwrap_or_else(|_| {
        let overflow = comparison(kind, reference, base, "").diagnostic(too_large());
        emit::result(json, kind.name(), Ok(overflow))
    })
}

pub(super) struct Capture(link::Capture);

impl Capture {
    pub(super) fn new(capacity: usize) -> Result<Self, Failure> {
        link::Capture::create(Link::host(), c"fastgate-lint-report", capacity)
            .map(Self)
            .map_err(report_fault)
    }

    pub(super) fn writer(&self) -> Result<File, Failure> {
        self.0.writer().map_err(report_fault)
    }

    /// After retirement, the writer's shared offset identifies the bytes actually written.
    pub(super) fn read(&mut self) -> Result<String, Failure> {
        match self.0.take().map_err(report_fault)? {
            Taken::Text(contents) => Ok(contents),
            Taken::Full => Err(too_large().into()),
            Taken::Short => Err(fault(
                "the native check worker's report ended before its recorded size",
            )),
        }
    }
}

/// `failure` with the first lines that the worker wrote to stderr, which can say why.
pub(super) fn with_stderr(mut failure: Failure, stderr: &str) -> Failure {
    let lines: Vec<&str> = stderr.lines().filter(|l| !l.trim().is_empty()).collect();
    let (lines, cut) = crate::runview::failures::bounded(&lines);
    if let Some(first) = failure.0.first_mut() {
        let shown = lines.iter().map(|l| format!("the worker's stderr: {l}"));
        first.notes.extend(shown);
        if cut {
            let more = "the worker's stderr was longer than this";
            first.notes.push(more.to_owned());
        }
    }
    failure
}

pub(super) fn too_large() -> Diagnostic {
    Diagnostic::error(
        &code::REPORT_LIMIT,
        "the native check worker's report exceeds the output limit",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn a_worker_report_cannot_extend_its_capture_and_a_full_report_is_refused() {
        let mut capture = Capture::new(8).expect("sealed capture");
        let mut writer = capture.writer().expect("writer");
        writer.write_all(b"12345678").expect("the capture can fill");
        // The native link's seal refuses the next byte; the portable link refuses it on read.
        let _ = writer.write_all(b"9");
        drop(writer);
        let failure = capture
            .read()
            .expect_err("a full capture cannot certify a report");
        assert_eq!(failure.exit_code(), 3);
        assert_eq!(failure.diagnostics()[0].code.id, "FG9015");
    }

    #[test]
    fn a_short_worker_report_reads_only_what_was_written() {
        let mut capture = Capture::new(8).expect("sealed capture");
        capture.writer().unwrap().write_all(b"ok").unwrap();
        assert_eq!(capture.read().unwrap(), "ok");
    }

    #[test]
    fn a_dependency_receipt_survives_the_worker_frame_and_detects_late_drift() {
        let fixture = tempfile::tempdir().unwrap();
        let dependency = fixture.path().join("external.d.ts");
        std::fs::write(&dependency, "export declare const value: string;").unwrap();
        let observed = FileReceipt::take([dependency.to_str().unwrap()]).unwrap();
        let outcome = publish(
            Kind::Typecheck,
            true,
            "HEAD",
            Some("base"),
            Outcome::new(),
            Publication::Provisional(&Evidence {
                live: observed,
                ..Evidence::default()
            }),
        );
        let printed = emit::result(true, "typecheck", Ok(outcome));
        let (_, receipt) = open_provisional(printed.exit, printed.stdout, printed.stderr).unwrap();
        receipt.live.verify().unwrap();
        std::fs::write(dependency, "export declare const value: number;").unwrap();
        assert!(receipt.live.verify().is_err());
    }

    #[test]
    fn a_worker_report_requires_both_the_private_exit_and_the_frame() {
        let outcome = publish(
            Kind::Lint,
            true,
            "HEAD",
            Some("base"),
            Outcome::new(),
            Publication::Provisional(&Evidence::default()),
        );
        let printed = emit::result(true, "lint", Ok(outcome));
        assert_ne!(printed.exit, 0);
        assert!(serde_json::from_str::<serde_json::Value>(&printed.stdout).is_err());
        assert!(open_provisional(0, printed.stdout.clone(), String::new()).is_err());
        assert!(open_provisional(printed.exit, "{}".to_owned(), String::new()).is_err());
        let (decoded, receipt) =
            open_provisional(printed.exit, printed.stdout, printed.stderr).unwrap();
        assert!(receipt.live.is_empty());
        assert_eq!(decoded.exit, 0);
        assert!(serde_json::from_str::<serde_json::Value>(&decoded.stdout).is_ok());
    }

    #[test]
    fn an_oversized_render_returns_only_an_explicit_overflow_receipt() {
        let report = Outcome::new().field("finding", "\0".repeat(100));
        let out = render(Kind::Lint, true, "HEAD", Some("base"), report, 256);
        assert_eq!(out.exit, 3);
        let doc: serde_json::Value = serde_json::from_str(&out.stdout).unwrap();
        assert_eq!(doc["base"], "base");
        assert_eq!(doc["diagnostics"][0]["code"], "FG9015");
        assert!(doc.get("finding").is_none());

        let report = Outcome::new().text("a".repeat(257));
        let out = render(Kind::Lint, false, "HEAD", Some("base"), report, 256);
        assert_eq!(out.exit, 3);
        assert!(out.stderr.contains("FG9015"));
        assert_eq!(out.stdout, "lint changes from HEAD (base)\n");
    }
}
