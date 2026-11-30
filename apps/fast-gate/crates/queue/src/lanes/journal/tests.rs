use super::*;
use crate::lanes::{LaneId, LanePins, Mirror, MountIntent, Snapshot, Source, SourceIntent};
use crate::store::{LeaseFile, Store};
use fast_gate_home::ProjectId;
use std::ffi::OsStr;
use std::num::NonZeroU64;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

mod birth;
mod startup;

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
            ledger_root: None,
        },
    }
}

fn journal(control: &Path) -> LaneJournal {
    let identity = RootIdentity::read(File::open(control).unwrap()).unwrap();
    LaneJournal::open(control, identity, &lane()).unwrap()
}

fn queue_lease(store: &Store, writer: &Registration) -> LeaseFile {
    use crate::model::{Ask, Class, FORMAT, Grant, Lease, Priority, Ticket, Who};
    let ticket = Ticket {
        format: FORMAT,
        run: writer.run.clone(),
        who: Who {
            project: "fixture".into(),
            worktree: "/fixture".into(),
            target: "target".into(),
            class: Class::Edit,
            priority: Priority::Normal,
            pid: 1,
            pid_start: 1,
            boot_id: None,
        },
        ask: Ask {
            threads_min: 1,
            threads_max: 1,
            memory_request: None,
            memory: 16,
            temp: None,
            slots: Default::default(),
            locks: Default::default(),
            alone: false,
        },
        cap: Default::default(),
        checkout_cap: Default::default(),
        bounds: Vec::new(),
        disk: None,
        asked_at_ms: 0,
        seq: writer.seq,
        ledger_root: None,
        output_bindings: Default::default(),
        registered_tick: None,
        deadline_tick: None,
        policy: None,
        parent: None,
        needs: Vec::new(),
    };
    let lease = Lease {
        ticket,
        grant: Grant {
            threads: 1,
            memory: 16,
            at_ms: 0,
            order: None,
        },
        kept: None,
    };
    store
        .write_lease(&store.admission().unwrap(), &lease)
        .unwrap()
}

fn archived_successor(store: &Store, writer: &Registration) -> LeaseFile {
    let lease = queue_lease(store, writer);
    let path = lease.path().to_owned();
    lease.release().unwrap();
    let lock = store.admission().unwrap();
    let dead = store.scan().unwrap().dead;
    assert!(dead.contains(&path));
    store.reclaim(&lock, &dead).unwrap();
    drop(lock);
    assert!(store.launch_record(&writer.run).unwrap().is_none());
    queue_lease(
        store,
        &Registration {
            run: writer.run.clone(),
            seq: writer.seq + 1,
            ledger_root: None,
        },
    )
}

#[test]
fn replay_stays_pinned_after_archive_and_run_name_reuse() {
    let directory = private_tempdir();
    let control = private_tempdir();
    let store = Store::at(&directory.path().join("queue")).unwrap();
    let owner = owner();
    let reader = Registration {
        run: RunId::new("actual-reader").unwrap(),
        seq: 8,
        ledger_root: None,
    };
    let _new_writer = archived_successor(&store, &owner.writer);
    let _new_reader = archived_successor(&store, &reader);
    let mut live = journal(control.path());
    live.begin(None, owner.clone()).unwrap();
    live.reader(&owner, &reader, true).unwrap();
    let path = directory.path().join("owned-cgroup");
    std::fs::create_dir(&path).unwrap();
    let identity = RootIdentity::read(File::open(&path).unwrap()).unwrap();
    std::fs::write(path.join("cgroup.events"), "populated 1\n").unwrap();
    live.change(|record| {
        record.scopes.push(liveness::ScopePin {
            registration: reader.clone(),
            path: path.clone(),
            ownership: crate::scope::SliceOwnership::Owned {
                device: identity.device,
                inode: identity.inode,
                invocation: "fixture".into(),
            },
        });
        Ok(())
    })
    .unwrap();
    for count in [1, 0] {
        std::fs::write(path.join("cgroup.events"), format!("populated {count}\n")).unwrap();
        assert_eq!(
            live.reader(&owner, &reader, false)
                .unwrap_err()
                .raw_os_error(),
            Some(Errno::BUSY.raw_os_error())
        );
    }
    std::fs::write(path.join("cgroup.events"), "populated 1\n").unwrap();
    drop(live);
    let mut replay = journal(control.path());
    assert_eq!(
        replay.recover().unwrap_err().raw_os_error(),
        Some(Errno::BUSY.raw_os_error())
    );
    std::fs::write(path.join("cgroup.events"), "populated 0\n").unwrap();
    let stalled = crate::scope::with_stalled_counter(|| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(200);
        crate::bounded_io::within(Some(deadline), || replay.recover())
    });
    assert!(
        stalled
            .unwrap_err()
            .to_string()
            .contains("read deadline elapsed")
    );
    assert!(replay.active().is_some());
    assert_eq!(
        replay.recover().unwrap_err().raw_os_error(),
        Some(Errno::BUSY.raw_os_error())
    );
    std::fs::remove_file(path.join("cgroup.events")).unwrap();
    std::fs::remove_dir(path).unwrap();
    replay.recover().unwrap();
    assert!(replay.active().is_none());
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
fn mount_replay_requires_an_exact_bound_base_and_retries_absence() {
    let control = private_tempdir();
    let payload = private_tempdir();
    let owner = owner();
    let mut before = journal(control.path());
    before.begin(None, owner.clone()).unwrap();
    let owned = MountIntent::plan(payload.path()).unwrap();
    let collision = MountIntent::plan(payload.path()).unwrap();
    let removed = MountIntent::plan(payload.path()).unwrap();
    let plans = [&owned, &collision, &removed];
    before
        .reserve(
            &owner,
            plans.map(|mount| (mount.label().into(), mount.claim().unwrap())),
        )
        .unwrap();
    std::fs::create_dir(owned.path()).unwrap();
    before
        .bind(
            &owner,
            owned.label(),
            RootIdentity::read(File::open(owned.path()).unwrap()).unwrap(),
        )
        .unwrap();
    std::fs::create_dir(collision.path()).unwrap();
    std::fs::create_dir(removed.path()).unwrap();
    std::fs::remove_dir(removed.path()).unwrap();
    drop(before);

    let mut recovery = journal(control.path());
    assert!(recovery.recover().is_err());
    assert!(collision.path().is_dir());
    assert_eq!(recovery.active(), Some(&owner));
    let foreign = payload.path().join("foreign");
    std::fs::rename(collision.path(), &foreign).unwrap();
    recovery.recover().unwrap();
    assert!(foreign.is_dir());
    assert!(!owned.path().exists());
    assert!(!removed.path().exists());
    assert!(recovery.active().is_none());
}

