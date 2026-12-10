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
        use std::io;
        use std::process::{Child, Command};
        use std::time::Instant;

        pub(crate) use fastgate_exec::isolation::outcome::RunError;

        pub(crate) fn spawn_if(
            _: Command,
            _: Instant,
            _: impl FnOnce() -> bool + Send + 'static,
        ) -> io::Result<Child> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                super::super::ABSENT,
            ))
        }

        pub(crate) fn signal_child<S>(_: &Child, _: S) -> io::Result<()> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                super::super::ABSENT,
            ))
        }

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

        pub(crate) use crate::machine::CGROUP_ROOT as ROOT;

        pub(crate) fn own() -> Result<PathBuf, String> {
            Err(super::super::ABSENT.to_owned())
        }

        pub(crate) fn of_process(_: u32) -> Result<PathBuf, String> {
            Err(super::super::ABSENT.to_owned())
        }

        pub(crate) fn unlinked<F>(_: &F) -> std::io::Result<bool> {
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                super::super::ABSENT,
            ))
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

            pub(crate) fn from_pin<F>(_: &F) -> Option<Usage> {
                None
            }
        }
    }

    pub(crate) mod lease {
        use super::super::Never;
        use std::path::{Path, PathBuf};

        pub(crate) use fastgate_exec::isolation::outcome::{LauncherOom, MemoryHigh, SliceMemory};
        pub(crate) use fastgate_exec::isolation::ownership::SliceOwnership;
        pub(crate) use fastgate_exec::isolation::types::weight;

        /// A lease slice. None can be made here, so every method is unreachable.
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub(crate) struct Slice {
            pub(crate) name: String,
            never: Never,
        }

        impl Slice {
            pub(crate) fn from_dir(_: &Path) -> Option<Self> {
                None
            }

            pub(crate) fn dir(&self) -> PathBuf {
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

        #[derive(Debug, Clone)]
        pub(crate) enum HeldUnit {}

        impl HeldUnit {
            pub(crate) fn write_bytes(&self) -> Option<u64> {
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

            pub(crate) fn populated(_: &Path) -> Result<bool, String> {
                Err(super::super::super::ABSENT.to_owned())
            }

            pub(crate) fn populated_owned<F>(_: &Path, _: &F) -> Result<bool, String> {
                Err(super::super::super::ABSENT.to_owned())
            }
        }
    }

    pub(crate) mod membership {
        use std::path::Path;

        pub(crate) fn prove(_: &Path, _: u32) -> Result<(), String> {
            Err(super::super::ABSENT.to_owned())
        }
    }

    pub(crate) mod memory_sample {}
}

pub(crate) mod group {
    pub(crate) mod members {
        use super::super::ABSENT;
        use fastgate_exec::isolation::handle::Presence;
        use std::path::Path;

        pub(crate) fn within(_: Option<(u32, u64)>) -> Result<bool, String> {
            Err(ABSENT.to_owned())
        }

        pub(crate) fn leader_running(_: u32, _: u64) -> Result<bool, String> {
            Err(ABSENT.to_owned())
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
        use super::super::Never;

        pub(crate) struct Reaper(Never);

        impl Reaper {
            pub(crate) fn start() -> Result<Self, String> {
                Err(super::super::ABSENT.to_owned())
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
            pub(crate) fn new(_: &Path) -> Self {
                Self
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
    use std::path::Path;

    /// The trees a launcher can signal. Only a slice is named off Linux, and none exists here.
    pub(crate) enum Tree<'a> {
        Slice(&'a Path),
    }

    impl Tree<'_> {
        pub(crate) fn signal<S>(self, _: S) -> Result<(), String> {
            Err(super::ABSENT.to_owned())
        }
    }
}
