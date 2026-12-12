use super::*;

#[test]
fn a_reservation_only_moves_before_exec_while_admission_is_open() {
    use Move::*;
    use Reservation::*;

    let states = [Reserved, Returned, Reacquired, ExecAuthorized, Running];
    let events = [Return, Reacquire, Authorize, Started];
    let permitted = [
        [Some(Returned), None, Some(ExecAuthorized), None],
        [None, Some(Reacquired), None, None],
        [Some(Returned), None, Some(ExecAuthorized), None],
        [None, None, None, Some(Running)],
        [None; 4],
    ];
    for (state, expected) in states.into_iter().zip(permitted) {
        assert_eq!(
            state.has_exec_permission(),
            matches!(state, ExecAuthorized | Running)
        );
        for (event, next) in events.into_iter().zip(expected) {
            assert_eq!(state.advance(event, true), next, "open {state:?}");
            for stop in ["cancelled", "deadline expired"] {
                let after_stop = next.filter(|_| matches!(event, Started));
                assert_eq!(state.advance(event, false), after_stop, "{stop} {state:?}");
            }
        }
    }
}

use fastgate_schedule::model::{CHILD_ALLOCATION, Kept, Lease, WaitingPolicy};

const MIB: u64 = 1 << 20;

fn grant(run: &str, seq: u64, mib: u64, parent: Option<&Registration>) -> Lease {
    let mut lease: Lease = serde_json::from_value(serde_json::json!({
        "format": 1, "run": run, "seq": seq, "parent": parent,
        "who": {
            "project": "fixture", "worktree": "/checkout", "target": run,
            "class": "suite", "priority": "normal", "pid": 1, "pid_start": 1
        },
        "ask": { "threads_min": 1, "threads_max": 1, "memory": mib * MIB },
        "asked_at_ms": seq,
        "grant": { "threads": if parent.is_some() { 1 } else { 4 }, "memory": mib * MIB, "at_ms": 4 }
    })).unwrap();
    if parent.is_some() {
        lease.ticket.needs.push(CHILD_ALLOCATION.into());
    }
    lease.ticket.policy = Some(WaitingPolicy {
        kept: Kept {
            threads: 0,
            memory: 0,
            floor: 1,
        },
        starve_after_ms: 600_000,
    });
    lease.ticket.registered_tick = Some(crate::clock::boot_ms());
    lease
}

// Built on cgroup files; a host with no cgroup tree reads none of them.
#[cfg(all(test, target_os = "linux"))]
mod cgroup_parent_cap {
    use super::*;
    use std::path::Path;
    use std::time::Duration;

    fn pin_parent(cgroup: &Path, parent: &Lease) -> LaunchRecord {
        std::fs::create_dir(cgroup).unwrap();
        std::fs::write(cgroup.join("memory.max"), (400 * MIB).to_string()).unwrap();
        std::fs::write(cgroup.join("memory.current"), (50 * MIB).to_string()).unwrap();
        let fastgate_base::fs::file::FileId { device, inode } =
            crate::store::identity(cgroup).unwrap();
        let mut launch = LaunchRecord::for_ticket(&parent.ticket);
        launch.stage = crate::store::Stage::Running;
        launch.slice_dir = Some(cgroup.to_owned());
        launch.slice_ownership = crate::scope::SliceOwnership::Owned {
            device,
            inode,
            invocation: "a".repeat(32),
        };
        launch
    }

    #[test]
    fn both_starters_run_in_admission_order_after_the_parent_cap_falls() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(&dir.path().join("queue")).unwrap();
        let cgroup = dir.path().join("parent.slice");
        let parent = grant("parent", 1, 400, None);
        let launch = pin_parent(&cgroup, &parent);
        let parent_id = parent.ticket.registration();
        let first = grant("first", 2, 140, Some(&parent_id));
        let second = grant("second", 3, 140, Some(&parent_id));
        let [first_id, second_id] = [first.ticket.registration(), second.ticket.registration()];
        let a = store.admission().unwrap();
        let _parent = store.write_lease_with_launch(&a, &parent, &launch).unwrap();
        let launching = |child: &Lease| {
            let mut record = LaunchRecord::for_ticket(&child.ticket);
            record.stage = crate::store::Stage::Launching;
            record.ack = Some(format!("{}+fixture.ack", child.run()));
            store.write_lease_with_launch(&a, child, &record).unwrap()
        };
        let first_file = launching(&first);
        let _second_file = launching(&second);
        a.release().unwrap();

