//! A charged service outlives the worker, leaving its CPU and copy places free.
use super::*;
use fastgate_schedule::model::{self, Ticket};
use std::time::Duration;

mod memory;

const KEY: &str = "warm-mail";
const COST: u64 = 1 << 30;

impl Lease {
    /// Add a handle only under this grant's locked registration.
    pub(crate) fn register_service(&self, handle: String) -> Result<()> {
        self.change_service("", usize::MAX, None, Some(&handle))
    }
}

impl Store {
    /// Recoverable services after both the starter lock and the worker tree are gone.
    pub(crate) fn abandoned_services(&self) -> Result<Vec<(Registration, BTreeSet<String>)>> {
        self.abandoned_services_matching("")
    }
}

fn borrower(store: &Store, name: &str) -> Lease {
    borrower_with_count(store, name, 1)
}

fn borrower_with_count(store: &Store, name: &str, count: u64) -> Lease {
    borrower_at(store, name, count, None)
}

fn borrower_at(store: &Store, name: &str, count: u64, reserved: Option<u64>) -> Lease {
    let charge = reserved.unwrap_or(COST);
    let mut ticket = Ticket::fixture(name, 2, COST * 3);
    for i in 1..count {
        ticket.ask.shared_memory.insert(format!("second-{i}"), COST);
    }
    (ticket.who.pid, ticket.who.pid_start) = crate::machine::procs::this_process().unwrap();
    ticket.who.boot_id = Some(crate::store::boot_id().unwrap().to_owned());
    ticket.ask.shared_memory.insert(KEY.into(), charge);
    if reserved.is_some() {
        ticket.ask.services.insert(
            KEY.into(),
            model::Service {
                name: "db".into(),
                limit: COST,
                fixed: charge == COST,
                reservation: None,
            },
        );
    }
    ticket.ask.slots.insert(
        "copy".into(),
        model::Slot {
            count: 2,
            capacity: 3,
        },
    );
    let guard = store.admission().unwrap();
    ticket.seq = store.next_seq(&guard).unwrap();
    let record = model::Lease::fixture(ticket, 2);
    let file = store.write_lease(&guard, &record).unwrap();
    drop(guard);
    let queue = crate::Queue::new(store.clone(), model::Limits::fixture(1));
    let mut lease = Lease::held(&queue, record, file, Duration::ZERO, 1);
    lease.slice = Some(crate::scope::Slice::for_run(lease.run()));
    lease
        .reserve_external_memory(COST * (count - 1) + charge)
        .unwrap();
    lease
}

#[test]
fn kept_generation_holds_only_its_own_memory_until_verified_release() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path()).unwrap();
    let first = borrower(&store, "one");
    let charge = first.claim_kept_service(KEY).unwrap().unwrap();
    charge.change(None, Some("release")).unwrap();
    drop(charge);
    let scan = store.scan().unwrap();
    assert_eq!((scan.runs(), scan.kept_services()), (1, 1));
    let machine = model::Machine::fixed(8, 16 * COST, 16 * COST);
    let budget = model::Limits::fixture(1).budget(&machine).unwrap();
    let free = |l: &[fastgate_schedule::schedule::Live]| {
        fastgate_schedule::schedule::build_memory_room(&budget, &machine, l)
    };
    assert_eq!(free(&store.scan().unwrap().leases), free(&[]) - 3 * COST);
    first.release().unwrap();
    let scan = store.scan().unwrap();
    assert_eq!(scan.leases.len(), 1);
    assert_eq!((scan.runs(), scan.kept_services()), (0, 1));
    let service = &scan.leases[0];
    assert_eq!(service.charged_threads(), 0);
    assert_eq!(service.charged(), COST);
    assert_eq!(free(&scan.leases), free(&[]) - COST);
    assert!(service.lease.ticket.ask.slots.is_empty());
    let elsewhere = |prefix| store.abandoned_elsewhere(prefix).unwrap().len();
    assert_eq!((elsewhere("rel"), elsewhere("other")), (0, 1));
    let owner = service.lease.ticket.registration();
    let (guard, handles) = store.claim_service_recovery(&owner).unwrap().unwrap();
    assert_eq!(handles, BTreeSet::from(["release".into()]));
    store.services_retired(&owner, &handles).unwrap();
    drop(guard);
    assert!(store.scan().unwrap().leases.is_empty());
}

