//! Bound the report at the worker handoff, including what its file descriptors can hold.

use super::super::comparison;
use super::{fault, report_fault};
use crate::frame::{
    emit,
    spec::{Failure, Outcome},
};
use fast_gate_diag::{Diagnostic, codes::lint as code};
use fast_gate_process::process::capture::MAX_OUTPUT;
use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};
use std::fs::File;
use std::io::{Read, Seek};

pub(super) const LIMIT: usize = MAX_OUTPUT;

pub(in super::super) fn publish(
    json: bool,
    reference: &str,
    base: Option<&str>,
    outcome: Outcome,
) -> Outcome {
    let printed = emit::result(json, "lint", Ok(outcome));
    let printed = if printed.stdout.len() >= LIMIT || printed.stderr.len() >= LIMIT {
        let overflow = comparison(reference, base, "").diagnostic(too_large());
        emit::result(json, "lint", Ok(overflow))
    } else {
        printed
    };
    Outcome::supervised(printed)
}

pub(super) struct Capture {
    file: File,
    capacity: usize,
}

impl Capture {
    pub(super) fn new(capacity: usize) -> Result<Self, Failure> {
        let fd = memfd_create(
            c"fast-gate-lint-report",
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
                "the lint worker's report ended before its recorded size",
            ));
        }
        Ok(contents)
    }
}

fn too_large() -> Diagnostic {
    Diagnostic::error(
        &code::REPORT_LIMIT,
        "the lint worker's report exceeds the output limit",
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
}
