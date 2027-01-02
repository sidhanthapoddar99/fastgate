use super::*;
use crate::doc::{Budget, Clock, Waiting};
use fastgate_base::starter::Starter;
use std::path::PathBuf;

pub(crate) fn view(running: Vec<Running>, waiting: Vec<Waiting>) -> QueueView {
    QueueView {
        clock: Clock {
            read_at_ms: 0,
            every_ms: 1_000,
        },
        containment: "systemd".into(),
        budget: Budget {
            threads: 8,
            memory: 16 << 30,
            reserve_threads: 2,
            reserve_memory: 4 << 30,
            floor: 1 << 30,
        },
        thread_use: None,
        memory_use: None,
        running,
        waiting,
        damaged: Vec::new(),
        memory_start_block: None,
    }
}

pub(crate) fn holder(target: &str, usual_ms: Option<u64>, claim: bool) -> Running {
    Running {
        run: format!("{target}-run"),
        project: "p".into(),
        worktree: PathBuf::from("/w"),
        target: target.into(),
        class: "suite".into(),
        priority: "normal".into(),
        started_by: Starter::Unknown,
        fastgate: None,
        filter: None,
        threads: 4,
        threads_max: Some(4),
        start: None,
        start_reason: None,
        memory: 2 << 30,
        memory_now: None,
        cpu_threads: None,
        thread_sharing: Default::default(),
        thread_use: None,
        memory_use: None,
        past: Vec::new(),
        running_ms: 10_000,
        usual_ms,
        pid: 1,
        holder_alive: true,
        charged: true,
        parent_project: None,
        claim,
        targets: None,
        steps: Vec::new(),
        note: None,
    }
}

fn waiter(run: &str, place: usize, estimate_ms: Option<u64>) -> Waiting {
    Waiting {
        memory_detail: None,
        run: run.into(),
        project: "p".into(),
        worktree: PathBuf::from("/w"),
        target: "t".into(),
        class: "suite".into(),
        priority: "normal".into(),
        started_by: Starter::Unknown,
        fastgate: None,
        threads_min: 4,
        threads_max: 8,
        memory: 6 << 30,
        service_bytes: 0,
        waited_ms: 0,
        place,
        kind: Some("threads".into()),
        why: "it needs 4 threads; 0 are free".into(),
        expected_ms: None,
        ahead: Vec::new(),
        holding: Vec::new(),
        estimate_ms,
    }
}

#[test]
fn a_waiting_run_gets_its_place_its_ask_and_what_holds_the_machine() {
    let v = view(
        vec![holder("a", Some(30_000), false), holder("out", None, true)],
        vec![
            waiter("first", 1, Some(20_000)),
            waiter("mine", 2, Some(35_000)),
        ],
    );
    let wait = of(&v, "mine").expect("it waits");
    assert_eq!((wait.place, wait.waiting), (2, 2));
    assert_eq!((wait.threads, wait.memory), (4, 6 << 30));
    assert_eq!(wait.start_ms, Some(35_000));
    assert_eq!(
        wait.holders.len(),
        1,
        "a claim is part of a run, not a holder"
    );
    assert_eq!(wait.holders[0].usual_ms, Some(30_000));
    assert!(
        of(&v, "absent").is_none(),
        "a run that does not wait has no place"
    );
}

#[test]
fn a_start_behind_a_lease_with_no_history_is_unknown_never_zero() {
    let v = view(
        vec![holder("new", None, false)],
        vec![waiter("mine", 1, None)],
    );
    assert_eq!(of(&v, "mine").expect("it waits").start_ms, None);
}

#[test]
fn a_run_that_starts_at_its_next_check_starts_now() {
    let mut row = waiter("mine", 0, None);
    row.kind = None;
    let v = view(Vec::new(), vec![row]);
    let wait = of(&v, "mine").expect("it waits");
    assert_eq!((wait.place, wait.waiting, wait.start_ms), (0, 0, Some(0)));
}

#[test]
fn a_wait_is_said_by_the_queues_own_word_for_it() {
    let said = [
        ("memory", Some("for memory")),
        ("share-memory", Some("for memory")),
        ("share-threads", Some("for threads")),
        ("runs-alone", Some("to run alone")),
        ("builds", Some("for another build")),
        ("behind-alone", Some("in line")),
        ("disk-floor", Some("for disk")),
        ("narrow", Some("for threads")),
        ("lane", Some("for a build folder")),
        ("stalled", None),
    ];
    for (kind, text) in said {
        assert_eq!(for_what(kind), text, "{kind}");
    }
}
