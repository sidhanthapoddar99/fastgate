//! Bound the report at the worker handoff, including what its file descriptors can hold.

use super::super::{
    Kind,
    cache::{Pending, wire},
    comparison,
    fifo::FifoProof,
};
use super::{fault, report_fault};
use crate::frame::{
    emit::{self, Printed},
    spec::{Failure, Outcome},
};
use fastgate_diag::{Diagnostic, codes::lint as code};
use fastgate_lint::inputs::receipt::FileReceipt;
use fastgate_observe::ordinary::InputStamp;
use fastgate_process::process::capture::MAX_OUTPUT;
use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};
use std::fs::File;
use std::io::{Read, Seek};

pub(super) const LIMIT: usize = MAX_OUTPUT;

/// The private receipt cannot be mistaken for a public exit or report.
const EXIT_BASE: u8 = 64;
pub(super) const PROVISIONAL_PASS: i32 = EXIT_BASE as i32;
const PREFIX: &str = "fastgate provisional native check\n";

pub(in super::super) enum Publication<'a> {
    Public,
    Provisional(&'a Evidence),
}

#[derive(Default)]
pub(in super::super) struct Evidence {
    pub live: FileReceipt,
    pub cache: Vec<Pending>,
    pub fifo: FifoProof,
    pub defer_warm: bool,
    pub fresh_work: bool,
}

#[derive(serde::Serialize)]
struct Encoded<'a> {
    live: &'a FileReceipt,
    cache: Vec<Pending<usize>>,
    stamps: Vec<&'a InputStamp>,
    fifo: FifoProof,
    defer_warm: bool,
    fresh_work: bool,
}

#[derive(serde::Deserialize)]
struct Decoded {
    live: FileReceipt,
    cache: Vec<Pending<usize>>,
    stamps: Vec<InputStamp>,
    fifo: FifoProof,
    defer_warm: bool,
    #[serde(default)]
    fresh_work: bool,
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
    let decoded: Decoded = serde_json::from_str(receipt)
        .map_err(|_| fault("the native check worker supplied unreadable input evidence"))?;
    let receipt = Evidence {
        live: decoded.live,
        cache: wire::decode(decoded.cache, &decoded.stamps).map_err(fault)?,
        fifo: decoded.fifo,
        defer_warm: decoded.defer_warm,
        fresh_work: decoded.fresh_work,
    };
    Ok((
        Printed {
            signal: None,
            run_document: None,
            exit,
            stdout: body.to_owned(),
            stderr,
        },
        receipt,
    ))
}

pub(in super::super) fn text(
    kind: Kind,
    results: &[fastgate_lint::UnitResult],
) -> fastgate_diag::Result<String> {
    let mut writer = emit::Bounded::new(LIMIT);
    fastgate_lint::report::write_text(&mut writer, results, kind.name())
        .map_err(|_| Box::new(too_large()))?;
    writer.finish().map_err(|_| Box::new(too_large()))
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
    let (mut text, outcome) = match fit_evidence(receipt, LIMIT / 2) {
        Some((text, false)) => (text, outcome),
        Some((text, true)) => (
            text,
            outcome.diagnostic(Diagnostic::warning(
                &code::REPORT_LIMIT,
                "a new typecheck pass was too large to save",
            )),
        ),
        None => (
            fit_evidence(&Evidence::default(), LIMIT / 2)
                .expect("empty native evidence fits")
                .0,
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

fn fit_evidence(evidence: &Evidence, limit: usize) -> Option<(String, bool)> {
    let mut records: Vec<_> = evidence.cache.iter().collect();
    loop {
        let (cache, stamps) = wire::encode(records.iter().copied());
        let frame = Encoded {
            live: &evidence.live,
            cache,
            stamps,
            fifo: evidence.fifo,
            defer_warm: evidence.defer_warm,
            fresh_work: evidence.fresh_work,
        };
        let mut writer = emit::Bounded::new(limit);
        if serde_json::to_writer(&mut writer, &frame).is_ok()
            && let Ok(text) = writer.finish()
        {
            return Some((text, records.len() != evidence.cache.len()));
        }
        // A fresh pass is useful without saving a cache entry. Hits and dissent must still carry
        // their proof through publication.
        let (index, _) = records
            .iter()
            .enumerate()
            .filter_map(|(index, record)| wire::optional_size(record).map(|size| (index, size)))
            .max_by_key(|(_, size)| *size)?;
        records.remove(index);
    }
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

pub(super) struct Capture {
    file: File,
    capacity: usize,
}

impl Capture {
    pub(super) fn new(capacity: usize) -> Result<Self, Failure> {
        let fd = memfd_create(
            c"fastgate-lint-report",
            MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
        )
        .map_err(report_fault)?;
        let file = File::from(fd);
        file.set_len(capacity as u64).map_err(report_fault)?;
        fcntl_add_seals(&file, SealFlags::GROW | SealFlags::SHRINK | SealFlags::SEAL)
            .map_err(report_fault)?;
        Ok(Self { file, capacity })
    }

    pub(super) fn writer(&self) -> Result<File, Failure> {
        self.file.try_clone().map_err(report_fault)
    }

    /// After retirement, the writer's shared offset identifies the bytes actually written.
    pub(super) fn read(&mut self) -> Result<String, Failure> {
        let length = self.file.stream_position().map_err(report_fault)?;
        if length >= self.capacity as u64 {
            return Err(too_large().into());
        }
        self.file.rewind().map_err(report_fault)?;
        let mut contents = String::with_capacity(length as usize);
        (&mut self.file)
            .take(length)
            .read_to_string(&mut contents)
            .map_err(report_fault)?;
        if contents.len() as u64 != length {
            return Err(fault(
                "the native check worker's report ended before its recorded size",
            ));
        }
        Ok(contents)
    }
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
        assert!(writer.write_all(b"9").is_err());
        assert_eq!(writer.metadata().unwrap().len(), 8);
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
    fn a_large_new_cache_pass_cannot_displace_hit_or_dissent_evidence() {
        let proof = |unit: &str| {
            serde_json::json!({
                "unit": unit, "launch": { "paths": [], "trees": [] }, "inputs": [], "reset": null,
            })
        };
        let mut evidence = Evidence {
            cache: serde_json::from_value(serde_json::json!([
                { "Hit": proof("hit") },
                { "Disable": proof("dissent") },
                { "Pass": {
                    "proof": proof(&"a".repeat(4096)),
                    "selector": "selector", "origin": "origin",
                    "coverage": { "files": 1, "checked": 1 },
                } },
            ]))
            .unwrap(),
            ..Evidence::default()
        };
        let (frame, skipped) = fit_evidence(&evidence, 512).unwrap();
        assert!(skipped);
        let decoded: Decoded = serde_json::from_str(&frame).unwrap();
        assert!(matches!(
            decoded.cache.as_slice(),
            [Pending::Hit(_), Pending::Disable(_)]
        ));
        evidence.cache.truncate(2);
        assert!(fit_evidence(&evidence, frame.len()).is_none());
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
