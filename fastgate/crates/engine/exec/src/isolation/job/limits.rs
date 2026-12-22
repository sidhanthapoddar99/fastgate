//! The limits a Job holds, and what a Job made with them really got. A Job holds a commit cap and a
//! CPU rate weight; it holds no soft line, no swap setting and no write cap. Every limit reported
//! as held was read back from the Job equal to the ask. Windows refuses a CPU rate on a host that
//! runs fair share scheduling, which a report names as a refusal by the OS.

use crate::capabilities::{Applied, Declared, Enforcement, Limit, NotApplied, Probed};
use crate::isolation::spec::UnitSpec;
use crate::isolation::types::CpuClass;

/// The error Windows gives when it refuses a CPU rate because fair share scheduling is on.
pub const FAIR_SHARE_REFUSAL: u32 = 50;

/// The CPU rate weight of an edit run's Job: the default, so an edit run takes no CPU from work
/// outside fastgate.
pub const EDIT_WEIGHT: u16 = 5;
/// The CPU rate weight of a suite's Job: the lowest, so on a busy CPU the edit loop runs first.
pub const SUITE_WEIGHT: u16 = 1;
/// The CPU rate weight of a low edit run's Job, still ahead of a suite. A low suite has no lower
/// weight to take, so only its processes' priority tells it from a usual one.
const LOW_EDIT_WEIGHT: u16 = 2;

/// The CPU rate weight of a run of `class`, on Windows' scale of 1 to 9.
pub const fn weight(class: CpuClass) -> u16 {
    match class {
        CpuClass::Edit => EDIT_WEIGHT,
        CpuClass::Suite | CpuClass::LowSuite => SUITE_WEIGHT,
        CpuClass::LowEdit => LOW_EDIT_WEIGHT,
    }
}

/// The words a report gives for an OS error `code` that refused the CPU rate, with the OS's own
/// `text`.
pub fn cpu_refusal(code: u32, text: &str) -> String {
    if code == FAIR_SHARE_REFUSAL {
        format!("the CPU rate was refused under fair share scheduling ({text}, error {code})")
    } else {
        format!("the CPU rate was refused ({text}, error {code})")
    }
}

/// What a Job reported after its limits were set: each value read back, or why it was not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadBack {
    /// The Job's commit limit, `None` when it has none.
    pub memory: Result<Option<u64>, String>,
    /// The CPU rate weight, `None` when it has no weight-based rate.
    pub weight: Result<Option<u16>, String>,
    /// The words of the OS's refusal, when setting the CPU rate was refused.
    pub cpu_refused: Option<String>,
}

/// What a Job made for `spec` really got, from what it read back.
pub fn applied(spec: &UnitSpec, read: &ReadBack) -> Applied {
    let cpu_weight = match (spec.cpu.map(weight), &read.cpu_refused) {
        (Some(asked), Some(os)) => Limit::NotApplied {
            asked,
            why: NotApplied::Refused { os: os.clone() },
        },
        (asked, _) => held(asked, &read.weight, "CPU rate weight"),
    };
    Applied {
        memory: held(spec.memory, &read.memory, "commit limit"),
        memory_soft: Limit::lacked(spec.memory_soft),
        swap_off: Limit::lacked(spec.swap_off.then_some(())),
        cpu_weight,
        write_cap: Limit::NotAsked,
    }
}

/// An asked value held by the kernel only when the Job read it back equal.
fn held<T: Copy + PartialEq + std::fmt::Display>(
    asked: Option<T>,
    read: &Result<Option<T>, String>,
    what: &str,
) -> Limit<T> {
    let Some(asked) = asked else {
        return Limit::NotAsked;
    };
    let why = match read {
        Ok(Some(value)) if *value == asked => return Limit::Kernel(asked),
        Ok(Some(value)) => format!("the Job's {what} reads {value}, not {asked}"),
        Ok(None) => format!("the Job reports no {what}"),
        Err(why) => format!("the Job's {what} could not be read: {why}"),
    };
    Limit::NotApplied {
        asked,
        why: NotApplied::Unverified { why },
    }
}

