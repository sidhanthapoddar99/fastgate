//! The Windows calls behind a start in a Job, through firehazard's safe wrappers.

use super::super::os::{Job, os_error};
use super::{Output, RUN_JOB_ENV, Var, command_line, environment_block, merged, read_gate};
use fastgate_base::process::Identity;
use firehazard::{handle, io as fio, job, process, security, thread};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsHandle;
use std::path::Path;

/// Tells `CreateProcessW` to take the standard handles from the start information.
const STARTF_USESTDHANDLES: u32 = 0x0000_0100;

/// A tool to start in a Job.
#[derive(Debug, Clone, Copy)]
pub struct Plan<'a> {
    pub program: &'a Path,
    pub args: &'a [String],
    /// Variables set on top of this process's own.
    pub env: &'a [(String, String)],
    pub cwd: Option<&'a Path>,
    /// Whether the tool writes to this process's own standard output and error, as a process this
    /// one would replace itself with does, rather than to two pipes this process reads.
    pub shares_output: bool,
    /// Whether the tool and every process it starts run a step below this process: below the normal
    /// priority, or idle where this process already is below it.
    pub low: bool,
}

/// A tool started in its Job, suspended until [`JobChild::resume`].
#[derive(Debug)]
pub struct JobChild {
    process: process::OwnedHandle,
    thread: Option<thread::OwnedHandle>,
    identity: Identity,
    pub stdout: Option<Output<fio::ReadPipe>>,
    pub stderr: Option<Output<fio::ReadPipe>>,
}

impl JobChild {
    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    /// Lets the tool run its first instruction.
    pub(crate) fn resume(&mut self) -> io::Result<()> {
        if let Some(thread) = self.thread.take() {
            thread::resume_thread(&thread).map_err(os_error)?;
        }
        Ok(())
    }

    /// The exit code, once the tool has exited.
    pub fn try_wait(&self) -> io::Result<Option<u32>> {
        if process::is_process_running(&self.process) {
            return Ok(None);
        }
        process::get_exit_code_process(&self.process)
            .map(Some)
            .map_err(os_error)
    }

    /// Waits for the tool to exit and gives its exit code.
    pub fn wait(&self) -> io::Result<u32> {
        process::wait_for_process(&self.process).map_err(os_error)
    }

    /// Ends the tool and waits until it is gone. Its handle is held open here, so its ID names no
    /// other process while it is opened again to end it.
    pub(crate) fn discard(&mut self) -> io::Result<()> {
        use winsafe::{HPROCESS, co};
        self.thread = None;
        if !process::is_process_running(&self.process) {
            return Ok(());
        }
        let access = co::PROCESS::TERMINATE | co::PROCESS::SYNCHRONIZE;
        let opened = HPROCESS::OpenProcess(access, false, self.identity.pid)
            .map_err(|e| io::Error::other(e.to_string()))?;
        if let Err(e) = opened.TerminateProcess(super::super::os::ENDED)
            && process::is_process_running(&self.process)
        {
            return Err(io::Error::other(e.to_string()));
        }
        match opened.WaitForSingleObject(Some(DISCARD_WAIT_MS)) {
            Ok(co::WAIT::OBJECT_0) => Ok(()),
            Ok(_) => Err(io::Error::other(
                "the tool was still running after it was ended",
            )),
            Err(e) => Err(io::Error::other(e.to_string())),
        }
    }
}

/// How long an ended tool may take to be gone, in milliseconds.
const DISCARD_WAIT_MS: u32 = 5_000;

/// This process's variables, as UTF-16, excluding `removed`.
fn inherited(removed: &[String]) -> Vec<Var> {
    std::env::vars_os()
        .filter(|(name, _)| {
            name.to_str()
                .is_none_or(|name| !removed.iter().any(|drop| name.eq_ignore_ascii_case(drop)))
        })
        .map(|(name, value)| (name.encode_wide().collect(), value.encode_wide().collect()))
        .collect()
}

