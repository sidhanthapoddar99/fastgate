use super::*;
use crate::machine::Machine;
use crate::{Ask, Cap, Class, Limits, Priority, Probe, Queue, Request, RunId, Wait};
use std::path::{Path, PathBuf};
use std::time::Duration;

const GIB: u64 = 1 << 30;

fn queue(dir: &Path) -> (Queue, Watch) {
    let store = Store::at(&dir.join("queue")).expect("store");
    let limits = Limits::from_config(&Default::default()).expect("limits");
    let mut queue = Queue::new(store, limits);
    queue.limits.disk_floor = fastgate_workspace::config::amount::Amount::Count(0);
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
                    temp: None,
                    slots: Default::default(),
                    locks: Default::default(),
                    alone: false,
                },
                cap: Cap::default(),
                expected_ms: None,
                memory_estimate: None,
                checkout_cap: Cap::default(),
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
    lock.release().expect("release admission");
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
    lock.release().expect("release admission");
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
        .resources_allow_start(
            &reg,
            &watch,
            &store.disk_observation(&reg).expect("disk readings"),
            false,
        )
        .expect_err("below reserve");
    assert_eq!(fault.exit_code(), 3);
    assert!(fault.cause.contains("below the reserve"));
    memory(&watch, 100 << 20);
    store
        .resources_allow_start(
            &reg,
            &watch,
            &store.disk_observation(&reg).expect("disk readings"),
            false,
        )
        .expect("reserve holds");
}

#[test]
fn an_optional_cache_declines_a_new_startup_block_without_waiting() {
    let dir = tempfile::tempdir().expect("fixture");
    let (queue, watch) = queue(dir.path());
    let (lease, _, _) = running(&queue, dir.path(), "run");
    memory(&watch, 100 << 20);
    drop(
        lease
            .cache_admission(&watch)
            .expect("room at worker startup"),
    );

    memory(&watch, 4 << 20);
    let Err(fault) = lease.cache_admission(&watch) else {
        panic!("cache admission succeeded while available RAM was below its floor");
    };
    assert_eq!(fault.exit_code(), 3);
    assert!(fault.cause.contains("below the reserve"));
    let _next = queue
        .store
        .admission()
        .expect("declining the cache releases admission");
}

#[test]
fn a_new_trend_blocks_a_granted_run_at_start_without_electing_it_for_retirement() {
    use crate::pressure::{Phase, test_signal};

    let dir = tempfile::tempdir().expect("fixture");
    let (queue, watch) = queue(dir.path());
    let (_lease, reg, _) = running(&queue, dir.path(), "run");
    let store = &queue.store;
    let kib = (8 << 20) + (128 << 10);
    memory(&watch, kib);
    let disk = store.disk_observation(&reg).unwrap();
    store
        .resources_allow_start(&reg, &watch, &disk, false)
        .unwrap();
    test_signal(store, kib << 10, Phase::Holding);
    let fault = store
        .resources_allow_start(&reg, &watch, &disk, false)
        .unwrap_err();
    assert_eq!(fault.code.id, code::WOULD_WAIT.id);
    assert_eq!(store.memory_stop(&reg, &watch).unwrap(), None);
    test_signal(store, kib << 10, Phase::Clear);
    store
        .resources_allow_start(&reg, &watch, &disk, false)
        .unwrap();
}

