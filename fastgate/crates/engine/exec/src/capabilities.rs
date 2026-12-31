//! What an isolation backend can enforce and measure, as values read from the host, and the one
//! rule that turns a request and the guard into a refusal or a plan.
//!
//! A host's `Declared` set comes from its probes, so a reading that failed is `Unread`, never the
//! best value. Every refusal that depends on the platform goes through [`plan`].

mod plan;
pub mod writes;

pub use plan::{Asked, Refusal, plan};

use std::time::Duration;

/// How a limit is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Enforcement {
    /// The kernel holds it.
    Kernel,
    /// fastgate measures at this interval and stops the work that crosses it.
    Policed { every: Duration },
    /// Nothing holds it on this host.
    Absent,
}

/// A value read from the host, or why it could not be read. A decision treats `Unread` as
/// `Absent`; a report prints it as unknown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probed<T> {
    Known(T),
    Unread(String),
}

/// How a number is measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Measure {
    Exact,
    /// Samples that can miss what ran between them, so the true value is at least this.
    LowerBound,
    Absent,
}

/// What a memory peak counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeakKind {
    /// The pages a cgroup is charged for.
    ChargedPages,
    /// Committed private memory.
    Commit,
    /// The sum of each process's own footprint.
    Footprint,
}

impl PeakKind {
    /// What a report's `peak_scope` says a peak of this kind covers. A sampled sum is a lower
    /// bound, because a process that ends between two samples is missed.
    pub const fn scope(self) -> &'static str {
        match self {
            Self::ChargedPages => "cgroup slice",
            Self::Commit => "job commit",
            Self::Footprint => "footprint, sampled, at least",
        }
    }

    /// What a peak history's key adds for this kind, so peaks of different kinds never feed one
    /// estimate. A cgroup's charged pages add nothing, so the keys already written keep their
    /// names.
    pub const fn history_key(self) -> Option<&'static str> {
        match self {
            Self::ChargedPages => None,
            Self::Commit => Some("commit"),
            Self::Footprint => Some("footprint"),
        }
    }
}

/// What a hard stop reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// The whole unit, whatever its processes did.
    Unit,
    /// Every member fastgate has seen.
    Tracked,
}

/// What can leave a unit's tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Escape {
    /// Only work handed to a service outside the unit.
    BrokerOnly,
    /// Also a process that starts a session of its own.
    SetsidPossible,
}

/// What happens to the tree when its launcher dies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnerDeath {
    /// The kernel ends it.
    KernelKill,
    /// The next admission scan ends it, once the launcher is proved dead and the lease's lock is
    /// free.
    Sweep,
    /// It runs on until it ends by itself.
    RunsOn,
}

/// How an empty unit is shown to be empty.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Proof {
    Kernel,
    Observed,
}

impl Proof {
    /// Whether this proof is at least as strong as `bar`: a kernel proof meets every bar, an
    /// observed one meets only an observed bar.
    pub const fn meets(self, bar: Proof) -> bool {
        matches!(
            (self, bar),
            (Proof::Kernel, _) | (Proof::Observed, Proof::Observed)
        )
    }
}

/// How fastgate learns that a memory limit acted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapEvidence {
    KernelEvents,
    OwnKill,
    Absent,
}

/// The backend a host runs its units with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Systemd,
    Group,
    Job,
    Darwin,
}

impl Kind {
    /// The kind of backend this platform builds, for a message that must name it when the host's
    /// own backend could not be read: on Linux the systemd one, whose absence the message names.
    pub const fn platform() -> Self {
        #[cfg(windows)]
        return Self::Job;
        #[cfg(target_os = "macos")]
        return Self::Darwin;
        #[cfg(not(any(windows, target_os = "macos")))]
        return Self::Systemd;
    }

