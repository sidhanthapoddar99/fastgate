//! Darwin process groups with advisory memory accounting for observed descendants.

use super::{Identity, Retirement, Streams, Usage};
use crate::census::{Leader, NullSignal, Unread, unread_leaves_gap, unread_record};
use libproc::{
    libproc::{
        bsd_info::BSDInfo,
        pid_rusage::{RUsageInfoV2, pidrusage},
        proc_pid::pidinfo,
        task_info::TaskInfo,
    },
    processes::{ProcFilter, pids_by_type},
};
use nix::{
    errno::Errno,
    sys::signal::{Signal, kill, killpg},
    unistd::{Pid, getpgid, getsid, getuid},
};
use rustix::process::{Pid as WaitPid, WaitId, WaitIdOptions, waitid};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    ffi::{OsStr, OsString},
    io,
    os::unix::process::{CommandExt, ExitStatusExt},
    process::{Child, Command, ExitCode, ExitStatus},
    time::{Duration, Instant},
};

const TICK: Duration = Duration::from_millis(25);
const ZOMBIE: u32 = 5;
const STOP_GRACE: Duration = Duration::from_millis(250);

pub(super) struct Tree {
    child: Option<Child>,
    identity: Identity,
    group: Pid,
    key: String,
    session: Pid,
    cap: Option<u64>,
    cap_hit: bool,
    observed: BTreeMap<Identity, u64>,
    incomplete: bool,
    escaped: bool,
    next_sample: Instant,
    force_at: Option<Instant>,
    peak_bytes: Option<u64>,
    ended: Option<ExitStatus>,
}

