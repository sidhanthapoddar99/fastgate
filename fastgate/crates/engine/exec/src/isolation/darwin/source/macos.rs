//! Processes read through libproc. Darwin cannot read the BSD record of a zombie, yet the zombie
//! still answers a null signal; it keeps the zombie's usage record, with the exit stamped in it, so
//! that record tells a zombie from a process that could not be read.

use super::{Proc, ProcSource, Read};
use crate::isolation::darwin::census::{NullSignal, Unread, unread_record};
use fastgate_base::process::{Birth, Identity};
use libproc::libproc::bsd_info::BSDInfo;
use libproc::libproc::pid_rusage::{RUsageInfoV4, pidrusage};
use libproc::libproc::proc_pid::pidinfo;
use libproc::processes::{ProcFilter, pids_by_type};
use nix::errno::Errno;
use nix::sys::signal::kill;
use nix::unistd::{Pid, getsid, getuid};

/// The processes that `filter` names. libproc returns 0 for none and for a failure, and only `errno`
/// tells them apart. A success leaves `errno` as an earlier call set it, so it is cleared first.
fn pids(filter: ProcFilter) -> std::io::Result<Vec<u32>> {
    Errno::clear();
    pids_by_type(filter)
}

/// The libproc reader.
#[derive(Debug, Clone, Copy, Default)]
pub struct Libproc;

/// The BSD status of a zombie.
const ZOMBIE: u32 = 5;

fn raw(pid: u32) -> Option<i32> {
    i32::try_from(pid).ok().filter(|pid| *pid > 0)
}

impl ProcSource for Libproc {
    fn read(&self, pid: u32) -> Read {
        let Some(raw) = raw(pid) else {
            return Read::Gone;
        };
        let error = match pidinfo::<BSDInfo>(raw, 0) {
            Ok(info) if info.pbi_status == ZOMBIE => return Read::Exited,
            Ok(info) => {
                return match getsid(Some(Pid::from_raw(raw))) {
                    Ok(session) => Read::Live(Proc {
                        identity: Identity {
                            pid,
                            birth: Birth::Darwin {
                                start_sec: info.pbi_start_tvsec,
                                start_usec: info.pbi_start_tvusec,
                            },
                        },
                        parent: info.pbi_ppid,
                        group: info.pbi_pgid,
                        session: session.as_raw().unsigned_abs(),
                    }),
                    Err(Errno::ESRCH) => Read::Gone,
                    Err(e) => Read::Unread(format!("the session of process {pid}: {e}")),
                };
            }
            Err(error) => error,
        };
        let signal = match kill(Pid::from_raw(raw), None) {
            Ok(()) => NullSignal::Delivered,
            Err(Errno::ESRCH) => NullSignal::NoProcess,
            Err(_) => NullSignal::Refused,
        };
        let stamp = (signal == NullSignal::Delivered)
            .then(|| pidrusage::<RUsageInfoV4>(raw).ok())
            .flatten()
            .map(|usage| usage.ri_proc_exit_abstime);
        match unread_record(signal, stamp) {
            Unread::Gone => Read::Gone,
            Unread::Exited => Read::Exited,
            Unread::Unknown => Read::Unread(format!("process {pid} cannot be read: {error}")),
        }
    }

    fn children(&self, parent: u32) -> Result<Vec<u32>, String> {
        pids(ProcFilter::ByParentProcess { ppid: parent })
            .map_err(|e| format!("the children of {parent}: {e}"))
    }

    fn group(&self, group: u32) -> Result<Vec<u32>, String> {
        pids(ProcFilter::ByProgramGroup { pgrpid: group })
            .map_err(|e| format!("process group {group}: {e}"))
    }

    fn all(&self) -> Result<Vec<u32>, String> {
        pids(ProcFilter::ByUID {
            uid: getuid().as_raw(),
        })
        .map_err(|e| format!("the user's processes: {e}"))
    }

    fn footprint(&self, pid: u32) -> Result<u64, String> {
        let raw = raw(pid).ok_or_else(|| format!("{pid} is no process ID"))?;
        pidrusage::<RUsageInfoV4>(raw)
            .map(|usage| usage.ri_phys_footprint)
            .map_err(|e| format!("the footprint of process {pid}: {e}"))
    }
}