    /// The backend's name in `doctor` and in a report.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Systemd => "systemd",
            Self::Group => "group",
            Self::Job => "job",
            Self::Darwin => "darwin",
        }
    }

    /// The units a hard stop reaches.
    pub const fn kill(self) -> Reach {
        match self {
            Self::Systemd | Self::Job => Reach::Unit,
            Self::Group | Self::Darwin => Reach::Tracked,
        }
    }

    /// How a unit's retirement is shown.
    pub const fn retirement(self) -> Proof {
        match self {
            Self::Systemd | Self::Job => Proof::Kernel,
            Self::Group | Self::Darwin => Proof::Observed,
        }
    }

    /// What can leave a unit's tree.
    pub const fn escape(self) -> Escape {
        match self {
            Self::Systemd | Self::Job => Escape::BrokerOnly,
            Self::Group | Self::Darwin => Escape::SetsidPossible,
        }
    }

    /// Whether a stop can ask the tree to end before it kills it.
    pub const fn polite_stop(self) -> bool {
        !matches!(self, Self::Job)
    }

    /// Why a gate command cannot start without a run unit of its own here. On Linux a systemd
    /// scope holds the gate's soft and hard limits; on macOS the darwin backend polices a hard
    /// budget of its own; on Windows the job backend has no soft limit or cap kill evidence.
    pub const fn gate_refusal(self) -> &'static str {
        match self {
            Self::Systemd | Self::Group => "a gate command requires its own systemd scope",
            Self::Job => {
                "a gate command requires a soft memory limit, which the job backend cannot hold"
            }
            Self::Darwin => {
                "a gate command requires its own memory budget, which the darwin backend cannot hold here"
            }
        }
    }
}

/// How a gate command's memory is held on a host that declares a capability set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateMemory {
    /// Both a soft line and a hard memory cap hold (such as a systemd slice).
    SoftAndHard,
    /// Only a hard memory budget holds, with evidence when it acted (no soft line).
    HardOnly,
    /// This host cannot hold a gate command's memory.
    Unsupported,
}

/// What this host's backend can do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Declared {
    pub backend: Kind,
    pub memory_cap: Probed<Enforcement>,
    /// The gate's memory high line.
    pub memory_soft: Probed<Enforcement>,
    pub swap_off: Probed<Enforcement>,
    pub cpu_weight: Probed<Enforcement>,
    pub write_cap: Probed<Enforcement>,
    pub polite_stop: bool,
    pub kill: Reach,
    pub escape: Escape,
    pub owner_death: OwnerDeath,
    pub retirement: Proof,
    pub peak: (Measure, PeakKind),
    pub cpu_time: Measure,
    pub writes: Probed<Measure>,
    pub cap_evidence: CapEvidence,
    /// Whether a target unit's retirement can be told apart from its siblings', so targets can
    /// run side by side.
    pub parallel: bool,
}

/// The Linux host readings a `Declared` set is made from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Readings {
    /// Whether a user systemd manager can make scopes for this queue, or why that is unread.
    pub manager: Result<bool, String>,
    /// Whether that manager delegates the `io` controller, or why that is unread.
    pub io: Result<bool, String>,
    /// Whether that manager delegates the `cpu` controller, which holds a unit's CPU weight, or
    /// why that is unread.
    pub cpu: Result<bool, String>,
    /// Whether that manager's memory controller can turn a unit's swap off, which needs the
    /// kernel's swap accounting, or why that is unread.
    pub swap: Result<bool, String>,
    /// Whether the per-process write counters can be read.
    pub write_sampling: bool,
}

/// How often the launcher checks a running lease's write counter against its cap.
pub(crate) const LAUNCHER_POLL: Duration = Duration::from_millis(100);
/// How often the macOS backend samples its tree's footprints and members.
pub(crate) const MACOS_SAMPLE_EVERY: Duration = Duration::from_millis(100);

impl Declared {
    /// A Linux host from its readings: the `systemd` backend when the manager can make scopes,
    /// else the `group` backend.
    pub fn linux(readings: Readings) -> Self {
        // The launcher measures the write cap at its start and stops a run whose counter it
        // cannot read, so an unread counter here is reported and left to that check.
        let write_cap = if readings.write_sampling {
            Probed::Known(Enforcement::Policed {
                every: LAUNCHER_POLL,
            })
        } else {
            Probed::Unread("process-tree write sampling is unavailable".into())
        };
        let manager = match readings.manager {
            Ok(true) => return Self::systemd(write_cap, readings),
            Ok(false) => Probed::Known(Enforcement::Absent),
            Err(why) => Probed::Unread(why),
        };
        let writes = if readings.write_sampling {
            Probed::Known(Measure::LowerBound)
        } else {
            Probed::Unread("process-tree write sampling is unavailable".into())
        };
        Self {
            memory_cap: manager,
            write_cap,
            writes,
            owner_death: OwnerDeath::Sweep,
            ..Self::absent(Kind::Group)
        }
    }

