//! A trusted fastgate process in a run Job of its own. The child puts itself in the Job before it
//! does anything else and then waits on its standard input for the start line, so this process
//! checks that the child is in the Job before anything runs there, and a caller can record the
//! tree first. The child starts in a new process group, so the console's Ctrl-C reaches only the
//! process that started it.

use super::{Identity, Retirement, Streams, Usage};
use crate::isolation::job::os::{Asked, Job, os_error};
use crate::isolation::job::start::{GATE_LINE, RUN_JOB_ENV};
use crate::isolation::job::{is_run_job_name, run_job_name};
use fastgate_base::process::Birth;
use firehazard::process;
use std::{
    ffi::{OsStr, OsString},
    io::{self, Write},
    os::windows::process::{CommandExt, ExitStatusExt},
    process::{ChildStdin, Command, ExitCode, ExitStatus},
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};

const HELPER: &str = "__fastgate-supervised";
const TICK: Duration = Duration::from_millis(5);
const START_WAIT: Duration = Duration::from_secs(6);
/// Starts a process in a new process group, which Ctrl-C does not reach.
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

pub(super) struct Tree {
    job: Job,
    identity: Identity,
    exit: Receiver<io::Result<ExitStatus>>,
    ended: Option<ExitStatus>,
    gate: Option<ChildStdin>,
}

fn nonce() -> io::Result<String> {
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).map_err(|error| io::Error::other(error.to_string()))?;
    let mut text = String::new();
    fastgate_base::hex::push(&mut text, nonce);
    Ok(text)
}

impl Tree {
    /// Starts `command`, which must be this fastgate executable, in a new run Job named for
    /// `registration`, holding at most `memory` of commit, and waits until the child is in it.
    /// The child waits for [`Tree::release`].
    pub(super) fn spawn(
        command: &mut Command,
        registration: &str,
        memory: Option<u64>,
    ) -> io::Result<(Self, Streams)> {
        if command.get_program() != std::env::current_exe()?.as_os_str() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Windows supervision requires the fastgate bootstrap",
            ));
        }
        let name = run_job_name(registration, &nonce()?);
        let (job, _) = Job::create(
            Some(&name),
            Asked {
                memory,
                weight: None,
            },
        )?;
        let mut child = command
            .env(RUN_JOB_ENV, &name)
            .stdin(std::process::Stdio::piped())
            .creation_flags(CREATE_NEW_PROCESS_GROUP)
            .spawn()?;
        let mut streams = Streams::take(&mut child);
        let gate = streams.stdin.take();
        let identity = match entered(&job, &mut child) {
            Ok(identity) => identity,
            Err(error) => {
                let _ = job.terminate();
                let _ = child.wait();
                return Err(error);
            }
        };
        let process = process::OwnedHandle::from(child);
        let (send, exit) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("fastgate-process-exit".into())
            .spawn(move || {
                let _ = send.send(
                    process::wait_for_process(&process)
                        .map(ExitStatus::from_raw)
                        .map_err(os_error),
                );
            })?;
        Ok((
            Self {
                job,
                identity,
                exit,
                ended: None,
                gate,
            },
            streams,
        ))
    }

    /// Lets the child run on, and gives its standard input for whatever the caller writes next.
    pub(super) fn release(&mut self) -> io::Result<Option<ChildStdin>> {
        let mut gate = self
            .gate
            .take()
            .ok_or_else(|| io::Error::other("the tree was already let run"))?;
        gate.write_all(GATE_LINE)?;
        gate.flush()?;
        Ok(Some(gate))
    }

    pub(super) fn identity(&self) -> Identity {
        self.identity
    }

    pub(super) fn membership_key(&self) -> &str {
        self.job.name().unwrap_or_default()
    }

    pub(super) fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        if self.ended.is_none() {
            self.ended = match self.exit.try_recv() {
                Ok(exit) => Some(exit?),
                Err(TryRecvError::Empty) => None,
                Err(error) => return Err(io::Error::other(error)),
            };
        }
        Ok(self.ended)
    }

    pub(super) fn stop(&mut self) -> io::Result<()> {
        self.job.terminate()
    }

    pub(super) fn retire(&mut self, deadline: Instant) -> io::Result<Retirement> {
        loop {
            if self.job.active()? == 0 && self.try_wait()?.is_some() {
                return Ok(Retirement::Proved);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Ok(Retirement::Unknown);
            }
            std::thread::sleep(remaining.min(TICK));
        }
    }

    pub(super) fn usage(&self) -> Usage {
        Usage {
            cpu: self.job.cpu().ok(),
            peak_bytes: self.job.peak_commit().ok(),
        }
    }

    pub(super) fn memory_exceeded(&self) -> bool {
        // A Job rejects excess commit. An ordinary payload exit does not prove a denial.
        false
    }
}

/// Waits until the started child is in `job`, named by its birth. A child that exits first, or
/// is not in the Job by the deadline, fails the start.
fn entered(job: &Job, child: &mut std::process::Child) -> io::Result<Identity> {
    let named = fastgate_base::process::Identity::of(child.id())?
        .ok_or_else(|| io::Error::other("the started child exited before it could be named"))?;
    let deadline = Instant::now() + START_WAIT;
    loop {
        if job.contains(&named)? {
            return identity_of(&named);
        }
        if let Some(status) = child.try_wait()? {
            return Err(io::Error::other(format!(
                "the started child exited before it entered its Job: {status}"
            )));
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the started child did not enter its Job",
            ));
        }
        std::thread::sleep(TICK);
    }
}

fn identity_of(named: &fastgate_base::process::Identity) -> io::Result<Identity> {
    match named.birth {
        Birth::Windows { creation } => Ok(Identity {
            pid: named.pid,
            birth: creation,
        }),
        _ => Err(io::Error::other("a process here has a Windows birth")),
    }
}

pub(super) fn identity(pid: u32) -> io::Result<Identity> {
    let named = fastgate_base::process::Identity::of(pid)?
        .ok_or_else(|| io::Error::other(format!("process {pid} is not running")))?;
    identity_of(&named)
}

pub(super) fn verify_member(name: &str, identity: Identity) -> io::Result<bool> {
    if !is_run_job_name(name) {
        return Ok(false);
    }
    let who = fastgate_base::process::Identity {
        pid: identity.pid,
        birth: Birth::Windows {
            creation: identity.birth,
        },
    };
    Job::open(name).map_err(os_error)?.contains(&who)
}

pub(super) fn command(program: &OsStr, args: &[OsString]) -> io::Result<Command> {
    let mut command = Command::new(std::env::current_exe()?);
    command.arg(HELPER).arg(program).args(args);
    Ok(command)
}

pub(super) fn enter() -> io::Result<()> {
    crate::isolation::job::start::enter()
}

pub(super) fn dispatch() -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != HELPER {
        return None;
    }
    let outcome = (|| {
        if std::env::var_os(RUN_JOB_ENV).is_none() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the process has no verified Job",
            ));
        }
        let program = args.next().ok_or(io::ErrorKind::InvalidInput)?;
        let status = Command::new(program)
            .args(args)
            .env_remove(RUN_JOB_ENV)
            .status()?;
        Ok(status.code())
    })();
    Some(match outcome {
        Ok(status) => std::process::exit(status.unwrap_or(125)),
        Err(error) => {
            eprintln!("fastgate: supervised command failed to start: {error}");
            ExitCode::from(125)
        }
    })
}
