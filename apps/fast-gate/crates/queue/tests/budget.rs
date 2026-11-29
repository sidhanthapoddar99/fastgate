//! The budget under a live lease that keeps more free than this admitter would: the edit lane keeps
//! its share of what is left, so a small suite still starts.

use fast_gate_queue::machine::Machine;
use fast_gate_queue::model::Amount;
use fast_gate_queue::{
    Ask, Cap, Class, Limits, Priority, Probe, Queue, Request, RunId, Store, Wait,
};
use std::path::Path;
use std::time::Duration;

const GIB: u64 = 1 << 30;

fn queue(dir: &Path, reserve: u64) -> Queue {
    let limits = Limits {
        reserve_cpu: Amount::Count(0),
        reserve_memory: Amount::Count(reserve),
        memory_floor: Amount::Count(GIB / 4),
        edit_lane: 15,
        starve_after: Duration::from_secs(600),
    };
    let mut q = Queue::new(Store::at(&dir.join("queue")).expect("store"), limits);
    q.probe = Probe::Fixed(Machine::fixed(32, 64 * GIB, 64 * GIB));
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
            slots: Default::default(),
            locks: Default::default(),
        },
        cap: Cap::default(),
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
