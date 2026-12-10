//! Darwin process groups for the portable supervisor, held by the darwin backend's group: fork
//! events and a scan once a second find the members, a sampled footprint sum polices the memory
//! limit, and a census that counts the held leader as ended proves retirement.

use super::{Identity, Retirement, Streams, Usage};
use crate::isolation::darwin::group::Group;
use crate::isolation::darwin::watch::Watch;
use crate::isolation::stop::StopStep;
use fastgate_base::process::Birth;
use libproc::libproc::{proc_pid::pidinfo, task_info::TaskInfo};
use nix::{
    errno::Errno,
    unistd::{Pid, getpgid},
};
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    io,
    process::{Command, ExitCode, ExitStatus},
    time::{Duration, Instant},
};

const STOP_GRACE: Duration = Duration::from_millis(250);

pub(super) struct Tree {
    group: Group,
    identity: Identity,
    key: String,
    force_at: Option<Instant>,
    /// Each member's CPU time when last sampled, by ID and birth.
    cpu: BTreeMap<(u32, u64), u64>,
    next_cpu: Instant,
}

/// The supervisor's form of a darwin birth: microseconds since the epoch.
fn micros(birth: &Birth) -> u64 {
    match birth {
        Birth::Darwin {
            start_sec,
            start_usec,
        } => start_sec
            .saturating_mul(1_000_000)
            .saturating_add(*start_usec),
        Birth::LinuxTicks { ticks, .. } => *ticks,
        Birth::Windows { creation } => *creation,
    }
}

impl Tree {
    pub(super) fn spawn(command: &mut Command, cap: Option<u64>) -> io::Result<(Self, Streams)> {
        let mut group = Group::spawn(command, cap)?;
        let leader = group.leader().clone();
        let streams = match group.child_mut() {
            Some(child) => Streams::take(child),
            None => return Err(io::Error::other("the group's leader is already reaped")),
        };
        Ok((
            Self {
                identity: Identity {
                    pid: leader.pid,
                    birth: micros(&leader.birth),
                },
                key: leader.pid.to_string(),
                group,
                force_at: None,
                cpu: BTreeMap::new(),
                next_cpu: Instant::now(),
            },
            streams,
        ))
    }

    pub(super) fn identity(&self) -> Identity {
        self.identity
    }

    pub(super) fn membership_key(&self) -> &str {
        &self.key
    }

    pub(super) fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        if self.force_at.is_some_and(|at| at <= Instant::now()) {
            self.group.stop(StopStep::Hard).map_err(io::Error::other)?;
            self.force_at = None;
        }
        self.sample_cpu();
        self.group.try_wait()
    }

    pub(super) fn stop(&mut self) -> io::Result<()> {
        if self.force_at.is_none() {
            // Native supervisors and run workers have a retirement signal handler. They can end
            // their own nested groups before the outer group is frozen and killed.
            self.group
                .stop(StopStep::Polite)
                .map_err(io::Error::other)?;
            self.force_at = Some(Instant::now() + STOP_GRACE);
        }
        Ok(())
    }

    pub(super) fn stop_local(&mut self) -> io::Result<()> {
        self.force_at = None;
        self.group.stop(StopStep::Hard).map_err(io::Error::other)
    }

    pub(super) fn retire(&mut self, deadline: Instant) -> io::Result<Retirement> {
        let _ = self.try_wait()?;
        Ok(match self.group.retire(deadline)? {
            Ok(()) => Retirement::Proved,
            Err(_) => Retirement::Unknown,
        })
    }

    pub(super) fn usage(&self) -> Usage {
        Usage {
            cpu: (!self.cpu.is_empty()).then(|| {
                Duration::from_nanos(self.cpu.values().copied().fold(0, u64::saturating_add))
            }),
            peak_bytes: self.watch().peak(),
        }
    }

    pub(super) fn memory_exceeded(&self) -> bool {
        self.watch().policed().is_some()
    }

    fn watch(&self) -> &Watch {
        self.group.watch()
    }

    /// Samples each live member's CPU time, which stays counted once the member ends.
    fn sample_cpu(&mut self) {
        let now = Instant::now();
        if now < self.next_cpu {
            return;
        }
        self.next_cpu = now + crate::capabilities::MACOS_SAMPLE_EVERY;
        for member in self.watch().tracker().unended() {
            let Ok(raw) = i32::try_from(member.pid) else {
                continue;
            };
            if let Ok(task) = pidinfo::<TaskInfo>(raw, 0) {
                let cpu = task.pti_total_user.saturating_add(task.pti_total_system);
                self.cpu.insert((member.pid, micros(&member.birth)), cpu);
            }
        }
    }
}

pub(super) fn identity(pid: u32) -> io::Result<Identity> {
    crate::isolation::darwin::group::read(pid)
        .map(|proc| Identity {
            pid,
            birth: micros(&proc.identity.birth),
        })
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "process already exited"))
}

pub(super) fn verify_member(key: &str, identity: Identity) -> io::Result<bool> {
    let group = key.parse::<i32>().ok().filter(|group| *group > 0);
    let Some(group) = group else { return Ok(false) };
    let pid = i32::try_from(identity.pid).map_err(io::Error::other)?;
    match getpgid(Some(Pid::from_raw(pid))) {
        Ok(owned) => Ok(owned.as_raw() == group
            && self::identity(identity.pid).is_ok_and(|now| now == identity)),
        Err(Errno::ESRCH) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn command(program: &OsStr, args: &[OsString]) -> io::Result<Command> {
    let mut command = Command::new(program);
    command.args(args);
    Ok(command)
}

pub(super) fn enter() -> io::Result<()> {
    Ok(())
}

pub(super) fn dispatch() -> Option<ExitCode> {
    None
}
