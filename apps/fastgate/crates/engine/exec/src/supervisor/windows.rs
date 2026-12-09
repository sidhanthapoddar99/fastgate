//! Assign a trusted fastgate bootstrap to a Job before it can execute workload code.

use super::{Identity, Retirement, Streams, Usage};
use firehazard::{
    access::GENERIC_READ,
    job::{
        self,
        object::{BasicAccountingInformation, BasicProcessIdList, ExtendedLimitInformation, limit},
    },
    process,
};
use std::{
    ffi::{OsStr, OsString},
    io,
    os::windows::process::ExitStatusExt,
    process::{Command, ExitCode, ExitStatus},
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};
use winsafe::{HPROCESS, co, guard::CloseHandleGuard};

const HANDOFF: &str = "_FASTGATE_EXEC_JOB";
const HELPER: &str = "__fastgate-supervised";
const JOB_PREFIX: &str = "Local\\FastgateExec-";
const TICK: Duration = Duration::from_millis(5);
const START_WAIT: Duration = Duration::from_secs(6);

pub(super) struct Tree {
    job: job::OwnedHandle,
    name: String,
    identity: Identity,
    exit: Receiver<io::Result<ExitStatus>>,
    ended: Option<ExitStatus>,
}

impl Tree {
    pub(super) fn spawn(command: &mut Command, memory: Option<u64>) -> io::Result<(Self, Streams)> {
        if command.get_program() != std::env::current_exe()?.as_os_str() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Windows supervision requires the fastgate bootstrap",
            ));
        }
        let name = job_name()?;
        let job = job::create_job_object_w(None, name.as_str()).map_err(os_error)?;
        let mut limits = ExtendedLimitInformation::default();
        limits.basic_limit_information.limit_flags = limit::KILL_ON_JOB_CLOSE;
        if let Some(memory) = memory {
            limits.job_memory_limit = usize::try_from(memory)
                .ok()
                .filter(|bytes| *bytes > 0)
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "invalid Job memory cap")
                })?;
            limits.basic_limit_information.limit_flags |= limit::JOB_MEMORY;
        }
        job::set_information_job_object(&job, limits).map_err(os_error)?;

        let mut child = command.env(HANDOFF, &name).spawn()?;
        let pid = child.id();
        let pinned = match open_process(pid, co::PROCESS::TERMINATE) {
            Ok(process) => process,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        };
        let birth = match birth_time(&pinned) {
            Ok(birth) => birth,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        };
        let streams = Streams::take(&mut child);
        let process = process::OwnedHandle::from(child);
        if let Err(error) = job::assign_process_to_job_object(&job, &process) {
            let _ = pinned.TerminateProcess(125);
            let _ = process::wait_for_process(&process);
            return Err(os_error(error));
        }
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
                name,
                identity: Identity { pid, birth },
                exit,
                ended: None,
            },
            streams,
        ))
    }

    pub(super) fn identity(&self) -> Identity {
        self.identity
    }

    pub(super) fn membership_key(&self) -> &str {
        &self.name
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
        job::terminate_job_object(&self.job, 1).map_err(os_error)
    }

    pub(super) fn retire(&mut self, deadline: Instant) -> io::Result<Retirement> {
        loop {
            let accounting =
                job::query_information_job_object::<BasicAccountingInformation>(&self.job)
                    .map_err(os_error)?;
            if accounting.active_processes == 0 && self.try_wait()?.is_some() {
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
        let cpu = job::query_information_job_object::<BasicAccountingInformation>(&self.job)
            .ok()
            .and_then(|info| info.total_user_time.checked_add(info.total_kernel_time))
            .and_then(|ticks| ticks.checked_mul(100))
            .map(Duration::from_nanos);
        let peak_bytes = job::query_information_job_object::<ExtendedLimitInformation>(&self.job)
            .ok()
            .and_then(|info| u64::try_from(info.peak_job_memory_used).ok());
        Usage { cpu, peak_bytes }
    }

    pub(super) fn memory_exceeded(&self) -> bool {
        // A Job rejects excess commit. An ordinary payload exit does not prove a denial.
        false
    }
}

fn job_name() -> io::Result<String> {
    use std::fmt::Write as _;
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).map_err(|error| io::Error::other(error.to_string()))?;
    let mut name = JOB_PREFIX.to_owned();
    for byte in nonce {
        write!(name, "{byte:02x}").expect("formatting a Job name into a string");
    }
    Ok(name)
}

fn valid_job_name(name: &str) -> bool {
    name.strip_prefix(JOB_PREFIX).is_some_and(|nonce| {
        nonce.len() == 32 && nonce.bytes().all(|byte| byte.is_ascii_hexdigit())
    })
}

fn open_process(pid: u32, access: co::PROCESS) -> io::Result<CloseHandleGuard<HPROCESS>> {
    HPROCESS::OpenProcess(co::PROCESS::QUERY_LIMITED_INFORMATION | access, false, pid)
        .map_err(win_error)
}

fn birth_time(process: &HPROCESS) -> io::Result<u64> {
    let (birth, _, _, _) = process.GetProcessTimes().map_err(win_error)?;
    Ok(birth.into())
}

pub(super) fn identity(pid: u32) -> io::Result<Identity> {
    let process = open_process(pid, co::PROCESS::QUERY_LIMITED_INFORMATION)?;
    Ok(Identity {
        pid,
        birth: birth_time(&process)?,
    })
}

pub(super) fn verify_member(name: &str, identity: Identity) -> io::Result<bool> {
    if !valid_job_name(name) {
        return Ok(false);
    }
    // The process handle pins the identity until the membership query completes.
    let pinned = open_process(identity.pid, co::PROCESS::QUERY_LIMITED_INFORMATION)?;
    if birth_time(&pinned)? != identity.birth {
        return Ok(false);
    }
    let job = job::open_job_object_w(GENERIC_READ, false, name).map_err(os_error)?;
    let members =
        job::query_information_job_object::<BasicProcessIdList>(&job).map_err(os_error)?;
    Ok(members.process_id_list.contains(&(identity.pid as usize)))
}

pub(super) fn command(program: &OsStr, args: &[OsString]) -> io::Result<Command> {
    let mut command = Command::new(std::env::current_exe()?);
    command.arg(HELPER).arg(program).args(args);
    Ok(command)
}

pub(super) fn enter() -> io::Result<()> {
    let Some(name) = std::env::var_os(HANDOFF) else {
        return Ok(());
    };
    let name = name
        .to_str()
        .filter(|name| valid_job_name(name))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid Job handoff"))?;
    let deadline = Instant::now() + START_WAIT;
    loop {
        let owned = {
            let job = job::open_job_object_w(GENERIC_READ, false, name).map_err(os_error)?;
            job::is_process_in_job(process::get_current_process(), Some(&job)).map_err(os_error)?
        };
        if owned {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the supervisor did not assign this process to its Job",
            ));
        }
        std::thread::sleep(TICK);
    }
}

pub(super) fn dispatch() -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != HELPER {
        return None;
    }
    let outcome = (|| {
        if std::env::var_os(HANDOFF).is_none() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the process has no verified Job",
            ));
        }
        enter()?;
        let program = args.next().ok_or(io::ErrorKind::InvalidInput)?;
        let status = Command::new(program)
            .args(args)
            .env_remove(HANDOFF)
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

fn os_error(error: firehazard::Error) -> io::Error {
    io::Error::other(format!("{error:?}"))
}

fn win_error(error: co::ERROR) -> io::Error {
    io::Error::from_raw_os_error(error.raw() as i32)
}
