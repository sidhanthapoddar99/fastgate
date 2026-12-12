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

#[test]
fn the_case_supervisors_off_linux_declare_what_they_hold() {
    let windows = Declared::windows_supervisor();
    assert_eq!(
        (windows.backend, &windows.memory_cap, windows.polite_stop),
        (Kind::Job, &Probed::Known(Enforcement::Kernel), false)
    );
    assert_eq!(
        (windows.kill, windows.retirement, windows.owner_death),
        (Reach::Unit, Proof::Kernel, OwnerDeath::KernelKill)
    );
    assert_eq!(windows.write_cap, Probed::Known(Enforcement::Absent));
    assert_eq!(windows.cap_evidence, CapEvidence::Absent);
    let macos = Declared::macos_supervisor();
    assert_eq!(
        macos.memory_cap,
        Probed::Known(Enforcement::Policed {
            every: Duration::from_millis(100)
        })
    );
    assert_eq!(macos.peak, (Measure::LowerBound, PeakKind::Footprint));
    assert_eq!(
        (macos.kill, macos.retirement, macos.escape),
        (Reach::Tracked, Proof::Observed, Escape::SetsidPossible)
    );
    assert_eq!(macos.write_cap, Probed::Known(Enforcement::Absent));
    assert!(!windows.parallel && !macos.parallel);
}

