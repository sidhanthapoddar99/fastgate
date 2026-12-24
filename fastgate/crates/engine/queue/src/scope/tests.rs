//! How the queue's launch records and orphan recovery read a lease slice that systemd stopped,
//! replaced or restarted under them.

use super::{Slice, SliceOwnership};
use crate::store::{LaunchRecord, Presence};
use fastgate_base::RunId;
use fastgate_exec::isolation::systemd::lease::testing::{
    CgroupKeeper, bind_live, cannot_keep, fixture_command, retire_pinned, start_payload, stop_with,
};

/// Whether retiring `victim`'s orphan leaves it retiring, with `after_pin` run once the slice's
/// activation is pinned.
fn orphan_retirement_pending(
    store: &crate::store::Store,
    victim: &fastgate_schedule::model::Registration,
    record: &LaunchRecord,
    after_pin: impl FnOnce(),
) -> bool {
    matches!(
        store.retire_orphan_with(victim, record, |slice, owner| {
            slice.stop_owned_after_pin(owner, after_pin).is_ok()
        }),
        Ok(crate::store::memory::Orphan::Retiring)
    )
}

fn record_of(slice: &Slice, ownership: SliceOwnership) -> LaunchRecord {
    let mut record = LaunchRecord::admitted();
    record.boot_id = Some(crate::store::boot_id().expect("boot ID").to_owned());
    record.slice_dir = Some(slice.dir());
    record.slice_ownership = ownership;
    record
}

#[test]
fn a_submission_whose_unit_is_absent_still_reads_retiring() {
    let slice = Slice::for_run(&RunId::new("unproved-create").expect("run ID"));
    let record = record_of(&slice, SliceOwnership::submitting("lost-reply"));
    assert_eq!(record.presence(), Presence::Retiring);
}

#[test]
fn a_record_of_a_replaced_slice_reads_retiring_before_its_bind_and_unknown_after() {
    if !super::available() {
        return;
    }
    let slice = Slice::for_run(&RunId::new("monitor-replaced").expect("run ID"));
    let first = slice.create("first", 256 << 20, 100).expect("first unit");
    let first_bound = bind_live(&slice, &first);
    let _old = first_bound.pin(&slice.dir()).expect("hold the first inode");
    slice
        .stop_owned(&first_bound, false)
        .expect("retire first unit");
    let second = slice.create("second", 256 << 20, 100).expect("replacement");
    let second_bound = bind_live(&slice, &second);
    let before_first_bind = record_of(&slice, first).presence();
    let after_first_bind = record_of(&slice, first_bound).presence();
    slice
        .stop_owned(&second_bound, false)
        .expect("retire replacement");
    assert_eq!(before_first_bind, Presence::Retiring);
    assert!(matches!(after_first_bind, Presence::Unknown(_)));
}

#[test]
fn a_restart_on_the_same_inode_refuses_stale_stop_and_memory_orphan_recovery() {
    if let Some(why) = cannot_keep() {
        eprintln!("a_restart_on_the_same_inode: skipped: {why}");
        return;
    }
    let slice = Slice::for_run(&RunId::new("monitor-live-restart").expect("run ID"));
    let created = slice
        .create("keep-inode", 256 << 20, 100)
        .expect("start original");
    let old = bind_live(&slice, &created);
    let dir = tempfile::tempdir().expect("orphan store");
    let store = crate::store::Store::at(dir.path()).expect("orphan store");
    let victim = fastgate_schedule::model::Registration {
        run: RunId::new("monitor-live-restart").expect("run ID"),
        seq: 1,
        ledger_root: None,
    };
    let mut record = LaunchRecord::admitted();
    record.slice = Some(slice.name.clone());
    record.slice_dir = Some(slice.dir());
    record.slice_ownership = old.clone();
    let keeper = CgroupKeeper::new(&slice.dir());
    let retired = stop_with(&slice, &old, true, |pin, invocation, deadline, wait| {
        let mut replacement = None;
        let pending = orphan_retirement_pending(&store, &victim, &record, || {
            // Both stop paths have verified and pinned the original activation.
            fixture_command(&slice, "restart");
            let new = bind_live(&slice, &created);
            let SliceOwnership::Owned {
                device,
                inode,
                invocation: new_invocation,
            } = &new
            else {
                panic!("the replacement has no manager identity");
            };
            let stat = rustix::fs::fstat(&pin).expect("original pin");
            assert_eq!(
                (stat.st_dev, stat.st_ino),
                (*device, *inode),
                "restart retained the inode"
            );
            assert_ne!(new_invocation, invocation, "restart changed the activation");
            replacement = Some((new, start_payload(&slice)));
        });
        let (new, mut payload) = replacement.expect("orphan recovery pinned the original");
        let sampled = slice.final_memory(&old, &pin, None);
        let retired = retire_pinned(pin, invocation, deadline, wait);
        let alive = payload.try_wait().expect("payload status").is_none();
        drop(keeper);
        let stopped = slice.stop_owned(&new, false);
        if stopped.is_err() {
            let _ = payload.kill();
        }
        let _ = payload.wait();
        assert!(
            pending,
            "orphan recovery must keep the old retirement pending"
        );
        assert!(matches!(sampled, Err(why) if why.contains("original invocation no longer owns")));
        assert!(
            alive,
            "stale stop and orphan recovery must leave the new payload running"
        );
        stopped.expect("the verified replacement can retire normally");
        retired
    });
    assert!(
        retired.is_err(),
        "the original pin is still linked at the stale stop"
    );
}