    /// The `systemd` backend, whose manager delegates the memory controller, so a slice holds its
    /// memory cap and soft line; its CPU weight and swap hold only where the manager delegates
    /// them too.
    fn systemd(write_cap: Probed<Enforcement>, readings: Readings) -> Self {
        let kernel = Probed::Known(Enforcement::Kernel);
        let held = |delegated: Result<bool, String>| match delegated {
            Ok(true) => Probed::Known(Enforcement::Kernel),
            Ok(false) => Probed::Known(Enforcement::Absent),
            Err(why) => Probed::Unread(why),
        };
        let io = readings.io;
        Self {
            memory_cap: kernel.clone(),
            memory_soft: kernel,
            swap_off: held(readings.swap),
            cpu_weight: held(readings.cpu),
            write_cap,
            peak: (Measure::Exact, PeakKind::ChargedPages),
            cpu_time: Measure::Exact,
            writes: match io {
                Ok(true) => Probed::Known(Measure::Exact),
                Ok(false) => Probed::Known(Measure::LowerBound),
                Err(why) => Probed::Unread(why),
            },
            cap_evidence: CapEvidence::KernelEvents,
            owner_death: OwnerDeath::Sweep,
            parallel: true,
            ..Self::absent(Kind::Systemd)
        }
    }

    /// The `job` backend: Job Objects nested from a run Job its launcher holds, with
    /// `memory_cap` and `cpu_weight` as a test Job on this host kept them. A commit the cap
    /// refuses leaves the Job's violation flags clear, so it cannot show that its cap acted.
    pub fn job(memory_cap: Probed<Enforcement>, cpu_weight: Probed<Enforcement>) -> Self {
        Self {
            memory_cap,
            cpu_weight,
            owner_death: OwnerDeath::KernelKill,
            peak: (Measure::Exact, PeakKind::Commit),
            cpu_time: Measure::Exact,
            parallel: true,
            ..Self::absent(Kind::Job)
        }
    }

    /// The `darwin` backend: a session and process groups that fastgate tracks itself, with a
    /// memory budget it polices by sampling each member's footprint. `footprint` is this process's
    /// own, read at the probe: only a footprint that could be read makes the budget and the peak
    /// count, and only a budget that is policed can leave a kill of fastgate's own as evidence.
    pub fn darwin(footprint: Result<u64, String>) -> Self {
        let unread = match footprint {
            Ok(bytes) if bytes > 0 => None,
            Ok(_) => Some("this process's footprint reads as zero".to_owned()),
            Err(why) => Some(format!("this process's footprint: {why}")),
        };
        let (memory_cap, peak, cap_evidence) = match unread {
            None => (
                Probed::Known(Enforcement::Policed {
                    every: MACOS_SAMPLE_EVERY,
                }),
                (Measure::LowerBound, PeakKind::Footprint),
                CapEvidence::OwnKill,
            ),
            Some(why) => (
                Probed::Unread(why),
                (Measure::Absent, PeakKind::Footprint),
                CapEvidence::Absent,
            ),
        };
        Self {
            memory_cap,
            peak,
            cap_evidence,
            owner_death: OwnerDeath::Sweep,
            parallel: true,
            ..Self::absent(Kind::Darwin)
        }
    }

    /// The queue lease a command runs in, on a `backend` host, whose memory cap is what the
    /// lease's own unit holds: the one fact that decides whether a required guard can be met
    /// inside it. It reads nothing from the host.
    pub fn lease(backend: Kind, memory_cap: Probed<Enforcement>) -> Self {
        Self {
            memory_cap,
            ..Self::absent(backend)
        }
    }

