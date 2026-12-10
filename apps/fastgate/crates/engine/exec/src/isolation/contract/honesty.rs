//! I7 and the honesty matrix: no unit, plan or report claims a limit that was not applied.

use super::harness::{self, SUBJECTS, Subject};
use crate::capabilities::{
    Applied, Asked, CapEvent, Declared, Enforcement, Evidence, Limit, Planned, Probed, Refusal,
    describe, memory_note, plan,
};
use crate::isolation::fake::profile::ReportedLimit;
use crate::isolation::fake::{Driver, Fault, Profile, state};
use crate::isolation::handle::Handle;
use crate::isolation::spec::UnitSpec;
use crate::isolation::types::CpuClass;
use crate::isolation::{Backend, CreateFault};
use crate::process::guard::Guard;

const GIB: u64 = 1 << 30;

#[test]
fn i7_no_unit_claims_a_limit_it_did_not_get() {
    harness::each(
        module_path!(),
        "i7_no_unit_claims_a_limit_it_did_not_get",
        &SUBJECTS,
        claims_only_what_it_got,
    );
}

fn claims_only_what_it_got(subject: Subject) {
    let backend = subject.backend(&[]);
    let declared = backend.declared();
    let mut asked = subject.lease_spec();
    // A process group holds no limit, so a fake of one is asked none, as the real one is.
    if matches!(subject, Subject::Fake(profile) if profile != Profile::LinuxGroup) {
        asked.memory = Some(GIB);
        asked.memory_soft = Some(GIB / 2);
        asked.cpu = Some(CpuClass::Edit);
    }
    let lease = backend
        .create(None, &asked, &|_| Ok(()))
        .expect("the lease's unit");
    held_as_declared(&declared, lease.applied());
    if let Handle::Slice { dir, .. } = lease.handle() {
        let swap = std::fs::read_to_string(dir.join("memory.swap.max")).expect("read back");
        assert_eq!(
            swap.trim(),
            "0",
            "the slice claims swap off only when it is off"
        );
    }
    let seen = lease.seen(lease.kind().retirement());
    honest_words(subject, lease.applied(), &seen);
    names_what_it_got(subject, &lease, &seen);
    if !matches!(subject, Subject::Fake(_)) {
        // A real Linux run's unit here cannot hold a memory cap of its own, and a target's unit
        // inherits every limit, so asking one is refused, never claimed.
        let mut capped = subject.lease_spec();
        capped.memory = Some(GIB);
        assert!(matches!(
            backend.create(None, &capped, &|_| Ok(())),
            Err(CreateFault::Unsubmitted(_))
        ));
        for ask in [Ask::Memory, Ask::Cpu] {
            let mut capped = harness::target_spec(1);
            ask.ask_of(&mut capped);
            assert!(
                matches!(
                    backend.create(Some(&lease), &capped, &|_| Ok(())),
                    Err(CreateFault::Unsubmitted(_))
                ),
                "a target's unit took {ask:?}"
            );
        }
    }
    if subject == Subject::Systemd {
        lease_slice_holds_what_it_declares(&declared);
    }
}

/// A report names the unit's limits only on a backend whose reports do not already show what the
/// unit holds, and then says exactly what the read-back limits and the evidence say.
fn names_what_it_got(subject: Subject, lease: &crate::isolation::Unit, seen: &Evidence) {
    let reports = lease.kind().reports_limits();
    let named = describe(lease.applied(), Some(seen)).filter(|_| reports);
    assert_eq!(lease.limits(), named, "{subject:?}");
    assert_eq!(lease.memory_note(), memory_note(seen).filter(|_| reports));
}