#[test]
fn stage_root_with_a_reserved_name_is_not_adopted() {
    let control = private_tempdir();
    let payload = private_tempdir();
    let owner = owner();
    let mut before = journal(control.path());
    before.begin(None, owner.clone()).unwrap();
    let name = format!(".stage-{}", fresh_nonce().unwrap());
    before
        .reserve(&owner, [("stage".into(), stage(payload.path(), &name))])
        .unwrap();
    let root = payload.path().join(name);
    std::fs::create_dir(&root).unwrap();
    drop(before);
    let mut recovery = journal(control.path());
    assert!(recovery.recover().is_err());
    assert!(root.is_dir());
    assert_eq!(recovery.active(), Some(&owner));
}

#[test]
fn staged_child_replay_uses_bound_nonce_or_final_identity() {
    for (initial, kind) in [
        (true, "file"),
        (true, "dir"),
        (true, "link"),
        (false, "file"),
        (false, "dir"),
        (false, "link"),
    ] {
        staged_child_cut(initial, kind);
    }
}

fn staged_child_cut(initial: bool, kind: &str) {
    let control = private_tempdir();
    let payload = private_tempdir();
    let owner = owner();
    let mut before = journal(control.path());
    before.begin(None, owner.clone()).unwrap();
    let root = payload.path().join("stage");
    before
        .reserve(&owner, [("stage".into(), stage(payload.path(), "stage"))])
        .unwrap();
    std::fs::create_dir(&root).unwrap();
    before
        .bind(
            &owner,
            "stage",
            RootIdentity::read(File::open(&root).unwrap()).unwrap(),
        )
        .unwrap();
    let next = root.join("item");
    let old = if initial {
        None
    } else {
        create_fixture_entry(&next, kind);
        let fd = crate::lanes::fs::entry(File::open(&root).unwrap(), OsStr::new("item")).unwrap();
        let id = RootIdentity::read(fd).unwrap();
        std::fs::rename(&next, payload.path().join("predecessor")).unwrap();
        Some(id)
    };
    let name = PathBuf::from(format!(".lane-child-{}", fresh_nonce().unwrap()));
    let pending = root.join(&name);
    let entry = |identity| {
        [(
            "item".into(),
            Child {
                previous: old,
                create: Some(ChildClaim {
                    name: name.clone(),
                    identity,
                }),
            },
        )]
        .into()
    };
    before.stage(&owner, entry(None)).unwrap();
    create_fixture_entry(&pending, kind);
    create_fixture_entry(&next, kind);
    drop(before);
    let mut recovery = journal(control.path());
    assert!(recovery.recover().is_err());
    assert!(pending.symlink_metadata().is_ok() && next.symlink_metadata().is_ok());
    let pending_id = RootIdentity::read(
        crate::lanes::fs::entry(File::open(&root).unwrap(), name.as_os_str()).unwrap(),
    )
    .unwrap();
    recovery.stage(&owner, entry(Some(pending_id))).unwrap();
    assert!(recovery.recover().is_err());
    assert!(pending.symlink_metadata().is_ok());
    std::fs::rename(&next, payload.path().join("foreign")).unwrap();
    recovery.recover().unwrap();
    assert!(!root.exists());
    assert!(payload.path().join("foreign").symlink_metadata().is_ok());
}

fn create_fixture_entry(path: &Path, kind: &str) {
    match kind {
        "dir" => std::fs::create_dir(path).unwrap(),
        "link" => std::os::unix::fs::symlink("missing", path).unwrap(),
        _ => std::fs::write(path, b"fixture").unwrap(),
    }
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
    let _new_queue_lease = archived_successor(&store, &owner.writer);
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
    recovery.recover().unwrap();
    assert!(recovery.active().is_none());
    assert_eq!(std::fs::read_dir(&payload).unwrap().count(), 0);
    drop(recovery);
    let mut reopened = LanePins::open(lane(), next, &control, identity).unwrap();
    let successor = Registration {
        run: owner.writer.run,
        seq: owner.writer.seq + 1,
        ledger_root: None,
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
