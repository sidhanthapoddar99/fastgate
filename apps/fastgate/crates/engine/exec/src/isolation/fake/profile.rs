//! What a fake backend imitates: a platform's declared set and the limits its units get back, with
//! the faults a test asks it to show. Every value here is chosen once, so a profile never claims
//! more than the backend it imitates would.

use crate::capabilities::{
    Applied, CapEvidence, Declared, Enforcement, Escape, Kind, Limit, Measure, NotApplied,
    OwnerDeath, PeakKind, Probed, Proof, Reach, Readings,
};
use crate::isolation::spec::{Level, UnitSpec};
use crate::isolation::systemd::lease;
use crate::isolation::types::CpuClass;
use crate::isolation::unit::CreateFault;
use std::path::Path;
use std::time::Duration;

/// The variable that selects the fake backend in a test build: `fake:<profile>[,<fault>…]`.
pub const SELECT_ENV: &str = "FG_TEST_ISOLATION";

/// How often the `macos` profile's policer samples, as the backend it imitates does.
const POLICED_EVERY: Duration = Duration::from_millis(100);

/// The platform backend a fake imitates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    LinuxSystemd,
    LinuxGroup,
    Windows,
    Macos,
}

/// A fault a fake shows on purpose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// Making a unit is refused before anything is recorded.
    RefuseCreate,
    /// The unit is made and recorded, but its maker hears no reply.
    LostCreateReply,
    /// The kernel kills the unit's processes at its memory cap.
    CapKill,
    /// The run's commit cap was reached while the unit ran; nothing is killed.
    CapReached,
    /// fastgate's policer kills the unit over its budget.
    PolicedOver,
    /// The unit's census cannot be read, so its retirement stays unknown.
    RetireUnknown,
    /// A grandchild of each workload starts a session of its own.
    EscapeOne,
    /// The unit's owner is cut off once its work is released, as if it crashed.
    SupervisorCrash,
    /// A prober in another session cannot see the unit.
    SessionMismatch,
    /// The OS refuses the unit's CPU weight.
    CpuRefused,
    /// The user manager does not delegate the CPU controller, so a slice has no `cpu.weight`.
    CpuUndelegated,
    /// Every host probe fails.
    ProbeUnread,
}

impl Profile {
    pub const ALL: [Profile; 4] = [
        Profile::LinuxSystemd,
        Profile::LinuxGroup,
        Profile::Windows,
        Profile::Macos,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::LinuxSystemd => "linux-systemd",
            Self::LinuxGroup => "linux-group",
            Self::Windows => "windows",
            Self::Macos => "macos",
        }
    }

    pub const fn kind(self) -> Kind {
        match self {
            Self::LinuxSystemd => Kind::Systemd,
            Self::LinuxGroup => Kind::Group,
            Self::Windows => Kind::Job,
            Self::Macos => Kind::Darwin,
        }
    }

    fn parse(name: &str) -> Result<Self, String> {
        Self::ALL
            .into_iter()
            .find(|profile| profile.name() == name)
            .ok_or_else(|| format!("`{name}` is no fake isolation profile"))
    }

    /// What the imitated backend declares when every probe answers.
    pub fn declared(self) -> Declared {
        let linux = |manager| {
            Declared::linux(Readings {
                manager: Ok(manager),
                io: Ok(true),
                cpu: Ok(true),
                swap: Ok(true),
                write_sampling: true,
            })
        };
        match self {
            Self::LinuxSystemd => linux(true),
            Self::LinuxGroup => linux(false),
            Self::Windows => Declared {
                backend: Kind::Job,
                memory_cap: Probed::Known(Enforcement::Kernel),
                memory_soft: Probed::Known(Enforcement::Absent),
                swap_off: Probed::Known(Enforcement::Absent),
                cpu_weight: Probed::Known(Enforcement::Kernel),
                write_cap: Probed::Known(Enforcement::Absent),
                polite_stop: false,
                kill: Reach::Unit,
                escape: Escape::BrokerOnly,
                owner_death: OwnerDeath::KernelKill,
                retirement: Proof::Kernel,
                peak: (Measure::Exact, PeakKind::Commit),
                cpu_time: Measure::Exact,
                writes: Probed::Known(Measure::Absent),
                cap_evidence: CapEvidence::Inferred,
                parallel: true,
            },
            Self::Macos => Declared {
                backend: Kind::Darwin,
                memory_cap: Probed::Known(Enforcement::Policed {
                    every: POLICED_EVERY,
                }),
                memory_soft: Probed::Known(Enforcement::Absent),
                swap_off: Probed::Known(Enforcement::Absent),
                cpu_weight: Probed::Known(Enforcement::Absent),
                write_cap: Probed::Known(Enforcement::Absent),
                polite_stop: true,
                kill: Reach::Tracked,
                escape: Escape::SetsidPossible,
                owner_death: OwnerDeath::Sweep,
                retirement: Proof::Observed,
                peak: (Measure::LowerBound, PeakKind::Footprint),
                cpu_time: Measure::Absent,
                writes: Probed::Known(Measure::Absent),
                cap_evidence: CapEvidence::OwnKill,
                parallel: true,
            },
        }
    }

    /// The CPU weight the imitated backend sets for a lease of `class`.
    fn weight(self, class: CpuClass) -> u16 {
        match self {
            Self::Windows => match class {
                CpuClass::Edit => 5,
                CpuClass::Suite => 1,
            },
            Self::LinuxSystemd | Self::LinuxGroup | Self::Macos => {
                u16::try_from(lease::weight(class)).unwrap_or(u16::MAX)
            }
        }
    }

    /// Whether the imitated backend can show `fault` at all.
    const fn shows(self, fault: Fault) -> bool {
        match fault {
            Fault::CapKill => matches!(self, Self::LinuxSystemd),
            Fault::CapReached | Fault::CpuRefused | Fault::SessionMismatch => {
                matches!(self, Self::Windows)
            }
            Fault::PolicedOver => matches!(self, Self::Macos),
            Fault::CpuUndelegated => matches!(self, Self::LinuxSystemd),
            Fault::RefuseCreate
            | Fault::LostCreateReply
            | Fault::RetireUnknown
            | Fault::EscapeOne
            | Fault::SupervisorCrash
            | Fault::ProbeUnread => true,
        }
    }
}

