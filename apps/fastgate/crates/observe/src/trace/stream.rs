//! Reads strace's stream under its caps and decides whether the whole tree was seen.

use super::{Parsed, WriteEvidence, question::Asked};
use std::{
    io::{self, BufRead},
    path::{Path, PathBuf},
    time::Instant,
};

mod case;

const LINE_LIMIT: usize = 64 * 1024;
pub(crate) const TRACE_LIMIT: usize = 128 * 1024 * 1024;
// A cold full Rust producer emitted 448,140,280 bytes. Round twice its volume
// up to 1 GiB, while keeping all limits on retained decoder state independent.
const RUST_PRODUCER_TRACE_LIMIT: usize = 1024 * 1024 * 1024;
const PATH_LIMIT: usize = 100_000;
/// The questions one narrow log may hold. Past it the trace is incomplete.
const QUESTION_LIMIT: usize = 1_000_000;

#[derive(Clone, Copy)]
struct Limits {
    bytes: usize,
    line: usize,
    paths: usize,
    questions: usize,
}

const LIMITS: Limits = Limits {
    bytes: TRACE_LIMIT,
    line: LINE_LIMIT,
    paths: PATH_LIMIT,
    questions: QUESTION_LIMIT,
};

#[derive(Debug, Default)]
pub(crate) struct Scan {
    pub consumed: usize,
    pub parse_wall_ns: u64,
    pub parse_cpu_ns: u64,
    pub drain_wall_ns: u64,
}

fn wall_ns(since: Instant) -> u64 {
    since.elapsed().as_nanos().try_into().unwrap_or(u64::MAX)
}

fn thread_cpu_ns() -> u64 {
    use rustix::time::{ClockId, clock_gettime};
    let time = clock_gettime(ClockId::ThreadCPUTime);
    let seconds = u64::try_from(time.tv_sec).unwrap_or_default();
    let nanos = u64::try_from(time.tv_nsec).unwrap_or_default();
    seconds.saturating_mul(1_000_000_000).saturating_add(nanos)
}

#[derive(Debug)]
enum Stop {
    Eof,
    Limit { kind: Limit, byte: usize },
}

#[derive(Debug)]
enum Limit {
    Bytes,
    Line,
    Paths,
    Questions,
}

impl Limit {
    fn name(&self) -> &'static str {
        match self {
            Self::Bytes => "trace byte limit",
            Self::Line => "trace single-line limit",
            Self::Paths => "trace path limit",
            Self::Questions => "trace question limit",
        }
    }
}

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
    decode_narrow_with_limits(source, cwd, root, scratch, private_scratch, cargo, LIMITS)
}

pub(crate) fn decode_rust_producer(
    source: impl BufRead,
    cwd: &Path,
    root: PathBuf,
    scratch: Vec<PathBuf>,
    cargo: Option<crate::CargoBookkeeping>,
) -> Parsed {
    let limits = if cargo.as_ref().is_some_and(|proof| proof.streaming_producer) {
        Limits {
            bytes: RUST_PRODUCER_TRACE_LIMIT,
            ..LIMITS
        }
    } else {
        LIMITS
    };
    decode_narrow_with_limits(source, cwd, root, scratch, None, cargo, limits)
}

fn decode_narrow_with_limits(
    source: impl BufRead,
    cwd: &Path,
    root: PathBuf,
    scratch: Vec<PathBuf>,
    private_scratch: Option<super::PrivateScratch>,
    cargo: Option<crate::CargoBookkeeping>,
    limits: Limits,
) -> Parsed {
    let streaming = cargo.as_ref().is_some_and(|proof| proof.streaming_producer);
    let parsed = Parsed {
        questions: Some(
            Asked::new(root, cwd.to_owned(), scratch, cargo).with_private_scratch(private_scratch),
        ),
        traffic: streaming.then(Scan::default),
        ..Parsed::default()
    };
    settle_with_limits(source, cwd, parsed, None, limits)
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
        traffic: Some(Scan::default()),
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
    source: impl BufRead,
    root: &Path,
    parsed: Parsed,
    bootstrap: Option<case::Bootstrap>,
) -> Parsed {
    settle_with_limits(source, root, parsed, bootstrap, LIMITS)
}