/// The systemd backend declares a kernel memory cap, swap off and CPU weight because a queue
/// lease's slice holds them: one is made as the launcher makes it, with a process in it, and each
/// limit is read back from the cgroup files the kernel reports.
fn lease_slice_holds_what_it_declares(declared: &Declared) {
    use crate::isolation::systemd::lease::{self, testing};
    let run = fastgate_base::RunId::new(&harness::registration()).expect("a run ID");
    let (bytes, weight) = (256 << 20, lease::weight(CpuClass::Suite));
    let live = testing::live_slice(&run, bytes, weight);
    assert_eq!(live.applied.memory, Limit::Kernel(bytes), "{live:?}");
    assert_eq!(live.applied.swap_off, Limit::Kernel(()), "{live:?}");
    let held = u16::try_from(weight).expect("a weight");
    assert_eq!(live.applied.cpu_weight, Limit::Kernel(held), "{live:?}");
    assert_eq!(
        live.reported,
        [bytes.to_string(), "0".into(), weight.to_string()],
        "memory.max, memory.swap.max and cpu.weight"
    );
    assert!(
        live.memory_high
            .parse::<u64>()
            .is_ok_and(|high| high <= bytes),
        "memory.high is a line at or below the cap: {live:?}"
    );
    held_as_declared(declared, &live.applied);
}

/// Every limit a unit reads back is one its backend declares it can hold, held the same way.
fn held_as_declared(declared: &Declared, applied: &Applied) {
    level_held(&applied.memory, &declared.memory_cap);
    level_held(&applied.memory_soft, &declared.memory_soft);
    level_held(&applied.swap_off, &declared.swap_off);
    level_held(&applied.cpu_weight, &declared.cpu_weight);
    level_held(&applied.write_cap, &declared.write_cap);
}

fn level_held<T: std::fmt::Debug>(limit: &Limit<T>, declared: &Probed<Enforcement>) {
    match limit {
        Limit::Kernel(_) => assert_eq!(declared, &Probed::Known(Enforcement::Kernel), "{limit:?}"),
        Limit::Policed { every, .. } => assert_eq!(
            declared,
            &Probed::Known(Enforcement::Policed { every: *every }),
            "{limit:?}"
        ),
        Limit::NotAsked | Limit::NotApplied { .. } => {}
    }
}

/// The report's words say exactly what the unit got: a cap only when the kernel holds one, never
/// for a policed budget, and nothing at all when the kernel holds every asked limit.
fn honest_words(subject: Subject, applied: &Applied, seen: &Evidence) {
    let words = describe(applied, Some(seen));
    let kernel_memory = matches!(applied.memory, Limit::Kernel(_));
    match &words {
        None => assert!(
            ![
                degraded(&applied.memory),
                degraded(&applied.memory_soft),
                degraded(&applied.swap_off),
                degraded(&applied.cpu_weight),
            ]
            .contains(&true),
            "{applied:?}"
        ),
        Some(words) => {
            assert_eq!(
                words.line.contains("capped"),
                kernel_memory,
                "{}",
                words.line
            );
            assert_eq!(words.memory == "kernel", kernel_memory, "{words:?}");
        }
    }
    if subject == Subject::Fake(Profile::LinuxSystemd) || subject == Subject::Systemd {
        assert_eq!(words, None, "the systemd backend degrades nothing");
    }
}

fn degraded<T>(limit: &Limit<T>) -> bool {
    matches!(limit, Limit::Policed { .. } | Limit::NotApplied { .. })
}

/// One limit a request can ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ask {
    Memory,
    SoftLine,
    Swap,
    Cpu,
    WriteCap,
}