fn text<'a>(path: &'a Path, what: &str) -> io::Result<&'a str> {
    path.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("the {what} {} is not Unicode", path.display()),
        )
    })
}

/// The program `plan` names, found on the `PATH` it runs with when it is a bare name, because
/// a start with an explicit program never searches. A tool that does not inherit this process's
/// variables searches only the `PATH` its plan sets.
fn resolve(plan: &Plan<'_>, inherit: bool) -> io::Result<std::path::PathBuf> {
    if plan.program.is_absolute() {
        return Ok(plan.program.to_path_buf());
    }
    let cwd = match plan.cwd {
        Some(cwd) => cwd.to_path_buf(),
        None => std::env::current_dir()?,
    };
    let search = plan
        .env
        .iter()
        .rev()
        .find(|(name, _)| name.eq_ignore_ascii_case("PATH"))
        .map(|(_, value)| std::ffi::OsString::from(value));
    let search = match (search, inherit) {
        (Some(search), _) => search,
        (None, true) => std::env::var_os("PATH").unwrap_or_default(),
        (None, false) => {
            return Err(io::Error::new(io::ErrorKind::NotFound, "PATH is not set"));
        }
    };
    let name = text(plan.program, "program")?;
    fastgate_base::executable::which(&cwd, &search, name).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("{name} is not on the PATH the tool runs with"),
        )
    })
}

/// Starts `plan` in `job`, suspended, with its standard input at its end and its output on two
/// pipes this process reads. The process is in `job` from its creation.
pub(crate) fn spawn(job: &Job, plan: &Plan<'_>) -> io::Result<JobChild> {
    spawn_in(&[job], plan)
}

/// Starts `plan` in each of `jobs` in order, the way [`spawn`] starts it in one. Each Job after
/// the first that holds no process yet nests in the one before it.
pub(crate) fn spawn_in(jobs: &[&Job], plan: &Plan<'_>) -> io::Result<JobChild> {
    spawn_env(jobs, plan, true, &[])
}

