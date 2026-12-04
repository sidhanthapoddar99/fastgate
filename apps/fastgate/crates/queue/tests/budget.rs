//! The budget under a live lease that keeps more free than this admitter would: the edit lane keeps
//! its share of what is left, so a small suite still starts.

use fastgate_queue::machine::Machine;
use fastgate_queue::model::Amount;
use fastgate_queue::{
    Ask, Cap, Class, Limits, Priority, Probe, Queue, Request, RunId, Store, Wait,
};
use std::path::Path;
use std::time::Duration;

const GIB: u64 = 1 << 30;

fn queue(dir: &Path, reserve: u64) -> Queue {
    let limits = Limits {
        reserve_cpu: Amount::Count(0),
        reserve_memory: Some(Amount::Count(reserve)),
        memory_floor: Amount::Count(GIB / 4),
        disk_floor: Amount::Count(0),
        sweep_all_incremental: false,
        edit_lane: 15,
        starve_after: Duration::from_secs(600),
    };
    let mut q = Queue::new(Store::at(&dir.join("queue")).expect("store"), limits);
    q.probe = Probe::Fixed(Machine::fixed(32, 64 * GIB, 64 * GIB));
    q.cgroups.clear();
    q
}

fn request(run: &str, class: Class, memory: u64) -> Request {
    Request {
        run: RunId::new(run).expect("id"),
        project: run.into(),
        worktree: "/w".into(),
        target: "t".into(),
        class,
        priority: Priority::Normal,
        ask: Ask {
            threads_min: 1,
            threads_max: 1,
            memory,
            temp: None,
            slots: Default::default(),
            locks: Default::default(),
            alone: false,
        },
        cap: Cap::default(),
        expected_ms: None,
        checkout_cap: Cap::default(),
    }
}

#[test]
fn a_small_suite_starts_under_a_live_lease_with_a_stricter_reserve() {
    let dir = tempfile::tempdir().expect("temp");
    let strict = queue(dir.path(), 60 * GIB);
    let _held = strict
        .admit(
            request("strict", Class::Edit, 8 << 20),
            Wait::No,
            &mut |_| {},
        )
        .expect("the strict admitter's own run");
    let lax = queue(dir.path(), 0);
    lax.admit(request("suite", Class::Suite, GIB), Wait::No, &mut |_| {})
        .expect("suites keep most of the 4 GiB left");
}

fn lowered(q: &Queue, run: &str) -> Request {
    let mut req = request(run, Class::Suite, 63 * GIB);
    q.fit_default_memory(&mut req)
        .expect("reads")
        .expect("lowered to the most it may be granted");
    req
}

#[test]
fn a_lowered_estimate_waits_for_an_edit_in_the_lane_to_end() {
    let dir = tempfile::tempdir().expect("temp");
    let q = queue(dir.path(), 0);
    let edit = q
        .admit(request("e", Class::Edit, GIB), Wait::No, &mut |_| {})
        .expect("the edit run");
    let d = q
        .admit(lowered(&q, "big"), Wait::No, &mut |_| {})
        .expect_err("its estimate holds only with the machine to itself");
    assert_eq!(
        d.code.id,
        fastgate_diag::codes::queue::WOULD_WAIT.id,
        "{}",
        d.cause
    );
    edit.release().expect("release the edit lease");
    let _big = q
        .admit(lowered(&q, "big"), Wait::No, &mut |_| {})
        .expect("alone now");
    let d = q
        .admit(request("e2", Class::Edit, GIB), Wait::No, &mut |_| {})
        .expect_err("nothing starts beside it");
    assert!(d.cause.contains("runs alone"), "{}", d.cause);
}

#[test]
fn a_live_lease_that_needs_what_this_version_does_not_know_holds_every_waiter() {
    let dir = tempfile::tempdir().expect("temp");
    let q = queue(dir.path(), 0);
    let _later = q
        .admit(request("later", Class::Suite, GIB), Wait::No, &mut |_| {})
        .expect("a run a later version will have written");
    let path = q.store.root().join("leases/later.json");
    let mut doc: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("JSON");
    doc["needs"] = serde_json::json!(["from-the-future"]);
    // In place: the run's lock stays on the file.
    std::fs::write(&path, serde_json::to_vec(&doc).expect("JSON")).expect("rewrite");
    let d = q
        .admit(request("now", Class::Suite, GIB), Wait::No, &mut |_| {})
        .expect_err("this version cannot keep a rule it does not know");
    assert_eq!(
        d.code.id,
        fastgate_diag::codes::queue::UNREADABLE_ENTRY.id,
        "{}",
        d.cause
    );
    let snap = q.snapshot().expect("the queue");
    assert!(
        snap.damaged
            .iter()
            .any(|x| x.why.contains("from-the-future")),
        "{:?}",
        snap.damaged
    );
}

#[test]
fn a_live_waiter_that_needs_an_unknown_rule_blocks_admission() {
    let dir = tempfile::tempdir().expect("temp");
    let q = queue(dir.path(), 0);
    let source = q
        .admit(request("source", Class::Suite, GIB), Wait::No, &mut |_| {})
        .expect("source ticket");
    let mut future = source.record().ticket.clone();
    future.run = RunId::new("future").expect("id");
    future.needs = vec!["a-future-ordering-rule".into()];
    let a = q.store.admission().expect("lock");
    let _ticket = q.store.write_ticket(&a, &future).expect("waiter");
    a.release().expect("release admission");
    source.release().expect("release the source lease");
    let d = q
        .admit(
            request("today", Class::Suite, GIB),
            Wait::yes(),
            &mut |_| panic!("unsupported ticket must return an error"),
        )
        .expect_err("planner cannot ignore the future ticket");
    assert_eq!(d.code.id, fastgate_diag::codes::queue::UNREADABLE_ENTRY.id);
    assert!(d.cause.contains("a-future-ordering-rule"));
}

#[test]
fn a_run_alone_lease_names_the_need_its_readers_must_know() {
    let dir = tempfile::tempdir().expect("temp");
    let q = queue(dir.path(), 0);
    let _big = q
        .admit(lowered(&q, "big"), Wait::No, &mut |_| {})
        .expect("alone");
    let doc: serde_json::Value = serde_json::from_slice(
        &std::fs::read(q.store.root().join("leases/big.json")).expect("read"),
    )
    .expect("JSON");
    let mut needs: Vec<String> =
        serde_json::from_value(doc["needs"].clone()).expect("lease requirements");
    needs.sort_unstable();
    assert_eq!(needs, ["alone", "explicit-lease-share"]);
}
