//! How a capture starts its workload: inheriting the descriptors fastgate leaves open across exec,
//! or closed, for a recorder that must see every input the workload opens.

use super::compiler::Compiler;
use super::facts::{Probe, Sample};
use super::{
    ByteBudget, CaptureOutput, Failed, Gate, Output, RecordedLaunchFacts, Session, WorkCheck,
};
use crate::process::scope::{self, ClosedLaunch, Descriptors};
use std::ffi::OsStr;
use std::io;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Takes the token of one closed launch and gives back the words that go before the tool, such as
/// a tracer's own command line. An error stops the capture before anything starts.
pub type Recorder<'r> = dyn FnMut(ClosedLaunch) -> Result<Vec<String>, String> + 'r;

/// Holds a traced helper at its empty stdin pipe until a streaming launcher measures it.
pub struct HeldLaunch {
    probe: Probe,
    sample: Sample,
}

impl HeldLaunch {
    pub fn prepare(words: &mut Vec<String>, command: &Command, isolated: bool) -> io::Result<Self> {
        let sample = Sample::default();
        let probe =
            held_probe(words, sample.clone(), command, isolated, false).ok_or_else(|| {
                super::lock(&sample)
                    .take()
                    .and_then(Result::err)
                    .unwrap_or_else(|| io::Error::other("the recorded launch could not be held"))
            })?;
        Ok(Self { probe, sample })
    }

    pub fn measure(
        self,
        leader: u32,
        deadline: std::time::Instant,
    ) -> io::Result<RecordedLaunchFacts> {
        self.probe.measure(leader, deadline);
        super::lock(&self.sample)
            .take()
            .ok_or_else(|| io::Error::other("the recorded launch was not sampled"))?
    }
}

fn held_probe(
    words: &mut Vec<String>,
    sample: Sample,
    command: &Command,
    isolated: bool,
    detached: bool,
) -> Option<Probe> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let tag = format!(
        "fastgate-launch-facts-{}",
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    Probe::add(words, tag, sample, command, isolated, detached)
}

/// The captures of a session that start closed: empty stdin, fastgate's own pipes on stdout and
/// stderr, and no other descriptor, checked through `/proc` before the workload starts.
/// Each capture hands its own token to the recorder.
pub struct Recorded<'s, 'r> {
    session: &'s Session,
    recorder: &'r mut Recorder<'r>,
    detached: bool,
    streaming: bool,
    sample: Option<Sample>,
}

impl Session {
    /// Captures through this session that start closed, each behind the recorder's words.
    pub fn recorded<'s, 'r>(&'s self, recorder: &'r mut Recorder<'r>) -> Recorded<'s, 'r> {
        Recorded {
            session: self,
            recorder,
            detached: false,
            streaming: false,
            sample: None,
        }
    }

    /// Start a native recorder in a new session without a controlling terminal.
    pub fn recorded_native<'s, 'r>(&'s self, recorder: &'r mut Recorder<'r>) -> Recorded<'s, 'r> {
        Recorded {
            detached: true,
            ..self.recorded(recorder)
        }
    }
}

impl Recorded<'_, '_> {
    /// Measure the recorded launch before releasing the tool. The tool still receives empty
    /// stdin, and unavailable evidence does not invalidate its own report.
    pub fn with_launch_facts(mut self) -> Self {
        self.sample = Some(Sample::default());
        self
    }

    /// Measure a held streaming launch, binding the helper to its full payload argv.
    pub fn with_streaming_launch_facts(mut self) -> Self {
        self.streaming = true;
        self.sample = Some(Sample::default());
        self
    }

    pub fn take_launch_facts(&mut self) -> Option<io::Result<RecordedLaunchFacts>> {
        super::lock(self.sample.as_ref()?).take()
    }

    /// [`Session::run_checked`], started closed. A closed workload reads no input.
    pub fn run_checked(
        &mut self,
        command: &Command,
        isolated: bool,
        limit: Duration,
        bytes: impl Into<ByteBudget>,
        check: Option<WorkCheck<'_>>,
    ) -> Result<Output, Failed> {
        let launch = self.closed(command, isolated)?;
        self.session.run_with_gate(
            command,
            launch,
            limit,
            CaptureOutput::Bounded(bytes.into()),
            Gate::Standard(check),
        )
    }

    /// [`Session::run_compiler`], started closed. `checker_arg` counts from the tool's program,
    /// as there; the recorder's words before it are counted here.
    pub fn run_compiler(
        &mut self,
        command: &Command,
        limit: Duration,
        bytes: ByteBudget,
        check: WorkCheck<'_>,
        cpu: &dyn super::CompilerCpu,
        checker_arg: usize,
    ) -> Result<Output, Failed> {
        let launch = self.closed(command, false)?;
        self.session.run_with_gate(
            command,
            launch,
            limit,
            CaptureOutput::Bounded(bytes),
            Gate::Compiler(Compiler {
                check,
                cpu,
                checker_arg,
            }),
        )
    }

