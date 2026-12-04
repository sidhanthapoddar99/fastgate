//! Reads strace's stream under its caps and decides whether the whole tree was seen.

use super::{Parsed, WriteEvidence, question::Asked};
use std::{
    io::{self, BufRead},
    path::{Path, PathBuf},
};

mod case;

const LINE_LIMIT: usize = 64 * 1024;
pub(crate) const TRACE_LIMIT: usize = 128 * 1024 * 1024;
const PATH_LIMIT: usize = 100_000;
/// The questions one narrow log may hold. Past it the trace is incomplete.
const QUESTION_LIMIT: usize = 1_000_000;

#[cfg(test)]
pub(crate) fn read(source: impl BufRead, root: &Path, scratch: Option<PathBuf>) -> Parsed {
    decode(source, root, scratch, None, false, None)
}

pub(crate) fn decode(
    source: impl BufRead,
    root: &Path,
    scratch: Option<PathBuf>,
    boundary: Option<(PathBuf, PathBuf)>,
    record_writes: bool,
    ordinary: Option<crate::ordinary::Observing>,
) -> Parsed {
    let parsed = Parsed {
        scratch,
        ordinary,
        protected: boundary.is_some(),
        boundary,
        writes: record_writes.then(WriteEvidence::default),
        ..Parsed::default()
    };
    settle(source, root, parsed, None)
}

/// Reads a closed launch's stream into its question log. `cwd` is where the first process
/// started, `root` the checkout the log is for, and `scratch` the directories the unit's tools
/// keep their own work in, where the run may rewrite what an earlier run left.
pub(crate) fn decode_narrow(
    source: impl BufRead,
    cwd: &Path,
    root: PathBuf,
    scratch: Vec<PathBuf>,
    private_scratch: Option<super::PrivateScratch>,
    cargo: Option<crate::CargoBookkeeping>,
) -> Parsed {
    let parsed = Parsed {
        questions: Some(
            Asked::new(root, cwd.to_owned(), scratch, cargo).with_private_scratch(private_scratch),
        ),
        ..Parsed::default()
    };
    settle(source, cwd, parsed, None)
}

pub(crate) fn decode_case(
    source: impl BufRead,
    cwd: &Path,
    root: PathBuf,
    helper: PathBuf,
    program: PathBuf,
) -> Parsed {
    let parsed = Parsed {
        questions: Some(Asked::new(root, cwd.to_owned(), Vec::new(), None)),
        ..Parsed::default()
    };
    settle(
        source,
        cwd,
        parsed,
        Some(case::Bootstrap::new(helper, program)),
    )
}

fn settle(
    mut source: impl BufRead,
    root: &Path,
    mut parsed: Parsed,
    mut bootstrap: Option<case::Bootstrap>,
) -> Parsed {
    let read = consume(&mut source, &mut parsed, |parsed, text, total| {
        let Some(pending) = &mut bootstrap else {
            return parsed.line(text, total, root);
        };
        if !pending.observe(text)? {
            return Some(());
        }
        parsed.line(text, total, root)?;
        parsed.questions.as_mut()?.mark_case_payload(total as u64)?;
        bootstrap = None;
        Some(())
    });
    let read_failed = read.is_err();
    if read_failed
        || parsed.primary_exit.is_none()
        || parsed.boundary.is_some()
        || !parsed.live.is_empty()
        || !parsed.pending.is_empty()
        || !parsed.early.is_empty()
        || !parsed.spawned.is_subset(&parsed.exited)
        || (parsed.follows_children() && parsed.exited.iter().any(|&pid| !parsed.known_pid(pid)))
    {
        parsed.incomplete();
        if parsed.explains_gaps() && parsed.gap.is_none() {
            let reason = if read_failed {
                "the trace stream"
            } else if !parsed.early.is_empty() {
                "a child whose creation event was missing"
            } else if !parsed.pending.is_empty() {
                "a syscall without a matching return"
            } else {
                "a process whose exit status was missing"
            };
            parsed.gap = Some(reason.into());
        }
    }
    // Keep draining even on overflow so recording does not stop the workload.
    match (read, io::copy(&mut source, &mut io::sink())) {
        (Ok(0), Ok(0)) => parsed.empty_stream = true,
        (_, Err(_)) => parsed.incomplete(),
        _ => {}
    }
    parsed
}

fn consume(
    source: &mut impl BufRead,
    parsed: &mut Parsed,
    mut event: impl FnMut(&mut Parsed, &str, usize) -> Option<()>,
) -> io::Result<usize> {
    let mut total = 0;
    let mut line = Vec::new();
    loop {
        let available = source.fill_buf()?;
        if available.is_empty() {
            if !line.is_empty() {
                parsed.incomplete();
            }
            return Ok(total);
        }
        let newline = available.iter().position(|&b| b == b'\n');
        let count = newline.map_or(available.len(), |i| i + 1);
        total += count;
        if total > TRACE_LIMIT || line.len() + count > LINE_LIMIT {
            parsed.incomplete();
            return Ok(total);
        }
        line.extend_from_slice(&available[..count]);
        source.consume(count);
        if newline.is_some() {
            if std::str::from_utf8(&line[..line.len() - 1])
                .ok()
                .and_then(|text| event(parsed, text, total))
                .is_none()
            {
                parsed.incomplete();
            }
            if over_limit(parsed) {
                parsed.incomplete();
                return Ok(total);
            }
            line.clear();
        }
    }
}

fn over_limit(parsed: &Parsed) -> bool {
    parsed.accesses.len() > PATH_LIMIT
        || parsed
            .writes
            .as_ref()
            .is_some_and(|writes| writes.paths.len() > PATH_LIMIT)
        || parsed
            .questions
            .as_ref()
            .is_some_and(|asked| asked.len() > QUESTION_LIMIT)
}