#[test]
fn kept_generation_has_one_owner_and_recovers_by_exact_registration() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path()).unwrap();
    let first = borrower(&store, "one");
    let second = borrower(&store, "two");
    assert!(first.claim_kept_service("not-funded").is_err());
    let charge = first.claim_kept_service(KEY).unwrap().unwrap();
    assert!(second.claim_kept_service(KEY).unwrap().is_none());
    let initial = charge.registration().clone();
    charge.change(None, Some("intent")).unwrap();
    assert!(store.claim_service_recovery(&initial).unwrap().is_none());
    drop(charge);
    let peer = second.claim_kept_service(KEY).unwrap().unwrap();
    assert_eq!(peer.registration(), &initial);
    assert_eq!(peer.initial(), Some("intent"));
    assert!(peer.change(Some("unknown"), None).is_err());
    peer.change(Some("intent"), Some("ready")).unwrap();
    peer.change(Some("ready"), None).unwrap();
    drop(peer);
    let again = first.claim_kept_service(KEY).unwrap().unwrap();
    assert_ne!(again.registration(), &initial);
    again.change(None, Some("next")).unwrap();
    drop(again);
    assert!(store.claim_service_recovery(&initial).unwrap().is_none());
    assert!(
        store
            .services_retired(&initial, &BTreeSet::from(["next".into()]))
            .is_err()
    );
    let peer = second.claim_kept_service(KEY).unwrap().unwrap();
    assert_eq!(peer.initial(), Some("next"));
    peer.change(Some("next"), None).unwrap();
}

#[test]
fn kept_generation_reclaims_an_owner_dropped_before_its_first_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path()).unwrap();
    let first = borrower(&store, "one");
    let other = borrower(&store, "two");
    let pending = first.claim_kept_service(KEY).unwrap().unwrap();
    let seen = pending.registration().clone();
    assert!(other.claim_kept_service(KEY).unwrap().is_none());
    let guard = store.admission().unwrap();
    // The holder can unlock just after the other caller saw a live file.
    assert_eq!(
        store.lease_liveness(&store.lease_path(&seen.run)),
        Liveness::Alive
    );
    drop(pending);
    let next = other
        .reclaim_kept(&guard, seen.clone(), COST)
        .unwrap()
        .unwrap();
    assert_ne!(next.registration(), &seen);
    assert!(next.initial().is_none());
}

#[test]
fn kept_generation_is_recoverable_after_project_cancel_and_not_a_cancel_target() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path()).unwrap();
    let first = borrower(&store, "one");
    let charge = first.claim_kept_service(KEY).unwrap().unwrap();
    charge.change(None, Some("release")).unwrap();
    let owner = charge.registration().clone();
    drop(charge);
    first.release().unwrap();
    let worker = borrower(&store, "worker");
    let queue = crate::Queue::new(store.clone(), model::Limits::fixture(1));
    let cancelled = queue.cancel_project("p").unwrap();
    assert_eq!(cancelled.len(), 1);
    assert_eq!(cancelled[0].run, *worker.run());
    let error = queue.cancel(&owner.run).unwrap_err();
    assert!(error.cause.contains("resources gc"), "{error:?}");
    assert!(!store.cancelled(&owner).unwrap());
    assert!(store.cancelled(&worker.registration()).unwrap());
    let (_locked, receipts) = store.claim_service_recovery(&owner).unwrap().unwrap();
    assert_eq!(receipts, BTreeSet::from(["release".into()]));
}

mod waiters;

