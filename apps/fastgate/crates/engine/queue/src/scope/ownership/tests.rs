use super::*;
use std::time::Duration;

#[test]
fn a_claim_reads_back_as_written_and_the_old_claimed_kind_is_refused() {
    let old = serde_json::json!({"kind": "claimed", "claim": description("old")});
    assert!(serde_json::from_value::<SliceOwnership>(old).is_err());
    let claim = SliceOwnership::claim("new");
    assert_eq!(
        serde_json::from_value::<SliceOwnership>(serde_json::to_value(&claim).expect("write"))
            .expect("current claim"),
        claim
    );
}

#[test]
fn an_absent_unit_cannot_settle_an_unproved_submission() {
    let id = fastgate_base::RunId::new("unproved-create").expect("run ID");
    let slice = Slice::for_run(&id);
    let mut record = crate::store::LaunchRecord::admitted();
    record.boot_id = Some(crate::store::boot_id().expect("boot ID").to_owned());
    record.slice_dir = Some(slice.dir());
    record.slice_ownership = SliceOwnership::submitting("lost-reply");
    let error = slice
        .stop_from(
            &record.slice_ownership,
            "LoadState=not-found\nJob=\n",
            client::deadline(),
            true,
            |_, _, _, _| panic!("no verified invocation to signal"),
        )
        .expect_err("the absent unit does not prove the create never took effect");
    assert_eq!(error.stage, RetirementStage::Submission);
    assert_eq!(record.presence(), crate::store::Presence::Retiring);
}

#[test]
fn stale_slice_metadata_does_not_keep_an_unlinked_owned_cgroup() {
    let root = tempfile::tempdir().expect("fixture");
    let mut slice = Slice::for_run(&fastgate_base::RunId::new("stale-slice").expect("run ID"));
    slice.dir = root.path().join("owned.slice");
    std::fs::create_dir(&slice.dir).expect("owned cgroup");
    let stat = rustix::fs::stat(&slice.dir).expect("cgroup identity");
    let invocation = "0123456789abcdef0123456789abcdef";
    let owner = SliceOwnership::Owned {
        device: stat.st_dev,
        inode: stat.st_ino,
        invocation: invocation.to_owned(),
    };
    std::fs::remove_dir(&slice.dir).expect("retired cgroup");
    let fields = format!(
        "LoadState=loaded\nActiveState=inactive\nJob=\nInvocationID={invocation}\nControlGroupId={}\n",
        stat.st_ino
    );
    let stop = |owner: &SliceOwnership, fields: &str| {
        slice.stop_from(owner, fields, client::deadline(), true, |_, _, _, _| {
            panic!("an unlinked cgroup needs no manager call")
        })
    };
    assert!(stop(&SliceOwnership::submitting("lost-reply"), &fields).is_err());
    assert!(stop(&owner, &fields.replace("Job=\n", "Job=17\n")).is_err());
    assert_eq!(stop(&owner, &fields), Ok(()));
}

#[test]
fn stale_slice_metadata_does_not_keep_a_confirmed_create_charged() {
    let runtime = std::env::var_os("FG_TEST_RUNTIME").expect("fixture runtime");
    std::fs::create_dir_all(&runtime).unwrap();
    let root = tempfile::tempdir_in(runtime).expect("fixture");
    let id = fastgate_base::RunId::new("stale-create").expect("run ID");
    let mut slice = Slice::for_run(&id);
    slice.dir = root.path().join("absent.slice");
    let ack = "stale-create+1.ack";
    let claim = description(ack);
    let owner = SliceOwnership::Created {
        claim: claim.clone(),
    };
    let fields = format!(
        "LoadState=loaded\nActiveState=inactive\nJob=\nDescription={claim}\n\
         ControlGroup=\nControlGroupId=317\nInvocationID=0123456789abcdef0123456789abcdef\n"
    );
    let stop = |owner: &SliceOwnership, fields: &str| {
        slice.stop_from(owner, fields, client::deadline(), true, |_, _, _, _| {
            panic!("no manager request is needed or authorized")
        })
    };
    assert_eq!(stop(&owner, &fields), Ok(()));
    assert!(stop(&SliceOwnership::submitting(ack), &fields).is_err());
    assert!(stop(&owner, &fields.replace(&claim, "foreign claim")).is_err());
    assert!(stop(&owner, &fields.replace("Job=\n", "Job=17\n")).is_err());
    assert!(
        stop(
            &owner,
            &fields.replace("ControlGroup=\n", "ControlGroup=/active\n")
        )
        .is_err()
    );
    std::fs::create_dir(&slice.dir).expect("the same cgroup name is visible");
    assert!(stop(&owner, &fields).is_err());
}

