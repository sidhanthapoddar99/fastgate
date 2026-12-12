//! The systemd and process-group units on a platform that has neither. Their records keep their
//! names, so the queue reads the same on every platform. A value that would hold a live slice,
//! group or reaper cannot be made here, so the code that uses one is unreachable, and every
//! question about the host answers that the units are absent, or fails, never with a guess.

pub(crate) const ABSENT: &str = "this platform has no systemd user manager or cgroup tree";

/// A value no code can make: a type that holds one cannot exist on this platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Never {}

pub(crate) mod systemd {
    pub(crate) mod client {
        use std::process::Child;

        pub(crate) use fastgate_exec::isolation::outcome::RunError;

        /// Ends a child that will never be used and reaps it on its own thread.
        pub(crate) fn stop(mut child: Child) {
            let _ = child.kill();
            let _ = std::thread::Builder::new().spawn(move || child.wait());
        }

        /// No manager runs here, so no invocation ID names a unit of one.
        pub(crate) fn valid_invocation(_: &str) -> bool {
            false
        }
    }

    pub(crate) mod scope {
        pub(crate) use fastgate_exec::isolation::outcome::{RetirementError, RetirementStage};
        pub(crate) use fastgate_exec::isolation::unit_name as name;
    }

    pub(crate) mod cgroup {
        use std::path::PathBuf;

        pub(crate) fn own() -> Result<PathBuf, String> {
            Err(super::super::ABSENT.to_owned())
        }

        pub(crate) fn of_process(_: u32) -> Result<PathBuf, String> {
            Err(super::super::ABSENT.to_owned())
        }

        pub(crate) mod manager {
            pub(crate) fn available() -> bool {
                false
            }

            pub(crate) fn state() -> Result<bool, String> {
                Ok(false)
            }
        }

        pub(crate) mod usage {
            use fastgate_exec::isolation::outcome::Usage;

            pub(crate) fn from_pin(pin: &crate::machine::units::Pin) -> Option<Usage> {
                match *pin {}
            }
        }
    }

    pub(crate) mod lease {
        use super::super::Never;
        use std::path::{Path, PathBuf};

        pub(crate) use fastgate_exec::isolation::outcome::{LauncherOom, MemoryHigh, SliceMemory};
        pub(crate) use fastgate_exec::isolation::ownership::SliceOwnership;
        pub(crate) use fastgate_exec::isolation::types::weight;

        use crate::machine::units::Pin;
        use fastgate_exec::isolation::outcome::{RetirementError, RunError};
        use std::ffi::OsString;
        use std::process::Command;
        use std::time::Instant;

        /// A lease slice. None can be made here, so every method is unreachable.
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub(crate) struct Slice {
            pub(crate) name: String,
            pub(crate) scope: String,
            never: Never,
        }

        impl Slice {
            pub(crate) fn from_dir(_: &Path) -> Option<Self> {
                None
            }

            pub(crate) fn dir(&self) -> PathBuf {
                match self.never {}
            }

            pub(crate) fn create(
                &self,
                _: &str,
                _: u64,
                _: u32,
            ) -> Result<SliceOwnership, RunError> {
                match self.never {}
            }

            pub(crate) fn create_gate(
                &self,
                _: &str,
                _: u64,
                _: u32,
            ) -> Result<SliceOwnership, RunError> {
                match self.never {}
            }

            pub(crate) fn command_owned(
                &self,
                _: &[OsString],
                _: Option<u64>,
                _: &str,
                _: bool,
            ) -> Command {
                match self.never {}
            }

            pub(crate) fn bind_ownership(
                &self,
                _: &SliceOwnership,
            ) -> Result<SliceOwnership, String> {
                match self.never {}
            }

            pub(crate) fn bind_pinned(
                &self,
                _: &SliceOwnership,
            ) -> Result<(SliceOwnership, Pin), String> {
                match self.never {}
            }

            pub(crate) fn unstarted_ownership(
                &self,
                _: &SliceOwnership,
            ) -> Result<Option<SliceOwnership>, String> {
                match self.never {}
            }

            pub(crate) fn stop_owned(
                &self,
                _: &SliceOwnership,
                _: bool,
            ) -> Result<(), RetirementError> {
                match self.never {}
            }

            pub(crate) fn created_gone(&self, _: &SliceOwnership, _: &str) -> bool {
                match self.never {}
            }

            pub(crate) fn hold_launcher_units(
                &self,
                _: &SliceOwnership,
                _: MemoryHigh,
                _: Instant,
                _: impl Fn() -> Result<bool, String>,
            ) -> Result<Option<(SliceOwnership, [HeldUnit; 2])>, String> {
                match self.never {}
            }

