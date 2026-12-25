use super::super::testing::{bind_live, fixture_command, start_in_scope, start_payload};
use super::*;
use crate::isolation::systemd::cgroup::manager::user_command;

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
    let error = slice
        .stop_from(
            &SliceOwnership::submitting("lost-reply"),
            "LoadState=not-found\nJob=\n",
            client::deadline(),
            true,
            |_, _, _, _| panic!("no verified invocation to signal"),
        )
        .expect_err("the absent unit does not prove the create never took effect");
    assert_eq!(error.stage, RetirementStage::Submission);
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
    assert_eq!(stop(&owner, &fields), Ok(()));
    let successor = fields.replace(invocation, "fedcba9876543210fedcba9876543210");
    assert!(stop(&owner, &successor).is_err());
    // The manager answered while its own removal, or another collector's, was still under way.
    let answered = fields.replace("ActiveState=inactive", "ActiveState=active");
    assert_eq!(stop(&owner, &answered), Ok(()));
    assert_eq!(
        stop(&owner, &answered.replace("Job=\n", "Job=17\n")),
        Ok(())
    );
    // Another cgroup at the same name is not the recorded one, and says nothing about it.
    std::fs::create_dir(&slice.dir).expect("another cgroup at the name");
    let other = SliceOwnership::Owned {
        device: stat.st_dev,
        inode: 1,
        invocation: invocation.to_owned(),
    };
    assert!(stop(&other, &answered).is_err());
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

/// The limit of a live slice goes up in the kernel, and the manager keeps the new number: it would
/// write its own again at its next reload. The line of a gate, above which the kernel slows it down,
/// goes up as well.
#[test]
fn a_live_slice_gets_a_higher_memory_limit() {
    if !cgroup::manager::available() {
        return;
    }
    raises_its_limit("raised-limit", super::super::MemoryHigh::Unlimited);
    raises_its_limit("raised-gate", super::super::MemoryHigh::Gate);
}

fn raises_its_limit(run: &str, high: super::super::MemoryHigh) {
    let slice = Slice::for_run(&fastgate_base::RunId::new(run).expect("run ID"));
    let owner = slice
        .create_limited("raised", 256 << 20, 100, high)
        .expect("a slice");
    let owner = bind_live(&slice, &owner);
    let mut payload = start_payload(&slice);
    let raised = slice.raise_memory(512 << 20, &mut Default::default(), client::deadline());
    let kernel = std::fs::read_to_string(slice.dir.join("memory.max"));
    let line = high.verify(&slice.dir);
    let kept = (slice.allows(256 << 20), slice.allows(513 << 20));
    let mut show = user_command("systemctl");
    show.args([
        "--user",
        "show",
        "--property=MemoryMax",
        "--value",
        &slice.name,
    ]);
    let manager = show.output().expect("ask the manager").stdout;
    slice.stop_owned(&owner, false).expect("retire the slice");
    let _ = payload.wait();
    assert_eq!(raised, Ok(true));
    assert_eq!(line, Ok(()));
    assert_eq!(kept, (true, false));
    assert_eq!(kernel.expect("a limit").trim(), (512 << 20).to_string());
    assert_eq!(String::from_utf8_lossy(&manager).trim(), "536870912");
}

/// The launcher's scope has a limit of its own inside the slice's. A command that needs more than
/// the first limit lives once both are up, and would be killed under either old one.
#[test]
fn a_command_in_the_scope_may_use_the_higher_limit() {
    if !cgroup::manager::available() {
        return;
    }
    const FIRST: u64 = 64 << 20;
    let slice = Slice::for_run(&fastgate_base::RunId::new("raised-scope").expect("run ID"));
    let owner = slice.create("raised", FIRST, 100).expect("a slice");
    let owner = bind_live(&slice, &owner);
    let holds = "read go; held=$(head -c 160000000 /dev/zero | tr '\\0' x); echo ${#held}";
    let command = ["/bin/bash".into(), "-c".into(), holds.into()];
    let child = start_in_scope(&slice, &command, Some(FIRST));
    let raised = slice.raise_memory(1 << 30, &mut Default::default(), client::deadline());
    let scope = std::fs::read_to_string(slice.dir.join(&slice.scope).join("memory.max"));
    let ended = end_with_input(child, b"go\n");
    slice.stop_owned(&owner, false).expect("retire the slice");
    assert_eq!(raised, Ok(true));
    assert_eq!(scope.expect("a limit").trim(), (1_u64 << 30).to_string());
    assert!(ended.success(), "{ended}");
}

fn end_with_input(mut child: std::process::Child, input: &[u8]) -> std::process::ExitStatus {
    use std::io::Write;
    let mut pipe = child.stdin.take().expect("a pipe");
    pipe.write_all(input).expect("the command reads");
    drop(pipe);
    child.wait().expect("the command ends")
}

#[test]
fn first_bind_refuses_a_replacement_after_reading_manager_properties() {
    if !cgroup::manager::available() {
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
    slice
        .stop_owned(&second_bound, false)
        .expect("retire replacement");

    assert_eq!(
        verified.expect("verified ownership and pressure").0,
        first_bound
    );
    assert!(matches!(
        bad_pressure,
        Err(why) if why.contains("did not apply ManagedOOMMemoryPressure=kill")
    ));
    assert!(matches!(result, Err(why) if why.contains("changed before pinning")));
}

#[test]
fn a_replacement_after_the_stop_pin_keeps_its_payload() {
    if !cgroup::manager::available() {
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
                crate::isolation::systemd::scope::retire_invocation(invocation, deadline).is_err();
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

fn replace_for_stop_test(slice: &Slice) -> (SliceOwnership, std::process::Child) {
    fixture_command(slice, "stop");
    let new = slice
        .create("after-stop", 256 << 20, 100)
        .expect("replacement");
    (bind_live(slice, &new), start_payload(slice))
}

#[test]
fn a_collision_leaves_the_preexisting_slice_policy_and_identity_intact() {
    if !cgroup::manager::available() {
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
