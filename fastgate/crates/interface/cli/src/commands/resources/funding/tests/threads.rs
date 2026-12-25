//! The memory that follows the threads of a run, beside its containers.
use super::Budget;
use super::files::{COMMAND, WATCHED, project};
use fastgate_base::RunId;
use fastgate_queue::{Probe, Queue, Store};
use fastgate_schedule::{Ask, Class, Limits, Machine, Request, Wait};

const GIB: u64 = 1 << 30;

/// Each thread brings its memory to the runner, however much the containers take. A runner whose
/// memory did not follow its threads would start more tests than it can hold.
#[test]
fn the_memory_of_the_threads_is_the_runners_and_the_containers_come_on_top() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let checks: [(&str, &[&str]); 1] = [("t", &["db"])];
    let loaded = project(root, "9GiB", &[("db", WATCHED)], (COMMAND, &checks));
    let budget = Budget::selected(&loaded, &["api.t".to_owned()], None).unwrap();
    let store = Store::at(&root.join("queue")).unwrap();
    let mut queue = Queue::new(store, Limits::test_defaults());
    queue.scopes = false;
    queue.cgroups.clear();
    queue.probe = Probe::Fixed(Machine::fixed(16, 256 * GIB, 256 * GIB));
    for (threads, runner) in [(1, 4), (3, 6), (4, 8), (8, 16)] {
        let mut request = Request {
            run: RunId::generate(),
            worktree: root.to_owned(),
            project: "p".into(),
            target: "t".into(),
            class: Class::Suite,
            ask: Ask::resources(threads, 1),
            cap: Default::default(),
            expected_ms: None,
            pace: None,
            builds: None,
            checkout_cap: Default::default(),
        };
        queue.size_first(&mut request).unwrap();
        budget.require(&loaded, &mut request, &queue, 0).unwrap();
        let lease = queue.admit(request, Wait::No, &mut |_| {}).unwrap();
        let got = (lease.threads(), lease.memory() / GIB);
        lease.release().unwrap();
        assert_eq!(got, (threads, 9 + runner));
    }
}