    fn closed(&mut self, command: &Command, isolated: bool) -> Result<Launch, Failed> {
        if let Some(sample) = self.sample.as_ref() {
            *super::lock(sample) = None;
        }
        let mut words = (self.recorder)(ClosedLaunch::issue()).map_err(Failed::Start)?;
        let facts = self.sample.as_ref().and_then(|sample| {
            if !self.detached && !self.streaming {
                *super::lock(sample) = Some(Err(io::Error::other(
                    "launch facts require a detached native capture",
                )));
                return None;
            }
            let mut probe =
                held_probe(&mut words, sample.clone(), command, isolated, self.detached)?;
            if self.streaming && !self.detached {
                probe.require_exact_streaming_payload(command);
            }
            Some(probe)
        });
        Ok(Launch::Closed {
            isolated,
            words,
            detached: self.detached,
            facts,
        })
    }
}

/// One capture's start.
pub(super) enum Launch {
    /// The workload inherits what fastgate leaves open across exec, and reads `input` on stdin.
    Inherited { isolated: bool, input: Vec<u8> },
    /// The workload starts closed, after the recorder's `words`.
    Closed {
        isolated: bool,
        words: Vec<String>,
        detached: bool,
        facts: Option<Probe>,
    },
}

impl Launch {
    /// A plain start: inherited descriptors and no input.
    pub(super) fn inherited() -> Self {
        Self::Inherited {
            isolated: false,
            input: Vec::new(),
        }
    }

    /// A closed launch checks that stdout and stderr are pipes, so output redirected anywhere else
    /// is refused here with its reason, never started with inherited descriptors instead.
    pub(super) fn admits(&self, output: &CaptureOutput<'_>) -> Result<(), Failed> {
        match (self, output) {
            (Self::Closed { .. }, CaptureOutput::Redirected(..)) => Err(Failed::Start(
                "a recorded capture must start closed, with fastgate's own pipes on stdout and \
                 stderr, so its output cannot be redirected"
                    .into(),
            )),
            _ => Ok(()),
        }
    }

    pub(super) fn detached(&self) -> bool {
        matches!(self, Self::Closed { detached: true, .. })
    }

    /// The launcher for `command`: the startup shell, in `slice` when there is one, then this
    /// launch's words, then the tool. The tool's variables ride past the shell under carrier names.
    pub(super) fn command(
        &self,
        command: &Command,
        slice: Option<&scope::Slice>,
        marker: &Path,
        checker_arg: Option<usize>,
    ) -> Result<Command, Failed> {
        let (kept, removed) = carried(command)?;
        let names: Vec<_> = kept.iter().map(|(name, _)| *name).collect();
        let environment = self.environment(&removed, checker_arg);
        let prefix =
            scope::startup_prefix(slice, marker, &names, environment).map_err(Failed::Start)?;
        let mut child = if self.detached() {
            // setsid execs in place when its caller is not already a group leader.
            let mut child = Command::new("/usr/bin/setsid");
            child.arg("--").args(&prefix);
            child
        } else {
            let mut child = Command::new(&prefix[0]);
            child.args(&prefix[1..]).process_group(0);
            child
        };
        child
            .args(self.words())
            .arg(command.get_program())
            .args(command.get_args());
        if let Some(cwd) = command.get_current_dir() {
            child.current_dir(cwd);
        }
        for (index, (_, value)) in kept.into_iter().enumerate() {
            child.env(format!("FASTGATE_GUARD_V_{index}"), value);
        }
        child
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        Ok(child)
    }

    /// The startup shell's settings for this launch, with `checker_arg` moved past the words.
    fn environment<'a>(
        &self,
        removed: &'a [&'a str],
        checker_arg: Option<usize>,
    ) -> scope::Environment<'a> {
        let (isolated, descriptors, shift) = match self {
            Self::Inherited { isolated, .. } => (*isolated, Descriptors::Inherit, 0),
            Self::Closed {
                isolated,
                words,
                facts,
                ..
            } => {
                let descriptors = if facts.is_some() {
                    Descriptors::Pipes
                } else {
                    Descriptors::NullInput
                };
                (*isolated, descriptors, words.len())
            }
        };
        scope::Environment {
            isolated,
            removed,
            descriptors,
            compiler_checker_arg: checker_arg.map(|index| index + shift),
        }
    }

    fn words(&self) -> &[String] {
        match self {
            Self::Inherited { .. } => &[],
            Self::Closed { words, .. } => words,
        }
    }

    /// The bytes written to the workload's stdin. A closed workload receives no bytes.
    pub(super) fn into_input(self) -> Vec<u8> {
        match self {
            Self::Inherited { input, .. } => input,
            Self::Closed { .. } => Vec::new(),
        }
    }

    pub(super) fn measure(
        &self,
        leader: u32,
        deadline: Instant,
        limit: Duration,
    ) -> Result<(), Failed> {
        if let Self::Closed {
            facts: Some(probe), ..
        } = self
        {
            probe.measure(leader, deadline);
            if Instant::now() >= deadline {
                return Err(Failed::Timeout(limit));
            }
        }
        Ok(())
    }
}

/// The tool's variables to set, and those to remove, by names the startup shell can carry.
type Carried<'c> = (Vec<(&'c str, &'c OsStr)>, Vec<&'c str>);

fn carried(command: &Command) -> Result<Carried<'_>, Failed> {
    let mut kept = Vec::new();
    let mut removed = Vec::new();
    for (key, value) in command.get_envs() {
        let name = key
            .to_str()
            .filter(|name| scope::valid_name(name))
            .ok_or_else(|| {
                Failed::Start("a tool environment key cannot be carried into the launcher".into())
            })?;
        match value {
            Some(value) => kept.push((name, value)),
            None => removed.push(name),
        }
    }
    Ok((kept, removed))
}
