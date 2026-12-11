//! Ending the tree of a unit whose supervisor died, from a process that has only the unit's name
//! and the supervisor's. A sweep acts only once the supervisor is proved dead by its process ID and
//! birth, and never from inside the unit. Each backend sends its hard stop only to processes it
//! proves belong to the unit, so a sweep never reaches a process outside the tree. A kill sent twice
//! is harmless, so two sweepers that race end the tree once.

use super::Backend;
use super::handle::{Handle, Membership, Swept};
use super::{group, systemd};
#[cfg(any(test, feature = "test-isolation"))]
use crate::capabilities::OwnerDeath;
use fastgate_base::process::{Birth, Identity};
use std::path::Path;
use std::time::{Duration, Instant};

/// How long one sweep keeps sending its stop to processes the tree started while it worked. A
/// tree that outlasts it is sent the stop again by the next sweep.
pub(crate) const SWEEP_FOR: Duration = Duration::from_secs(2);

/// How long a sweep waits between two passes over the tree.
pub(crate) const PASS_EVERY: Duration = Duration::from_millis(10);

/// When a sweep that starts now stops sending: after [`SWEEP_FOR`], or at the caller's deadline
/// when that comes first, so a sweep never holds its caller past the time it was given.
pub(crate) fn sweep_end() -> Instant {
    let end = Instant::now() + SWEEP_FOR;
    fastgate_base::bounded_io::call_deadline().map_or(end, |deadline| deadline.min(end))
}

impl Backend {
    /// Ends the tree of the unit `handle` names, whose `supervisor` is proved dead, and says
    /// whether a stop went out or nothing was left. It refuses, sending nothing, when the
    /// supervisor lives or its death cannot be proved, when this process runs inside the unit, and
    /// when the backend cannot prove which processes are the unit's: a slice with no verified
    /// creation record, or a process group that a process other than the supervisor leads. A
    /// process group's tree is its members, what its `ledger` names, and their descendants; with
    /// no ledger, as for a launch that never recorded one, only the group and its descendants are
    /// found. It stops sending at the
    /// caller's deadline, if one is set, and the next sweep sends again.
    pub fn sweep(
        &self,
        handle: &Handle,
        supervisor: &Identity,
        ledger: Option<&Path>,
    ) -> Result<Swept, String> {
        self.sweepable(handle, supervisor)?;
        if !proved_dead(supervisor)? {
            return Err(format!(
                "its supervisor, process {}, still runs",
                supervisor.pid
            ));
        }
        let me = Identity::this().map_err(|e| format!("this process cannot read itself: {e}"))?;
        match self.membership(handle, &me) {
            Membership::NotMember => {}
            Membership::Member => {
                return Err("this process runs inside the unit, so it does not sweep it".into());
            }
            Membership::Unknown(why) => return Err(why),
        }
        match (self, handle) {
            (Self::Systemd(_), Handle::Slice { dir, ownership, .. }) => {
                systemd::sweep::slice(dir, ownership)
            }
            (Self::Group(_), Handle::Group { leader }) => match &leader.birth {
                Birth::LinuxTicks { ticks, .. } => {
                    group::members::sweep(leader.pid, *ticks, ledger)
                }
                _ => Err("the group's leader has no Linux birth".into()),
            },
            #[cfg(any(test, feature = "test-isolation"))]
            (Self::Fake(driver), Handle::Fake { id }) => super::fake::unit::sweep(driver, *id),
            _ => Err("the unit belongs to another backend".into()),
        }
    }

    /// Whether this backend could sweep the unit `handle` names once `supervisor` is dead, from
    /// what the names alone prove, or why not: a backend whose kernel ends a dead owner's tree
    /// has nothing to sweep, a slice needs its verified creation record, and a process group must
    /// be led by the supervisor itself, because only then are its members only the run's.
    pub fn sweepable(&self, handle: &Handle, supervisor: &Identity) -> Result<(), String> {
        if !self.names(handle) {
            return Err("the unit belongs to another backend".into());
        }
        match handle {
            Handle::Slice { dir, ownership, .. } => match ownership {
                crate::isolation::systemd::lease::SliceOwnership::Owned { .. } => Ok(()),
                _ => Err(format!(
                    "{} has no verified creation record, so it is not swept",
                    dir.display()
                )),
            },
            Handle::Group { leader } if leader == supervisor => Ok(()),
            Handle::Group { leader } => Err(format!(
                "process group {} is led by another process than its supervisor, so its members \
                 are not only the run's",
                leader.pid
            )),
            #[cfg(any(test, feature = "test-isolation"))]
            Handle::Fake { .. } => match self.declared().owner_death {
                OwnerDeath::Sweep => Ok(()),
                OwnerDeath::KernelKill => Err("the kernel ends a dead owner's tree".into()),
                OwnerDeath::RunsOn => Err("this backend cannot end a dead owner's tree".into()),
            },
        }
    }
}