impl Fault {
    pub const ALL: [Fault; 12] = [
        Fault::RefuseCreate,
        Fault::LostCreateReply,
        Fault::CapKill,
        Fault::CapReached,
        Fault::PolicedOver,
        Fault::RetireUnknown,
        Fault::EscapeOne,
        Fault::SupervisorCrash,
        Fault::SessionMismatch,
        Fault::CpuRefused,
        Fault::CpuUndelegated,
        Fault::ProbeUnread,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::RefuseCreate => "refuse-create",
            Self::LostCreateReply => "lost-create-reply",
            Self::CapKill => "cap-kill",
            Self::CapReached => "cap-reached",
            Self::PolicedOver => "policed-over",
            Self::RetireUnknown => "retire-unknown",
            Self::EscapeOne => "escape-one",
            Self::SupervisorCrash => "supervisor-crash",
            Self::SessionMismatch => "session-mismatch",
            Self::CpuRefused => "cpu-refused",
            Self::CpuUndelegated => "cpu-undelegated",
            Self::ProbeUnread => "probe-unread",
        }
    }

    fn parse(name: &str) -> Result<Self, String> {
        Self::ALL
            .into_iter()
            .find(|fault| fault.name() == name)
            .ok_or_else(|| format!("`{name}` is no fake isolation fault"))
    }
}

/// A fake backend: the profile it imitates and the faults it shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Driver {
    profile: Profile,
    faults: Vec<Fault>,
}

impl Driver {
    /// A fake of `profile` showing `faults`, each of which that profile must be able to show.
    pub fn new(profile: Profile, faults: &[Fault]) -> Result<Self, String> {
        let mut kept = Vec::new();
        for &fault in faults {
            if !profile.shows(fault) {
                return Err(format!(
                    "the {} profile cannot show the {} fault",
                    profile.name(),
                    fault.name()
                ));
            }
            if !kept.contains(&fault) {
                kept.push(fault);
            }
        }
        Ok(Self {
            profile,
            faults: kept,
        })
    }

    /// The fake a selection such as `fake:macos,escape-one` names.
    pub fn parse(selection: &str) -> Result<Self, String> {
        let rest = selection
            .strip_prefix("fake:")
            .ok_or_else(|| format!("`{selection}` does not start with `fake:`"))?;
        let mut words = rest.split(',');
        let profile = Profile::parse(words.next().unwrap_or_default())?;
        let faults = words.map(Fault::parse).collect::<Result<Vec<_>, _>>()?;
        Self::new(profile, &faults)
    }

    pub const fn profile(&self) -> Profile {
        self.profile
    }

    pub fn shows(&self, fault: Fault) -> bool {
        self.faults.contains(&fault)
    }

    /// What this fake declares: its profile's set, or with `probe-unread` every probe unread.
    pub fn declared(&self) -> Declared {
        let mut declared = self.profile.declared();
        if self.shows(Fault::ProbeUnread) {
            const WHY: &str = "fake: the probe could not be read";
            let unread = || Probed::Unread(WHY.into());
            declared.memory_cap = unread();
            declared.memory_soft = unread();
            declared.swap_off = unread();
            declared.cpu_weight = unread();
            declared.write_cap = unread();
            declared.writes = Probed::Unread(WHY.into());
        }
        declared
    }

