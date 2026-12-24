//! Which reports prove that a run did its whole work, which runs share a history, and what a run
//! says of it.

use super::{Judged, Raise, after_stop, asks_because, key};
use crate::commands::queue::project::Checkout;
use fastgate_base::RunId;
use fastgate_queue::history::{Measured, MeasuredRun};
use fastgate_queue::{Ended, Finished, Probe, Queue, Store};
use fastgate_schedule::{Ask, Limits, Machine, Request, Wait};
use fastgate_store::ProjectId;
use fastgate_workspace::config::{Find, LoadOptions, load};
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
        reused: Vec::new(),
        cached: false,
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

fn queue(dir: &std::path::Path) -> Queue {
    let store = Store::at(&dir.join("queue")).unwrap();
    let mut queue = Queue::new(store, Limits::test_defaults());
    queue.scopes = false;
    queue.cgroups.clear();
    queue.probe = Probe::Fixed(Machine::fixed(16, 64 * GIB, 64 * GIB));
    queue
}

/// The key of a run of `targets` in a project with these settings.
fn key_of(targets: &[&str], share: &str, one: &str) -> String {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("fastgate.toml");
    let text = format!(
        "{share}\n[boundary.b]\npaths = ['**']\n[target.one]\nboundary = 'b'\n{one}\n\
         [target.two]\nboundary = 'b'\nrunner = 'command'\ncommand = ['true']\n"
    );
    fastgate_workspace::config::migrate::write_test_project(&file, text).unwrap();
    let loaded = load(&LoadOptions::files_only(Find::File(file))).expect("a valid config");
    let names: Vec<String> = targets.iter().map(|name| (*name).into()).collect();
    let picked = crate::runview::named(&loaded, &names).unwrap();
    let project = ProjectId::explicit("fixture").unwrap();
    let (run, checkout) = (RunId::generate(), Checkout::new(&loaded.root));
    let work = crate::commands::run::gate::work(&loaded, &project, &picked, &run, &checkout);
    let request = super::super::request(&queue(dir.path()), &work, &mut Vec::new()).unwrap();
    key(&work, &request).unwrap()
}

/// A run stopped with all it may get is told to use fewer threads. That helps only when the next
/// run no longer asks for what the stopped one had.
#[test]
fn a_new_thread_limit_starts_a_history_of_its_own() {
    const RUST: &str = "runner = 'rust'\nlib = true";
    const PYTEST: &str = "runner = 'pytest'";
    const GO: &str = "runner = 'go'\npackages = ['./...']";
    const COMMAND: &str = "runner = 'command'\ncommand = ['true']";
    const PARTS: &str = "runner = 'parts'\nparts = ['leaf']\n[target.leaf]\nboundary = 'b'\n\
        selection = 'opt-in'\nrunner = 'command'\ncommand = ['true']";
    for runner in [RUST, PYTEST, GO, COMMAND, PARTS] {
        for targets in [&["one"][..], &["one", "two"]] {
            // Each says the opposite of what its runner does without the word.
            let commands = [COMMAND, PARTS].contains(&runner);
            let other = format!("{runner}\nparallel = {commands}");
            let share = "[share]\ncpu = '4'";
            let keys = [
                key_of(targets, "", runner),
                key_of(targets, "", &other),
                key_of(targets, share, runner),
                key_of(targets, "[share]\ncpu = '25%'", runner),
            ];
            let distinct: std::collections::BTreeSet<_> = keys.iter().collect();
            assert_eq!(distinct.len(), keys.len(), "{runner} {targets:?}");
            assert_eq!(key_of(targets, share, runner), keys[2], "the same limit");
            let memory = "[share]\nmemory = '8GiB'";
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
            queue.size_first(&mut request, u64::MAX).unwrap();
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
            history.record_stop(gib * GIB).unwrap();
        }
        assert_eq!(sized().0, says, "{stopped:?} {uses:?}");
    }
}