#[test]
fn takes_over_the_same_elected_group_after_its_supervisor_dies() {
    use std::io::{BufRead, BufReader};
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    let dir = tempfile::tempdir().expect("fixture");
    let (queue, watch) = queue(dir.path());
    let (_older, older, older_events) = running(&queue, dir.path(), "older");
    let (_newer, newer, _) = running(&queue, dir.path(), "newer");
    let store = &queue.store;

    let mut supervisor = Command::new("sh")
        .args(["-c", "sleep 15 & echo $!; wait"])
        .process_group(0)
        .stdout(Stdio::piped())
        .spawn()
        .expect("supervisor fixture");
    let mut line = String::new();
    BufReader::new(supervisor.stdout.take().expect("pipe"))
        .read_line(&mut line)
        .expect("descendant PID");
    let pid = line.trim().parse().expect("PID");
    let supervisor_birth = crate::machine::procs::start_of(supervisor.id()).expect("birth");
    let birth = crate::machine::procs::start_of(pid).expect("birth");
    let descendant = crate::machine::procs::pin(pid).expect("pidfd");

    let a = store.admission().expect("admission");
    let mut record = store.registered_launch(&newer).expect("launch");
    record.slice_dir = None;
    record.supervisor = Some((supervisor.id(), supervisor_birth));
    record.group = record.supervisor;
    store
        .write_launch(&a, &newer.run, &record)
        .expect("group launch");
    let ack = record.ack.expect("ack");
    let boot = super::super::boot_id().expect("boot");
    std::fs::write(
        store.dir("launch").join(&ack),
        format!(
            "owner {boot} {} {ack}\nauthorized\nready\nstarted {pid} {birth}\n",
            newer.seq
        ),
    )
    .expect("acknowledge child");
    a.release().expect("release admission");

    memory(&watch, 512 << 10);
    assert_eq!(store.memory_stop(&older, &watch).expect("elect"), None);
    assert!(matches!(store.memory_state().expect("decision"),
        Retirement::Stopping { victim, .. } if victim == newer));
    supervisor.kill().expect("kill owned test child");
    supervisor.wait().expect("reap supervisor");
    assert!(!crate::machine::procs::exited_within(&descendant, Duration::ZERO).expect("probe"));

    // Recovery must run even if memory had already recovered. No second victim gets chosen.
    memory(&watch, 100 << 20);
    assert_eq!(store.memory_stop(&older, &watch).expect("takeover"), None);
    assert_orphan_stopped(&descendant);
    assert!(matches!(store.memory_state().expect("decision"),
        Retirement::Recovering { victim, .. } if victim == newer));
    assert_eq!(store.memory_stop(&older, &watch).expect("finish"), None);
    assert!(matches!(
        store.memory_state().expect("decision"),
        Retirement::Watching
    ));
    assert_eq!(
        std::fs::read_to_string(older_events).expect("survivor"),
        "populated 1\n"
    );
}

fn assert_orphan_stopped(descendant: &rustix::fd::OwnedFd) {
    let exited = procs::exited_within(descendant, Duration::from_secs(2))
        .expect("wait for pinned descendant");
    if !exited {
        let _ = rustix::process::pidfd_send_signal(descendant, rustix::process::Signal::KILL);
    }
    assert!(exited, "the elected orphan was left running");
}

#[test]
fn disappeared_psi_refuses_new_starts_even_from_a_fresh_store_handle() {
    let dir = tempfile::tempdir().expect("fixture");
    let (queue, _) = queue(dir.path());
    let file = dir.path().join("psi");
    let allowed = |store: &Store| store.start_pressure(&file);
    assert_eq!(allowed(&queue.store).expect("kernel without PSI"), None);
    // Admission observed PSI even though it disappeared before the first launcher check.
    queue
        .store
        .observe_pressure(Some(0.11))
        .expect("initial reading");
    let fresh = Store::at(&dir.path().join("queue")).expect("new handle");
    let fault = allowed(&fresh).expect_err("can't start with absent PSI");
    assert_eq!(fault.exit_code(), 3);
    assert!(fault.cause.contains("disappeared"));
    std::fs::write(&file, "full avg10=1.25 avg60=0.00 avg300=0.00 total=8\n").expect("resumed");
    assert_eq!(allowed(&fresh).expect("can start again"), Some(1.25));
}

#[test]
fn a_live_group_without_an_anchor_stays_charged_without_blocking_the_floor() {
    use std::os::unix::process::CommandExt;
    use std::process::Command;

    let dir = tempfile::tempdir().expect("fixture");
    let (queue, watch) = queue(dir.path());
    let (_older, older, _) = running(&queue, dir.path(), "older");
    let (newer_lease, newer, _) = running(&queue, dir.path(), "orphan");
    let store = &queue.store;
    let mut supervisor = Command::new("sleep")
        .arg("15")
        .process_group(0)
        .spawn()
        .expect("owned supervisor");
    let leader = supervisor.id();
    let mut member = Command::new("sleep")
        .arg("15")
        .process_group(leader as i32)
        .spawn()
        .expect("owned member");
    let born = procs::start_of(leader).expect("supervisor start time");
    let a = store.admission().expect("admission");
    let mut record = store.registered_launch(&newer).expect("launch");
    record.slice_dir = None;
    record.supervisor = Some((leader, born));
    record.group = record.supervisor;
    // Neither the launcher acknowledgement nor the witness records the surviving member.
    store
        .write_launch(&a, &newer.run, &record)
        .expect("fallback launch");
    a.release().expect("release admission");

    memory(&watch, 512 << 10);
    assert_eq!(store.memory_stop(&older, &watch).expect("elect"), None);
    assert!(matches!(store.memory_state().expect("decision"),
        Retirement::Stopping { victim, .. } if victim == newer));
    supervisor.kill().expect("kill owned supervisor");
    supervisor.wait().expect("reap");
    newer_lease
        .release()
        .expect("release the orphan lease lock");

    assert_eq!(store.memory_stop(&older, &watch).expect("recover"), None);
    let unverified = store.memory_state().expect("decision");
    // When memory recovered, no other work should be stopped.
    memory(&watch, 100 << 20);
    let warm = store.memory_stop(&older, &watch).expect("re-read memory");
    memory(&watch, 512 << 10);
    let next = store
        .memory_stop(&older, &watch)
        .expect("elect a verified victim");
    let charged = store
        .scan()
        .expect("live leases")
        .leases
        .iter()
        .any(|entry| entry.lease.ticket.registration() == newer);
    let survived = member.try_wait().expect("observe member").is_none();
    let _ = member.kill();
    member.wait().expect("reap fixture");

    assert!(matches!(unverified, Retirement::Watching));
    assert_eq!(warm, None);
    assert!(next.is_some_and(|why| why.contains("machine memory low")));
    assert!(charged, "the orphan still holds its lease");
    assert!(survived, "recovery signalled a member it could not verify");
}

