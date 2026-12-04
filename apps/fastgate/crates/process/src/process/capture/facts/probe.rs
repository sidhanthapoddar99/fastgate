//! The helper announces itself in argv and blocks on stdin before it execs the tool.

use super::{RecordedLaunchFacts, bounded, invalid, status};
use crate::process::tree;
use rustix::process::{Pid, WaitId, WaitIdOptions, getpgid, getsid, waitid};
use std::{
    ffi::OsString,
    fs::{self, File},
    io::{self, Read},
    os::unix::{fs::MetadataExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const HELPER: &str = "__fastgate-recorded-exec";
const TRACER: &str = "/usr/bin/strace";
const OBSERVE_EXIT: WaitIdOptions = WaitIdOptions::EXITED
    .union(WaitIdOptions::NOHANG)
    .union(WaitIdOptions::NOWAIT);

pub(in crate::process::capture) type Sample = Arc<Mutex<Option<io::Result<RecordedLaunchFacts>>>>;

pub(in crate::process::capture) struct Probe {
    prefix: Vec<u8>,
    image: (u64, u64),
    detached: bool,
    exact_streaming_payload: Option<PathBuf>,
    result: Sample,
}

pub(in crate::process::capture) fn dispatch() -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != HELPER {
        return None;
    }
    if let Err(why) = exec(args) {
        eprintln!("fastgate: could not exec the recorded tool: {why}");
    }
    Some(ExitCode::from(125))
}

fn exec(mut args: impl Iterator<Item = OsString>) -> io::Result<()> {
    let _tag = args.next().ok_or(io::ErrorKind::InvalidInput)?;
    let detach = match args
        .next()
        .as_deref()
        .map(std::ffi::OsStr::as_encoded_bytes)
    {
        Some(b"detached") => true,
        Some(b"inherited") => false,
        _ => return Err(io::ErrorKind::InvalidInput.into()),
    };
    let program = args.next().ok_or(io::ErrorKind::InvalidInput)?;
    // The narrow trace attributes this getter to the held helper before the tool execs.
    rustix::thread::current_timer_slack()?;
    let mut byte = [0];
    loop {
        match rustix::io::read(io::stdin(), &mut byte) {
            Ok(0) => break,
            Ok(_) | Err(rustix::io::Errno::INTR) => continue,
            Err(why) => return Err(why.into()),
        }
    }
    let mut command = Command::new(program);
    command.args(args);
    if detach {
        command.stdin(Stdio::null());
    }
    Err(command.exec())
}

impl Probe {
    pub(in crate::process::capture) fn add(
        words: &mut Vec<String>,
        tag: String,
        result: Sample,
        command: &Command,
        isolated: bool,
        detached: bool,
    ) -> Option<Self> {
        let prepared = verify_loader(command, isolated)
            .and_then(|()| Self::prepare(words, tag, result.clone(), detached));
        match prepared {
            Ok(probe) => Some(probe),
            Err(why) => {
                *super::super::lock(&result) = Some(Err(why));
                None
            }
        }
    }

    fn prepare(
        words: &mut Vec<String>,
        tag: String,
        result: Sample,
        detached: bool,
    ) -> io::Result<Self> {
        let eligible = words.first().is_some_and(|word| word == TRACER)
            && words.iter().position(|word| word == "--") == words.len().checked_sub(1)
            && words.iter().any(|word| word == "--seccomp-bpf")
            && status::Snapshot::read(Path::new("/proc/thread-self"))
                .and_then(|status| status.verify_unfiltered())
                .is_ok();
        if !eligible {
            return Err(invalid(
                "the recorded launch security mode could not be bound",
            ));
        }
        let image = image(Path::new("/proc/self/exe"))?;
        let binary = std::env::current_exe()?
            .into_os_string()
            .into_string()
            .map_err(|_| invalid("the recorded launch helper path is not UTF-8"))?;
        if self::image(Path::new(&binary))? != image {
            return Err(invalid("the recorded launch helper path changed image"));
        }
        let mode = if detached { "detached" } else { "inherited" };
        let args = [binary, HELPER.into(), tag, mode.into()];
        let prefix = args.iter().flat_map(|arg| arg.bytes().chain([0])).collect();
        words.extend(args);
        Ok(Self {
            prefix,
            image,
            detached,
            exact_streaming_payload: None,
            result,
        })
    }

    pub(in crate::process::capture) fn require_exact_streaming_payload(
        &mut self,
        command: &Command,
    ) {
        for word in std::iter::once(command.get_program()).chain(command.get_args()) {
            self.prefix.extend_from_slice(word.as_encoded_bytes());
            self.prefix.push(0);
        }
        self.exact_streaming_payload = Some(command.get_program().into());
    }

    pub(in crate::process::capture) fn measure(&self, leader: u32, deadline: Instant) {
        // The owned pipe holds the helper until sampling finishes. Guard and tracer startup
        // can be delayed by other work, so use the capture's deadline for that handshake.
        let result = self.wait(leader, deadline);
        *super::super::lock(&self.result) = Some(result);
    }

    fn wait(&self, leader: u32, deadline: Instant) -> io::Result<RecordedLaunchFacts> {
        let child = Pid::from_raw(leader.cast_signed())
            .ok_or_else(|| invalid("invalid recorded launch process identity"))?;
        loop {
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .ok_or_else(|| invalid("the recorded launch did not reach its facts sample"))?;
            if let Some(helper) = self.find(leader)?
                && waiting_on_stdin(helper)?
            {
                let mut facts = sample(leader, helper, self.detached)?;
                facts
                    .exact_streaming_payload
                    .clone_from(&self.exact_streaming_payload);
                return Ok(facts);
            }
            // Observe exit without reaping. Capture still owns this PID and its process group.
            match waitid(WaitId::Pid(child), OBSERVE_EXIT) {
                Ok(Some(_)) => return Err(invalid("the recorded launcher exited before sampling")),
                Ok(None) | Err(rustix::io::Errno::INTR) => {}
                Err(why) => return Err(why.into()),
            }
            std::thread::sleep(remaining.min(Duration::from_millis(1)));
        }
    }

    fn find(&self, leader: u32) -> io::Result<Option<u32>> {
        let mut pending = vec![leader];
        for _ in 0..32 {
            let Some(pid) = pending.pop() else {
                return Ok(None);
            };
            let task = task(pid);
            if self.matches(&task)? {
                return Ok(Some(pid));
            }
            let children = task.join("task").join(pid.to_string()).join("children");
            match bounded(&children, 1024) {
                Ok(text) => pending.extend(
                    text.split_ascii_whitespace()
                        .filter_map(|id| id.parse::<u32>().ok()),
                ),
                Err(why)
                    if tree::gone(&why)
                        && (why.kind() != io::ErrorKind::NotFound || !task.try_exists()?) => {}
                Err(why) => return Err(why),
            }
        }
        Err(invalid("the recorded launch's helper tree was not bounded"))
    }

    fn matches(&self, task: &Path) -> io::Result<bool> {
        Ok(cmdline_matches(
            File::open(task.join("cmdline")),
            &self.prefix,
            self.exact_streaming_payload.is_some(),
        )? && image(&task.join("exe"))? == self.image)
    }
}

fn cmdline_matches(
    source: io::Result<impl Read>,
    expected: &[u8],
    exact: bool,
) -> io::Result<bool> {
    let mut prefix = vec![0; expected.len()];
    let read = source.and_then(|mut file| {
        file.read_exact(&mut prefix)?;
        if prefix != expected {
            return Ok(false);
        }
        if !exact {
            return Ok(true);
        }
        let mut trailing = [0];
        loop {
            match file.read(&mut trailing) {
                Err(why) if why.kind() == io::ErrorKind::Interrupted => continue,
                result => return result.map(|bytes| bytes == 0),
            }
        }
    });
    match read {
        Ok(matches) => Ok(matches),
        // A short-lived startup child can disappear between the open and the read.
        Err(why) if tree::gone(&why) || why.kind() == io::ErrorKind::UnexpectedEof => Ok(false),
        Err(why) => Err(why),
    }
}

fn verify_loader(command: &Command, isolated: bool) -> io::Result<()> {
    let loader_variable = |name: &std::ffi::OsStr| name.as_encoded_bytes().starts_with(b"LD_");
    let overrides: std::collections::BTreeMap<_, _> = command.get_envs().collect();
    if overrides
        .iter()
        .any(|(name, value)| loader_variable(name) && value.is_some())
        || (!isolated
            && std::env::vars_os().any(|(name, _)| {
                loader_variable(&name) && !overrides.contains_key(name.as_os_str())
            }))
    {
        return Err(invalid(
            "a loader environment override could affect the facts helper",
        ));
    }
    match fs::symlink_metadata("/etc/ld.so.preload") {
        Err(why) if why.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(why) => Err(why),
        Ok(_) => Err(invalid(
            "a loader preload file could affect the facts helper",
        )),
    }
}

fn image(path: &Path) -> io::Result<(u64, u64)> {
    let metadata = fs::metadata(path)?;
    Ok((metadata.dev(), metadata.ino()))
}

fn waiting_on_stdin(pid: u32) -> io::Result<bool> {
    let row = match bounded(&task(pid).join("syscall"), 512) {
        Ok(row) => row,
        Err(why) if why.kind() == io::ErrorKind::WouldBlock => return Ok(false),
        Err(why) => return Err(why),
    };
    let mut fields = row.split_ascii_whitespace();
    Ok(fields
        .next()
        .and_then(|field| field.parse::<libc::c_long>().ok())
        == Some(libc::SYS_read)
        && matches!(fields.next(), Some("0x0" | "0")))
}

fn sample(leader: u32, helper: u32, detached: bool) -> io::Result<RecordedLaunchFacts> {
    let task = task(helper);
    let tracer = status::Snapshot::read(&task)?.tracer;
    let identity = |pid| {
        i32::try_from(pid)
            .ok()
            .and_then(Pid::from_raw)
            .ok_or_else(|| invalid("invalid launch sample process identity"))
    };
    let leader = identity(leader)?;
    let belongs = |pid| -> io::Result<bool> {
        let pid = Some(identity(pid)?);
        Ok(getpgid(pid)? == leader && (!detached || getsid(pid)? == leader))
    };
    if !belongs(helper)?
        || !belongs(tracer)?
        || std::fs::read_link(self::task(tracer).join("exe"))? != Path::new(TRACER)
    {
        return Err(invalid(
            "the recorded launch facts did not come from its tracee",
        ));
    }
    let facts = RecordedLaunchFacts::capture(&task, helper)?;
    if !waiting_on_stdin(helper)? {
        return Err(invalid(
            "the recorded helper left its facts gate during the sample",
        ));
    }
    Ok(facts)
}

fn task(pid: u32) -> PathBuf {
    PathBuf::from(format!("/proc/{pid}"))
}

#[cfg(test)]
mod tests;