    /// Why the imitated backend refuses to make a unit for `spec`, nested in a unit when `nested`,
    /// in the words the real Linux backends give: a nested unit that asks a limit of its own, a
    /// lease nested in a process group, a process group asked for any limit or for swap off, and a
    /// systemd run slice asked for more than a run's own unit or to leave swap on, through the very
    /// check the real slice's creation runs.
    pub(crate) fn refusal(&self, nested: bool, spec: &UnitSpec) -> Option<CreateFault> {
        use crate::isolation::unit::{
            refuse_beyond_nested, refuse_beyond_run, refuse_limits, refuse_slice,
        };
        if !nested && self.profile == Profile::LinuxSystemd {
            return refuse_slice(spec).err();
        }
        let what = match self.profile {
            Profile::LinuxSystemd => "a systemd unit",
            Profile::LinuxGroup => "a process group",
            Profile::Windows => "a Job",
            Profile::Macos => "a process group in a session",
        };
        let refused = match (nested, spec.name.level, self.profile) {
            (true, _, Profile::LinuxGroup) => refuse_beyond_nested(spec, what),
            (true, Level::Lease, _) => Ok(()),
            (true, _, _) => refuse_limits(spec, what),
            (false, _, Profile::LinuxGroup) => refuse_beyond_run(spec, what),
            (false, _, _) => Ok(()),
        };
        if let Err(fault) = refused {
            return Some(fault);
        }
        match self.profile {
            Profile::LinuxGroup if spec.swap_off => Some(CreateFault::Unsubmitted(
                "a process group cannot turn swap off".into(),
            )),
            _ => None,
        }
    }

    /// Writes into unit `id`'s folder what the imitated OS reports once it set the limits `spec`
    /// asks: a cgroup's files on `linux-systemd`, a Job's limits on `windows`, the policer's budget
    /// on `macos`, and nothing for a limit the backend cannot hold. With `probe-unread` the OS
    /// reports nothing, with `cpu-refused` it reports the refusal instead of the weight, and with
    /// `cpu-undelegated` a slice has no `cpu.weight` file.
    pub(crate) fn report(&self, id: u64, spec: &UnitSpec) -> std::io::Result<()> {
        if self.shows(Fault::ProbeUnread) {
            return Ok(());
        }
        let mut files: Vec<(&str, String)> = Vec::new();
        let weight = spec.cpu.map(|class| self.profile.weight(class));
        match self.profile {
            Profile::LinuxSystemd => {
                files.extend(spec.memory.map(|bytes| ("memory.max", bytes.to_string())));
                files.extend(
                    spec.memory_soft
                        .map(|bytes| ("memory.high", bytes.to_string())),
                );
                files.extend(spec.swap_off.then(|| ("memory.swap.max", "0".to_owned())));
                if !self.shows(Fault::CpuUndelegated) {
                    files.extend(weight.map(|weight| ("cpu.weight", weight.to_string())));
                }
            }
            Profile::LinuxGroup => {}
            Profile::Windows => {
                files.extend(spec.memory.map(|bytes| (JOB_MEMORY, bytes.to_string())));
                files.extend(weight.map(|weight| {
                    if self.shows(Fault::CpuRefused) {
                        (JOB_CPU_REFUSED, CPU_REFUSED.to_owned())
                    } else {
                        (JOB_CPU, weight.to_string())
                    }
                }));
            }
            Profile::Macos => {
                files.extend(spec.memory.map(|bytes| (POLICER_BUDGET, bytes.to_string())));
            }
        }
        for (file, value) in files {
            super::state::write(id, file, &value)?;
        }
        Ok(())
    }