#[test]
fn a_pre_upgrade_orphan_stays_charged_but_no_longer_owns_retirement() {
    let dir = tempfile::tempdir().expect("fixture");
    let (queue, watch) = queue(dir.path());
    let (_older, older, _) = running(&queue, dir.path(), "older");
    let (legacy_lease, legacy, events) = running(&queue, dir.path(), "legacy");
    let store = &queue.store;

    memory(&watch, 512 << 10);
    assert_eq!(store.memory_stop(&older, &watch).expect("elect"), None);
    assert_eq!(
        store
            .memory_state()
            .expect("decision")
            .victim()
            .map(|(_, v, _)| v.clone()),
        Some(legacy.clone())
    );

    lose_legacy_supervisor(store, &legacy);
    legacy_lease.release().expect("release starter");
    assert_eq!(store.memory_stop(&older, &watch).expect("recover"), None);
    assert!(matches!(
        store.memory_state().expect("decision"),
        Retirement::Watching
    ));
    assert_eq!(
        store.state(&legacy.run).expect("charged"),
        Some(crate::RunState::Running)
    );

    let next = store
        .memory_stop(&older, &watch)
        .expect("new sample")
        .expect("another eligible run");
    assert!(next.contains("machine memory low"));
    assert_eq!(
        std::fs::read_to_string(events).expect("orphan remains"),
        "populated 1\n"
    );
}

fn lose_legacy_supervisor(store: &Store, reg: &Registration) {
    let lock = store.admission().expect("admission");
    let mut record = store.registered_launch(reg).expect("record");
    let (pid, birth) = record.supervisor.expect("old supervisor");
    // The previous start time proves this specific supervisor is gone, even though the
    // fixture still has a populated cgroup and a process with this PID exists.
    record.supervisor = Some((pid, birth + 1));
    assert_eq!(supervisor_running(&record), Ok(false));
    assert!(record.slice_ownership.unverified());
    store
        .write_launch(&lock, &reg.run, &record)
        .expect("legacy orphan");
    lock.release().expect("release admission");
}

#[test]
fn a_legacy_election_without_a_supervisor_releases_only_the_election() {
    let dir = tempfile::tempdir().expect("fixture");
    let (queue, watch) = queue(dir.path());
    let (_next_lease, next, _) = running(&queue, dir.path(), "eligible");
    let (lease, old, events) = running(&queue, dir.path(), "legacy");
    let store = &queue.store;

    let lock = store.admission().expect("admission");
    let mut record = store.registered_launch(&old).expect("record");
    record.supervisor = None;
    store
        .write_launch(&lock, &old.run, &record)
        .expect("legacy launch");
    store
        .write_memory_state(&Retirement::Stopping {
            boot: super::super::boot_id().expect("boot").to_owned(),
            victim: old.clone(),
            why: LOW.to_owned(),
        })
        .expect("legacy election");
    lock.release().expect("release admission");
    lease.release().expect("starter gone");

    memory(&watch, 512 << 10);
    assert_eq!(
        store.memory_stop(&next, &watch).expect("clear election"),
        None
    );
    assert!(matches!(
        store.memory_state().expect("state"),
        Retirement::Watching
    ));
    assert!(
        store
            .memory_stop(&next, &watch)
            .expect("new election")
            .is_some()
    );
    assert_eq!(
        store.state(&old.run).expect("charge"),
        Some(crate::RunState::Running)
    );
    assert_eq!(
        std::fs::read_to_string(events).expect("legacy tree"),
        "populated 1\n"
    );
}
