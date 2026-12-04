//! Handles one authenticated trace inside the optional cgroup.

use super::{
    CaseTraceEvidence, Finish, Ready, Reply, Request, Setup, TraceTraffic,
    transport::{CASE_LIMIT, CONTROL_LIMIT, Control, PRODUCER_LIMIT, encode},
};
use crate::{CargoBookkeeping, Question, QuestionLog, Unkeyable, trace};
use rustix::{
    fs::{FileType, fstat},
    io::dup,
    net::sockopt::socket_peercred,
    process::{geteuid, getppid},
};
use std::{
    io::{self, BufReader, Read},
    os::unix::net::UnixStream,
    path::PathBuf,
    time::{Duration, Instant},
};

pub(super) fn run() -> io::Result<()> {
    let stream = UnixStream::from(dup(io::stdout())?);
    let peer = socket_peercred(&stream)?;
    let stdin = io::stdin();
    if Some(peer.pid) != getppid()
        || peer.uid != geteuid()
        || FileType::from_raw_mode(fstat(&stdin)?.st_mode) != FileType::Fifo
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let mut control = Control::new(stream, Instant::now() + Duration::from_secs(2));
    let setup: Setup = control.receive(CONTROL_LIMIT)?;
    let startup = setup.startup.instant().ok_or(io::ErrorKind::InvalidInput)?;
    let lifetime = setup
        .lifetime
        .instant()
        .ok_or(io::ErrorKind::InvalidInput)?;
    control.deadline(startup.min(lifetime));
    let prepared = Prepared::new(setup.request)?;
    control.send(&prepared.ready(), CONTROL_LIMIT)?;
    control.deadline(lifetime);
    #[cfg(feature = "test-scratch")]
    let _fixture_memory = super::fixture::reserve()?;
    let mut source = BufReader::new(Counted::new(stdin.lock()));
    let (streaming, limit, parsed) = prepared.read(&mut source);
    let finish: Finish = control.receive(CONTROL_LIMIT)?;
    control.expect_eof()?;
    let until = finish
        .deadline
        .instant()
        .ok_or(io::ErrorKind::InvalidInput)?;
    control.deadline(lifetime.min(until));
    let traffic = source.into_inner().traffic(&parsed);
    let log = finalize(parsed, finish, streaming);
    control.send_frame(encode_reply(log, traffic, limit)?)
}

enum Prepared {
    Cargo {
        root: PathBuf,
        cwd: PathBuf,
        scratch: Vec<PathBuf>,
        bookkeeping: Option<Box<CargoBookkeeping>>,
    },
    Case {
        root: PathBuf,
        cwd: PathBuf,
        helper: PathBuf,
        program: PathBuf,
    },
}

impl Prepared {
    fn new(request: Request) -> io::Result<Self> {
        match request {
            Request::Cargo(setup) => {
                let bookkeeping = setup.home.and_then(|home| {
                    let proof = CargoBookkeeping::capture(home, setup.program)
                        .ok()?
                        .with_filesystem_paths(Some(&setup.workspace), &setup.targets)
                        .with_build_lock_profile(Some(&setup.profile));
                    Some(Box::new(if setup.streaming {
                        proof.with_streaming_producer()
                    } else {
                        proof
                    }))
                });
                Ok(Self::Cargo {
                    root: setup.root,
                    cwd: setup.cwd,
                    scratch: setup.scratch,
                    bookkeeping,
                })
            }
            Request::Case { root, cwd, program } => {
                let helper = std::env::current_exe()?;
                if !program.is_absolute() || program.to_str().is_none() || helper.to_str().is_none()
                {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
                Ok(Self::Case {
                    root,
                    cwd,
                    helper,
                    program,
                })
            }
        }
    }

    fn ready(&self) -> Ready {
        let bookkeeping = match self {
            Self::Cargo { bookkeeping, .. } => bookkeeping.as_deref(),
            Self::Case { .. } => None,
        };
        Ready {
            cargo_bookkeeping: bookkeeping.is_some(),
            streaming: bookkeeping.is_some_and(|proof| proof.streaming_producer),
        }
    }

    fn read(self, source: impl io::BufRead) -> (bool, usize, trace::Parsed) {
        let streaming = self.ready().streaming;
        match self {
            Self::Cargo {
                root,
                cwd,
                scratch,
                bookkeeping,
            } => (
                streaming,
                PRODUCER_LIMIT,
                trace::decode_rust_producer(source, &cwd, root, scratch, bookkeeping.map(|b| *b)),
            ),
            Self::Case {
                root,
                cwd,
                helper,
                program,
            } => (
                false,
                CASE_LIMIT,
                trace::decode_case(source, &cwd, root, helper, program),
            ),
        }
    }
}

fn finalize(
    parsed: trace::Parsed,
    finish: Finish,
    streaming: bool,
) -> Result<QuestionLog, Unkeyable> {
    match (streaming, finish.proof) {
        (true, Some(proof)) => proof.finish(parsed, finish.exit),
        // Without a sampled launch, the ordinary proof can still succeed. It cannot
        // credit writes whose Cargo lineage requires that exact launch.
        (_, None) => parsed.into_questions(finish.exit),
        _ => Err(Unkeyable::IncompleteTrace),
    }
}

fn encode_reply(
    log: Result<QuestionLog, Unkeyable>,
    traffic: Option<TraceTraffic>,
    limit: usize,
) -> io::Result<Vec<u8>> {
    let mut reply = Reply {
        evidence: log.map(|log| CaseTraceEvidence::Full(Box::new(log))),
        traffic,
    };
    let within_retention_limit = match &reply.evidence {
        Ok(CaseTraceEvidence::Full(log)) => log
            .retained_vector_bytes()
            .is_some_and(|bytes| bytes <= limit * 4),
        _ => true,
    };
    if within_retention_limit && let Some(frame) = encode(&reply, limit)? {
        return Ok(frame);
    }
    if let (CASE_LIMIT, Ok(CaseTraceEvidence::Full(log))) = (limit, reply.evidence)
        && let Some(mutations) = project_mutations(*log)
    {
        reply.evidence = Ok(CaseTraceEvidence::Mutations(mutations));
        if let Some(frame) = encode(&reply, limit)? {
            return Ok(frame);
        }
    }
    reply.evidence = Err(Unkeyable::UnsupportedOperation(
        "the Rust decoder evidence exceeds its reply limit".into(),
    ));
    encode(&reply, limit)?.ok_or_else(|| io::ErrorKind::FileTooLarge.into())
}

fn project_mutations(log: QuestionLog) -> Option<Vec<Question>> {
    let max_questions = CASE_LIMIT * 4 / size_of::<Question>();
    let mutations: Vec<_> = log.into_mutations().take(max_questions + 1).collect();
    (mutations.len() <= max_questions).then_some(mutations)
}

struct Counted<R> {
    input: R,
    bytes: u64,
    eof: bool,
}

impl<R: Read> Counted<R> {
    fn new(input: R) -> Self {
        Self {
            input,
            bytes: 0,
            eof: false,
        }
    }