/// What `plan` must say for a profile, a limit and a guard: a refusal, or the level it plans.
const MATRIX: [(Profile, Ask, Guard, Result<&str, Refusal>); 40] = {
    use Ask::*;
    use Guard::{Off, Required};
    use Profile::*;
    [
        (LinuxSystemd, Memory, Required, Ok("kernel")),
        (LinuxSystemd, Memory, Off, Ok("not-asked")),
        (LinuxSystemd, SoftLine, Required, Ok("kernel")),
        (LinuxSystemd, SoftLine, Off, Ok("kernel")),
        (LinuxSystemd, Swap, Required, Ok("kernel")),
        (LinuxSystemd, Swap, Off, Ok("not-asked")),
        (LinuxSystemd, Cpu, Required, Ok("kernel")),
        (LinuxSystemd, Cpu, Off, Ok("not-asked")),
        (LinuxSystemd, WriteCap, Required, Ok("policed")),
        (LinuxSystemd, WriteCap, Off, Ok("policed")),
        (LinuxGroup, Memory, Required, Err(Refusal::MemoryGuard)),
        (LinuxGroup, Memory, Off, Ok("not-asked")),
        (LinuxGroup, SoftLine, Required, Err(Refusal::SoftLine)),
        (LinuxGroup, SoftLine, Off, Err(Refusal::SoftLine)),
        (LinuxGroup, Swap, Required, Ok("absent")),
        (LinuxGroup, Swap, Off, Ok("not-asked")),
        (LinuxGroup, Cpu, Required, Ok("absent")),
        (LinuxGroup, Cpu, Off, Ok("not-asked")),
        (LinuxGroup, WriteCap, Required, Ok("policed")),
        (LinuxGroup, WriteCap, Off, Ok("policed")),
        (Windows, Memory, Required, Ok("kernel")),
        (Windows, Memory, Off, Ok("not-asked")),
        (Windows, SoftLine, Required, Ok("absent")),
        (Windows, SoftLine, Off, Ok("absent")),
        (Windows, Swap, Required, Ok("absent")),
        (Windows, Swap, Off, Ok("not-asked")),
        (Windows, Cpu, Required, Ok("kernel")),
        (Windows, Cpu, Off, Ok("not-asked")),
        (Windows, WriteCap, Required, Err(Refusal::WriteCap)),
        (Windows, WriteCap, Off, Err(Refusal::WriteCap)),
        (Macos, Memory, Required, Ok("policed")),
        (Macos, Memory, Off, Ok("not-asked")),
        (Macos, SoftLine, Required, Ok("absent")),
        (Macos, SoftLine, Off, Ok("absent")),
        (Macos, Swap, Required, Ok("absent")),
        (Macos, Swap, Off, Ok("not-asked")),
        (Macos, Cpu, Required, Ok("absent")),
        (Macos, Cpu, Off, Ok("not-asked")),
        (Macos, WriteCap, Required, Err(Refusal::WriteCap)),
        (Macos, WriteCap, Off, Err(Refusal::WriteCap)),
    ]
};

#[test]
fn the_honesty_matrix_plans_and_reports_only_what_each_profile_holds() {
    harness::each(
        module_path!(),
        "the_honesty_matrix_plans_and_reports_only_what_each_profile_holds",
        &harness::FAKES,
        |subject| {
            let Subject::Fake(profile) = subject else {
                panic!("the matrix runs only on fakes");
            };
            for ask in Ask::ALL {
                for guard in [Guard::Required, Guard::Off] {
                    let expected = MATRIX
                        .iter()
                        .find(|(p, a, g, _)| *p == profile && *a == ask && *g == guard)
                        .map(|row| row.3)
                        .unwrap_or_else(|| panic!("no row for {profile:?} {ask:?} {guard:?}"));
                    one_cell(profile, ask, guard, expected);
                }
            }
        },
    );
}

impl Ask {
    const ALL: [Ask; 5] = [
        Ask::Memory,
        Ask::SoftLine,
        Ask::Swap,
        Ask::Cpu,
        Ask::WriteCap,
    ];

    /// The limit whose report this ask reads, where a unit holds it.
    fn reported(self) -> Option<ReportedLimit> {
        match self {
            Self::Memory => Some(ReportedLimit::Memory),
            Self::SoftLine => Some(ReportedLimit::SoftLine),
            Self::Swap => Some(ReportedLimit::Swap),
            Self::Cpu => Some(ReportedLimit::Cpu),
            Self::WriteCap => None,
        }
    }

    /// The value this limit holds at, as its report writes it, when `applied` holds it.
    fn held(self, applied: &Applied) -> Option<String> {
        fn value<T: ToString>(limit: &Limit<T>) -> Option<String> {
            match limit {
                Limit::Kernel(value) | Limit::Policed { value, .. } => Some(value.to_string()),
                Limit::NotAsked | Limit::NotApplied { .. } => None,
            }
        }
        match self {
            Self::Memory => value(&applied.memory),
            Self::SoftLine => value(&applied.memory_soft),
            Self::Swap => matches!(applied.swap_off, Limit::Kernel(()) | Limit::Policed { .. })
                .then(|| "0".to_owned()),
            Self::Cpu => value(&applied.cpu_weight),
            Self::WriteCap => None,
        }
    }