impl Tree {
    pub(super) fn spawn(command: &mut Command, cap: Option<u64>) -> io::Result<(Self, Streams)> {
        let session = getsid(None).map_err(io::Error::from)?;
        let mut child = command.process_group(0).spawn()?;
        let pid = child.id();
        let identity = match identity(pid) {
            Ok(identity) => identity,
            Err(error) => {
                let group = Pid::from_raw(pid as i32);
                let _ = signal_group(group, Signal::SIGKILL);
                let _ = child.wait();
                return Err(error);
            }
        };
        let streams = Streams::take(&mut child);
        Ok((
            Self {
                child: Some(child),
                identity,
                group: Pid::from_raw(pid as i32),
                key: pid.to_string(),
                session,
                cap,
                cap_hit: false,
                observed: BTreeMap::new(),
                incomplete: false,
                escaped: false,
                next_sample: Instant::now(),
                force_at: None,
                peak_bytes: None,
                ended: None,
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
        if self.child.is_some() && self.force_at.is_some_and(|at| at <= Instant::now()) {
            signal_group(self.group, Signal::SIGKILL)?;
            self.force_at = None;
        }
        if self.child.is_some() && Instant::now() >= self.next_sample {
            self.sample()?;
        }
        self.poll_exit()?;
        Ok(self.ended)
    }

    /// Record the leader's exit without reaping it. Keep the group leader unreaped until
    /// after the last group operation: its reserved process identifier keeps the group
    /// number from being reused.
    fn poll_exit(&mut self) -> io::Result<()> {
        if self.ended.is_some() || self.child.is_none() {
            return Ok(());
        }
        let pid = WaitPid::from_raw(self.group.as_raw()).expect("owned child identifier");
        let flags = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT | WaitIdOptions::NOHANG;
        self.ended = match waitid(WaitId::Pid(pid), flags) {
            Ok(Some(status)) => status
                .exit_status()
                .map(|code| ExitStatus::from_raw(code << 8))
                .or_else(|| {
                    let signal = status.terminating_signal()?;
                    Some(ExitStatus::from_raw(
                        signal | (i32::from(status.dumped()) << 7),
                    ))
                }),
            Ok(None) | Err(rustix::io::Errno::INTR) => None,
            Err(error) => return Err(error.into()),
        };
        Ok(())
    }

    /// The leader as the census sees it. A leader that exited is still held unreaped, so its
    /// identifier names no other process, but Darwin can no longer read its record.
    fn leader(&mut self) -> io::Result<Leader> {
        self.poll_exit()?;
        Ok(Leader {
            pid: self.identity.pid,
            exited_unreaped: self.child.is_some() && self.ended.is_some(),
        })
    }

    pub(super) fn stop(&mut self) -> io::Result<()> {
        if self.child.is_some() && self.force_at.is_none() {
            // Native supervisors and run workers have a retirement signal handler. They
            // can kill their own pinned nested groups before we force the outer group.
            signal_group(self.group, Signal::SIGTERM)?;
            self.force_at = Some(Instant::now() + STOP_GRACE);
        }
        Ok(())
    }

    pub(super) fn stop_local(&mut self) -> io::Result<()> {
        if self.child.is_some() {
            signal_group(self.group, Signal::SIGKILL)?;
            self.force_at = None;
        }
        Ok(())
    }

    pub(super) fn retire(&mut self, deadline: Instant) -> io::Result<Retirement> {
        if self.child.is_none() {
            return Ok(self.proof());
        }
        loop {
            self.next_sample = Instant::now();
            let ended = self.try_wait()?.is_some();
            if ended && !self.has_live_descendants()? {
                self.ended = Some(self.child.take().expect("owned child").wait()?);
                return Ok(self.proof());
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
            cpu: (!self.observed.is_empty()).then(|| {
                Duration::from_nanos(self.observed.values().copied().fold(0, u64::saturating_add))
            }),
            peak_bytes: self.peak_bytes,
        }
    }

    pub(super) fn memory_exceeded(&self) -> bool {
        self.cap_hit
    }

    fn proof(&self) -> Retirement {
        if self.escaped || self.incomplete {
            Retirement::Unknown
        } else {
            Retirement::Proved
        }
    }

    fn sample(&mut self) -> io::Result<()> {
        self.next_sample = Instant::now() + TICK;
        let (processes, unread) = snapshot(self.identity.pid, &self.observed)?;
        if !unread.is_empty() {
            // Ask about the leader only after its read failed, so an exit that raced the
            // read is seen.
            let leader = self.leader()?;
            self.incomplete |= unread_leaves_gap(&unread, leader);
        }
        let mut resident = 0u64;
        let mut sampled = false;
        for info in processes {
            let pid = Pid::from_raw(info.pbi_pid as i32);
            match getsid(Some(pid)) {
                Ok(session) => self.escaped |= session != self.session,
                Err(Errno::ESRCH) => continue,
                Err(_) => self.incomplete = true,
            }
            if info.pbi_status == ZOMBIE {
                continue;
            }
            let member = make_identity(&info);
            self.observed.entry(member).or_insert(0);
            let Ok(task) = pidinfo::<TaskInfo>(pid.as_raw(), 0) else {
                // Exits between the inventory and the usage read are ordinary.
                if alive(member)? {
                    self.incomplete = true;
                }
                continue;
            };
            if !alive(member)? {
                continue;
            }
            sampled = true;
            let cpu = task.pti_total_user.saturating_add(task.pti_total_system);
            self.observed.insert(member, cpu);
            resident = resident.saturating_add(task.pti_resident_size);
        }
        if sampled {
            self.peak_bytes = self.peak_bytes.max(Some(resident));
            if !self.cap_hit && self.cap.is_some_and(|cap| resident > cap) {
                self.cap_hit = true;
                self.stop()?;
            }
        }
        Ok(())
    }

    fn has_live_descendants(&self) -> io::Result<bool> {
        let mut candidates = group_members(self.identity.pid)?;
        candidates.extend(self.observed.keys().map(|member| member.pid));
        for pid in candidates {
            if pid != self.identity.pid
                && let Some(info) = process_info(pid)?
            {
                let member = make_identity(&info);
                if info.pbi_status != ZOMBIE
                    && (info.pbi_pgid == self.identity.pid || self.observed.contains_key(&member))
                {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = signal_group(self.group, Signal::SIGKILL);
            let _ = std::thread::Builder::new()
                .name("fastgate-process-reap".into())
                .spawn(move || child.wait());
        }
    }
}

/// Follow parent links as well as the owned group. Native case helpers create separate groups,
/// and their processes must still count against the target's advisory memory limit.
///
/// Also return the group members and observed descendants whose records could not be read.
fn snapshot(group: u32, known: &BTreeMap<Identity, u64>) -> io::Result<(Vec<BSDInfo>, Vec<u32>)> {
    let members: BTreeSet<_> = group_members(group)?.into_iter().collect();
    let user = pids_by_type(ProcFilter::ByUID {
        uid: getuid().as_raw(),
    })?;
    let candidates: BTreeSet<_> = user
        .into_iter()
        .chain(members.iter().copied())
        .chain(known.keys().map(|member| member.pid))
        .collect();
    let mut by_parent = BTreeMap::<u32, Vec<BSDInfo>>::new();
    let mut active = VecDeque::new();
    let mut unread = Vec::new();
    for pid in candidates {
        let info = match process_info(pid) {
            Ok(Some(info)) => info,
            Ok(None) => continue,
            Err(_) => {
                if members.contains(&pid) || known.keys().any(|member| member.pid == pid) {
                    unread.push(pid);
                }
                continue;
            }
        };
        if info.pbi_pgid == group || known.contains_key(&make_identity(&info)) {
            active.push_back(info);
        } else {
            by_parent.entry(info.pbi_ppid).or_default().push(info);
        }
    }
    let mut result = Vec::new();
    while let Some(info) = active.pop_front() {
        if let Some(children) = by_parent.remove(&info.pbi_pid) {
            active.extend(children);
        }
        result.push(info);
    }
    Ok((result, unread))
}

fn group_members(group: u32) -> io::Result<Vec<u32>> {
    pids_by_type(ProcFilter::ByProgramGroup { pgrpid: group })
}

fn signal_group(group: Pid, signal: Signal) -> io::Result<()> {
    match killpg(group, signal) {
        Ok(()) | Err(Errno::ESRCH) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// The BSD record of a live process, or `None` when no live process holds the identifier:
/// none at all, or a zombie, whose exit Darwin stamps in its usage record.
fn process_info(pid: u32) -> io::Result<Option<BSDInfo>> {
    let raw = i32::try_from(pid).ok().filter(|pid| *pid > 0);
    let Some(raw) = raw else { return Ok(None) };
    let error = match pidinfo::<BSDInfo>(raw, 0) {
        Ok(info) => return Ok(Some(info)),
        Err(error) => error,
    };
    let signal = match kill(Pid::from_raw(raw), None) {
        Ok(()) => NullSignal::Delivered,
        Err(Errno::ESRCH) => NullSignal::NoProcess,
        Err(_) => NullSignal::Refused,
    };
    let exit_stamp = (signal == NullSignal::Delivered)
        .then(|| pidrusage::<RUsageInfoV2>(raw).ok())
        .flatten()
        .map(|usage| usage.ri_proc_exit_abstime);
    match unread_record(signal, exit_stamp) {
        Unread::Gone | Unread::Exited => Ok(None),
        Unread::Unknown => Err(io::Error::other(error)),
    }
}

fn make_identity(info: &BSDInfo) -> Identity {
    Identity {
        pid: info.pbi_pid,
        birth: info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec,
    }
}

fn alive(member: Identity) -> io::Result<bool> {
    Ok(process_info(member.pid)?
        .is_some_and(|info| info.pbi_status != ZOMBIE && make_identity(&info) == member))
}

pub(super) fn identity(pid: u32) -> io::Result<Identity> {
    process_info(pid)?
        .as_ref()
        .map(make_identity)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "process already exited"))
}

pub(super) fn verify_member(key: &str, identity: Identity) -> io::Result<bool> {
    let group = key.parse::<i32>().ok().filter(|group| *group > 0);
    let Some(group) = group else { return Ok(false) };
    let pid = i32::try_from(identity.pid).map_err(io::Error::other)?;
    match getpgid(Some(Pid::from_raw(pid))) {
        Ok(owned) => Ok(owned.as_raw() == group && alive(identity)?),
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