/// Stops a run that starts on 9.5 GiB of a machine with 16, after a stop at `kept` bytes. Returns
/// what it is told, and what the next run then waits for a while.
fn stopped_again(kept: Option<u64>) -> (String, u64) {
    let dir = tempfile::tempdir().unwrap();
    let mut queue = queue(dir.path());
    let floor = 3 * GIB / 2;
    queue.limits.memory_floor = fastgate_base::amount::Amount::Count(floor);
    queue.probe = Probe::Fixed(Machine::fixed(16, 16 * GIB, 19 * GIB / 2 + floor));
    let sized = || {
        let mut request = Request::fixture("next", 1, GIB);
        request.ask = Ask::resources(1, 1);
        queue.size_first(&mut request, u64::MAX).unwrap();
        let history = queue.size_from_history(&mut request, "work").unwrap();
        (request, history)
    };
    if let Some(cap) = kept {
        sized().1.record_stop(cap).unwrap();
    }
    let (mut asked, history) = sized();
    // Without a stop the run asks for what it is to start on.
    asked.ask.memory = asked.ask.memory.max(19 * GIB / 2);
    let lease = queue.admit(asked.clone(), Wait::No, &mut |_| {}).unwrap();
    assert_eq!(lease.runner_memory(), 19 * GIB / 2);
    let finished = Finished {
        ended: Ended::Retired("its limit".into()),
        wall_ms: 1,
        left: 0,
        measured: None,
        cap_at_peak: None,
        hard_memory_limit: true,
        memory_max_events: 1,
        kernel_memory_peak: None,
        write_cap: None,
        handoff_wait: None,
        temp: None,
        unmeasured: None,
        disk_low: None,
    };
    let limit = std::time::Duration::from_secs(3600);
    let told = after_stop(&queue, (&asked, limit), Some(&history), &finished, &lease);
    lease.release().unwrap();
    (told.unwrap(), sized().0.ask.grow.unwrap().known)
}

/// The next run goes by the largest stop, not by the last one.
#[test]
fn a_run_stopped_again_hears_what_the_next_one_really_does() {
    let quarters = |n: u64| n * GIB / 4;
    for (kept, waits) in [(None, 38), (Some(20), 38), (Some(41), 41)] {
        let (told, known) = stopped_again(kept.map(quarters));
        assert_eq!(known, quarters(waits), "{kept:?}");
        let says = format!(
            "waits up to 10m00s for {},",
            fastgate_base::format::bytes(known)
        );
        assert!(told.contains(&says), "{kept:?}: {told}");
    }
    // Nearly all of the 12.8 GiB a run may get here, so the next one does not wait for that.
    let (told, known) = stopped_again(Some(12 * GIB));
    assert_eq!(known, 0);
    let says = "an earlier run already had 12.0 GiB, about the most its limits allow";
    assert!(told.contains(says), "{told}");
    assert!(told.contains("fewer threads"), "{told}");
}

/// A split target's own row names a pass only when every part reused one.
/// A gate that had about all that its limits allow has nothing more to ask for.
#[test]
fn a_stopped_gate_asks_for_twice_what_it_had_or_not_at_all() {
    for (had, least) in [(2, Some(4)), (4, Some(8)), (9, None)] {
        let dir = tempfile::tempdir().unwrap();
        let mut queue = queue(dir.path());
        queue.probe = Probe::Fixed(Machine::fixed(16, 12 * GIB, 12 * GIB));
        let mut asked = Request::fixture("gate", 1, had * GIB);
        asked.ask = Ask::resources(1, had * GIB);
        let most = queue.most_memory(&asked).unwrap();
        assert!((9 * GIB..12 * GIB).contains(&most), "{most}");
        let lease = queue.admit(asked.clone(), Wait::No, &mut |_| {}).unwrap();
        let raise = Raise::after(&queue, &asked, &lease);
        assert_eq!(raise.map(|raise| raise.least), least.map(|gib| gib * GIB));
        lease.release().unwrap();
        let Some(raise) = raise else { continue };
        assert_eq!(raise.had, had * GIB);
        // It never starts on less, also where the queue may give an ask it sized itself less.
        asked.ask.grow = Some(fastgate_schedule::model::Growth {
            most,
            ..Default::default()
        });
        raise.apply(&queue, &mut asked).unwrap();
        let known = asked.ask.grow.as_ref().unwrap().known;
        assert_eq!((asked.ask.memory, known), (raise.least, raise.least));
        // An ask that is higher already stays.
        asked.ask.memory = most;
        raise.apply(&queue, &mut asked).unwrap();
        assert_eq!(asked.ask.memory, most);
    }
}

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
