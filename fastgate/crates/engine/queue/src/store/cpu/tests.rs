use super::*;

fn at(ms: u64, busy: u64, total: u64) -> Reading {
    Reading {
        boot_ms: ms,
        ticks: CpuTicks {
            busy,
            total,
            cpus: 32,
        },
        before: BTreeMap::new(),
        after: BTreeMap::new(),
    }
}

#[test]
fn the_newest_reading_a_window_old_is_the_reference() {
    let ring = [at(1_000, 0, 0), at(9_000, 0, 0), at(9_800, 0, 0)];
    assert_eq!(pick(&ring, 10_000).map(|r| r.boot_ms), Some(9_000));
    assert_eq!(pick(&ring[2..], 10_000).map(|r| r.boot_ms), Some(9_800));
    assert!(pick(&ring[2..], 9_900).is_none(), "100 ms is too short");
    assert!(pick(&ring[..1], 20_000).is_none(), "19 s is too old");
}

#[test]
fn only_a_count_within_the_reserve_replaces_the_fresh_window() {
    let counted = |spare, counts: &[u32]| {
        let mut left = counts.iter().copied();
        few_running(spare, || left.next())
    };
    assert_eq!(counted(2, &[1, 3, 3, 2, 3]), Some(2), "this thread is one");
    assert_eq!(counted(0, &[1, 4, 1, 1, 2]), Some(0), "two short bursts");
    assert_eq!(counted(0, &[2, 1, 2, 1, 2]), None, "a thread that stays");
    assert_eq!(counted(2, &[4, 1, 5, 4, 1]), None, "more than the reserve");
    assert_eq!(counted(8, &[1, 1]), None, "a count that cannot be read");
}

#[test]
fn busy_threads_are_the_busy_share_of_every_cpu() {
    let (busy, window) = rates(&at(0, 1_000, 10_000), &at(1_000, 1_800, 13_200), &mut []);
    assert_eq!(window, Some(1_000));
    assert!((busy - 8.0).abs() < 1e-9, "{busy}");
}

#[test]
fn only_a_complete_counter_window_proves_zero_busy_threads() {
    let first = at(0, 10, 100);
    assert_eq!(rates(&first, &at(500, 10, 200), &mut []), (0.0, Some(500)));
    for last in [at(500, 10, 100), at(500, 9, 200), at(500, 150, 200)] {
        assert_eq!(rates(&first, &last, &mut []), (32.0, None));
    }
}

#[test]
fn lease_credit_covers_only_the_inner_interval() {
    let mut from = at(10_000, 1, 2);
    let mut to = at(10_200, 4, 10);
    from.before.insert("run".into(), 300_000);
    from.after.insert("run".into(), 600_000);
    to.before.insert("run".into(), 650_000);
    to.after.insert("run".into(), 730_000);
    assert_eq!(lease_rate(&from, &to, "run"), Some(0.25));
    to.before.insert("run".into(), 599_999);
    assert_eq!(lease_rate(&from, &to, "run"), None);
}

/// A lease granted inside the window counts from zero. One that is older and has no first reading
/// may have used any of its CPU before the window, so it gets no rate.
#[test]
fn a_lease_granted_inside_the_window_is_credited_with_all_it_used() {
    use fastgate_schedule::model::{Lease, Ticket};

    let (from, mut to) = (at(10_000, 0, 0), at(11_000, 4_000, 8_000));
    let ticket = Ticket::fixture("new", 4, 1);
    let mut lease = Live {
        lease: Lease::fixture(ticket, 4),
        memory_now: None,
        cpu_threads: None,
        remaining_threads: None,
        age_ms: 600,
        slice: None,
    };
    to.before.insert(registration_key(&lease), 1_500_000);
    rates(&from, &to, std::slice::from_mut(&mut lease));
    assert_eq!(lease.cpu_threads, Some(1.5));
    lease.age_ms = 1_000;
    rates(&from, &to, std::slice::from_mut(&mut lease));
    assert_eq!(lease.cpu_threads, None);
}