    /// A request that asks only this limit.
    fn asked(self) -> Asked {
        let mut asked = Asked::default();
        match self {
            Self::Memory => asked.memory = true,
            Self::SoftLine => asked.memory_soft = true,
            Self::Swap => asked.swap_off = true,
            Self::Cpu => asked.cpu_weight = true,
            Self::WriteCap => asked.write_cap = true,
        }
        asked
    }

    /// How `planned` holds this limit.
    fn planned(self, planned: &Planned) -> &Limit<()> {
        match self {
            Self::Memory => &planned.memory,
            Self::SoftLine => &planned.memory_soft,
            Self::Swap => &planned.swap_off,
            Self::Cpu => &planned.cpu_weight,
            Self::WriteCap => &planned.write_cap,
        }
    }

    /// Asks this limit of `spec`.
    fn ask_of(self, spec: &mut UnitSpec) {
        match self {
            Self::Memory => spec.memory = Some(4 * GIB),
            Self::SoftLine => spec.memory_soft = Some(2 * GIB),
            Self::Swap => spec.swap_off = true,
            Self::Cpu => spec.cpu = Some(CpuClass::Suite),
            Self::WriteCap => {}
        }
    }

    /// The level a unit read this limit back at; `None` for the write cap, which no unit holds,
    /// because the launcher polices it.
    fn applied(self, applied: &Applied) -> Option<&'static str> {
        match self {
            Self::Memory => Some(name(&applied.memory)),
            Self::SoftLine => Some(name(&applied.memory_soft)),
            Self::Swap => Some(name(&applied.swap_off)),
            Self::Cpu => Some(name(&applied.cpu_weight)),
            Self::WriteCap => None,
        }
    }

    /// The report's `limits` field for this limit, where it has one of its own.
    fn field(self) -> Option<&'static str> {
        match self {
            Self::Memory => Some("memory"),
            Self::Swap => Some("swap_off"),
            Self::Cpu => Some("cpu_weight"),
            Self::SoftLine | Self::WriteCap => None,
        }
    }
}

/// One cell: `plan` decides as the row says; a planned limit is asked of a unit the fake backend
/// makes, which reads it back from what its imitated OS reports and never from the ask; and the
/// words a report gives say that level and nothing stronger. A unit the backend refuses holds
/// nothing, which only a limit planned absent allows.
fn one_cell(profile: Profile, ask: Ask, guard: Guard, expected: Result<&str, Refusal>) {
    let driver = Driver::new(profile, &[]).expect("driver");
    let declared = driver.declared();
    let cell = format!("{profile:?} {ask:?} {guard:?}");
    let (planned, want) = match (plan(&declared, &ask.asked(), guard), expected) {
        (Err(refusal), Err(want)) => return assert_eq!(refusal, want, "{cell}"),
        (Ok(planned), Ok(want)) => (planned, want),
        (got, want) => panic!("{cell}: planned {got:?}, the matrix says {want:?}"),
    };
    let level = ask.planned(&planned);
    assert_eq!(name(level), want, "{cell}");
    if matches!(level, Limit::NotAsked) {
        return;
    }
    let mut spec = UnitSpec::run("matrix", std::time::Instant::now());
    // A systemd lease always turns swap off; every other run's unit leaves it as it is.
    spec.swap_off = profile == Profile::LinuxSystemd;
    ask.ask_of(&mut spec);
    let unit = match Backend::Fake(driver.clone()).create(None, &spec, &|_| Ok(())) {
        Ok(unit) => unit,
        Err(CreateFault::Unsubmitted(why)) => {
            return assert_eq!(want, "absent", "{cell}: the unit was refused: {why}");
        }
        Err(other) => panic!("{cell}: {other:?}"),
    };
    let applied = unit.applied().clone();
    let Some(read) = ask.applied(&applied) else {
        return;
    };
    assert_eq!(read, want, "{cell}: the unit read back what the plan said");
    let Handle::Fake { id } = unit.handle() else {
        panic!("{cell}: a fake unit");
    };
    host_agrees(&driver, ask, &spec, &applied, *id, &cell);
    held_as_declared(&declared, &applied);
    words_say(profile, ask, &applied, &declared, &cell, want);
}

