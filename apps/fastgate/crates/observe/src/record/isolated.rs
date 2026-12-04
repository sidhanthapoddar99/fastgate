//! Rust-only narrow decoder, placed beside the verdict in its optional recorder cgroup.

mod child;
#[cfg(feature = "test-scratch")]
mod fixture;
mod traffic;
pub use traffic::{TraceTraffic, TraceTrafficReceipt};
mod transport;
mod worker;

use super::{
    STRACE,
    mode::Mode,
    streaming::StreamingProof,
    tracer::{detached_argv, finalization_reason},
};
use crate::{Question, QuestionLog, Unkeyable, trace};
use child::Decoder;
use fastgate_process::{
    ClosedLaunch,
    deadline::MonotonicDeadline,
    process::capture::{RecordedLaunchFacts, RecorderGroup},
};
use nix::{fcntl::OFlag, unistd::pipe2};
use serde::{Deserialize, Serialize};
use std::{
    io,
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::net::UnixStream,
    },
    path::PathBuf,
    process::Stdio,
    time::Instant,
};
use transport::{CASE_LIMIT, CONTROL_LIMIT, Control, PRODUCER_LIMIT};

const COMMAND: &str = "__fastgate-rust-trace-decoder";

/// The approved paths for one Rust producer. The decoder captures their identities before
/// reporting readiness. Cold mount authority belongs to native Clippy and is never sent here.
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RustCargoTraceSetup {
    #[serde(with = "trace::wire_path")]
    pub root: PathBuf,
    #[serde(with = "trace::wire_path")]
    pub cwd: PathBuf,
    #[serde(with = "trace::wire_path::list")]
    pub scratch: Vec<PathBuf>,
    #[serde(with = "trace::wire_path::option")]
    pub home: Option<PathBuf>,
    #[serde(with = "trace::wire_path")]
    pub program: PathBuf,
    #[serde(with = "trace::wire_path")]
    pub workspace: PathBuf,
    #[serde(with = "trace::wire_path::list")]
    pub targets: Vec<PathBuf>,
    pub profile: String,
    pub streaming: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
enum Request {
    Cargo(RustCargoTraceSetup),
    Case {
        #[serde(with = "trace::wire_path")]
        root: PathBuf,
        #[serde(with = "trace::wire_path")]
        cwd: PathBuf,
        #[serde(with = "trace::wire_path")]
        program: PathBuf,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Setup {
    startup: MonotonicDeadline,
    lifetime: MonotonicDeadline,
    request: Request,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Ready {
    cargo_bookkeeping: bool,
    streaming: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Finish {
    exit: Option<i32>,
    deadline: MonotonicDeadline,
    proof: Option<StreamingProof>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    evidence: Result<CaseTraceEvidence, Unkeyable>,
    traffic: Option<TraceTraffic>,
}

/// Evidence from a complete case trace. A mutation-only reply can check peers' writes but
/// cannot certify the case's own inputs.
#[derive(Deserialize, Serialize)]
pub enum CaseTraceEvidence {
    Full(Box<QuestionLog>),
    Mutations(Vec<Question>),
}

/// A private strace pipe and its decoder process in the Rust recorder's memory domain.
pub struct IsolatedTrace {
    writer: OwnedFd,
    control: Control,
    decoder: Decoder,
    mode: Mode,
    streaming: bool,
    limit: usize,
    traffic: TraceTrafficReceipt,
}

impl IsolatedTrace {
    pub fn rust_case(
        group: &RecorderGroup,
        root: PathBuf,
        cwd: PathBuf,
        program: PathBuf,
        launch: ClosedLaunch,
        startup: Instant,
        lifetime: Instant,
    ) -> io::Result<Self> {
        drop(launch);
        Self::start(
            group,
            Request::Case { root, cwd, program },
            startup,
            lifetime,
        )
    }

    pub fn rust_cargo(
        group: &RecorderGroup,
        setup: RustCargoTraceSetup,
        launch: ClosedLaunch,
        deadline: Instant,
    ) -> io::Result<Self> {
        drop(launch);
        Self::start(group, Request::Cargo(setup), deadline, deadline)
    }

    fn start(
        group: &RecorderGroup,
        request: Request,
        startup: Instant,
        lifetime: Instant,
    ) -> io::Result<Self> {
        let startup = startup.min(lifetime);
        if !super::version::supported(STRACE, startup)? {
            return Err(io::Error::other(
                "the supported strace recorder is unavailable",
            ));
        }
        let producer = matches!(request, Request::Cargo(_));
        let want_streaming = matches!(&request, Request::Cargo(cargo) if cargo.streaming);
        let setup = Setup {
            startup: MonotonicDeadline::from_instant(startup).ok_or(io::ErrorKind::InvalidInput)?,
            lifetime: MonotonicDeadline::from_instant(lifetime)
                .ok_or(io::ErrorKind::InvalidInput)?,
            request,
        };
        let (reader, writer) = pipe2(OFlag::O_CLOEXEC)?;
        let (control, worker) = UnixStream::pair()?;
        let mut command = group.command(std::env::current_exe()?)?;
        command
            .arg(COMMAND)
            .env_clear()
            .stdin(Stdio::from(reader))
            .stdout(Stdio::from(OwnedFd::from(worker)));
        #[cfg(feature = "test-scratch")]
        fixture::configure(&mut command, producer);
        let decoder = Decoder::spawn(&mut command)?;
        drop(command);
        let mut control = Control::new(control, startup);
        control.send(&setup, CONTROL_LIMIT)?;
        let ready: Ready = control.receive(CONTROL_LIMIT)?;
        if (!producer && ready.cargo_bookkeeping)
            || ready.streaming != (want_streaming && ready.cargo_bookkeeping)
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Self::ready(writer, control, decoder, ready, producer))
    }

    fn ready(
        writer: OwnedFd,
        control: Control,
        decoder: Decoder,
        ready: Ready,
        producer: bool,
    ) -> Self {
        Self {
            writer,
            control,
            decoder,
            mode: if ready.cargo_bookkeeping {
                Mode::CargoNarrow
            } else {
                Mode::Narrow
            },
            streaming: ready.streaming,
            limit: if producer { PRODUCER_LIMIT } else { CASE_LIMIT },
            traffic: TraceTrafficReceipt::default(),
        }
    }

    pub fn prefix(&self) -> Vec<String> {
        let output = format!(
            "/proc/{}/fd/{}",
            std::process::id(),
            self.writer.as_raw_fd()
        );
        self.mode.rust_argv(STRACE, &output)
    }

    pub fn detached_prefix(&self) -> Vec<String> {
        detached_argv(self.prefix())
    }

    pub fn streaming_cargo(&self) -> bool {
        self.streaming
    }

    pub fn traffic_receipt(&self) -> Option<TraceTrafficReceipt> {
        Some(self.traffic.clone())
    }

    pub fn finish_case(
        self,
        exit: Option<i32>,
        deadline: Instant,
    ) -> Result<CaseTraceEvidence, Unkeyable> {
        if self.limit != CASE_LIMIT {
            return Err(Unkeyable::IncompleteTrace);
        }
        self.finish(exit, deadline, None)
    }

    pub fn finish_cargo(
        self,
        exit: Option<i32>,
        deadline: Instant,
        launch: Option<(&RecordedLaunchFacts, [u8; 32])>,
    ) -> Result<QuestionLog, Unkeyable> {
        if self.limit != PRODUCER_LIMIT || (!self.streaming && launch.is_some()) {
            return Err(Unkeyable::IncompleteTrace);
        }
        let proof = launch
            .map(|(facts, expected)| StreamingProof::capture(facts, expected))
            .transpose()?;
        match self.finish(exit, deadline, proof)? {
            CaseTraceEvidence::Full(log) => Ok(*log),
            CaseTraceEvidence::Mutations(_) => Err(Unkeyable::IncompleteTrace),
        }
    }

    fn finish(
        self,
        exit: Option<i32>,
        deadline: Instant,
        proof: Option<StreamingProof>,
    ) -> Result<CaseTraceEvidence, Unkeyable> {
        let Self {
            writer,
            mut control,
            mut decoder,
            limit,
            traffic,
            ..
        } = self;
        drop(writer);
        let reply = exchange(&mut control, &mut decoder, limit, deadline, exit, proof)
            .map_err(|why| finalization_reason(&why))?;
        if let Some(report) = reply.traffic {
            traffic.record(report);
        }
        reply.evidence
    }
}

fn exchange(
    control: &mut Control,
    decoder: &mut Decoder,
    limit: usize,
    deadline: Instant,
    exit: Option<i32>,
    proof: Option<StreamingProof>,
) -> io::Result<Reply> {
    control.deadline(deadline);
    let deadline_stamp =
        MonotonicDeadline::from_instant(deadline).ok_or(io::ErrorKind::InvalidInput)?;
    control.send(
        &Finish {
            exit,
            deadline: deadline_stamp,
            proof,
        },
        CONTROL_LIMIT,
    )?;
    control.finish_sending()?;
    let reply = control.receive(limit)?;
    control.expect_eof()?;
    decoder.settle(deadline)?;
    Ok(reply)
}

/// Dispatch the internal decoder when entered through the placed recorder helper.
pub fn dispatch_isolated_trace() -> Option<std::process::ExitCode> {
    if std::env::args_os().nth(1)? != COMMAND {
        return None;
    }
    Some(match worker::run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("fastgate: Rust trace decoder refused: {why}");
            std::process::ExitCode::from(125)
        }
    })
}