            pub(crate) fn launcher_oom(
                &self,
                _: &SliceOwnership,
                _: &Pin,
                _: Option<&str>,
                _: Option<&Pin>,
            ) -> Result<(Option<LauncherOom>, Option<FailedScope>), String> {
                match self.never {}
            }

            pub(crate) fn pin_launcher_scope(&self, _: &Pin, _: u32) -> Option<Pin> {
                match self.never {}
            }

            pub(crate) fn watch_launcher_scope(&self, _: &Pin) -> Result<(), String> {
                match self.never {}
            }

            pub(crate) fn launcher_lost_to_memory(&self, _: &Pin, _: Option<&Pin>) -> bool {
                match self.never {}
            }

            pub(crate) fn settled_peak(&self, _: &SliceOwnership, _: &Pin) -> Option<u64> {
                match self.never {}
            }
        }

        #[derive(Debug)]
        pub(crate) enum FailedScope {}

        impl FailedScope {
            pub(crate) fn reset(self) {
                match self {}
            }
        }

        /// What a retired slice and its scope showed about memory and kills.
        pub(crate) struct FinalEvidence {
            pub(crate) memory: Result<SliceMemory, String>,
            pub(crate) scope_kill: Result<bool, String>,
            pub(crate) failed_scope: Option<FailedScope>,
        }

        #[derive(Debug, Clone)]
        pub(crate) enum HeldUnit {}

        impl HeldUnit {
            pub(crate) fn write_bytes(&self) -> Option<u64> {
                match *self {}
            }

            pub(crate) fn invocation(&self) -> Option<&str> {
                match *self {}
            }

            pub(crate) fn cap_baseline(&self) -> Option<CapBaseline> {
                match *self {}
            }

            pub(crate) fn killed(&self) -> Result<bool, String> {
                match *self {}
            }

            pub(crate) fn final_evidence(
                &self,
                _: &Slice,
                _: &SliceOwnership,
                _: &Self,
                _: [Option<CapBaseline>; 2],
            ) -> FinalEvidence {
                match *self {}
            }
        }

        #[derive(Debug, Clone, Copy)]
        pub(crate) enum CapBaseline {}

        pub(crate) fn verify_memory_cap(_: &Path, _: u64) -> Result<u64, String> {
            Err(super::super::ABSENT.to_owned())
        }

        /// Every limit a lease slice asks for is one this host lacks.
        pub(crate) fn applied(
            _: &Path,
            memory: u64,
            weight: u32,
        ) -> fastgate_exec::capabilities::Applied {
            use fastgate_exec::capabilities::{Applied, Limit, NotApplied};
            Applied {
                memory: Limit::NotApplied {
                    asked: memory,
                    why: NotApplied::HostLacks,
                },
                swap_off: Limit::NotApplied {
                    asked: (),
                    why: NotApplied::HostLacks,
                },
                cpu_weight: Limit::NotApplied {
                    asked: u16::try_from(weight).unwrap_or(u16::MAX),
                    why: NotApplied::HostLacks,
                },
                ..Applied::not_asked()
            }
        }

        pub(crate) mod presence {
            use std::path::Path;

            pub(crate) fn populated_owned<F>(_: &Path, _: &F) -> Result<bool, String> {
                Err(super::super::super::ABSENT.to_owned())
            }
        }
    }

    pub(crate) mod membership {
        use crate::machine::units::Pin;

        pub(crate) fn prove(anchor: Pin, _: (u32, u64)) -> Result<Pin, String> {
            match anchor {}
        }
    }

    /// No cgroup holds memory here, so a cgroup's reading fails and a pinned one cannot exist.
    pub(crate) mod memory_sample {
        use crate::machine::units::Pin;
        use fastgate_exec::isolation::types::MemoryReading;
        use std::io;
        use std::path::Path;

        fn absent() -> io::Error {
            io::Error::new(io::ErrorKind::Unsupported, super::super::ABSENT)
        }

        pub(crate) fn read(_: &Path) -> io::Result<Option<MemoryReading>> {
            Err(absent())
        }

        pub(crate) fn read_at(dir: &Pin) -> io::Result<Option<MemoryReading>> {
            match *dir {}
        }

        pub(crate) fn estimate(_: &Path) -> io::Result<Option<(MemoryReading, u64)>> {
            Err(absent())
        }

        pub(crate) fn capacity(parent: &Pin, _: u64, _: &[(Pin, u64, usize)]) -> io::Result<u64> {
            match *parent {}
        }

        pub(crate) fn upper_bound(
            parent: &Pin,
            _: u64,
            _: Option<&Path>,
            _: Option<&Path>,
        ) -> io::Result<u64> {
            match *parent {}
        }
    }
}