        let deadline = Instant::now() + Duration::from_secs(60);
        let check = |id: &Registration| {
            let a = store.admission_until(deadline).unwrap();
            let mut scan = store.scan().unwrap();
            let selection = store
                .select_reservation_from(id, &ProbeSet::default(), &mut scan, || {
                    Ok(Machine::fixed(8, 1024 * MIB, 900 * MIB))
                })
                .unwrap();
            if let Some(event) = selection.event {
                store
                    .move_reservation(&a, id, event, Some(deadline))
                    .unwrap();
            }
            a.release().unwrap();
            (
                selection.wait,
                store.registered_launch(id).unwrap().reservation.unwrap(),
            )
        };
        assert_eq!(check(&first_id), (None, Reservation::Reserved));
        assert_eq!(check(&second_id), (None, Reservation::Reserved));
        std::fs::write(cgroup.join("memory.max"), (250 * MIB).to_string()).unwrap();

        // The older launch happens to check first, and the younger launch checks again
        // before the older can reacquire. The younger cannot take the older's turn.
        for id in [&first_id, &second_id] {
            let (wait, state) = check(id);
            assert_eq!(state, Reservation::Returned);
            assert_eq!(wait.unwrap().code.id, code::WOULD_WAIT.id);
        }
        assert_eq!(check(&first_id), (None, Reservation::Reacquired));
        let move_to = |id: &Registration, event| {
            let a = store.admission_until(deadline).unwrap();
            if matches!(event, Move::Authorize) {
                let mut launch = store.registered_launch(id).unwrap();
                launch.stage = crate::store::Stage::Running;
                store.write_launch(&a, &id.run, &launch).unwrap();
            }
            store
                .move_reservation(&a, id, event, Some(deadline))
                .unwrap();
        };
        move_to(&first_id, Move::Authorize);
        move_to(&first_id, Move::Started);
        assert_eq!(check(&second_id).1, Reservation::Returned);
        assert_eq!(check(&second_id).0.unwrap().code.id, code::WOULD_WAIT.id);
        let a = store.admission_until(deadline).unwrap();
        store
            .end_launch(&a, &first_id, "first+fixture.ack")
            .unwrap();
        first_file.release().unwrap();
        a.release().unwrap();
        assert_eq!(check(&second_id), (None, Reservation::Reacquired));
        move_to(&second_id, Move::Authorize);
        move_to(&second_id, Move::Started);

        assert_eq!(
            std::fs::read_to_string(cgroup.join("memory.max")).unwrap(),
            (250 * MIB).to_string()
        );
        assert!(Instant::now() < deadline);
    }
}

#[test]
fn cancelled_or_expired_starts_never_cross_the_durable_gate() {
    use Move::*;
    use Reservation::*;

    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path()).unwrap();
    let a = store.admission().unwrap();
    let parent = grant("parent", 1, 400, None).ticket.registration();
    let child = grant("child", 2, 140, Some(&parent));
    let id = child.ticket.registration();
    let _held = store.write_lease(&a, &child).unwrap();
    for (state, events) in [
        (Reserved, &[Return, Authorize][..]),
        (Returned, &[Reacquire][..]),
        (Reacquired, &[Return, Authorize][..]),
        (ExecAuthorized, &[Return, Authorize, Reacquire][..]),
        (Running, &[Return, Authorize, Reacquire][..]),
    ] {
        let mut launch = LaunchRecord::for_ticket(&child.ticket);
        launch.reservation = Some(state);
        store.write_launch(&a, &id.run, &launch).unwrap();
        for &event in events {
            let expired = Some(Instant::now());
            assert!(store.move_reservation(&a, &id, event, expired).is_err());
            store.cancel(&id.run).unwrap();
            assert!(store.move_reservation(&a, &id, event, None).is_err());
            assert_eq!(
                store.registered_launch(&id).unwrap().reservation,
                Some(state)
            );
            std::fs::remove_file(store.cancel_path(&id.run)).unwrap();
        }
    }
}

#[test]
fn only_initial_reservations_leave_an_admitted_launch_absent() {
    use Reservation::*;

    let parent = grant("parent", 1, 400, None).ticket.registration();
    let child = grant("child", 2, 140, Some(&parent));
    let mut launch = LaunchRecord::for_ticket(&child.ticket);
    launch.boot_id = Some(super::super::boot_id().unwrap().to_owned());
    for (reservation, absent) in [
        (None, true),
        (Some(Reserved), true),
        (Some(Returned), false),
        (Some(Reacquired), false),
        (Some(ExecAuthorized), false),
        (Some(Running), false),
    ] {
        launch.reservation = reservation;
        assert_eq!(
            launch.presence() == super::super::Presence::Absent,
            absent,
            "{reservation:?}"
        );
    }
}
