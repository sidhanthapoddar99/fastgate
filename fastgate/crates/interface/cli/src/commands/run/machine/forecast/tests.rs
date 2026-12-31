//! Which reports prove that a run did its whole work, which runs share a history, and what a run
//! says of it.

use super::{Judged, asks_because, key};
use crate::commands::queue::project::Checkout;
use fastgate_base::RunId;
use fastgate_queue::history::{Measured, MeasuredRun};
use fastgate_queue::{Ended, Finished, Probe, Queue, Store};
use fastgate_schedule::{Ask, Cap, Limits, Machine, Request};
use fastgate_store::ProjectId;
use fastgate_workspace::config::{Find, LoadOptions, load, test_project};
use serde_json::{Value, json};

fn target(status: &str, failed: u64, not_run: u64) -> Value {
    json!({"status": status, "cases": {"failed": failed, "not_run": not_run}})
}

fn judged(targets: &[Value], stopped: Value, exit: u8) -> Option<Judged> {
    Judged::read(&json!({"targets": targets, "stopped": stopped}), exit)
}

#[test]
fn a_red_run_counts_only_with_a_result_for_every_case() {
    let red = target("failed", 1, 0);
    let whole = Some(Judged {
        exit: 1,
        disk_jobs: None,
        reused: Vec::new(),
        cached: false,
        service_targets: Default::default(),
    });
    let passed = target("passed", 0, 0);
    assert_eq!(judged(&[passed, red.clone()], Value::Null, 1), whole);
    let built = target("failed", 0, 0);
    assert_eq!(judged(&[built], Value::Null, 1), None, "a failed build");
    let cut = target("failed", 1, 3);
    assert_eq!(judged(&[cut], Value::Null, 1), None, "cases left");
    let none_left = json!({"not_run": [], "untouched_targets": []});
    assert_eq!(judged(std::slice::from_ref(&red), none_left, 1), whole);
    for left in [
        json!({"not_run": ["b"], "untouched_targets": []}),
        json!({"not_run": [], "untouched_targets": ["b"]}),
        json!({"not_run": [], "untouched_targets": [], "untouched_parts": ["b"]}),
    ] {
        assert_eq!(judged(std::slice::from_ref(&red), left, 1), None);
    }
}

#[test]
fn a_run_that_could_not_run_or_was_cancelled_teaches_nothing() {
    let passed = target("passed", 0, 0);
    for exit in [2, 3, 130] {
        assert_eq!(
            judged(std::slice::from_ref(&passed), Value::Null, exit),
            None
        );
    }
}

/// The history is kept for the targets the run asked the queue for. One that a stored pass answered
/// before that says nothing about them.
#[test]
fn a_run_is_fresh_when_it_did_all_the_work_it_asked_the_queue_for() {
    let origin = json!({"origin": "run-1"});
    let named = |name: &str| {
        let mut target = target("passed", 0, 0);
        target["name"] = name.into();
        target
    };
    let (ran, mut reused, mut split) = (named("ran"), named("reused"), named("split"));
    reused["reused"] = origin.clone();
    split["parts"] = json!([{"reused": null}, {"reused": origin}]);
    let judged = judged(&[ran, reused, split], Value::Null, 0).expect("a whole run");
    for (picked, fresh) in [
        (vec!["ran"], true),
        (vec!["reused"], false),
        (vec!["ran", "reused"], false),
        (vec!["ran", "split"], false),
    ] {
        let names: Vec<String> = picked.iter().map(|name| (*name).into()).collect();
        assert_eq!(judged.fresh(&names), fresh, "{picked:?}");
    }
}

const GIB: u64 = 1 << 30;

pub(super) fn queue(dir: &std::path::Path) -> Queue {
    let store = Store::at(&dir.join("queue")).unwrap();
    let mut queue = Queue::new(store, Limits::test_defaults());
    queue.scopes = false;
    queue.cgroups.clear();
    queue.probe = Probe::Fixed(Machine::fixed(16, 64 * GIB, 64 * GIB));
    queue
}

