use super::*;
use crate::process::guard::Guard;

const POLL: Duration = Duration::from_millis(100);

fn readings(manager: Result<bool, String>, io: Result<bool, String>, sampling: bool) -> Readings {
    Readings {
        manager,
        io,
        cpu: Ok(true),
        swap: Ok(true),
        write_sampling: sampling,
    }
}

fn systemd() -> Declared {
    Declared::linux(readings(Ok(true), Ok(true), true))
}

fn group() -> Declared {
    Declared::linux(readings(Ok(false), Ok(true), true))
}

fn unread_group() -> Declared {
    Declared::linux(readings(
        Err("the socket could not be checked".into()),
        Ok(true),
        true,
    ))
}

#[test]
fn the_systemd_backend_declares_the_pinned_set() {
    let kernel = Probed::Known(Enforcement::Kernel);
    assert_eq!(
        systemd(),
        Declared {
            backend: Kind::Systemd,
            memory_cap: kernel.clone(),
            memory_soft: kernel.clone(),
            swap_off: kernel.clone(),
            cpu_weight: kernel,
            write_cap: Probed::Known(Enforcement::Policed { every: POLL }),
            polite_stop: true,
            kill: Reach::Unit,
            escape: Escape::BrokerOnly,
            owner_death: OwnerDeath::Sweep,
            retirement: Proof::Kernel,
            peak: (Measure::Exact, PeakKind::ChargedPages),
            cpu_time: Measure::Exact,
            writes: Probed::Known(Measure::Exact),
            cap_evidence: CapEvidence::KernelEvents,
            parallel: true,
        }
    );
}

#[test]
fn the_group_backend_declares_the_pinned_set() {
    let absent = Probed::Known(Enforcement::Absent);
    assert_eq!(
        group(),
        Declared {
            backend: Kind::Group,
            memory_cap: absent.clone(),
            memory_soft: absent.clone(),
            swap_off: absent.clone(),
            cpu_weight: absent,
            write_cap: Probed::Known(Enforcement::Policed { every: POLL }),
            polite_stop: true,
            kill: Reach::Tracked,
            escape: Escape::SetsidPossible,
            owner_death: OwnerDeath::Sweep,
            retirement: Proof::Observed,
            peak: (Measure::Absent, PeakKind::ChargedPages),
            cpu_time: Measure::Absent,
            writes: Probed::Known(Measure::LowerBound),
            cap_evidence: CapEvidence::Absent,
            parallel: false,
        }
    );
}

#[test]
fn each_linux_reading_lands_in_its_own_field() {
    let unread = unread_group();
    assert_eq!(unread.backend, Kind::Group);
    assert_eq!(
        unread.memory_cap,
        Probed::Unread("the socket could not be checked".into())
    );
    let no_io = Declared::linux(readings(Ok(true), Ok(false), true));
    assert_eq!(no_io.writes, Probed::Known(Measure::LowerBound));
    let io_unread = Declared::linux(readings(Ok(true), Err("unread".into()), true));
    assert_eq!(io_unread.writes, Probed::Unread("unread".into()));
    let unsampled = Declared::linux(readings(Ok(false), Ok(false), false));
    let why = Probed::Unread("process-tree write sampling is unavailable".into());
    assert_eq!(unsampled.write_cap, why.clone());
    assert!(matches!(unsampled.writes, Probed::Unread(_)));
    let systemd_unsampled = Declared::linux(readings(Ok(true), Ok(true), false));
    assert_eq!(systemd_unsampled.write_cap, why);
    assert_eq!(systemd_unsampled.writes, Probed::Known(Measure::Exact));
}

/// Today's Linux decisions: a write cap is never refused before the launcher checks it, the gate
/// needs a user systemd scope whatever the guard says, and a required guard needs one too.
#[test]
fn plan_matches_todays_decisions_for_every_linux_backend_and_guard() {
    let unsampled = Declared::linux(readings(Ok(false), Ok(false), false));
    let backends = [
        ("systemd", systemd()),
        ("group", group()),
        ("unread", unread_group()),
        ("unsampled", unsampled),
    ];
    let asks = [
        ("write-cap", Asked::WriteCap),
        ("gate", Asked::MemorySoft),
        ("run", Asked::Memory),
    ];
    let mut rows = Vec::new();
    for (backend, declared) in &backends {
        for guard in [Guard::Required, Guard::Off] {
            for (ask, asked) in &asks {
                let verdict = match plan(declared, asked, guard) {
                    Ok(()) => "ok".to_owned(),
                    Err(refusal) => format!("{refusal:?}"),
                };
                rows.push(format!("{backend} {guard:?} {ask}: {verdict}"));
            }
        }
    }
    assert_eq!(
        rows,
        [
            "systemd Required write-cap: ok",
            "systemd Required gate: ok",
            "systemd Required run: ok",
            "systemd Off write-cap: ok",
            "systemd Off gate: ok",
            "systemd Off run: ok",
            "group Required write-cap: ok",
            "group Required gate: SoftLine",
            "group Required run: MemoryGuard",
            "group Off write-cap: ok",
            "group Off gate: SoftLine",
            "group Off run: ok",
            "unread Required write-cap: ok",
            "unread Required gate: SoftLine",
            "unread Required run: MemoryGuard",
            "unread Off write-cap: ok",
            "unread Off gate: SoftLine",
            "unread Off run: ok",
            "unsampled Required write-cap: ok",
            "unsampled Required gate: SoftLine",
            "unsampled Required run: MemoryGuard",
            "unsampled Off write-cap: ok",
            "unsampled Off gate: SoftLine",
            "unsampled Off run: ok",
        ]
    );
}

