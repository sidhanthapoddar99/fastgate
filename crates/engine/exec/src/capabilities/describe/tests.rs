//! The words a report gives: what each peak kind and backend names, the target notes on how a
//! memory limit acted, and a policed budget never called a cap.

use crate::capabilities::*;
use std::time::Duration;

const GIB: u64 = 1 << 30;
const POLL: Duration = Duration::from_millis(100);

/// Evidence of a unit whose peaks count `peak`, on a backend that stops politely when
/// `polite_stop`.
fn seen(peak: PeakKind, polite_stop: bool) -> Evidence {
    let (escape, retirement) = match peak {
        PeakKind::Resident | PeakKind::Footprint => (Escape::SetsidPossible, Proof::Observed),
        PeakKind::ChargedPages | PeakKind::Commit => (Escape::BrokerOnly, Proof::Kernel),
    };
    Evidence {
        peak,
        polite_stop,
        escape,
        retirement,
        cap: CapEvent::None,
        escaped: 0,
    }
}

#[test]
fn a_peak_kind_names_its_scope_and_history_key() {
    assert_eq!(PeakKind::ChargedPages.scope(), "cgroup slice");
    assert_eq!(PeakKind::Commit.scope(), "job commit");
    assert_eq!(PeakKind::Footprint.scope(), "footprint, sampled, at least");
    assert_eq!(PeakKind::Resident.scope(), "resident, sampled, at least");
    // A Linux peak keeps the history key it always had; the others never share it.
    assert_eq!(PeakKind::ChargedPages.history_key(), None);
    assert_eq!(PeakKind::Commit.history_key(), Some("commit"));
    assert_eq!(PeakKind::Footprint.history_key(), Some("footprint"));
    assert_eq!(PeakKind::Resident.history_key(), Some("resident"));
}

#[test]
fn only_the_job_and_darwin_backends_name_their_limits_in_a_report() {
    for (kind, name, reports) in [
        (Kind::Systemd, "systemd", false),
        (Kind::Group, "group", false),
        (Kind::Job, "job", true),
        (Kind::Darwin, "darwin", true),
    ] {
        assert_eq!(kind.name(), name);
        assert_eq!(kind.reports_limits(), reports, "{name}");
    }
}

#[test]
fn a_memory_note_says_how_a_limit_acted_and_never_calls_a_policed_kill_a_cap() {
    let with = |peak, cap| Evidence {
        cap,
        ..seen(peak, true)
    };
    assert_eq!(memory_note(&seen(PeakKind::Commit, false)), None);
    assert_eq!(
        memory_note(&with(
            PeakKind::ChargedPages,
            CapEvent::KernelKill { count: 2 }
        ))
        .as_deref(),
        Some("the kernel killed 2 process(es) at the memory cap")
    );
    assert_eq!(
        memory_note(&with(
            PeakKind::Commit,
            CapEvent::ReachedDuring { bytes: GIB }
        ))
        .as_deref(),
        Some("the run's commit cap was reached while this target ran")
    );
    let policed = memory_note(&with(
        PeakKind::Resident,
        CapEvent::Policed {
            sampled: 5 * GIB,
            budget: 4 * GIB,
        },
    ))
    .expect("a kill");
    assert_eq!(
        policed,
        "killed by fastgate: sampled resident 5.0 GiB > budget 4.0 GiB"
    );
    assert!(!policed.contains("cap"));
    assert_eq!(
        memory_note(&with(
            PeakKind::Commit,
            CapEvent::Unknown("no counter".into())
        ))
        .as_deref(),
        Some("whether a memory limit acted on this target is unknown: no counter")
    );
}

#[test]
fn a_policed_budget_without_a_memory_high_line_is_never_called_a_cap() {
    let policed = Applied {
        memory: Limit::Policed {
            value: GIB,
            every: POLL,
        },
        memory_soft: Limit::NotApplied {
            asked: GIB / 2,
            why: NotApplied::HostLacks,
        },
        swap_off: Limit::NotAsked,
        cpu_weight: Limit::NotAsked,
        write_cap: Limit::NotAsked,
    };
    let line = describe(&policed, Some(&seen(PeakKind::Footprint, true)))
        .expect("policed")
        .line;
    assert!(line.contains("only the budget applies"), "{line}");
    assert!(!line.contains("cap"), "{line}");
}