    /// The limits a unit made for `spec` holds, read back from what its OS reports in `dir`, never
    /// copied from the ask: the `linux-systemd` profile reads its cgroup files as the real backend
    /// reads a lease's slice; the others read the Job's limits or the policer's budget. A limit
    /// the declared set lacks reads back as the host lacking it.
    pub fn read_back(&self, spec: &UnitSpec, dir: &Path) -> Applied {
        let declared = self.declared();
        let weight = spec.cpu.map(|class| self.profile.weight(class));
        if self.profile == Profile::LinuxSystemd {
            let mut applied = lease::read_back(
                dir,
                &lease::Asked {
                    memory: spec.memory,
                    memory_high: spec.memory_soft,
                    swap_off: spec.swap_off,
                    weight: weight.map(u32::from),
                },
            );
            applied.write_cap = Limit::NotAsked;
            return applied;
        }
        let read = |file: &str| std::fs::read_to_string(dir.join(file));
        let cpu_weight = match (weight, read(JOB_CPU_REFUSED)) {
            (Some(asked), Ok(os)) => Limit::NotApplied {
                asked,
                why: NotApplied::Refused { os },
            },
            (weight, _) => reported(weight, &declared.cpu_weight, dir, JOB_CPU),
        };
        let memory_file = match self.profile {
            Profile::Macos => POLICER_BUDGET,
            _ => JOB_MEMORY,
        };
        Applied {
            memory: reported(spec.memory, &declared.memory_cap, dir, memory_file),
            memory_soft: reported(spec.memory_soft, &declared.memory_soft, dir, "memory.high"),
            swap_off: swap_reported(spec.swap_off, &declared.swap_off, dir),
            cpu_weight,
            write_cap: Limit::NotAsked,
        }
    }

    /// The file in which a unit's OS reports how it holds `limit`, where this profile has one.
    pub fn report_file(&self, limit: ReportedLimit) -> Option<&'static str> {
        match (self.profile, limit) {
            (Profile::LinuxSystemd, ReportedLimit::Memory) => Some("memory.max"),
            (Profile::LinuxSystemd, ReportedLimit::SoftLine) => Some("memory.high"),
            (Profile::LinuxSystemd, ReportedLimit::Swap) => Some("memory.swap.max"),
            (Profile::LinuxSystemd, ReportedLimit::Cpu) => Some("cpu.weight"),
            (Profile::Windows, ReportedLimit::Memory) => Some(JOB_MEMORY),
            (Profile::Windows, ReportedLimit::Cpu) => Some(JOB_CPU),
            (Profile::Macos, ReportedLimit::Memory) => Some(POLICER_BUDGET),
            _ => None,
        }
    }
}

/// A limit a unit's OS can report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportedLimit {
    Memory,
    SoftLine,
    Swap,
    Cpu,
}

/// The `windows` profile's Job memory limit, in bytes of commit.
const JOB_MEMORY: &str = "job.memory";
/// The `windows` profile's Job CPU rate weight.
const JOB_CPU: &str = "job.cpu";
/// The words the `windows` profile's OS gave when it refused the CPU rate.
const JOB_CPU_REFUSED: &str = "job.cpu.refused";
/// The `macos` profile's policed memory budget, in bytes.
const POLICER_BUDGET: &str = "policer.budget";
const CPU_REFUSED: &str = "fake: the CPU rate was refused under fair share scheduling (error 50)";

/// How swap off holds, read back as a swap limit of 0, which only a cgroup's file reports.
fn swap_reported(asked: bool, probed: &Probed<Enforcement>, dir: &Path) -> Limit<()> {
    if !asked {
        return Limit::NotAsked;
    }
    match reported(Some(0u64), probed, dir, "memory.swap.max") {
        Limit::NotAsked => Limit::NotAsked,
        Limit::Kernel(_) => Limit::Kernel(()),
        Limit::Policed { every, .. } => Limit::Policed { value: (), every },
        Limit::NotApplied { why, .. } => Limit::NotApplied { asked: (), why },
    }
}

/// How an asked value holds on a host that declares `probed` for it, read back from `file` in
/// `dir`: held only when the file reads the asked value.
fn reported<T: Copy + PartialEq + std::fmt::Display + std::str::FromStr>(
    asked: Option<T>,
    probed: &Probed<Enforcement>,
    dir: &Path,
    file: &str,
) -> Limit<T> {
    let Some(value) = asked else {
        return Limit::NotAsked;
    };
    let unverified = |why: String| Limit::NotApplied {
        asked: value,
        why: NotApplied::Unverified { why },
    };
    let every = match probed {
        Probed::Known(Enforcement::Absent) => {
            return Limit::NotApplied {
                asked: value,
                why: NotApplied::HostLacks,
            };
        }
        Probed::Unread(why) => return unverified(why.clone()),
        Probed::Known(Enforcement::Kernel) => None,
        Probed::Known(Enforcement::Policed { every }) => Some(*every),
    };
    let path = dir.join(file);
    match std::fs::read_to_string(&path).map(|text| text.trim().parse::<T>()) {
        Ok(Ok(read)) if read == value => match every {
            None => Limit::Kernel(value),
            Some(every) => Limit::Policed { value, every },
        },
        Ok(Ok(read)) => unverified(format!("{} reads {read}, not {value}", path.display())),
        Ok(Err(_)) => unverified(format!("{} holds no number", path.display())),
        Err(e) => unverified(format!("{} could not be read: {e}", path.display())),
    }
}
