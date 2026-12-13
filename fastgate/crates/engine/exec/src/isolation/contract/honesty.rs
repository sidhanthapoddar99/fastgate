//! I7 and the honesty matrix: no unit or plan claims a limit that was not applied.

use super::harness::{self, SUBJECTS, Subject};
use crate::capabilities::{
    Applied, Asked, Declared, Enforcement, Limit, NotApplied, Probed, Refusal, plan,
};
use crate::isolation::fake::profile::ReportedLimit;
use crate::isolation::fake::{Driver, Fault, Profile, reported, state};
use crate::isolation::handle::Handle;
use crate::isolation::spec::UnitSpec;
use crate::isolation::types::CpuClass;
use crate::isolation::{Backend, CreateFault};
use crate::process::guard::Guard;
use matrix::MATRIX;

mod matrix;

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
    // A Linux run's own unit holds no limit, so a fake of one is asked none, as the real one is.
    if matches!(subject, Subject::Fake(Profile::Windows | Profile::Macos)) {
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
    if !matches!(subject, Subject::Fake(Profile::Windows | Profile::Macos)) {
        // A Linux run's unit here, real or imitated, cannot hold a memory cap of its own, and a
        // target's unit inherits every limit, so asking one is refused, never claimed.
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

/// One limit a request can ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ask {
    Memory,
    SoftLine,
    Swap,
    Cpu,
    WriteCap,
}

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
                let row = MATRIX.iter().find(|row| row.0 == profile && row.1 == ask);
                let (_, _, level, refused) =
                    row.unwrap_or_else(|| panic!("no row for {profile:?} {ask:?}"));
                one_cell(profile, ask, level, *refused);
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

    /// What a command asks `plan` about this limit, where one asks.
    fn asked(self) -> Option<Asked> {
        match self {
            Self::Memory => Some(Asked::Memory),
            Self::SoftLine => Some(Asked::MemorySoft),
            Self::WriteCap => Some(Asked::WriteCap),
            Self::Swap | Self::Cpu => None,
        }
    }

    /// The level `declared` says this limit can hold at.
    fn declared(self, declared: &Declared) -> &'static str {
        let probed = match self {
            Self::Memory => &declared.memory_cap,
            Self::SoftLine => &declared.memory_soft,
            Self::Swap => &declared.swap_off,
            Self::Cpu => &declared.cpu_weight,
            Self::WriteCap => &declared.write_cap,
        };
        match probed {
            Probed::Known(Enforcement::Kernel) => "kernel",
            Probed::Known(Enforcement::Policed { .. }) => "policed",
            Probed::Known(Enforcement::Absent) => "absent",
            Probed::Unread(_) => "unread",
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
}

/// One cell: the profile declares the row's level and `plan` refuses as the row says under each
/// guard; the limit is asked of a unit the fake backend makes, which reads it back from what its
/// imitated OS reports and never from the ask. A unit the backend refuses holds nothing, which only
/// an absent limit allows.
fn one_cell(profile: Profile, ask: Ask, want: &str, refused: [Option<Refusal>; 2]) {
    let driver = Driver::new(profile, &[]).expect("driver");
    let declared = driver.declared();
    let cell = format!("{profile:?} {ask:?}");
    assert_eq!(ask.declared(&declared), want, "{cell}");
    let got = [Guard::Required, Guard::Off].map(|guard| {
        let asked = ask.asked()?;
        plan(&declared, &asked, guard).err()
    });
    assert_eq!(got, refused, "{cell}");
    let mut spec = UnitSpec::run("matrix", std::time::Instant::now());
    // A systemd lease always turns swap off; every other run's unit leaves it as it is.
    spec.swap_off = profile == Profile::LinuxSystemd;
    ask.ask_of(&mut spec);
    let (id, applied, kept) = match Backend::Fake(driver.clone()).create(None, &spec, &|_| Ok(())) {
        Ok(unit) => {
            let Handle::Fake { id } = unit.handle() else {
                panic!("{cell}: a fake unit");
            };
            (*id, unit.applied().clone(), Some(unit))
        }
        // A systemd run slice refuses any limit of its own, as the real one does: the queue's
        // lease slice above it holds them, which is read back with no unit made.
        Err(CreateFault::Unsubmitted(_)) if profile == Profile::LinuxSystemd => {
            let (id, applied) = reported::kept(&driver, &spec).expect("the OS reports");
            (id, applied, None)
        }
        Err(CreateFault::Unsubmitted(why)) => {
            return assert_eq!(want, "absent", "{cell}: the unit was refused: {why}");
        }
        Err(other) => panic!("{cell}: {other:?}"),
    };
    if let Some(read) = ask.applied(&applied) {
        assert_eq!(
            read, want,
            "{cell}: the unit read back what its host declares"
        );
        host_agrees(&driver, ask, &spec, &applied, id, &cell);
        held_as_declared(&declared, &applied);
    }
    if kept.is_none() {
        state::remove(id);
    }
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

fn name<T>(limit: &Limit<T>) -> &'static str {
    match limit {
        Limit::NotAsked => "not-asked",
        Limit::Kernel(_) => "kernel",
        Limit::Policed { .. } => "policed",
        Limit::NotApplied { .. } => "absent",
    }
}

#[test]
fn an_unread_probe_plans_nothing_stronger_than_absent() {
    for profile in Profile::ALL {
        let driver = Driver::new(profile, &[Fault::ProbeUnread]).expect("driver");
        let declared = driver.declared();
        for probed in [
            &declared.memory_cap,
            &declared.memory_soft,
            &declared.swap_off,
            &declared.cpu_weight,
            &declared.write_cap,
        ] {
            assert!(
                matches!(probed, Probed::Unread(_)),
                "{profile:?}: {probed:?}"
            );
        }
        assert_eq!(
            plan(&declared, &Asked::Memory, Guard::Required),
            Err(Refusal::MemoryGuard),
            "{profile:?}"
        );
        let mut spec = UnitSpec::run("matrix", std::time::Instant::now());
        spec.memory = Some(GIB);
        spec.cpu = Some(CpuClass::Edit);
        let folder = harness::folder();
        let applied = driver.read_back(&spec, folder.path());
        held_as_declared(&declared, &applied);
        assert!(
            matches!(
                &applied.memory,
                Limit::NotApplied {
                    why: NotApplied::Unverified { .. },
                    ..
                }
            ),
            "{applied:?}"
        );
    }
}