/// Starts `plan` the way [`spawn_in`] does. With `inherit` off, the tool gets only the plan's
/// variables, none of this process's.
pub(crate) fn spawn_env(
    jobs: &[&Job],
    plan: &Plan<'_>,
    inherit: bool,
    removed: &[String],
) -> io::Result<JobChild> {
    let job = jobs
        .first()
        .ok_or_else(|| io::Error::other("a tool starts in at least one Job"))?;
    let resolved = resolve(plan, inherit)?;
    let program = text(&resolved, "program")?;
    let line = command_line(program, plan.args).map_err(io::Error::other)?;
    let mut line: Vec<u16> = line.encode_utf16().chain([0]).collect();
    let base = if inherit {
        inherited(removed)
    } else {
        Vec::new()
    };
    let block = environment_block(merged(base, plan.env)).map_err(io::Error::other)?;
    let cwd = plan.cwd.map(|cwd| text(cwd, "folder")).transpose()?;

    let inherit = security::Attributes::new(None, true);
    let (stdin, stdin_end) = fio::create_pipe(Some(&inherit), 0).map_err(os_error)?;
    drop(stdin_end);
    let ((stdout, stdout_end), (stderr, stderr_end)) = if plan.shares_output {
        (
            (None, own_output(io::stdout().as_handle())?),
            (None, own_output(io::stderr().as_handle())?),
        )
    } else {
        let piped = || {
            fio::create_pipe(Some(&inherit), 0)
                .map(|(read, write)| (Some(read), write))
                .map_err(os_error)
        };
        (piped()?, piped()?)
    };

    let held: Vec<_> = jobs.iter().map(|job| job.handle()).collect();
    let jobs: Vec<job::Handle<'_>> = held
        .iter()
        .map(|handle| job::Handle::from(&**handle))
        .collect();
    let handles = [
        handle::Borrowed::from(&stdin),
        handle::Borrowed::from(&stdout_end),
        handle::Borrowed::from(&stderr_end),
    ];
    let attributes = [
        process::ThreadAttributeRef::job_list(&jobs),
        process::ThreadAttributeRef::handle_list(&handles),
    ];
    let mut startup = process::StartupInfoExW::default();
    startup.startup_info.flags = STARTF_USESTDHANDLES;
    startup.startup_info.std_input = Some(fio::ReadHandle::from(&stdin));
    startup.startup_info.std_output = Some(fio::WriteHandle::from(&stdout_end));
    startup.startup_info.std_error = Some(fio::WriteHandle::from(&stderr_end));
    startup.attribute_list =
        Some(process::ThreadAttributeList::try_from(&attributes[..]).map_err(os_error)?);
    fastgate_base::started::count();
    let started = process::create_process_w(
        program,
        Some(&mut line[..]),
        None,
        None,
        true,
        process::EXTENDED_STARTUPINFO_PRESENT
            | process::CREATE_UNICODE_ENVIRONMENT
            | process::CREATE_SUSPENDED,
        &block[..],
        cwd,
        &startup,
    )
    .map_err(os_error)?;
    drop(startup);
    let pid = started.process_id;
    if plan.low {
        // It is suspended, so everything it starts inherits the class. A refusal costs only speed.
        use winsafe::{HPROCESS, co};
        let own = HPROCESS::GetCurrentProcess().GetPriorityClass();
        let class = match own {
            Ok(co::PRIORITY_CLASS::BELOW_NORMAL | co::PRIORITY_CLASS::IDLE) => {
                co::PRIORITY_CLASS::IDLE
            }
            _ => co::PRIORITY_CLASS::BELOW_NORMAL,
        };
        let process = HPROCESS::OpenProcess(co::PROCESS::SET_INFORMATION, false, pid);
        let _ = process.and_then(|p| p.SetPriorityClass(class));
    }
    let identity = match Identity::of(pid) {
        Ok(Some(identity)) => identity,
        Ok(None) => Err(io::Error::other("the started tool could not be named"))?,
        Err(e) => {
            let _ = job.terminate();
            return Err(e);
        }
    };
    Ok(JobChild {
        process: started.process,
        thread: Some(started.thread),
        identity,
        stdout: stdout.map(Output),
        stderr: stderr.map(Output),
    })
}

/// A copy of one of this process's standard output handles that a started tool inherits.
fn own_output(handle: std::os::windows::io::BorrowedHandle<'_>) -> io::Result<fio::WritePipe> {
    let file = std::fs::File::from(handle.try_clone_to_owned()?);
    let output = fio::WritePipe::from(fio::File::from(file));
    handle::set_handle_information(
        handle::Borrowed::from(&output),
        handle::FLAG_INHERIT,
        handle::FLAG_INHERIT,
    )
    .map_err(os_error)?;
    Ok(output)
}

/// When a starter named a run Job this process is not in yet, puts this process in it and waits
/// for the start line, before this process does anything else. A name of the wrong shape, a Job that cannot be opened or a
/// gate that is not opened ends the start with an error, never with this process running outside.
pub(crate) fn enter() -> io::Result<()> {
    let Some(name) = std::env::var_os(RUN_JOB_ENV) else {
        return Ok(());
    };
    let name = name
        .to_str()
        .filter(|name| super::super::is_run_job_name(name))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no valid run Job is named"))?
        .to_owned();
    let job = Job::open(&name).map_err(os_error)?;
    // Every process this one starts inherits the variable and is born in the Job already, so
    // only a process outside it is the one its starter gated.
    if job.holds_self()? {
        return Ok(());
    }
    job.assign_self()?;
    if !job.holds_self()? {
        return Err(io::Error::other("this process is not in its run Job"));
    }
    drop(job);
    // Read through a handle of its own, unbuffered, so no byte after the start line is taken
    // from whatever this process hands its standard input to.
    let input = std::fs::File::from(io::stdin().as_handle().try_clone_to_owned()?);
    read_gate(&input)
}