/// What this host's Jobs hold, from a test Job made with a commit limit and a CPU rate weight:
/// each limit is declared held only when the test Job read it back.
pub fn declared(probe: &ReadBack, asked_memory: u64, asked_weight: u16) -> Declared {
    let memory_cap = match &probe.memory {
        Ok(Some(value)) if *value == asked_memory => Probed::Known(Enforcement::Kernel),
        Ok(_) => Probed::Unread("a test Job did not keep its commit limit".into()),
        Err(why) => Probed::Unread(format!("a test Job's commit limit: {why}")),
    };
    let cpu_weight = match (&probe.cpu_refused, &probe.weight) {
        (Some(_), _) => Probed::Known(Enforcement::Absent),
        (None, Ok(Some(value))) if *value == asked_weight => Probed::Known(Enforcement::Kernel),
        (None, Ok(_)) => Probed::Unread("a test Job did not keep its CPU rate weight".into()),
        (None, Err(why)) => Probed::Unread(format!("a test Job's CPU rate weight: {why}")),
    };
    Declared::job(memory_cap, cpu_weight)
}

/// Whether a Job's commit cap refused nothing so far, from its `limit`, `None` when it has none,
/// and the most commit its processes held at once. Windows counts a commit the cap refuses in that
/// peak, a large one or the last of many small ones, in the capped Job or in one nested in it,
/// though it sets no violation flag for it. So a peak below the limit shows the cap refused
/// nothing, and a peak at or above it may hide a refused commit that a test survived.
pub fn commit_cap_clear(limit: Option<u64>, peak: u64) -> Result<(), String> {
    match limit {
        Some(limit) if peak >= limit => Err(format!(
            "the run reached its commit cap ({peak} of {limit} bytes at its peak), and Windows does not show whether the cap refused a commit then"
        )),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capabilities::CapEvidence;
    use std::time::Instant;

    const GIB: u64 = 1 << 30;

    fn spec(memory: Option<u64>, cpu: Option<CpuClass>) -> UnitSpec {
        UnitSpec {
            memory,
            cpu,
            ..UnitSpec::run("run-1", Instant::now())
        }
    }

    fn read(memory: Option<u64>, weight: Option<u16>) -> ReadBack {
        ReadBack {
            memory: Ok(memory),
            weight: Ok(weight),
            cpu_refused: None,
        }
    }

    #[test]
    fn a_suite_yields_to_the_edit_loop() {
        assert_eq!(weight(CpuClass::Edit), 5);
        assert_eq!(weight(CpuClass::Suite), 1);
        assert_eq!(weight(CpuClass::LowEdit), 2);
        assert_eq!(weight(CpuClass::LowSuite), 1);
    }

    #[test]
    fn limits_read_back_equal_are_held_by_the_kernel() {
        let spec = spec(Some(4 * GIB), Some(CpuClass::Suite));
        let applied = applied(&spec, &read(Some(4 * GIB), Some(1)));
        assert_eq!(applied.memory, Limit::Kernel(4 * GIB));
        assert_eq!(applied.cpu_weight, Limit::Kernel(1));
        assert_eq!(
            applied.swap_off,
            Limit::NotApplied {
                asked: (),
                why: NotApplied::HostLacks
            }
        );
        assert_eq!(applied.memory_soft, Limit::NotAsked);
    }

    #[test]
    fn the_fair_share_refusal_is_the_oss_refusal_not_a_held_weight() {
        let spec = spec(None, Some(CpuClass::Edit));
        let mut read = read(None, Some(5));
        read.cpu_refused = Some(cpu_refusal(FAIR_SHARE_REFUSAL, "ERROR_INVALID_PARAMETER"));
        let Limit::NotApplied {
            asked: 5,
            why: NotApplied::Refused { os },
        } = applied(&spec, &read).cpu_weight
        else {
            panic!("a refused rate is never reported held");
        };
        assert!(
            os.contains("fair share scheduling") && os.contains("error 50"),
            "{os}"
        );
    }

    #[test]
    fn another_refusal_names_its_own_error() {
        let words = cpu_refusal(5, "ERROR_ACCESS_DENIED");
        assert!(
            !words.contains("fair share") && words.contains("error 5"),
            "{words}"
        );
    }

    #[test]
    fn a_value_read_back_different_or_unread_is_unverified() {
        let spec = spec(Some(4 * GIB), Some(CpuClass::Edit));
        let mut read = read(Some(2 * GIB), None);
        let applied_now = applied(&spec, &read);
        assert!(matches!(
            applied_now.memory,
            Limit::NotApplied { why: NotApplied::Unverified { why }, .. } if why.contains("reads")
        ));
        assert!(matches!(
            applied_now.cpu_weight,
            Limit::NotApplied { why: NotApplied::Unverified { why }, .. } if why.contains("no CPU")
        ));
        read.memory = Err("denied".into());
        assert!(matches!(
            applied(&spec, &read).memory,
            Limit::NotApplied { why: NotApplied::Unverified { why }, .. } if why.contains("denied")
        ));
    }

    #[test]
    fn the_probe_declares_only_what_the_test_job_kept() {
        let kept = declared(&read(Some(GIB), Some(5)), GIB, 5);
        assert_eq!(kept.memory_cap, Probed::Known(Enforcement::Kernel));
        assert_eq!(kept.cpu_weight, Probed::Known(Enforcement::Kernel));
        let mut refused = read(Some(GIB), None);
        refused.cpu_refused = Some(cpu_refusal(FAIR_SHARE_REFUSAL, "x"));
        assert_eq!(
            declared(&refused, GIB, 5).cpu_weight,
            Probed::Known(Enforcement::Absent)
        );
        let lost = declared(&read(None, Some(5)), GIB, 5);
        assert!(matches!(lost.memory_cap, Probed::Unread(_)));
        assert_eq!(kept.cap_evidence, CapEvidence::Absent);
    }

    /// The `job` row of the capability table, as a host whose test Job kept both limits declares
    /// it. Every value here was checked on a real Windows Server host.
    #[test]
    fn the_job_backend_declares_its_row_of_the_table() {
        use crate::capabilities::{Escape, Kind, Measure, OwnerDeath, PeakKind, Proof, Reach};
        let job = declared(&read(Some(GIB), Some(5)), GIB, 5);
        assert_eq!(job.backend, Kind::Job);
        let kernel = Probed::Known(Enforcement::Kernel);
        assert_eq!([&job.memory_cap, &job.cpu_weight], [&kernel, &kernel]);
        let absent = Probed::Known(Enforcement::Absent);
        assert_eq!(
            [&job.memory_soft, &job.swap_off, &job.write_cap],
            [&absent, &absent, &absent]
        );
        assert!(!job.polite_stop);
        assert_eq!(
            (job.kill, job.escape, job.owner_death, job.retirement),
            (
                Reach::Unit,
                Escape::BrokerOnly,
                OwnerDeath::KernelKill,
                Proof::Kernel
            )
        );
        assert_eq!(job.peak, (Measure::Exact, PeakKind::Commit));
        assert_eq!(job.cpu_time, Measure::Exact);
        assert_eq!(job.writes, Probed::Known(Measure::Absent));
        assert_eq!(job.cap_evidence, CapEvidence::Absent);
        assert!(job.parallel);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_declared_job_backend_is_the_one_the_fake_imitates() {
        use crate::isolation::fake::profile::Profile;
        assert_eq!(
            declared(&read(Some(GIB), Some(5)), GIB, 5),
            Profile::Windows.declared()
        );
    }

    #[test]
    fn a_peak_below_the_commit_cap_shows_the_cap_refused_nothing() {
        assert_eq!(commit_cap_clear(Some(GIB), GIB - 1), Ok(()));
        assert_eq!(commit_cap_clear(None, 5 * GIB), Ok(()));
    }

    #[test]
    fn a_peak_at_or_over_the_commit_cap_may_hide_a_refused_commit() {
        for peak in [GIB, GIB + 1, 8 * GIB] {
            let why = commit_cap_clear(Some(GIB), peak).expect_err("not clear");
            assert!(why.contains("reached its commit cap"), "{why}");
        }
    }
}