/// Whether `who` is proved dead: its ID names no process, names a process of another birth, or
/// names it as a zombie that runs nothing more, with no other thread left running. A birth that is not Linux clock ticks, a start that
/// was never read, a boot that was never named or cannot be told, and a read that fails prove
/// nothing, and are errors.
pub fn proved_dead(who: &Identity) -> Result<bool, String> {
    let Birth::LinuxTicks { ticks, boot } = &who.birth else {
        return Err(format!("process {} has no Linux birth", who.pid));
    };
    if *ticks == 0 {
        return Err(format!("process {} was named with no start time", who.pid));
    }
    if boot.as_str().is_empty() {
        return Err(format!("process {} was named with no boot", who.pid));
    }
    match fastgate_base::process::same_boot(boot) {
        Some(true) => {}
        Some(false) => return Ok(true),
        None => return Err("this boot cannot be told".into()),
    }
    group::members::ended(who.pid, *ticks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_base::process::BootToken;

    fn ticks(who: &Identity) -> u64 {
        match who.birth {
            Birth::LinuxTicks { ticks, .. } => ticks,
            _ => panic!("a Linux birth"),
        }
    }

    #[test]
    fn a_supervisor_is_dead_only_when_its_birth_proves_it() {
        let me = Identity::this().expect("this process");
        assert_eq!(proved_dead(&me), Ok(false), "a live process");
        let reborn = Identity {
            birth: Birth::LinuxTicks {
                ticks: ticks(&me) + 1,
                boot: match &me.birth {
                    Birth::LinuxTicks { boot, .. } => boot.clone(),
                    _ => unreachable!(),
                },
            },
            ..me.clone()
        };
        assert_eq!(proved_dead(&reborn), Ok(true), "its ID names another birth");
        let mut child =
            fastgate_base::reaper::spawn(&mut std::process::Command::new("true")).expect("true");
        let short = Identity::of(child.id()).expect("read").expect("it lives");
        child.wait().expect("reaped");
        assert_eq!(proved_dead(&short), Ok(true), "its ID names no process");
        let unread = Identity {
            birth: Birth::LinuxTicks {
                ticks: 0,
                boot: BootToken::new(fastgate_base::process::linux::boot_id().expect("boot ID")),
            },
            ..me.clone()
        };
        assert!(
            proved_dead(&unread).is_err(),
            "no start time proves nothing"
        );
        let unnamed = Identity {
            birth: Birth::LinuxTicks {
                ticks: ticks(&me),
                boot: BootToken::new(""),
            },
            ..me.clone()
        };
        assert!(proved_dead(&unnamed).is_err(), "no boot proves nothing");
        let other_boot = Identity {
            birth: Birth::LinuxTicks {
                ticks: ticks(&me),
                boot: BootToken::new("00000000-0000-0000-0000-000000000000"),
            },
            ..me
        };
        assert_eq!(proved_dead(&other_boot), Ok(true), "another boot's process");
    }

    #[test]
    fn a_zombie_supervisor_is_dead() {
        let mut child =
            fastgate_base::reaper::spawn(&mut std::process::Command::new("true")).expect("true");
        let who = Identity::of(child.id()).expect("read").expect("it lives");
        let pinned = fastgate_base::process::linux::pin(child.id()).expect("pinned");
        assert_eq!(
            fastgate_base::process::linux::exited_within(&pinned, Duration::from_secs(5)),
            Ok(true)
        );
        assert_eq!(proved_dead(&who), Ok(true), "an unreaped exit runs nothing");
        child.wait().expect("reaped");
    }

    /// A leader whose main thread exited reads as a zombie while its other threads still run;
    /// it has not died, so its tree is not swept.
    #[test]
    fn a_zombie_leader_whose_threads_still_run_is_not_dead() {
        let script = "import ctypes, threading, time\n\
                      threading.Thread(target=time.sleep, args=(30,)).start()\n\
                      print('ready', flush=True)\n\
                      ctypes.CDLL(None).pthread_exit(None)\n";
        let mut child = fastgate_base::reaper::spawn(
            std::process::Command::new("/usr/bin/python3")
                .args(["-c", script])
                .stdout(std::process::Stdio::piped()),
        )
        .expect("python3");
        let who = Identity::of(child.id()).expect("read").expect("it lives");
        let mut line = String::new();
        std::io::BufRead::read_line(
            &mut std::io::BufReader::new(child.stdout.take().expect("its output")),
            &mut line,
        )
        .expect("it started its thread");
        let stat = std::path::PathBuf::from(format!("/proc/{}/stat", child.id()));
        assert!(
            crate::isolation::poll::wait(Duration::from_secs(5), || {
                std::fs::read_to_string(&stat).is_ok_and(|text| text.contains(") Z "))
            }),
            "its main thread exited"
        );
        assert_eq!(proved_dead(&who), Ok(false), "its other thread still runs");
        let _ = child.kill();
        let _ = child.wait();
    }

    /// A sweep stops sending at its caller's deadline when that comes before its own time.
    #[test]
    fn a_sweep_ends_by_its_callers_deadline() {
        let soon = Instant::now() + Duration::from_millis(50);
        let end = fastgate_base::bounded_io::within(Some(soon), sweep_end);
        assert!(end <= soon + Duration::from_millis(1), "{end:?} {soon:?}");
        let later = Instant::now() + SWEEP_FOR * 10;
        let end = fastgate_base::bounded_io::within(Some(later), sweep_end);
        assert!(end < later, "its own time comes first");
    }
}
