use super::*;
use crate::machine::Machine;
use crate::{Ask, Cap, Class, Limits, Priority, Probe, Queue, Request, RunId, Wait};
use std::path::{Path, PathBuf};

const GIB: u64 = 1 << 30;

fn queue(dir: &Path) -> (Queue, Watch) {
    let store = Store::at(&dir.join("queue")).expect("store");
    let limits = Limits::from_config(&Default::default()).expect("limits");
    let mut queue = Queue::new(store, limits);
    queue.scopes = false;
    queue.probe = Probe::Fixed(Machine::fixed(16, 128 * GIB, 128 * GIB));
    let watch = Watch {
        floor: GIB,
        meminfo: dir.join("meminfo"),
    };
    (queue, watch)
}

fn running(queue: &Queue, dir: &Path, run: &str) -> (crate::Lease, Registration, PathBuf) {
    let lease = queue
        .admit(
            Request {
                run: RunId::new(run).expect("ID"),
                project: "fixture".into(),
                worktree: dir.to_owned(),
                target: "test".into(),
                class: Class::Suite,
                priority: Priority::Normal,
                ask: Ask {
                    threads_min: 1,
                    threads_max: 1,
                    memory: GIB,
                    slots: Default::default(),
                    locks: Default::default(),
                    alone: false,
                },
                cap: Cap::default(),
            },
            Wait::No,
            &mut |_| {},
        )
        .expect("granted");
    let registration = lease.record().ticket.registration();
    let slice = dir.join(run);
    std::fs::create_dir(&slice).expect("fixture slice");
    let events = slice.join("cgroup.events");
    std::fs::write(&events, "populated 1\n").expect("present");
    let lock = queue.store.admission().expect("admission");
    let mut launch = queue
        .store
        .registered_launch(&registration)
        .expect("record");
    launch.stage = Stage::Running;
    launch.ack = Some(format!("{run}+fixture.ack"));
    launch.slice_dir = Some(slice);
    launch.supervisor = Some(crate::machine::procs::this_process().expect("process"));
    queue
        .store
        .write_launch(&lock, &registration.run, &launch)
        .expect("launch");
    (lease, registration, events)
}

fn memory(watch: &Watch, kib: u64) {
    std::fs::write(&watch.meminfo, format!("MemAvailable: {kib} kB\n")).expect("reading");
}

#[test]
fn retires_one_newest_lease_and_reads_again_after_its_tree_ends() {
    let dir = tempfile::tempdir().expect("fixture");
    let (queue, watch) = queue(dir.path());
    let (_older, older, _) = running(&queue, dir.path(), "older");
    let (_newer, newer, events) = running(&queue, dir.path(), "newer");
    memory(&watch, 512 << 10);
    let store = &queue.store;
    assert_eq!(store.memory_stop(&older, &watch).expect("elect"), None);
    let why = store
        .memory_stop(&newer, &watch)
        .expect("read")
        .expect("chosen");
    assert!(why.contains("machine memory low"), "{why}");
    assert_eq!(store.memory_stop(&older, &watch).expect("wait"), None);
    memory(&watch, 100 << 20);
    assert_eq!(store.memory_stop(&newer, &watch).expect("read"), Some(why));
    std::fs::write(events, "populated 0\n").expect("retired");
    let lock = store.admission().expect("admission");
    assert_eq!(store.step_memory(&older, &watch).expect("re-sample"), None);
    drop(lock);
    assert!(matches!(
        store.memory_state().expect("state"),
        Retirement::Watching
    ));
    // A different burst can retire the next run, after a fresh observation.
    memory(&watch, 512 << 10);
    assert!(
        store
            .memory_stop(&older, &watch)
            .expect("elect again")
            .is_some()
    );
}

#[test]
fn refuses_a_producer_between_the_reserve_and_the_hard_floor() {
    let dir = tempfile::tempdir().expect("fixture");
    let (queue, watch) = queue(dir.path());
    let (_lease, reg, _) = running(&queue, dir.path(), "run");
    memory(&watch, 4 << 20);
    let store = &queue.store;
    assert!(watch.breached().is_none());
    let fault = store
        .memory_allows_start(&reg, &watch)
        .expect_err("below reserve");
    assert_eq!(fault.exit_code(), 3);
    assert!(fault.cause.contains("below the reserve"));
    memory(&watch, 100 << 20);
    store
        .memory_allows_start(&reg, &watch)
        .expect("reserve holds");
}
