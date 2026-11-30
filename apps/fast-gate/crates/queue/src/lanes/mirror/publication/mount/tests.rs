use super::*;
use crate::lanes::mirror::tests::fixture;
use crate::lanes::{LaneJournal, Mirror, Snapshot, Source};
use std::ffi::OsStr;
use std::fs::File;
use std::num::NonZeroU64;

#[test]
#[ignore = "requires an approved unprivileged FUSE mount"]
fn retirement_reconciles_a_detached_mount_and_retries_a_transient_observation() {
    let (temp, lane, mut pins, owner) = fixture();
    let parent = File::open(temp.path()).unwrap();
    let control = tempfile::tempdir_in(temp.path()).unwrap();
    let root = RootIdentity::durable(File::open(control.path()).unwrap()).unwrap();
    let controller = LaneJournal::open(control.path(), root, &lane).unwrap();
    let mut mirror = Mirror::create_unclaimed(lane, &parent, OsStr::new("stage")).unwrap();
    let generation = pins.begin_write(owner).unwrap();
    let snapshot = Snapshot::new([(
        "input".into(),
        Source::File {
            bytes: b"fixture",
            executable: false,
        },
    )])
    .unwrap();
    mirror.prepare(&generation, &snapshot).unwrap();
    let tree = mirror
        .freeze_source(&generation, NonZeroU64::new(32).unwrap())
        .unwrap();
    let plan = MountIntent::plan(temp.path()).unwrap();
    let mut first = Mount::publish(ReadOnlySource::new(tree.clone()), &plan).unwrap();
    let mut retired = plan.claim().unwrap();
    retired.provider = Some(first.identity().mount);
    first.retire().unwrap();
    drop(first);

    let mut replacement = Mount::publish(ReadOnlySource::new(tree.clone()), &plan).unwrap();
    assert_ne!(retired.provider, Some(replacement.identity().mount));
    assert_eq!(
        recover_mount(controller.locked_root(), &retired, plan.label())
            .unwrap_err()
            .raw_os_error(),
        Some(Errno::STALE.raw_os_error())
    );
    assert_eq!(
        std::fs::read(plan.path().join("input")).unwrap(),
        b"fixture"
    );
    replacement.retire().unwrap();

    for detached in [true, false] {
        let plan = MountIntent::plan(temp.path()).unwrap();
        let mut mount = Mount::publish(ReadOnlySource::new(tree.clone()), &plan).unwrap();
        if detached {
            mount
                .retire_with(Mountpoint::observe, |path| {
                    helper::unmount(path)?;
                    Err(Errno::IO.into())
                })
                .unwrap();
        } else {
            retry_when_observation_fails(&mut mount);
        }
        mount.retire().unwrap();
        plan.verify_absent().unwrap();
    }
}

fn retry_when_observation_fails(mount: &mut Mount) {
    let mut queries = 0;
    let first = mount.retire_with(
        |location| {
            queries += 1;
            if queries == 2 {
                Err(Errno::AGAIN.into())
            } else {
                location.observe()
            }
        },
        |_| Err(Errno::IO.into()),
    );
    assert_eq!(
        first.unwrap_err().raw_os_error(),
        Some(Errno::AGAIN.raw_os_error())
    );
    assert_eq!(
        mount.location.observe().unwrap(),
        Some(mount.identity().mount)
    );
    assert!(mount.verify_name().is_err());
    mount.retire().unwrap();
}