fn settle_with_limits(
    mut source: impl BufRead,
    root: &Path,
    mut parsed: Parsed,
    mut bootstrap: Option<case::Bootstrap>,
    limits: Limits,
) -> Parsed {
    let start = parsed
        .traffic
        .as_ref()
        .map(|_| (Instant::now(), thread_cpu_ns()));
    let mut consumed = 0;
    let read = consume(
        &mut source,
        &mut parsed,
        limits,
        &mut consumed,
        |parsed, text, total| {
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
        },
    );
    if let Some(((wall, cpu), scan)) = start.zip(parsed.traffic.as_mut()) {
        scan.consumed = consumed;
        scan.parse_cpu_ns = thread_cpu_ns().saturating_sub(cpu);
        scan.parse_wall_ns = wall_ns(wall);
    }
    let read_failed = read.is_err();
    if read_failed
        || matches!(read, Ok(Stop::Limit { .. }))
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
            let reason = match &read {
                Err(_) => "the trace stream".into(),
                Ok(Stop::Limit { kind, byte }) => {
                    format!("the {} was exceeded at byte {byte}", kind.name())
                }
                Ok(Stop::Eof) if !parsed.early.is_empty() => missing_birth(&parsed.early),
                Ok(Stop::Eof) if !parsed.pending.is_empty() => {
                    "a syscall without a matching return".into()
                }
                Ok(Stop::Eof) => "a process whose exit status was missing".into(),
            };
            parsed.gap = Some(reason);
        }
    }
    // Keep draining even on overflow so recording does not stop the workload.
    let drain_start = start.map(|_| Instant::now());
    match (read, io::copy(&mut source, &mut io::sink())) {
        (Ok(Stop::Eof), Ok(0)) => parsed.empty_stream = consumed == 0,
        (_, Err(_)) => parsed.incomplete(),
        _ => {}
    }
    if let Some((since, scan)) = drain_start.zip(parsed.traffic.as_mut()) {
        scan.drain_wall_ns = wall_ns(since);
    }
    parsed
}

fn missing_birth(events: &super::early::Events) -> String {
    let reason = "a child whose creation event was missing";
    events.first_missing().map_or_else(
        || reason.into(),
        |(pid, offset)| format!("{reason} (pid {pid}, first event ends at byte {offset})"),
    )
}

fn consume(
    source: &mut impl BufRead,
    parsed: &mut Parsed,
    limits: Limits,
    consumed: &mut usize,
    mut event: impl FnMut(&mut Parsed, &str, usize) -> Option<()>,
) -> io::Result<Stop> {
    let mut line = Vec::new();
    loop {
        let available = source.fill_buf()?;
        if available.is_empty() {
            if !line.is_empty() {
                parsed.incomplete();
            }
            return Ok(Stop::Eof);
        }
        let newline = available.iter().position(|&b| b == b'\n');
        let count = newline.map_or(available.len(), |i| i + 1);
        let total = *consumed + count;
        if total > limits.bytes {
            return Ok(Stop::Limit {
                kind: Limit::Bytes,
                byte: total,
            });
        }
        if line.len() + count > limits.line {
            return Ok(Stop::Limit {
                kind: Limit::Line,
                byte: total,
            });
        }
        line.extend_from_slice(&available[..count]);
        source.consume(count);
        *consumed = total;
        if newline.is_some() {
            if std::str::from_utf8(&line[..line.len() - 1])
                .ok()
                .and_then(|text| event(parsed, text, total))
                .is_none()
            {
                parsed.incomplete();
            }
            if let Some(kind) = exceeded(parsed, limits) {
                return Ok(Stop::Limit { kind, byte: total });
            }
            line.clear();
        }
    }
}

fn exceeded(parsed: &Parsed, limits: Limits) -> Option<Limit> {
    if parsed.accesses.len() > limits.paths
        || parsed
            .writes
            .as_ref()
            .is_some_and(|writes| writes.paths.len() > limits.paths)
    {
        return Some(Limit::Paths);
    }
    parsed
        .questions
        .as_ref()
        .is_some_and(|asked| asked.len() > limits.questions)
        .then_some(Limit::Questions)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_byte_limit_does_not_report_a_later_birth_as_missing() {
        let before_birth = concat!(
            "1 execve(\"/bin/sh\", [...], 0x0) = 0\n",
            "1 vfork( <unfinished ...>\n",
            "2 openat(AT_FDCWD</p>, \"child\", O_RDONLY) = -1 ENOENT\n",
        );
        let after_birth = concat!(
            "1 <... vfork resumed>) = 2\n",
            "2 +++ exited with 0 +++\n",
            "1 +++ exited with 0 +++\n",
        );
        let stream = format!("{before_birth}{after_birth}");
        let root = Path::new("/p");
        let decode = |limits| {
            let parsed = Parsed {
                questions: Some(Asked::new(
                    root.to_owned(),
                    root.to_owned(),
                    Vec::new(),
                    None,
                )),
                traffic: Some(Scan::default()),
                ..Parsed::default()
            };
            settle_with_limits(stream.as_bytes(), root, parsed, None, limits)
        };
        let complete = decode(LIMITS);
        assert_eq!(complete.traffic.as_ref().unwrap().consumed, stream.len());
        assert!(complete.into_questions(Some(0)).is_ok());

        let capped = decode(Limits {
            bytes: before_birth.len(),
            ..LIMITS
        });
        assert_eq!(
            capped.traffic.as_ref().unwrap().consumed,
            before_birth.len()
        );
        assert!(matches!(
            capped.into_questions(Some(0)),
            Err(crate::Unkeyable::UnsupportedOperation(why)) if why.contains("trace byte limit")
        ));
    }
}