#[test]
fn a_blocked_ticket_rechecks_a_transient_recovery_miss_and_stays_live() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(&dir.path().join("queue")).unwrap();
    let first = borrower(&store, "first");
    first.register_service("return".into()).unwrap();
    first.release().unwrap();
    let home = fastgate_store::Home::open(&fastgate_store::Located {
        path: dir.path().join("home"),
        source: fastgate_store::Source::Variable,
    })
    .unwrap();
    let mut queue = crate::Queue::new(store.clone(), model::Limits::fixture(1));
    queue.scopes = false;
    queue.cgroups.clear();
    queue.probe = crate::Probe::Fixed(model::Machine::fixed(2, 16 * COST, 16 * COST));
    queue.reclaim_services = Some((home, |store, home, ticket, _, not_ended, _| {
        if std::fs::create_dir(home.root().join("attempted")).is_ok() {
            let code = &fastgate_diag::codes::queue::COMMAND_NOT_RUN;
            let why = fastgate_diag::Diagnostic::warning(code, "the copy stays");
            not_ended.insert("copy".into(), why);
            return Ok(false);
        }
        assert_eq!(not_ended.len(), 1, "a later try of the same wait knows it");
        let (_send, wait) = std::sync::mpsc::channel::<()>();
        let _ = wait.recv_timeout(Duration::from_millis(crate::store::STALL_MS + 200));
        assert!(
            store.scan()?.tickets.iter().any(|t| t.run == ticket.run),
            "ticket stalled during cleanup"
        );
        let (reg, keys) = store.abandoned_services()?.pop().unwrap();
        let (_guard, _) = store.claim_service_recovery(&reg)?.unwrap();
        store.services_retired(&reg, &keys)?;
        Ok(true)
    }));
    let req = crate::ticket::fixture(
        fastgate_base::RunId::new("contender").unwrap(),
        dir.path(),
        "p",
        "work",
        1,
        COST,
    );
    let end = std::time::Instant::now() + Duration::from_secs(9);
    let lease = queue
        .admit(req, fastgate_schedule::Wait::Until(end), &mut |_| {})
        .unwrap();
    let told: Vec<_> = lease.not_ended.iter().map(|d| d.cause.as_str()).collect();
    assert_eq!(told, ["the copy stays"]);
    lease.release().unwrap();
}

#[test]
fn kept_generation_cleanup_can_free_the_memory_a_starved_waiter_needs() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path()).unwrap();
    let first = borrower(&store, "first");
    let service = first.claim_kept_service(KEY).unwrap().unwrap();
    service.change(None, Some("release")).unwrap();
    let owner = service.registration().clone();
    drop(service);
    first.release().unwrap();
    let mut queue = crate::Queue::new(store.clone(), model::Limits::fixture(1));
    queue.scopes = false;
    queue.cgroups.clear();
    queue.probe = crate::Probe::Fixed(model::Machine::fixed(8, 8 * COST, 8 * COST));
    let mut ticket = Ticket::fixture("waiter", 1, 7 * COST + COST / 2);
    (ticket.who.pid, ticket.who.pid_start) = crate::machine::procs::this_process().unwrap();
    ticket.who.boot_id = Some(crate::store::boot_id().unwrap().to_owned());
    ticket.policy.starve_after_ms = 0;
    let guard = store.admission().unwrap();
    ticket.seq = store.next_seq(&guard).unwrap();
    let _holder = store.write_ticket(&guard, &ticket).unwrap();
    drop(guard);
    let (_lock, _) = store.claim_service_recovery(&owner).unwrap().unwrap();
    let helper = queue
        .admit_service_cleanup(&owner, COST / 4, "marker".into(), dir.path(), dir.path())
        .unwrap();
    assert!(
        queue
            .cancel_project("p")
            .unwrap()
            .iter()
            .all(|c| &c.run != helper.run())
    );
    assert!(
        queue
            .cancel(helper.run())
            .unwrap_err()
            .cause
            .contains("cleanup")
    );
}

/// Else a service stays for as long as others keep every thread busy.
#[test]
fn a_service_is_ended_on_a_machine_without_a_free_thread() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path()).unwrap();
    let first = borrower(&store, "first");
    let service = first.claim_kept_service(KEY).unwrap().unwrap();
    service.change(None, Some("release")).unwrap();
    let owner = service.registration().clone();
    drop(service);
    first.release().unwrap();
    let mut queue = crate::Queue::new(store.clone(), model::Limits::fixture(1));
    queue.scopes = false;
    queue.cgroups.clear();
    queue.probe = crate::Probe::Fixed(model::Machine::fixed(8, 8 * COST, 8 * COST));
    let run = fastgate_base::RunId::new("busy").unwrap();
    let all = crate::ticket::fixture(run, dir.path(), "p", "work", 8, COST);
    let busy = queue.admit(all, fastgate_schedule::Wait::No, &mut |_| {});
    let busy = busy.unwrap();
    assert!(
        busy.record().grant.threads >= 6,
        "{:?}",
        busy.record().grant
    );
    let (_lock, _) = store.claim_service_recovery(&owner).unwrap().unwrap();
    let helper = queue
        .admit_service_cleanup(&owner, COST / 4, "marker".into(), dir.path(), dir.path())
        .unwrap();
    helper.release().unwrap();
}

