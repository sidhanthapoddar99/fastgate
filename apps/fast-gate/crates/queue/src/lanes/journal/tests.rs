use super::*;
use crate::lanes::{LaneId, LanePins, Mirror, MountIntent, Snapshot, Source, SourceIntent};
use crate::store::{LaunchRecord, Stage, Store};
use fast_gate_home::ProjectId;
use std::ffi::OsStr;
use std::num::NonZeroU64;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

fn private_tempdir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap()
}

fn lane() -> LaneId {
    LaneId {
        project: ProjectId::explicit("journal-fixture").unwrap(),
        slot: 0,
    }
}

fn owner() -> Owner {
    Owner {
        epoch: RunId::new("test-epoch").unwrap(),
        generation: 1,
        writer: Registration {
            run: RunId::new("lane-writer").unwrap(),
            seq: 7,
        },
    }
}

fn journal(control: &Path) -> LaneJournal {
    let identity = RootIdentity::read(File::open(control).unwrap()).unwrap();
    LaneJournal::open(control, identity, &lane()).unwrap()
}

fn launch(store: &Store, writer: &Registration, stage: Stage) {
    let admission = store.admission().unwrap();
    let mut record = LaunchRecord::admitted();
    record.registered = Some(writer.seq);
    record.stage = stage;
    store
        .write_launch(&admission, &writer.run, &record)
        .unwrap();
}

fn stage(root: &Path, name: &str) -> Object {
    Object {
        nonce: RunId::generate(),
        parent: root.into(),
        parent_identity: RootIdentity::read(File::open(root).unwrap()).unwrap(),
        name: name.into(),
        kind: Kind::Stage,
        bound: None,
        provider: None,
        temporary_name: None,
    }
}

#[test]
fn generation_and_mount_writes_do_not_scale_with_staging_inventory() {
    let control = private_tempdir();
    let payload = private_tempdir();
    let mut journal = journal(control.path());
    let mut live = owner();
    journal.begin(None, live.clone()).unwrap();
    let stage = stage(payload.path(), "stage");
    journal.reserve(&live, [("stage".into(), stage)]).unwrap();
    let root = payload.path().join("stage");
    std::fs::create_dir(&root).unwrap();
    let root_id = RootIdentity::read(File::open(&root).unwrap()).unwrap();
    journal.bind(&live, "stage", root_id).unwrap();

    let mut sizes = Vec::new();
    for count in [583, 6_431] {
        let inventory = (0..count)
            .map(|index| {
                (
                    format!("data/source-{index:05}.rs").into(),
                    Child {
                        previous: Some(root_id),
                        create: None,
                    },
                )
            })
            .collect();
        journal.stage(&live, inventory).unwrap();
        let previous = live.clone();
        live.generation += 1;
        journal.begin(Some(&previous), live.clone()).unwrap();
        let plan = MountIntent::plan(payload.path()).unwrap();
        journal
            .reserve(&live, [(plan.label().into(), plan.claim().unwrap())])
            .unwrap();
        let hot = std::fs::metadata(control.path().join(RECORD))
            .unwrap()
            .len();
        let staged = std::fs::metadata(control.path().join(STAGE_INVENTORY))
            .unwrap()
            .len();
        println!(
            "{count} staged entries, generation and mount record {hot} B, staging inventory {staged} B"
        );
        sizes.push((hot, staged));
        journal.removed(&live, plan.label()).unwrap();
    }
    assert!(sizes.iter().all(|(hot, _)| *hot < 2 * 1024));
    assert!(sizes[0].0.abs_diff(sizes[1].0) < 32);
    assert!(sizes[1].1 > sizes[0].1 * 10);
}

#[test]
fn mount_base_replays_creation_before_capture_and_cleanup_before_ack() {
    let control = tempfile::tempdir().unwrap();
    let payload = private_tempdir();
    let queue = tempfile::tempdir().unwrap();
    let store = Store::at(queue.path()).unwrap();
    let owner = owner();
    launch(&store, &owner.writer, Stage::Admitted);
    let reader = Registration {
        run: RunId::new("lane-reader").unwrap(),
        seq: 8,
    };
    launch(&store, &reader, Stage::Running);
    let mut before = journal(control.path());
    before.begin(None, owner.clone()).unwrap();
    before.reader(&owner, &reader, true).unwrap();
    let live = MountIntent::plan(payload.path()).unwrap();
    let cleaned = MountIntent::plan(payload.path()).unwrap();
    before
        .reserve(
            &owner,
            [
                (&live, live.claim().unwrap()),
                (&cleaned, cleaned.claim().unwrap()),
            ]
            .map(|(mount, intent)| (mount.label().into(), intent)),
        )
        .unwrap();
    std::fs::create_dir(live.path()).unwrap();
    std::fs::create_dir(cleaned.path()).unwrap();
    std::fs::remove_dir(cleaned.path()).unwrap();
    drop(before);
    let mut recovery = journal(control.path());
    assert_eq!(recovery.active(), Some(&owner));
    assert_eq!(
        recovery.recover(&store).unwrap_err().raw_os_error(),
        Some(Errno::BUSY.raw_os_error())
    );
    assert!(live.path().exists());
    launch(&store, &reader, Stage::Ended);
    recovery.recover(&store).unwrap();
    assert!(recovery.active().is_none());
    assert!(!live.path().exists());
    assert!(!cleaned.path().exists());
}

