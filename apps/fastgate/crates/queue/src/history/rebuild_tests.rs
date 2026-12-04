use super::*;

const GIB: u64 = 1 << 30;
const REBUILD_PEAK: u64 = 4 * GIB;
const WARM_PEAK: u64 = 256 << 20;

fn measured(peak: u64, wall_ms: u64) -> Measured {
    Measured {
        at_ms: 0,
        peak,
        cpu_usec: None,
        wall_ms,
    }
}

#[test]
fn warm_samples_do_not_erase_the_rebuild_budget() {
    let dir = tempfile::tempdir().expect("fixture");
    let store = Store::at(dir.path()).expect("private queue");
    let path = store.peaks_file("project", "compile", Class::Suite);
    std::fs::create_dir_all(path.parent().expect("history directory")).unwrap();
    let record = serde_json::json!({
        "format": FORMAT,
        "rebuild_peak": REBUILD_PEAK,
        "runs": [measured(REBUILD_PEAK, 1000)],
    });
    std::fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();

    for _ in 0..=KEEP {
        store
            .record_run("project", "compile", Class::Suite, measured(WARM_PEAK, 10))
            .unwrap();
    }
    let estimate = store
        .estimate("project", "compile", Class::Suite)
        .unwrap()
        .unwrap();
    assert_eq!(estimate.memory, 5 * GIB);
    assert_eq!(estimate.wall_ms, 10);
    assert_eq!(estimate.runs, KEEP);
}

fn history(store: &Store) -> WorkloadHistory {
    store
        .workload_history("project", "compile", Class::Suite)
        .unwrap()
}

fn sample(peak: u64) -> MeasuredRun {
    MeasuredRun(Sample {
        measured: measured(peak, 100),
        temp_peaks: None,
        rest: Map::new(),
    })
}

#[test]
fn an_existing_history_needs_a_ceiling_pass_to_establish_its_rebuild_budget() {
    let dir = tempfile::tempdir().expect("fixture");
    let store = Store::at(dir.path()).expect("private queue");
    let legacy = history(&store);
    legacy.record_pass(sample(REBUILD_PEAK), None).unwrap();
    let unproven = history(&store);
    assert!(unproven.estimate().is_some());
    assert!(unproven.rebuild_estimate().is_none());

    unproven.record_rebuild_pass(sample(WARM_PEAK)).unwrap();
    let seeded = history(&store);
    assert_eq!(seeded.peaks.rebuild_peak.unwrap().get(), REBUILD_PEAK);
    assert!(seeded.rebuild_estimate().unwrap().memory >= 5 * GIB);
}

#[test]
fn invalidation_keeps_the_rebuild_budget_and_fences_late_acquisitions() {
    let dir = tempfile::tempdir().expect("fixture");
    let store = Store::at(dir.path()).expect("private queue");
    history(&store)
        .record_rebuild_pass(sample(WARM_PEAK))
        .unwrap();
    // Even a grant below the ceiling can complete a rebuild.
    history(&store)
        .record_pass(sample(REBUILD_PEAK), None)
        .unwrap();

    let late = history(&store);
    history(&store).invalidate().unwrap();
    late.record_rebuild_pass(sample(8 * GIB)).unwrap();
    let invalidated = history(&store);
    assert_eq!(invalidated.peaks.rebuild_peak.unwrap().get(), REBUILD_PEAK);
    assert!(invalidated.rebuild_estimate().is_none());

    invalidated.record_rebuild_pass(sample(WARM_PEAK)).unwrap();
    assert_eq!(history(&store).rebuild_estimate().unwrap().memory, 5 * GIB);
}

#[test]
fn a_censored_grant_funds_above_the_cap_after_a_warm_replay() {
    let dir = tempfile::tempdir().expect("fixture");
    let store = Store::at(dir.path()).expect("private queue");
    let capped = 896 << 20;
    let warm = 733 << 20;
    history(&store).record_rebuild_pass(sample(warm)).unwrap();
    let old = history(&store);
    old.record_censored_cap(capped).unwrap();
    old.record_pass(sample(3 * GIB), None).unwrap();
    assert!(history(&store).rebuild_estimate().is_none());
    assert_eq!(history(&store).censored_memory_floor(), Some(1120 << 20));
    history(&store).record_rebuild_pass(sample(warm)).unwrap();
    for _ in 0..=KEEP {
        history(&store).record_pass(sample(warm), None).unwrap();
    }
    old.record_censored_cap(512 << 20).unwrap();

    let history = history(&store);
    assert_eq!(history.peaks.censored_cap.unwrap().get(), capped);
    assert_eq!(history.peaks.rebuild_peak.unwrap().get(), warm);
    assert!(history.rebuild_estimate().unwrap().memory >= 1120 << 20);
}
