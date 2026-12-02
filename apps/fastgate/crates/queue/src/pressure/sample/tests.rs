use super::*;

fn reading(tick_ms: u64, loss_mib: u64, full_usec: u64) -> Reading {
    Reading {
        tick_ms,
        available: Some((10 << 30) - (loss_mib << 20)),
        totals: Some((full_usec, full_usec)),
    }
}

fn holding() -> Checkpoint {
    let mut sampler = Sampler::from_checkpoint("boot", 0, Checkpoint::default());
    sampler.observe("boot", reading(0, 0, 0));
    sampler.observe("boot", reading(250, 16, 5_000));
    assert_eq!(
        sampler.observe("boot", reading(500, 32, 10_000)).1,
        Phase::Holding
    );
    serde_json::from_slice(&serde_json::to_vec(&sampler.checkpoint).unwrap()).unwrap()
}

#[test]
fn a_fresh_handoff_continues_the_live_hold_from_a_measured_delta() {
    let checkpoint = holding();
    let mut next = Sampler::from_checkpoint("boot", 750, checkpoint);
    let (delta, phase) = next.observe("boot", reading(750, 48, 15_000));
    assert_eq!(delta.unwrap().full_usec, 5_000);
    assert_eq!(phase, Phase::Holding);
    assert_eq!(next.checkpoint.signal.unwrap().reading.tick_ms, 750);
}

#[test]
fn an_early_handoff_keeps_the_signal_until_a_full_delta_is_available() {
    let mut next = Sampler::from_checkpoint("boot", 550, holding());
    assert_eq!(
        next.observe("boot", reading(550, 32, 10_000)),
        (None, Phase::Holding)
    );
    assert_eq!(
        next.checkpoint.signal.as_ref().unwrap().reading.tick_ms,
        500
    );

    let (stall, phase) = next.observe("boot", reading(800, 48, 16_000));
    assert_eq!(stall.unwrap().span_ms, 300);
    assert_eq!(phase, Phase::Holding);
    assert_eq!(next.checkpoint.signal.unwrap().reading.tick_ms, 800);
}

#[test]
fn an_unseeded_handoff_leaves_the_old_stamp_until_its_first_delta() {
    let mut next = Sampler::from_checkpoint("boot", 1_000, holding());
    assert_eq!(
        next.observe("boot", reading(1_000, 48, 15_000)),
        (None, Phase::Clear)
    );
    assert_eq!(
        next.checkpoint.signal.as_ref().unwrap().reading.tick_ms,
        500
    );
    let (delta, phase) = next.observe("boot", reading(1_250, 64, 20_000));
    assert!(delta.is_some());
    assert_eq!(phase, Phase::Warning);
    assert_eq!(next.checkpoint.signal.unwrap().reading.tick_ms, 1_250);
}

#[test]
fn a_refused_history_write_is_reported_with_the_recorder_age() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(&dir.path().join("queue")).unwrap();
    let archive = dir.path().join("archive.jsonl");
    std::fs::write(&archive, "").unwrap();
    std::fs::set_permissions(&archive, std::fs::Permissions::from_mode(0o644)).unwrap();
    let limits = Limits::from_config(&Default::default()).unwrap();
    Sampler::resume(dir.path(), "boot", boot_ms()).sample(
        &store,
        limits,
        "boot",
        dir.path(),
        &archive,
    );

    let trace = files::history(&dir.path().join(OVERVIEW), files::OVERVIEW_BYTES)
        .unwrap()
        .unwrap();
    let now = trace.samples[0].tick_ms;
    let checkpoint = Checkpoint::read(dir.path()).unwrap();
    let fresh =
        crate::pressure::freshness::measure(&trace.samples, Some(checkpoint), "boot", now + 500);
    assert!(!fresh.stale);
    assert_eq!(fresh.newest_sample_age_ms, Some(500));
    assert_eq!(fresh.recorder_age_ms, Some(500));
    let failure = fresh.last_write_error.unwrap();
    assert_eq!(failure.file, "pressure-v1.jsonl");
    assert_eq!(failure.tick_ms, now);
    assert!(failure.cause.contains("private regular file"));

    let stale = crate::pressure::freshness::measure(
        &trace.samples,
        Checkpoint::read(dir.path()),
        "boot",
        now + 1_000,
    );
    assert!(stale.stale);
    assert_eq!(stale.newest_sample_age_ms, Some(1_000));
}

#[test]
fn a_nested_grant_uses_its_exact_ancestors_slice_for_the_outside_census() {
    use crate::{RunId, model::Registration, pressure::GrantProbe};

    let group = tempfile::tempdir().unwrap();
    std::fs::write(group.path().join("memory.current"), "123\n").unwrap();
    let registration = |run, seq| Registration {
        run: RunId::new(run).unwrap(),
        seq,
        ledger_root: None,
    };
    let parent = registration("parent", 1);
    let child = registration("child", 2);
    let probe = |registration, parent, pin| GrantProbe {
        registration,
        parent,
        pin,
    };
    let slice = std::fs::File::open(group.path()).unwrap().into();
    let mut grants = GrantCache {
        complete: true,
        pins: vec![
            probe(parent.clone(), None, Some(slice)),
            probe(child.clone(), Some(parent), None),
            probe(registration("grandchild", 3), Some(child), None),
        ],
        ..GrantCache::default()
    };
    let (rows, covered) = grants.sample();
    assert!(covered);
    assert_eq!(rows[0].memory_current, Some(123));
    assert_eq!(rows[1].memory_current, None);
    assert_eq!(rows[2].memory_current, None);
    grants.pins[1].parent = Some(registration("parent", 0));
    assert!(
        !grants.sample().1,
        "a different registration proves nothing"
    );
    grants.pins[1].parent = None;
    assert!(
        !grants.sample().1,
        "a sliceless top-level grant stays unknown"
    );
}

#[test]
#[ignore = "read-only cost measurement against the host's live proc and cgroup trees"]
fn read_only_pressure_probe_cost() {
    let before = thread_cpu_ns();
    for _ in 0..256 {
        std::hint::black_box(read_host(boot_ms()));
    }
    let host_us = (thread_cpu_ns() - before) as f64 / 256_000.0;

    let before = thread_cpu_ns();
    let mut complete = 0;
    for _ in 0..7 {
        let (top, known) = census::read(Instant::now() + Duration::from_millis(100));
        std::hint::black_box(top);
        complete += usize::from(known);
    }
    let census_ms = (thread_cpu_ns() - before) as f64 / 7_000_000.0;
    println!(
        "Host reads: {host_us:.1} µs CPU/tick; outside walk: {census_ms:.2} ms CPU ({complete}/7 complete)"
    );
}

fn thread_cpu_ns() -> u64 {
    let stamp = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
    stamp.tv_sec as u64 * 1_000_000_000 + stamp.tv_nsec as u64
}