#[test]
fn stage_root_and_child_prepare_cuts_are_owned_after_reopen() {
    let control = tempfile::tempdir().unwrap();
    let payload = private_tempdir();
    let queue = tempfile::tempdir().unwrap();
    let store = Store::at(queue.path()).unwrap();
    let owner = owner();
    launch(&store, &owner.writer, Stage::Admitted);
    for child_created in [true, false] {
        let mut before = journal(control.path());
        before.begin(None, owner.clone()).unwrap();
        before
            .reserve(&owner, [("stage".into(), stage(payload.path(), "stage"))])
            .unwrap();
        let root = payload.path().join("stage");
        std::fs::create_dir(&root).unwrap();
        if child_created {
            let physical = RootIdentity::read(File::open(&root).unwrap()).unwrap();
            before.bind(&owner, "stage", physical).unwrap();
            before
                .stage(
                    &owner,
                    [(
                        "pending".into(),
                        Child {
                            previous: None,
                            create: Some(Kind::File),
                        },
                    )]
                    .into(),
                )
                .unwrap();
            std::fs::write(root.join("pending"), b"partial").unwrap();
        }
        drop(before);
        let mut recovery = journal(control.path());
        prove_foreign_survives(&mut recovery, &store, &root);
        recovery.recover(&store).unwrap();
        assert!(!root.exists());
        assert!(recovery.active().is_none());
    }
}

fn prove_foreign_survives(journal: &mut LaneJournal, store: &Store, root: &Path) {
    let foreign = root.join("foreign");
    std::fs::write(&foreign, b"sentinel").unwrap();
    assert!(journal.recover(store).is_err());
    assert_eq!(std::fs::read(&foreign).unwrap(), b"sentinel");
    std::fs::remove_file(foreign).unwrap();
}

#[test]
#[ignore = "requires an approved unprivileged FUSE mount"]
fn abandoned_published_mount_is_recovered_from_another_process() {
    let root = tempfile::tempdir().unwrap();
    let control = root.path().join("control");
    let payload = root.path().join("payload");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&control)
        .unwrap();
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&payload)
        .unwrap();
    let store = Store::at(&root.path().join("queue")).unwrap();
    let owner = owner();
    launch(&store, &owner.writer, Stage::Running);
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "lanes::journal::tests::publish_and_exit_fixture",
            "--ignored",
        ])
        .env_clear()
        .env("FAST_GATE_TEST_LANE", root.path())
        .status()
        .unwrap();
    assert!(status.success());
    let identity = RootIdentity::read(File::open(&control).unwrap()).unwrap();
    let next = RunId::new("next-controller").unwrap();
    assert!(LanePins::open(lane(), next.clone(), &control, identity).is_err());
    let mut recovery = journal(&control);
    assert_eq!(recovery.active(), Some(&owner));
    assert_eq!(std::fs::read_dir(&payload).unwrap().count(), 2);
    assert_eq!(
        recovery.recover(&store).unwrap_err().raw_os_error(),
        Some(Errno::BUSY.raw_os_error())
    );
    launch(&store, &owner.writer, Stage::Ended);
    recovery.recover(&store).unwrap();
    assert!(recovery.active().is_none());
    assert_eq!(std::fs::read_dir(&payload).unwrap().count(), 0);
    drop(recovery);
    let mut reopened = LanePins::open(lane(), next, &control, identity).unwrap();
    let successor = Registration {
        run: owner.writer.run,
        seq: owner.writer.seq + 1,
    };
    assert!(reopened.begin_write(successor).is_ok());
}

#[test]
#[ignore = "run under the abandoned publication fixture"]
fn publish_and_exit_fixture() {
    let root = PathBuf::from(std::env::var_os("FAST_GATE_TEST_LANE").unwrap());
    let control = root.join("control");
    let payload = root.join("payload");
    let identity = RootIdentity::read(File::open(&control).unwrap()).unwrap();
    let owner = owner();
    let mut pins = LanePins::open(lane(), owner.epoch, &control, identity).unwrap();
    let generation = pins.begin_write(owner.writer.clone()).unwrap();
    let parent = File::open(&payload).unwrap();
    let mut mirror = Mirror::create(
        &mut pins,
        (&generation, &owner.writer),
        &parent,
        OsStr::new("stage"),
    )
    .unwrap();
    let snapshot = Snapshot::new([(
        "input".into(),
        Source::File {
            bytes: b"protected",
            executable: false,
        },
    )])
    .unwrap();
    mirror.prepare(&generation, &snapshot).unwrap();
    let intent = SourceIntent {
        manifest: snapshot.manifest().digest(),
        policy: [1; 32],
        logical_root: "/source".into(),
    };
    pins.expect_source(&generation, &owner.writer, intent)
        .unwrap();
    let plan = MountIntent::plan(&payload).unwrap();
    let cap = NonZeroU64::new(64).unwrap();
    let published = mirror
        .publish(
            &mut pins,
            (&generation, &owner.writer),
            &plan,
            Path::new("/source"),
            [1; 32],
            cap,
        )
        .unwrap();
    assert_eq!(
        std::fs::read(plan.path().join("input")).unwrap(),
        b"protected"
    );
    drop(published);
    std::process::exit(0);
}