#[test]
fn wall_clock_cache_entries_cannot_be_used_as_boot_time_readings() {
    let legacy = r#"{"format":1,"readings":[{"at_ms":1234,"ticks":{"busy":4,"total":8,"cpus":2},"runs":{}}]}"#;
    assert!(serde_json::from_str::<Ring>(legacy).is_err());
    assert!(pick(&[at(2_000, 0, 0)], 1_000).is_none());
}

#[test]
fn the_ring_keeps_ten_seconds_of_readings_a_quarter_second_apart() {
    let mut ring = Ring::default();
    for ms in [0, 100, 300, 11_000] {
        keep(&mut ring, at(ms, 0, 0));
    }
    let kept: Vec<u64> = ring.readings.iter().map(|r| r.boot_ms).collect();
    assert_eq!(kept, vec![11_000]);
}

thread_local! {
    /// How many times this thread wrote `cpu.json`.
    pub(super) static WRITES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn writes() -> usize {
    WRITES.with(std::cell::Cell::get)
}

fn sample(ms: u64) -> Reading {
    let mut r = at(ms, ms * 3, ms * 8);
    r.before.insert("run+1".into(), ms * 10);
    r.after.insert("run+1".into(), ms * 10 + 7);
    r
}

#[test]
fn a_ring_is_written_only_when_a_reading_is_added_or_dropped() {
    let temp = tempfile::tempdir().expect("temp");
    let store = Store::at(&temp.path().join("queue")).expect("store");
    let path = store.root.join(FILE);
    let before = writes();
    let mut ring = Ring {
        format: fastgate_schedule::model::FORMAT,
        readings: vec![sample(1_000), sample(1_300)],
        boot_id: "boot".into(),
    };
    store.write_ring(&ring, None).expect("first write");
    assert_eq!(writes() - before, 1);
    let first = std::fs::read(&path).expect("written");

    let stored = store.read_stored();
    ring = parse_ring(stored.as_deref(), "boot");
    assert_eq!(ring.readings.len(), 2, "read back");
    keep(&mut ring, sample(1_400));
    store
        .write_ring(&ring, stored.as_deref())
        .expect("unchanged");
    assert_eq!(
        writes() - before,
        1,
        "a look within the spacing adds nothing"
    );
    assert_eq!(std::fs::read(&path).expect("kept"), first);

    keep(&mut ring, sample(1_600));
    store.write_ring(&ring, stored.as_deref()).expect("added");
    assert_eq!(writes() - before, 2, "a new reading is written");
    let stored = store.read_stored();
    let kept = parse_ring(stored.as_deref(), "boot");
    assert_eq!(kept.readings.len(), 3);

    let mut ring = parse_ring(stored.as_deref(), "boot");
    keep(&mut ring, sample(11_500));
    store.write_ring(&ring, stored.as_deref()).expect("dropped");
    assert_eq!(writes() - before, 3, "dropping old readings is written");
    let stored = store.read_stored();
    assert_eq!(parse_ring(stored.as_deref(), "boot").readings.len(), 2);

    let mut other = parse_ring(stored.as_deref(), "next-boot");
    assert!(
        other.readings.is_empty(),
        "another boot's readings are not used"
    );
    other.boot_id = "next-boot".into();
    store
        .write_ring(&other, stored.as_deref())
        .expect("new boot");
    assert_eq!(writes() - before, 4, "a ring from another boot is replaced");

    std::fs::write(&path, b"not json").expect("garbage");
    let stored = store.read_stored();
    let ring = parse_ring(stored.as_deref(), "next-boot");
    store
        .write_ring(&ring, stored.as_deref())
        .expect("replaced");
    assert_eq!(writes() - before, 5, "an unreadable ring is replaced");
}

// Reads the machine's CPU counters, which only a host with them keeps.
#[cfg(all(test, target_os = "linux"))]
mod machine_counters {
    use super::*;

    /// Ends `lease`, sets it aside, and says whether the readings taken while it ran are still there.
    fn readings_outlive(lease: &fastgate_schedule::model::Lease) -> bool {
        let temp = tempfile::tempdir().expect("temp");
        let store = Store::at(&temp.path().join("queue")).expect("store");
        let admission = store.admission().expect("admission");
        let held = store.write_lease(&admission, lease).expect("lease");
        let ring = Ring {
            readings: vec![sample(1_000)],
            ..Ring::default()
        };
        store.write_ring(&ring, None).expect("reading");
        held.release().expect("ended");
        let scan = store.scan().expect("scan");
        assert_eq!(scan.dead, [store.lease_path(lease.run())], "it has ended");
        store.reclaim(&admission, &scan.dead).expect("set aside");
        store.root.join(FILE).exists()
    }

    #[test]
    fn a_lease_that_ended_takes_the_readings_from_its_time_with_it() {
        let mut lease = super::super::super::entries::tests::lease("ended", 1, 256 << 20);
        assert!(
            !readings_outlive(&lease),
            "its CPU would count as outside work"
        );
        lease.ticket.seq = 2;
        lease.ticket.parent = Some(fastgate_schedule::model::Registration {
            run: fastgate_base::RunId::new("parent").expect("run"),
            seq: 1,
            ledger_root: None,
        });
        assert!(readings_outlive(&lease), "its parent still counts it");
    }

    #[test]
    fn a_live_lease_can_share_cpu_on_the_first_look_after_reclamation() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::at(&temp.path().join("queue")).unwrap();
        let admission = store.admission().unwrap();
        let mut live = Live {
            lease: super::super::super::entries::tests::lease("idle", 8, 256 << 20),
            memory_now: None,
            cpu_threads: None,
            remaining_threads: None,
            age_ms: 0,
            slice: None,
        };
        // Both observations fit the shortcut's outside-load test. Only a
        // brand-new lease can still be charged in full without a sample.
        for (age, measured) in [(0, false), (5_000, true)] {
            store.forget_cpu().unwrap();
            live.age_ms = age;
            let (_, window) = store
                .sample_cpu(&admission, std::slice::from_mut(&mut live), Some(u32::MAX))
                .unwrap();
            assert_eq!(window.is_some(), measured, "lease age {age} ms");
        }
    }

    #[test]
    fn a_reserve_that_covers_the_running_threads_waits_for_no_window() {
        let temp = tempfile::tempdir().expect("temp");
        let store = Store::at(&temp.path().join("queue")).expect("store");
        let admission = store.admission().expect("admission");
        let timed = |spare| {
            store.forget_cpu().expect("no readings");
            let started = std::time::Instant::now();
            store
                .sample_cpu(&admission, &mut [], spare)
                .expect("a look");
            started.elapsed()
        };
        let window = Duration::from_millis(FRESH_MS);
        // No host runs this many threads at once, so the count always fits.
        assert!(timed(Some(u32::MAX)) < window);
        let boot = crate::store::boot_id().expect("boot");
        let kept = parse_ring(store.read_stored().as_deref(), boot);
        assert_eq!(
            kept.readings.len(),
            1,
            "the next look can measure from here"
        );
        assert!(timed(None) >= window, "a shown number is measured");
    }

    #[test]
    fn looks_closer_together_than_the_spacing_do_not_rewrite_the_file() {
        let temp = tempfile::tempdir().expect("temp");
        let store = Store::at(&temp.path().join("queue")).expect("store");
        let admission = store.admission().expect("admission");
        store
            .sample_cpu(&admission, &mut [], None)
            .expect("first look");
        let boot = crate::store::boot_id().expect("boot");
        let kept = parse_ring(store.read_stored().as_deref(), boot);
        assert!(!kept.readings.is_empty(), "the next look can use them");
        let before = writes();
        let started = std::time::Instant::now();
        let looks = 20;
        for _ in 0..looks {
            store.sample_cpu(&admission, &mut [], None).expect("look");
        }
        let elapsed = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let written = u64::try_from(writes() - before).expect("small");
        assert!(
            written <= 1 + elapsed / EVERY_MS,
            "{written} writes in {looks} looks over {elapsed} ms"
        );
    }
}