pub(crate) mod group {
    pub(crate) mod members {
        use super::super::ABSENT;
        use fastgate_exec::isolation::handle::Presence;
        use std::path::Path;

        /// No group named is no group this process is within; a named one cannot be read here.
        pub(crate) fn within(group: Option<(u32, u64)>) -> Result<bool, String> {
            match group {
                None => Ok(false),
                Some(_) => Err(ABSENT.to_owned()),
            }
        }

        pub(crate) fn has_live_members(_: u32) -> Result<bool, String> {
            Err(ABSENT.to_owned())
        }

        pub(crate) fn anchor_alive(_: u32, _: (u32, u64)) -> Result<bool, String> {
            Err(ABSENT.to_owned())
        }

        pub(crate) fn presence(_: u32, _: u64, _: Option<&Path>) -> Presence {
            Presence::Unknown(ABSENT.to_owned())
        }
    }

    pub(crate) mod reaper {
        /// Nothing for a launcher to reap here: the backend's unit holds and reaps the processes
        /// it starts, and an orphan is never the launcher's child.
        pub(crate) struct Reaper;

        impl Reaper {
            pub(crate) fn start() -> Result<Self, String> {
                Ok(Self)
            }
        }
    }

    pub(crate) mod tree {
        pub(crate) fn sample_writes() -> Result<u64, String> {
            Err(super::super::ABSENT.to_owned())
        }
    }

    pub(crate) mod ledger {
        use std::collections::BTreeMap;
        use std::path::{Path, PathBuf};

        pub(crate) fn file_in(dir: &Path) -> PathBuf {
            dir.join("members.json")
        }

        /// No group witness runs here, so no ledger is ever written or read.
        pub(crate) struct Ledger;

        impl Ledger {
            pub(crate) fn new(_: &Path, _: (u32, u64)) -> Self {
                Self
            }

            pub(crate) fn begin(&mut self, _: u32) -> Result<(), String> {
                Err(super::super::ABSENT.to_owned())
            }

            pub(crate) fn refresh(&mut self, _: u32) -> Result<(), String> {
                Err(super::super::ABSENT.to_owned())
            }
        }

        pub(crate) fn read(_: &Path) -> Result<BTreeMap<u32, u64>, String> {
            Err(super::super::ABSENT.to_owned())
        }
    }
}

pub(crate) mod signal {
    use crate::machine::handoff::Payload;
    use crate::machine::procs::Signal;
    use fastgate_exec::isolation::Unit;
    use fastgate_exec::isolation::stop::StopStep;
    use std::path::Path;

    /// The trees a launcher can signal. No slice exists here, so none can be listed or signalled;
    /// a run's own tree is the unit the launcher made, which its backend stops.
    pub(crate) enum Tree<'a> {
        Slice(&'a Path),
        Unit(&'a Unit),
    }

    /// The tree of a launcher that made its run's unit: the unit its payload runs in.
    pub(crate) fn group_tree(payload: &Payload) -> Option<Tree<'_>> {
        payload.unit().map(Tree::Unit)
    }

    /// How many of the tree's processes are left besides the launcher and its exited payload. A
    /// unit counts its members itself and never holds the launcher.
    pub(crate) fn others(tree: Tree<'_>, payload: u32) -> Result<usize, String> {
        let _ = payload;
        match tree {
            Tree::Slice(dir) => Err(format!("{}: {}", dir.display(), super::ABSENT)),
            Tree::Unit(unit) => crate::machine::handoff::members(unit),
        }
    }

    /// Sends one step of a stop to the whole tree.
    pub(crate) fn send(tree: Tree<'_>, sig: Signal) -> Result<(), String> {
        let step = if sig == Signal::KILL {
            StopStep::Hard
        } else {
            StopStep::Polite
        };
        match tree {
            Tree::Slice(dir) => Err(format!("{}: {}", dir.display(), super::ABSENT)),
            Tree::Unit(unit) => unit.stop(step).map(|_| ()),
        }
    }
}

pub(crate) mod recorder {
    /// No cgroup tree holds a recorder on this platform.
    pub(crate) fn active_below(pin: &crate::machine::units::Pin, _: &str) -> bool {
        match *pin {}
    }
}

#[cfg(test)]
mod tests {
    /// A launch held in a unit names no group, so its process is not within one; a group it
    /// does name cannot be read here, which is an error, never a guess.
    #[test]
    fn a_launch_naming_no_group_is_within_none_and_a_named_group_cannot_be_read() {
        assert_eq!(super::group::members::within(None), Ok(false));
        assert!(super::group::members::within(Some((1, 1))).is_err());
    }
}