/// The key of a run of `targets` under `cap`, the limits its gate was given. The boundary `one` has
/// the check that `one` says, and `two` a command.
fn key_of(targets: &[&str], cap: Cap, one: &str) -> String {
    const TWO: &str =
        "paths: ['two/**']\ncustom:\n  unit: { type: test, run: ['true'], reads: [] }\n";
    let dir = tempfile::tempdir().unwrap();
    let manifest = "[package]\nname = 'a'\nversion = '0.1.0'\nedition = '2024'\n";
    for (file, text) in [
        ("Cargo.toml", manifest),
        ("src/lib.rs", ""),
        ("go.mod", "module a\n"),
        ("first/test_a.py", ""),
        ("second/test_a.py", ""),
    ] {
        let path = dir.path().join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    test_project::write(
        dir.path(),
        &[("boundaries/one.yaml", one), ("boundaries/two.yaml", TWO)],
    );
    let find = Find::Upward(dir.path().to_owned());
    let loaded = load(&LoadOptions::files_only(find)).expect("a valid config");
    let names: Vec<String> = targets.iter().map(|name| (*name).into()).collect();
    let picked = crate::runview::named(&loaded, &names).unwrap();
    let project = ProjectId::explicit("fixture").unwrap();
    let (run, checkout) = (RunId::generate(), Checkout::new(&loaded.root));
    let work = crate::commands::run::gate::work(&loaded, &project, &picked, &run, &checkout);
    let mut request = super::super::request(&queue(dir.path()), &work).unwrap();
    request.checkout_cap = cap;
    key(&work, &request).unwrap()
}

/// What a run on another limit of threads needed says nothing of what this one does.
#[test]
fn a_new_thread_limit_starts_a_history_of_its_own() {
    const RUST: &str = "language: rust\npaths: ['**']\ntest:\n  unit:\n    programs: [lib]\n";
    const PYTEST: &str = "language: python\npaths: ['**']\ntest:\n  unit:\n    limit: 5m\n";
    const GO: &str = "language: go\npaths: ['**']\ntest:\n  unit:\n    packages: ['./...']\n";
    const COMMAND: &str = "paths: ['**']\ncustom:\n  unit:\n    type: test\n    \
                           run: ['true']\n    reads: []\n";
    // One part for each project.
    const PARTS: &str = "language: python\npaths: ['first/**', 'second/**']\n\
                         root: [first, second]\ntest:\n  unit:\n    limit: 5m\n";
    for runner in [RUST, PYTEST, GO, COMMAND, PARTS] {
        for targets in [&["one.unit"][..], &["one.unit", "two.unit"]] {
            // Each says the opposite of what its runner does without the word.
            let other = format!("{runner}    parallel: {}\n", runner == COMMAND);
            let threads = |threads| Cap {
                threads: Some(threads),
                ..Cap::default()
            };
            let keys = [
                key_of(targets, Cap::default(), runner),
                key_of(targets, Cap::default(), &other),
                key_of(targets, threads(4), runner),
                key_of(targets, threads(8), runner),
            ];
            let distinct: std::collections::BTreeSet<_> = keys.iter().collect();
            assert_eq!(distinct.len(), keys.len(), "{runner} {targets:?}");
            assert_eq!(
                key_of(targets, threads(4), runner),
                keys[2],
                "the same limit"
            );
            let memory = Cap {
                memory: Some(8 * GIB),
                ..Cap::default()
            };
            assert_eq!(key_of(targets, memory, runner), keys[0], "not of threads");
        }
    }
}

/// A run that ended well and used `peak` bytes.
fn used(peak: u64) -> MeasuredRun {
    let finished = Finished {
        ended: Ended::Exited(Default::default()),
        wall_ms: 1,
        left: 0,
        measured: Some(Measured {
            at_ms: 1,
            wall_ms: 1,
            cpu_usec: None,
            peak,
        }),
        cap_at_peak: None,
        hard_memory_limit: false,
        memory_max_events: 0,
        kernel_memory_peak: None,
        write_cap: None,
        handoff_wait: None,
        temp: None,
        unmeasured: None,
        disk_low: None,
    };
    MeasuredRun::judged(&finished, 0).unwrap()
}

/// A first run asks for 4 GiB, and starts from 3.
#[test]
fn a_run_says_which_earlier_run_set_the_memory_it_waits_for() {
    let stop = |gib: u64| format!("an earlier run was stopped at its limit of {gib}.0 GiB");
    let peak = |gib: u64| format!("an earlier run used {gib}.0 GiB");
    for (stopped, uses, says) in [
        (None, None, None),
        (Some(8), None, Some(stop(8))),
        (None, Some(8), Some(peak(8))),
        // The run asks for 10 GiB, a quarter more than was used, and that sets what it starts with.
        (Some(6), Some(8), Some(peak(8))),
        // It asks for 8.75 GiB because of the use, and starts with no less than the stop.
        (
            Some(8),
            Some(7),
            Some(format!("{}, and {}", stop(8), peak(7))),
        ),
        (Some(12), Some(8), Some(stop(12))),
        // Both are less than a first run waits for.
        (Some(2), None, None),
        (None, Some(3), None),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let queue = queue(dir.path());
        let sized = || {
            let mut request = Request::fixture("next", 1, GIB);
            request.ask = Ask::resources(1, 1);
            queue.size_first(&mut request).unwrap();
            let first = request.ask.memory;
            let history = queue.size_from_history(&mut request, "work").unwrap();
            (asks_because(&history, first, &request), history)
        };
        let (_, history) = sized();
        // The use comes first, because a complete run that fits a stop ends it.
        if let Some(gib) = uses {
            history.record_whole(used(gib * GIB), None).unwrap();
        }
        if let Some(gib) = stopped {
            history.stopped(gib * GIB, false, None).unwrap();
        }
        assert_eq!(sized().0, says, "{stopped:?} {uses:?}");
    }
}

/// A split target's own row names a pass only when every part reused one.
#[test]
fn a_target_with_one_reused_part_did_not_do_all_of_its_work() {
    let mut split = target("passed", 0, 0);
    assert!(super::used_all(&split));
    split["parts"] = json!([{"reused": {"origin": "run-1"}}, {"reused": null}]);
    assert!(!super::used_all(&split));
}

/// Go's cached cases leave the run fresh, as before, but its memory is not that of all its work.
#[test]
fn cases_from_gos_cache_say_nothing_about_a_threads_memory() {
    let mut go = target("passed", 0, 0);
    assert!(super::used_all(&go));
    go["cached_by_go"] = json!({"cases": 3});
    assert!(!super::used_all(&go));
    let read = judged(&[go], Value::Null, 0).expect("a whole run");
    assert!(read.fresh(&["go".into()]) && read.cached);
}

#[test]
fn cached_program_cases_do_not_prove_full_service_use() {
    let mut row = target("passed", 0, 0);
    row["reused_program_cases"] = json!(2);
    assert!(!super::used_all(&row));
}