#[test]
fn plan_refuses_a_write_cap_only_where_the_host_declares_none() {
    let kernel = Probed::Known(Enforcement::Kernel);
    for declared in [
        Declared::job(kernel.clone(), kernel),
        Declared::darwin(Ok(1)),
    ] {
        assert_eq!(
            plan(&declared, &Asked::WriteCap, Guard::Required),
            Err(Refusal::WriteCap)
        );
        assert!(plan(&declared, &Asked::MemorySoft, Guard::Off).is_ok());
    }
}

#[test]
fn a_peak_kind_names_its_scope_and_history_key() {
    assert_eq!(PeakKind::ChargedPages.scope(), "cgroup slice");
    assert_eq!(PeakKind::Commit.scope(), "job commit");
    assert_eq!(PeakKind::Footprint.scope(), "footprint, sampled, at least");
    // A Linux peak keeps the history key it always had; the others never share it.
    assert_eq!(PeakKind::ChargedPages.history_key(), None);
    assert_eq!(PeakKind::Commit.history_key(), Some("commit"));
    assert_eq!(PeakKind::Footprint.history_key(), Some("footprint"));
}

#[test]
fn each_backend_has_its_name() {
    let kinds = [Kind::Systemd, Kind::Group, Kind::Job, Kind::Darwin];
    assert_eq!(kinds.map(Kind::name), ["systemd", "group", "job", "darwin"]);
}

#[test]
fn a_required_guard_inside_a_lease_needs_the_leases_own_memory_cap() {
    let absent = Declared::lease(Kind::Group, Probed::Known(Enforcement::Absent));
    assert_eq!(
        plan(&absent, &Asked::Memory, Guard::Required),
        Err(Refusal::MemoryGuard)
    );
    assert!(plan(&absent, &Asked::Memory, Guard::Off).is_ok());
    let unread = Declared::lease(Kind::Job, Probed::Unread("no job".into()));
    assert_eq!(
        plan(&unread, &Asked::Memory, Guard::Required),
        Err(Refusal::MemoryGuard)
    );
    for held in [
        Enforcement::Kernel,
        Enforcement::Policed {
            every: MACOS_SAMPLE_EVERY,
        },
    ] {
        let lease = Declared::lease(Kind::Systemd, Probed::Known(held));
        assert!(plan(&lease, &Asked::Memory, Guard::Required).is_ok());
    }
}

/// A systemd host declares its CPU weight and its swap off held by the kernel only where its
/// manager delegates them, and unknown where that could not be read; its memory cap and soft line
/// hold either way, because the backend needs the memory controller.
#[test]
fn a_systemd_host_declares_cpu_weight_and_swap_only_where_its_manager_delegates_them() {
    let host = |cpu: Result<bool, String>, swap: Result<bool, String>| {
        Declared::linux(Readings {
            cpu,
            swap,
            ..readings(Ok(true), Ok(true), true)
        })
    };
    let kernel = Probed::Known(Enforcement::Kernel);
    let absent = Probed::Known(Enforcement::Absent);
    // Each reading differs from the other, so a CPU reading that lands in the swap field, or the
    // other way round, fails.
    let weight_only = host(Ok(true), Ok(false));
    assert_eq!(
        (weight_only.cpu_weight, weight_only.swap_off),
        (kernel.clone(), absent.clone())
    );
    let swap_only = host(Ok(false), Ok(true));
    assert_eq!(
        (swap_only.cpu_weight, swap_only.swap_off),
        (absent.clone(), kernel.clone())
    );
    assert_eq!(
        (swap_only.memory_cap, swap_only.memory_soft),
        (kernel.clone(), kernel.clone())
    );
    let weight_unread = host(Err("cpu unread".into()), Ok(true));
    assert_eq!(
        (weight_unread.cpu_weight, weight_unread.swap_off),
        (Probed::Unread("cpu unread".into()), kernel.clone())
    );
    let swap_unread = host(Ok(false), Err("swap unread".into()));
    assert_eq!(
        (swap_unread.cpu_weight, swap_unread.swap_off),
        (absent, Probed::Unread("swap unread".into()))
    );
    assert_eq!(
        host(Ok(false), Ok(true)).backend,
        Kind::Systemd,
        "an undelegated weight keeps the backend"
    );
}