#[test]
fn kept_generation_release_debits_the_capture_manager() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(&dir.path().join("queue")).unwrap();
    let first = borrower(&store, "starter");
    let service = first.claim_kept_service(KEY).unwrap().unwrap();
    service.change(None, Some("release")).unwrap();
    let owner = service.registration().clone();
    drop(service);
    first.release().unwrap();
    let (_guard, _) = store.claim_service_recovery(&owner).unwrap().unwrap();
    let mut queue = crate::Queue::new(store.clone(), model::Limits::fixture(1));
    queue.scopes = false;
    queue.probe = crate::Probe::Fixed(model::Machine::fixed(8, 8 * COST, 8 * COST));
    queue.cgroups.clear();
    let parent = dir.path().join("manager");
    std::fs::create_dir(&parent).unwrap();
    std::fs::write(parent.join("memory.max"), (COST / 2).to_string()).unwrap();
    std::fs::write(parent.join("memory.current"), (COST * 3 / 8).to_string()).unwrap();
    std::fs::write(parent.join("memory.stat"), "inactive_file 0").unwrap();
    let grant =
        || queue.admit_service_cleanup(&owner, COST / 4, "cleanup".into(), dir.path(), &*parent);
    assert!(
        grant().is_err(),
        "release exceeded the sibling manager limit"
    );
    std::fs::write(parent.join("memory.current"), "0").unwrap();
    let lease = grant().unwrap();
    assert!(lease.record().ticket.bounds.contains(&parent));
    queue.cgroups.push(parent);
    let req = crate::ticket::fixture(
        fastgate_base::RunId::new("rival").unwrap(),
        dir.path(),
        "p",
        "work",
        1,
        COST / 2,
    );
    assert!(
        queue
            .admit(req, fastgate_schedule::Wait::No, &mut |_| {})
            .is_err()
    );
}

#[test]
fn a_low_disk_stops_a_run_and_never_the_cleanup_that_gives_space_back() {
    // A run can put the temporary folder in RAM, which takes nothing of a disk.
    let dir = tempfile::tempdir_in("/var/tmp").unwrap();
    let store = Store::at(&dir.path().join("queue")).unwrap();
    let first = borrower(&store, "starter");
    let service = first.claim_kept_service(KEY).unwrap().unwrap();
    service.change(None, Some("release")).unwrap();
    let owner = service.registration().clone();
    drop(service);
    first.release().unwrap();
    let (_guard, _) = store.claim_service_recovery(&owner).unwrap().unwrap();
    let mut queue = crate::Queue::new(store.clone(), model::Limits::fixture(1));
    queue.scopes = false;
    queue.probe = crate::Probe::Fixed(model::Machine::fixed(8, 8 * COST, 8 * COST));
    queue.cgroups.clear();
    // More than any disk has free.
    queue.limits.disk_floor = fastgate_base::amount::Amount::Count(u64::MAX >> 1).into();
    let id = fastgate_base::RunId::new("rival").unwrap();
    let run = crate::ticket::fixture(id, dir.path(), "p", "work", 1, COST / 2);
    let refused = queue.admit(run, fastgate_schedule::Wait::No, &mut |_| {});
    assert!(refused.is_err(), "the disk is low for a run");
    let cleanup =
        queue.admit_service_cleanup(&owner, COST / 4, "cleanup".into(), dir.path(), dir.path());
    cleanup.unwrap();
}

#[test]
fn kept_generation_cannot_launch_after_an_incomplete_helper_flush() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(&dir.path().join("queue")).unwrap();
    let first = borrower(&store, "starter");
    let service = first.claim_kept_service(KEY).unwrap().unwrap();
    service.change(None, Some("release")).unwrap();
    let owner = service.registration().clone();
    drop(service);
    first.release().unwrap();
    let (_guard, _) = store.claim_service_recovery(&owner).unwrap().unwrap();
    let mut queue = crate::Queue::new(store.clone(), model::Limits::fixture(1));
    queue.scopes = false;
    queue.probe = crate::Probe::Fixed(model::Machine::fixed(8, 8 * COST, 8 * COST));
    queue.cgroups.clear();
    let (result, resume) = crate::stalls::with(crate::stalls::Point::LeaseFlush, || {
        queue.admit_service_cleanup(&owner, COST / 4, "cleanup".into(), dir.path(), dir.path())
    });
    resume.release();
    assert!(result.is_err());
    let scan = store.scan().unwrap();
    assert!(scan.damaged.is_empty());
    assert_eq!(store.registered_services().unwrap().len(), 1);
}
