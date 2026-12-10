//! What a fake backend imitates: a platform's declared set and the limits its units get back, with
//! the faults a test asks it to show. Every value here is chosen once, so a profile never claims
//! more than the backend it imitates would.

use crate::capabilities::{
    Applied, CapEvidence, Declared, Enforcement, Escape, Kind, Limit, Measure, NotApplied,
    OwnerDeath, PeakKind, Probed, Proof, Reach, Readings,
};
use crate::isolation::spec::UnitSpec;
use crate::isolation::systemd::lease;
use crate::isolation::types::CpuClass;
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
                owner_death: OwnerDeath::RunsOn,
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
    pub const ALL: [Fault; 11] = [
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

    /// The limits a unit made for `spec` reads back: each asked limit as the declared set holds
    /// it, a refused CPU weight as refused, and nothing a declared set does not hold.
    pub fn applied(&self, spec: &UnitSpec) -> Applied {
        let declared = self.declared();
        let cpu_weight = match spec.cpu.map(|class| self.profile.weight(class)) {
            Some(weight) if self.shows(Fault::CpuRefused) => Limit::NotApplied {
                asked: weight,
                why: NotApplied::Refused {
                    os: "fake: the CPU rate was refused under fair share scheduling (error 50)"
                        .into(),
                },
            },
            weight => held(weight, &declared.cpu_weight),
        };
        Applied {
            memory: held(spec.memory, &declared.memory_cap),
            memory_soft: held(spec.memory_soft, &declared.memory_soft),
            swap_off: held(spec.swap_off.then_some(()), &declared.swap_off),
            cpu_weight,
            write_cap: Limit::NotAsked,
        }
    }
}

/// How an asked value holds on a host that declares `probed` for it.
fn held<T>(asked: Option<T>, probed: &Probed<Enforcement>) -> Limit<T> {
    let Some(value) = asked else {
        return Limit::NotAsked;
    };
    match probed {
        Probed::Known(Enforcement::Kernel) => Limit::Kernel(value),
        Probed::Known(Enforcement::Policed { every }) => Limit::Policed {
            value,
            every: *every,
        },
        Probed::Known(Enforcement::Absent) => Limit::NotApplied {
            asked: value,
            why: NotApplied::HostLacks,
        },
        Probed::Unread(why) => Limit::NotApplied {
            asked: value,
            why: NotApplied::Unverified { why: why.clone() },
        },
    }
}