/// The `darwin` row of the capability table, as a host whose own footprint reads declares it.
#[test]
fn the_darwin_backend_declares_its_row_of_the_table() {
    let darwin = Declared::darwin(Ok(16 << 20));
    assert_eq!(darwin.backend, Kind::Darwin);
    assert_eq!(
        darwin.memory_cap,
        Probed::Known(Enforcement::Policed {
            every: Duration::from_millis(100)
        })
    );
    let absent = Probed::Known(Enforcement::Absent);
    assert_eq!(
        [
            &darwin.memory_soft,
            &darwin.swap_off,
            &darwin.cpu_weight,
            &darwin.write_cap
        ],
        [&absent, &absent, &absent, &absent]
    );
    assert!(darwin.polite_stop);
    assert_eq!(
        (
            darwin.kill,
            darwin.escape,
            darwin.owner_death,
            darwin.retirement
        ),
        (
            Reach::Tracked,
            Escape::SetsidPossible,
            OwnerDeath::Sweep,
            Proof::Observed
        )
    );
    assert_eq!(darwin.peak, (Measure::LowerBound, PeakKind::Footprint));
    assert_eq!(darwin.cpu_time, Measure::Absent);
    assert_eq!(darwin.writes, Probed::Known(Measure::Absent));
    assert_eq!(darwin.cap_evidence, CapEvidence::OwnKill);
    assert!(darwin.parallel);
}

/// A footprint that cannot be read polices nothing: the budget is unread, the peak is not
/// measured, and no kill of fastgate's own can be shown.
#[test]
fn a_darwin_host_whose_footprint_cannot_be_read_polices_nothing() {
    for probe in [Err("denied".to_owned()), Ok(0)] {
        let darwin = Declared::darwin(probe);
        assert!(matches!(darwin.memory_cap, Probed::Unread(_)), "{darwin:?}");
        assert_eq!(darwin.peak.0, Measure::Absent);
        assert_eq!(darwin.cap_evidence, CapEvidence::Absent);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn the_declared_darwin_backend_is_the_one_the_fake_imitates() {
    use crate::isolation::fake::profile::Profile;
    assert_eq!(Declared::darwin(Ok(16 << 20)), Profile::Macos.declared());
}

#[test]
fn gate_memory_distinguishes_soft_hard_and_unsupported_backends() {
    let kernel = Probed::Known(Enforcement::Kernel);
    assert_eq!(systemd().gate_memory(), GateMemory::SoftAndHard);
    assert_eq!(
        Declared::darwin(Ok(16 << 20)).gate_memory(),
        GateMemory::HardOnly
    );
    for unsupported in [
        group(),
        unread_group(),
        Declared::darwin(Err("denied".into())),
        Declared::darwin(Ok(0)),
        Declared::job(kernel.clone(), kernel),
    ] {
        assert_eq!(
            unsupported.gate_memory(),
            GateMemory::Unsupported,
            "{unsupported:?}"
        );
    }
}

#[test]
fn only_the_linux_backends_name_systemd_when_a_gate_is_refused() {
    for kind in [Kind::Systemd, Kind::Group] {
        assert_eq!(
            kind.gate_refusal(),
            "a gate command requires its own systemd scope"
        );
    }
    let job = Kind::Job.gate_refusal();
    assert!(!job.contains("systemd") && job.contains("job") && job.contains("soft memory limit"));
    let darwin = Kind::Darwin.gate_refusal();
    assert!(
        !darwin.contains("systemd")
            && !darwin.contains("soft memory limit")
            && darwin.contains("darwin")
            && darwin.contains("memory budget"),
        "{darwin}"
    );
}

#[test]
fn a_gate_refused_where_the_host_backend_is_unread_names_this_platform_backend() {
    let refusal = Kind::platform().gate_refusal();
    #[cfg(target_os = "linux")]
    assert_eq!(refusal, "a gate command requires its own systemd scope");
    #[cfg(not(target_os = "linux"))]
    assert!(!refusal.contains("systemd"), "{refusal}");
    #[cfg(windows)]
    assert_eq!(Kind::platform(), Kind::Job);
    #[cfg(target_os = "macos")]
    assert_eq!(Kind::platform(), Kind::Darwin);
}

#[cfg(windows)]
#[test]
fn this_host_refuses_a_gate_for_want_of_a_soft_limit_not_systemd() {
    let host = crate::isolation::Backend::host().expect("the host's backend");
    let refusal = host.kind().gate_refusal();
    assert!(refusal.contains("soft memory limit"), "{refusal}");
    assert!(!refusal.contains("systemd"), "{refusal}");
}