    fn traffic(self, parsed: &trace::Parsed) -> Option<TraceTraffic> {
        let scan = parsed.traffic.as_ref()?;
        Some(TraceTraffic {
            bytes: self.bytes,
            eof: self.eof,
            consumed: scan.consumed as u64,
            parse_wall_ns: scan.parse_wall_ns,
            parse_cpu_ns: scan.parse_cpu_ns,
            drain_wall_ns: scan.drain_wall_ns,
        })
    }
}

impl<R: Read> Read for Counted<R> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let count = self.input.read(bytes)?;
        self.eof |= count == 0 && !bytes.is_empty();
        self.bytes += count as u64;
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Act, Base, Follow, Outcome};

    fn open(path: &str, flags: &str) -> Question {
        Question {
            order: 1,
            pid: 4,
            call: "openat",
            act: Act::Open,
            base: Base::Root,
            path: path.into(),
            flags: flags.into(),
            follow: Follow::Follow,
            outcome: Outcome::Ok,
            kernel: None,
        }
    }

    fn frame(questions: Vec<Question>, outputs: Vec<Question>, limit: usize) -> Reply {
        let log = QuestionLog::from_parts("/repo".into(), "/repo".into(), questions, outputs, 0);
        let traffic = TraceTraffic {
            bytes: 8,
            consumed: 8,
            parse_wall_ns: 1,
            parse_cpu_ns: 1,
            drain_wall_ns: 0,
            eof: true,
        };
        let frame = encode_reply(Ok(log), Some(traffic), limit).unwrap();
        assert!(frame.len() <= limit);
        let reply: Reply = serde_json::from_slice(&frame).unwrap();
        assert!(reply.traffic.unwrap().eof);
        reply
    }

    #[test]
    fn a_large_case_returns_every_successful_mutation_without_a_full_record() {
        let input = open(&"x".repeat(CASE_LIMIT), "O_RDONLY");
        let first = open("/repo/first", "O_RDWR");
        let second = open("/repo/second", "O_WRONLY");
        let mut failed = open("/repo/not-created", "O_CREAT");
        failed.outcome = Outcome::Error("EACCES".into());
        let reply = frame(
            vec![input, first.clone(), failed],
            vec![second.clone()],
            CASE_LIMIT,
        );
        assert!(matches!(
            reply.evidence, Ok(CaseTraceEvidence::Mutations(calls)) if calls == [first, second]
        ));
    }

    #[test]
    fn an_oversized_projection_and_producer_return_refusals_with_traffic() {
        let big = open(&"x".repeat(CASE_LIMIT), "O_RDWR");
        for limit in [CASE_LIMIT, 512] {
            let reply = frame(
                vec![big.clone(), open("/repo/other", "O_RDWR")],
                vec![],
                limit,
            );
            assert!(matches!(
                reply.evidence,
                Err(Unkeyable::UnsupportedOperation(_))
            ));
        }
    }

    #[test]
    fn a_throttled_parser_reports_all_bytes_drained_to_eof() {
        let mut payload = vec![b'a'; 64 * 1024 + 37];
        payload.extend_from_slice(b"\ntrailing bytes that the parser drains\n");
        let mut source = BufReader::new(Counted::new(payload.as_slice()));
        let parsed = trace::decode_case(
            &mut source,
            std::path::Path::new("/p"),
            "/p".into(),
            "/helper".into(),
            "/program".into(),
        );
        let traffic = source.into_inner().traffic(&parsed).unwrap();
        assert!(traffic.eof);
        assert_eq!(traffic.bytes, payload.len() as u64);
        assert!(traffic.consumed <= 64 * 1024);
        assert!(traffic.consumed < traffic.bytes);
        assert!(matches!(
            parsed.into_questions(Some(0)),
            Err(Unkeyable::UnsupportedOperation(why)) if why.contains("trace single-line limit")
        ));
    }
}