    /// How a gate command's memory can be held on a host that declares this set. A soft line holds
    /// when both it and a memory cap hold; without a soft line, a hard budget suffices only when
    /// fastgate can tell that the budget acted.
    pub fn gate_memory(&self) -> GateMemory {
        let capped = matches!(
            self.memory_cap,
            Probed::Known(Enforcement::Kernel | Enforcement::Policed { .. })
        );
        let soft = matches!(
            self.memory_soft,
            Probed::Known(Enforcement::Kernel | Enforcement::Policed { .. })
        );
        if capped && soft {
            GateMemory::SoftAndHard
        } else if capped && self.cap_evidence != CapEvidence::Absent {
            GateMemory::HardOnly
        } else {
            GateMemory::Unsupported
        }
    }

    /// A `backend` that holds no limit and measures nothing, with its fixed stop and proof.
    fn absent(backend: Kind) -> Self {
        let absent = Probed::Known(Enforcement::Absent);
        Self {
            backend,
            memory_cap: absent.clone(),
            memory_soft: absent.clone(),
            swap_off: absent.clone(),
            cpu_weight: absent.clone(),
            write_cap: absent,
            polite_stop: backend.polite_stop(),
            kill: backend.kill(),
            escape: backend.escape(),
            owner_death: OwnerDeath::RunsOn,
            retirement: backend.retirement(),
            peak: (Measure::Absent, PeakKind::ChargedPages),
            cpu_time: Measure::Absent,
            writes: Probed::Known(Measure::Absent),
            cap_evidence: CapEvidence::Absent,
            parallel: false,
        }
    }
}

/// What a unit showed about how it held and ended its work, read from the unit while and after
/// the work ran, never from what the host declared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evidence {
    /// What the unit's memory peak counted.
    pub peak: PeakKind,
    /// Whether a polite stop could be sent to the unit.
    pub polite_stop: bool,
    /// What could leave the unit's tree.
    pub escape: Escape,
    /// How the unit's retirement was proved.
    pub retirement: Proof,
    /// How a memory limit acted on the unit, as far as the unit showed it.
    pub cap: CapEvent,
    /// Processes seen leaving the unit's group, which a backend that tracks members still ended.
    pub escaped: u32,
}

/// How a memory limit acted on a unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CapEvent {
    None,
    /// The kernel killed this many of the unit's processes at its cap.
    KernelKill {
        count: u64,
    },
    /// The run's cap was reached while this unit ran; it is not known which process met it.
    ReachedDuring {
        bytes: u64,
    },
    /// fastgate killed the unit after sampling `sampled` bytes over its `budget`.
    Policed {
        sampled: u64,
        budget: u64,
    },
    /// It could not be read, and why.
    Unknown(String),
}

/// What one unit really got, read back from the OS after it was made, never copied from the ask.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied {
    pub memory: Limit<u64>,
    pub memory_soft: Limit<u64>,
    pub swap_off: Limit<()>,
    pub cpu_weight: Limit<u16>,
    pub write_cap: Limit<u64>,
}

impl Applied {
    /// A unit with no limit of its own asked for.
    pub fn not_asked() -> Self {
        Self {
            memory: Limit::NotAsked,
            memory_soft: Limit::NotAsked,
            swap_off: Limit::NotAsked,
            cpu_weight: Limit::NotAsked,
            write_cap: Limit::NotAsked,
        }
    }
}

/// One limit as it stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Limit<T> {
    NotAsked,
    Kernel(T),
    Policed { value: T, every: Duration },
    NotApplied { asked: T, why: NotApplied },
}

impl<T> Limit<T> {
    /// An asked value the host's units cannot hold.
    pub(crate) fn lacked(asked: Option<T>) -> Self {
        asked.map_or(Self::NotAsked, |asked| Self::NotApplied {
            asked,
            why: NotApplied::HostLacks,
        })
    }
}

/// Why an asked limit does not hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotApplied {
    /// The host declares the limit absent.
    HostLacks,
    /// The OS refused to set it.
    Refused { os: String },
    /// It was set, but reading it back failed or disagreed.
    Unverified { why: String },
}

#[cfg(test)]
mod tests;