fn bind_live(slice: &Slice, created: &SliceOwnership) -> SliceOwnership {
    let end = client::deadline();
    loop {
        if let Ok(bound) = slice.bind_ownership(created) {
            return bound;
        }
        assert!(
            std::time::Instant::now() < end,
            "the unit did not become active"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

#[test]
fn first_bind_refuses_a_replacement_after_reading_manager_properties() {
    use crate::store::Presence;

    if !super::super::available() {
        return;
    }
    let slice = Slice::for_run(&fastgate_base::RunId::new("monitor-replaced").expect("run ID"));
    let first = slice.create("first", 256 << 20, 100).expect("first unit");
    let first_bound = bind_live(&slice, &first);
    let _old = first_bound.pin(&slice.dir).expect("hold the first inode");
    let stale = slice
        .launcher_properties()
        .expect("original manager fields");
    let verified = slice.bind_launcher_from(&first, &stale);
    let bad_pressure = slice.bind_launcher_from(
        &first,
        &stale.replace(
            "ManagedOOMMemoryPressure=kill",
            "ManagedOOMMemoryPressure=auto",
        ),
    );
    slice
        .stop_owned(&first_bound, false)
        .expect("retire first unit");
    let second = slice.create("second", 256 << 20, 100).expect("replacement");
    let second_bound = bind_live(&slice, &second);
    let result = slice.bind_launcher_from(&first, &stale);
    let mut record = crate::store::LaunchRecord::admitted();
    record.boot_id = Some(crate::store::boot_id().expect("boot ID").to_owned());
    record.slice_dir = Some(slice.dir());
    record.slice_ownership = first;
    let before_first_bind = record.presence();
    record.slice_ownership = first_bound;
    let after_first_bind = record.presence();
    slice
        .stop_owned(&second_bound, false)
        .expect("retire replacement");

    assert_eq!(
        verified.expect("verified ownership and pressure").0,
        record.slice_ownership
    );
    assert!(matches!(
        bad_pressure,
        Err(why) if why.contains("did not apply ManagedOOMMemoryPressure=kill")
    ));
    assert!(matches!(result, Err(why) if why.contains("changed before pinning")));
    assert_eq!(before_first_bind, Presence::Retiring);
    assert!(matches!(after_first_bind, Presence::Unknown(_)));
}

#[test]
fn a_replacement_after_the_stop_pin_keeps_its_payload() {
    if !super::super::available() {
        return;
    }
    let slice =
        Slice::for_run(&fastgate_base::RunId::new("monitor-stop-replaced").expect("run ID"));
    let old = slice
        .create("before-stop", 256 << 20, 100)
        .expect("first unit");
    let old = bind_live(&slice, &old);
    slice
        .stop_with(&old, false, |pin, invocation, deadline, wait| {
            // Simulate an independent stop and name reuse after production has pinned the old tree.
            let (active, mut payload) = replace_for_stop_test(&slice);
            let old_invocation_absent =
                fastgate_exec::isolation::systemd::scope::retire_invocation(invocation, deadline)
                    .is_err();
            let retired = retire::pinned(pin, invocation, deadline, wait);
            let alive = payload.try_wait().expect("payload status").is_none();
            let stopped = slice.stop_owned(&active, false);
            if stopped.is_err() {
                let _ = payload.kill();
            }
            let _ = payload.wait();
            assert!(
                old_invocation_absent,
                "the old invocation must not address the replacement"
            );
            assert!(alive, "the stale stop left the replacement running");
            stopped.expect("the verified replacement can retire normally");
            retired
        })
        .expect("the stale invocation's original cgroup retired");
}

#[test]
fn a_restart_on_the_same_inode_refuses_stale_stop_and_memory_orphan_recovery() {
    let slice = Slice::for_run(&fastgate_base::RunId::new("monitor-live-restart").expect("run ID"));
    let created = slice
        .create("keep-inode", 256 << 20, 100)
        .expect("start original");
    let old = bind_live(&slice, &created);
    let dir = tempfile::tempdir().expect("orphan store");
    let store = crate::store::Store::at(dir.path()).expect("orphan store");
    let victim = fastgate_schedule::model::Registration {
        run: fastgate_base::RunId::new("monitor-live-restart").expect("run ID"),
        seq: 1,
        ledger_root: None,
    };
    let mut record = crate::store::LaunchRecord::admitted();
    record.slice = Some(slice.name.clone());
    record.slice_dir = Some(slice.dir());
    record.slice_ownership = old.clone();
    let keeper = CgroupKeeper::new(&slice.dir);
    let retired = slice.stop_with(&old, true, |pin, invocation, deadline, wait| {
        let mut replacement = None;
        let pending = store.orphan_retirement_pending(&victim, &record, || {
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
        let retired = retire::pinned(pin, invocation, deadline, wait);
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

struct CgroupKeeper {
    child: std::process::Child,
    subtree: std::path::PathBuf,
}

impl CgroupKeeper {
    fn new(dir: &Path) -> Self {
        // A process outside systemd's unit membership makes trimming fail on restart.
        let subtree = dir.join("keep-during-restart");
        std::fs::create_dir(&subtree).expect("fixture subtree");
        let child = std::process::Command::new("/bin/sleep")
            .arg("30")
            .spawn()
            .expect("fixture keeper");
        let keeper = Self { child, subtree };
        std::fs::write(
            keeper.subtree.join("cgroup.procs"),
            keeper.child.id().to_string(),
        )
        .expect("hold the original cgroup busy");
        keeper
    }
}

impl Drop for CgroupKeeper {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir(&self.subtree);
    }
}

fn replace_for_stop_test(slice: &Slice) -> (SliceOwnership, std::process::Child) {
    fixture_command(slice, "stop");
    let new = slice
        .create("after-stop", 256 << 20, 100)
        .expect("replacement");
    (bind_live(slice, &new), start_payload(slice))
}

fn fixture_command(slice: &Slice, action: &str) {
    use fastgate_exec::isolation::systemd::client::{Capture, run};
    let (status, _) = run(
        user_command("systemctl").args(["--user", action, "--", &slice.name]),
        Capture::None,
        Duration::from_secs(5),
    )
    .expect("stop fixture's first unit");
    assert!(status.success());
}

fn start_payload(slice: &Slice) -> std::process::Child {
    let payload = slice
        .command(&["/bin/sleep".into(), "30".into()], None)
        .spawn()
        .expect("replacement payload");
    let end = Instant::now() + Duration::from_secs(5);
    let scope = slice.dir.join(&slice.scope);
    while crate::store::populated(&scope) != Ok(true) {
        assert!(Instant::now() < end, "replacement never started");
        std::thread::sleep(Duration::from_millis(20));
    }
    payload
}

#[test]
fn a_collision_leaves_the_preexisting_slice_policy_and_identity_intact() {
    if !super::super::available() {
        return;
    }
    let slice = Slice::for_run(&fastgate_base::RunId::new("monitor-collision").expect("run ID"));
    let first = slice
        .create("first-creation", 256 << 20, 100)
        .expect("first unit");
    let newer = slice.create("conflicting-creation", 64 << 20, 10);
    let initial = bind_live(&slice, &first);
    let after = slice.bind_ownership(&first);
    let max = super::super::read_memory_limit(&slice.dir, "memory.max");
    let stopped = slice.stop_owned(&first, false);
    assert!(newer.is_err(), "duplicate creation succeeded");
    assert_eq!(after.expect("original owner"), initial);
    assert_eq!(max, Ok(256 << 20));
    stopped.expect("the original unit can be stopped");
}