/// Today's Linux decisions: a write cap is never refused before the launcher checks it, the gate
/// needs a user systemd scope whatever the guard says, and a required guard needs one too.
#[test]
fn plan_matches_todays_decisions_for_every_linux_backend_and_guard() {
    let run = Asked {
        memory: true,
        swap_off: true,
        cpu_weight: true,
        ..Asked::default()
    };
    let unsampled = Declared::linux(readings(Ok(false), Ok(false), false));
    let backends = [
        ("systemd", systemd()),
        ("group", group()),
        ("unread", unread_group()),
        ("unsampled", unsampled),
    ];
    let asks = [
        ("write-cap", Asked::write_cap()),
        ("gate", Asked::memory_soft()),
        ("run", run),
    ];
    let mut rows = Vec::new();
    for (backend, declared) in &backends {
        for guard in [Guard::Required, Guard::Off] {
            for (ask, asked) in &asks {
                let verdict = match plan(declared, asked, guard) {
                    Ok(_) => "ok".to_owned(),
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
    for declared in [Declared::windows_supervisor(), Declared::macos_supervisor()] {
        assert_eq!(
            plan(&declared, &Asked::write_cap(), Guard::Required),
            Err(Refusal::WriteCap)
        );
        assert!(plan(&declared, &Asked::memory_soft(), Guard::Off).is_ok());
    }
}

#[test]
fn plan_grades_each_limit_and_drops_what_the_guard_turned_off() {
    let all = Asked {
        memory: true,
        memory_soft: true,
        swap_off: true,
        cpu_weight: true,
        write_cap: true,
    };
    let kernel = Limit::Kernel(());
    let policed = Limit::Policed {
        value: (),
        every: POLL,
    };
    assert_eq!(
        plan(&systemd(), &all, Guard::Required),
        Ok(Planned {
            memory: kernel.clone(),
            memory_soft: kernel.clone(),
            swap_off: kernel.clone(),
            cpu_weight: kernel.clone(),
            write_cap: policed.clone(),
        })
    );
    assert_eq!(
        plan(&systemd(), &all, Guard::Off),
        Ok(Planned {
            memory: Limit::NotAsked,
            memory_soft: kernel,
            swap_off: Limit::NotAsked,
            cpu_weight: Limit::NotAsked,
            write_cap: policed,
        })
    );
    let macos = plan(
        &Declared::macos_supervisor(),
        &Asked::memory_soft(),
        Guard::Required,
    );
    assert_eq!(
        macos.map(|planned| planned.memory_soft),
        Ok(Limit::NotApplied {
            asked: (),
            why: NotApplied::HostLacks
        })
    );
}

const GIB: u64 = 1 << 30;

/// A unit's evidence: the Windows job's facts with `peak`, or the macOS supervisor's with
/// `polite_stop` set, as each unit reads them.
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

fn applied(memory: Limit<u64>, swap: Limit<()>, cpu: Limit<u16>) -> Applied {
    Applied {
        memory,
        memory_soft: Limit::NotAsked,
        swap_off: swap,
        cpu_weight: cpu,
        write_cap: Limit::NotAsked,
    }
}

#[test]
fn describe_says_nothing_for_systemd_with_every_limit_applied() {
    let all = Applied {
        memory: Limit::Kernel(4 * GIB),
        memory_soft: Limit::Kernel(3 * GIB),
        swap_off: Limit::Kernel(()),
        cpu_weight: Limit::Kernel(100),
        write_cap: Limit::Policed {
            value: GIB,
            every: POLL,
        },
    };
    assert_eq!(
        describe(&all, Some(&seen(PeakKind::ChargedPages, true))),
        None
    );
    assert_eq!(describe(&all, None), None);
    let none = applied(Limit::NotAsked, Limit::NotAsked, Limit::NotAsked);
    assert_eq!(
        describe(&none, Some(&seen(PeakKind::ChargedPages, true))),
        None
    );
}

#[test]
fn describe_names_each_degraded_limit_in_words() {
    let lacks = || NotApplied::HostLacks;
    let windows = describe(
        &applied(
            Limit::Kernel(4 * GIB),
            Limit::NotApplied {
                asked: (),
                why: lacks(),
            },
            Limit::Kernel(5),
        ),
        Some(&seen(PeakKind::Commit, false)),
    )
    .expect("swap is not controlled");
    assert_eq!(
        windows.line,
        "limits: memory capped by the kernel at 4.0 GiB of commit; swap not controlled; CPU weight applied; stopped by kill only"
    );
    assert_eq!(
        serde_json::to_string(&windows).ok().as_deref(),
        Some(
            r#"{"memory":"kernel","memory_kind":"commit","swap_off":"absent","cpu_weight":"kernel","polite_stop":"absent","escape":"broker-only","text":"limits: memory capped by the kernel at 4.0 GiB of commit; swap not controlled; CPU weight applied; stopped by kill only"}"#
        )
    );
    let every = Duration::from_millis(100);
    let macos = describe(
        &applied(
            Limit::Policed {
                value: 4 * GIB,
                every,
            },
            Limit::NotApplied {
                asked: (),
                why: lacks(),
            },
            Limit::NotApplied {
                asked: 1,
                why: lacks(),
            },
        ),
        Some(&seen(PeakKind::Resident, true)),
    )
    .expect("memory is policed");
    assert_eq!(
        macos.line,
        "limits: memory budget 4.0 GiB enforced by measuring and killing every 100 ms; swap and CPU not controlled; processes that leave their group are tracked, not contained"
    );
    assert_eq!(
        serde_json::to_string(&macos).ok().as_deref(),
        Some(
            r#"{"memory":"policed","every_ms":100,"budget_bytes":4294967296,"swap_off":"absent","cpu_weight":"absent","escape":"setsid-possible","escaped":0,"retirement":"observed","text":"limits: memory budget 4.0 GiB enforced by measuring and killing every 100 ms; swap and CPU not controlled; processes that leave their group are tracked, not contained"}"#
        )
    );
}

#[test]
fn describe_reports_a_refusal_and_a_missing_memory_high_line() {
    let refused = Applied {
        memory: Limit::Kernel(GIB),
        memory_soft: Limit::NotApplied {
            asked: GIB / 2,
            why: NotApplied::HostLacks,
        },
        swap_off: Limit::NotAsked,
        cpu_weight: Limit::NotApplied {
            asked: 5,
            why: NotApplied::Refused {
                os: "error 50".into(),
            },
        },
        write_cap: Limit::NotAsked,
    };
    let described = describe(&refused, Some(&seen(PeakKind::Commit, false))).expect("degraded");
    assert_eq!(described.cpu_weight, "refused");
    assert_eq!(
        described.line,
        "limits: memory capped by the kernel at 1.0 GiB of commit; the gate's memory high line is not available here; only the cap applies; CPU weight refused by the OS: error 50; stopped by kill only"
    );
}

#[test]
fn describe_reads_no_host_declaration_and_says_only_what_the_unit_showed() {
    let capped = applied(
        Limit::Kernel(GIB),
        Limit::NotApplied {
            asked: (),
            why: NotApplied::HostLacks,
        },
        Limit::Kernel(5),
    );
    let unread = describe(&capped, None).expect("swap is not controlled");
    assert_eq!(
        unread.line,
        "limits: memory capped by the kernel at 1.0 GiB; swap not controlled; CPU weight applied"
    );
    assert_eq!(
        serde_json::to_string(&unread).ok().as_deref(),
        Some(
            r#"{"memory":"kernel","swap_off":"absent","cpu_weight":"kernel","text":"limits: memory capped by the kernel at 1.0 GiB; swap not controlled; CPU weight applied"}"#
        )
    );
}

#[test]
fn a_required_guard_inside_a_lease_needs_the_leases_own_memory_cap() {
    let absent = Declared::lease(Kind::Group, Probed::Known(Enforcement::Absent));
    assert_eq!(
        plan(&absent, &Asked::memory(), Guard::Required),
        Err(Refusal::MemoryGuard)
    );
    assert!(plan(&absent, &Asked::memory(), Guard::Off).is_ok());
    let unread = Declared::lease(Kind::Job, Probed::Unread("no job".into()));
    assert_eq!(
        plan(&unread, &Asked::memory(), Guard::Required),
        Err(Refusal::MemoryGuard)
    );
    for held in [
        Enforcement::Kernel,
        Enforcement::Policed {
            every: MACOS_SAMPLE_EVERY,
        },
    ] {
        let lease = Declared::lease(Kind::Systemd, Probed::Known(held));
        assert!(plan(&lease, &Asked::memory(), Guard::Required).is_ok());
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
fn only_the_linux_backends_name_systemd_when_a_gate_is_refused() {
    for kind in [Kind::Systemd, Kind::Group] {
        assert_eq!(
            kind.gate_refusal(),
            "a gate command requires its own systemd scope"
        );
    }
    for kind in [Kind::Job, Kind::Darwin] {
        let refusal = kind.gate_refusal();
        assert!(!refusal.contains("systemd"), "{refusal}");
        assert!(refusal.contains(kind.name()), "{refusal}");
    }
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