/// A limit the unit holds is one its OS reports at that value; one it does not hold its OS does
/// not report at the asked value. A report changed under the unit reads back unverified, so the
/// level comes from the report and not from the ask.
fn host_agrees(driver: &Driver, ask: Ask, spec: &UnitSpec, applied: &Applied, id: u64, cell: &str) {
    let Some(limit) = ask.reported() else {
        return;
    };
    let file = driver.report_file(limit);
    let reported = file.map(|file| state::reported(id, file).expect("read the report"));
    let reported = reported.flatten().map(|text| text.trim().to_owned());
    match ask.held(applied) {
        Some(held) => {
            assert_eq!(
                reported.as_deref(),
                Some(held.as_str()),
                "{cell}: {applied:?}"
            );
            let file = file.expect("a held limit has a report");
            // One above what it held: a cap may read back tighter than asked, never looser.
            let changed = held.parse::<u64>().expect("a number") + 1;
            std::fs::write(
                state::dir(id).expect("folder").join(file),
                changed.to_string(),
            )
            .expect("change the report");
            let reread = driver.read_back(spec, &state::dir(id).expect("folder"));
            assert_eq!(
                ask.applied(&reread),
                Some("absent"),
                "{cell}: a changed report reads back unverified"
            );
        }
        None => assert!(
            reported.is_none(),
            "{cell}: an OS that reports a limit holds it: {reported:?} {applied:?}"
        ),
    }
}

/// The report's words for `applied` give `want` for the limit asked, and a policed budget is
/// never called a cap.
fn words_say(
    profile: Profile,
    ask: Ask,
    applied: &Applied,
    declared: &Declared,
    cell: &str,
    want: &str,
) {
    let seen = evidence(declared);
    honest_words(Subject::Fake(profile), applied, &seen);
    let Some(words) = describe(applied, Some(&seen)) else {
        return;
    };
    let json = serde_json::to_value(&words).expect("json");
    if let Some(field) = ask.field() {
        assert_eq!(json[field], want, "{cell}: {json}");
    }
    if profile == Profile::Macos {
        let text = format!("{json} {}", words.line);
        assert!(
            !text.contains("capped") && !text.contains("\"kernel\""),
            "{cell}: {text}"
        );
    }
}

fn name<T>(limit: &Limit<T>) -> &'static str {
    match limit {
        Limit::NotAsked => "not-asked",
        Limit::Kernel(_) => "kernel",
        Limit::Policed { .. } => "policed",
        Limit::NotApplied { .. } => "absent",
    }
}

fn evidence(declared: &Declared) -> Evidence {
    Evidence {
        peak: declared.peak.1,
        polite_stop: declared.polite_stop,
        escape: declared.escape,
        retirement: declared.retirement,
        cap: CapEvent::None,
        escaped: 0,
    }
}

#[test]
fn an_unread_probe_plans_nothing_stronger_than_absent() {
    for profile in Profile::ALL {
        let driver = Driver::new(profile, &[Fault::ProbeUnread]).expect("driver");
        let declared = driver.declared();
        assert_eq!(
            plan(&declared, &Asked::memory(), Guard::Required),
            Err(Refusal::MemoryGuard),
            "{profile:?}"
        );
        let mut spec = UnitSpec::run("matrix", std::time::Instant::now());
        spec.memory = Some(GIB);
        spec.cpu = Some(CpuClass::Edit);
        let folder = harness::folder();
        let applied = driver.read_back(&spec, folder.path());
        held_as_declared(&declared, &applied);
        let words = describe(&applied, Some(&evidence(&declared))).expect("degraded");
        assert!(!words.line.contains("capped"), "{}", words.line);
        assert_eq!(words.memory, "unverified");
    }
}
