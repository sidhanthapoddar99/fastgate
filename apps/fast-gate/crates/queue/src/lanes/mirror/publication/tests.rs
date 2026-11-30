mod listings;
mod recovery;

use super::*;
use crate::lanes::mirror::tests::fixture;
use crate::lanes::{Snapshot, Source};
use std::ffi::OsStr;
use std::fs::{self, File, FileTimes};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const STAMP: Duration = Duration::new(1_700_000_000, 123_456_789);
const CAP: NonZeroU64 = NonZeroU64::new(1 << 20).unwrap();
const VIEW: &str = "/lane-source";

fn file(path: &str, bytes: &'static [u8]) -> (PathBuf, Source<'static>) {
    (
        path.into(),
        Source::File {
            bytes,
            executable: true,
        },
    )
}

#[test]
fn source_root_cannot_overlap_the_launchers_shm() {
    for path in [
        "/",
        "/dev",
        "/dev/shm",
        "/dev/shm/source",
        "/work/../source",
        "/work//source",
        "source",
    ] {
        assert!(validate_logical_root(Path::new(path)).is_err(), "{path}");
    }
    validate_logical_root(Path::new(VIEW)).unwrap();
}

#[test]
fn frozen_bytes_are_sealed_and_use_the_verified_limit() {
    let (_temp, lane, mut pins, grant) = fixture();
    let temp = tempfile::tempdir().unwrap();
    let parent = File::open(temp.path()).unwrap();
    let mut mirror = Mirror::create_unclaimed(lane, &parent, OsStr::new("stage")).unwrap();
    let generation = pins.begin_write(grant).unwrap();
    let snapshot = Snapshot::new([file("keep", b"anchor")]).unwrap();
    mirror.prepare(&generation, &snapshot).unwrap();
    let Contents::Prepared(_, manifest) = &mirror.contents else {
        panic!("mirror did not prepare");
    };
    let err = FrozenTree::capture(&mirror.root.fd, manifest, &mirror.inventory, 2)
        .err()
        .unwrap();
    assert_eq!(err.raw_os_error(), Some(Errno::FBIG.raw_os_error()));
    let frozen = FrozenTree::capture(&mirror.root.fd, manifest, &mirror.inventory, 20).unwrap();
    use std::os::unix::fs::FileExt;
    assert_eq!(
        frozen
            .archive
            .write_at(b"changed", 0)
            .unwrap_err()
            .raw_os_error(),
        Some(Errno::PERM.raw_os_error())
    );
    assert!(frozen.archive.set_len(0).is_err());
}

#[test]
#[ignore = "requires an approved unprivileged FUSE mount and Bubblewrap"]
fn protected_fuse_publication_preserves_times_and_enters_with_private_shm() {
    let (temp, lane, mut pins, mut grant) = fixture();
    let parent = File::open(temp.path()).unwrap();
    let mut mirror = Mirror::create_unclaimed(lane, &parent, OsStr::new("stage")).unwrap();
    let first = pins.begin_write(grant.clone()).unwrap();
    let initial = Snapshot::new([
        file("keep", b"anchor"),
        file("change", b"A"),
        file("sub/kept", b"nested"),
        ("link".into(), Source::Symlink(Path::new("change"))),
        file("old", b"stale"),
    ])
    .unwrap();
    mirror.prepare(&first, &initial).unwrap();
    let stage = temp.path().join("stage");
    for name in ["keep", "change"] {
        File::open(stage.join(name))
            .unwrap()
            .set_times(FileTimes::new().set_modified(UNIX_EPOCH + STAMP))
            .unwrap();
    }
    expect_snapshot(&mut pins, &first, &grant, &initial);
    let mut other =
        Mirror::create_unclaimed(first.lane().clone(), &parent, OsStr::new("other")).unwrap();
    let conflicting = Snapshot::new([file("change", b"unexpected")]).unwrap();
    other.prepare(&first, &conflicting).unwrap();
    assert!(
        other
            .publish(
                &mut pins,
                (&first, &grant),
                &MountIntent::plan(temp.path()).unwrap(),
                Path::new(VIEW),
                [11; 32],
                CAP
            )
            .is_err()
    );
    let mut pub_a = mirror
        .publish(
            &mut pins,
            (&first, &grant),
            &MountIntent::plan(temp.path()).unwrap(),
            Path::new(VIEW),
            [11; 32],
            CAP,
        )
        .unwrap();
    rejects_alternative_providers(&pub_a, &other, &pins, &first, &grant, temp.path());
    assert_eq!(
        pub_a.retire(&mut pins).unwrap_err().raw_os_error(),
        Some(Errno::BUSY.raw_os_error())
    );
    let wrong = Registration {
        seq: grant.seq + 1,
        ..grant.clone()
    };
    assert!(pub_a.claim(&pins, &wrong).is_err());
    exercise_a(&pub_a, &pins, &grant, &stage);

    let reader = Registration {
        run: crate::RunId::new("reader").unwrap(),
        seq: 3,
        ledger_root: None,
    };
    pins.publish(&first, &grant, [reader.run.clone()]).unwrap();
    assert!(pub_a.claim(&pins, &reader).is_err());
    pins.start_reader(&first, reader.clone()).unwrap();
    assert_eq!(pub_a.claim(&pins, &reader).unwrap().registration(), &reader);
    let held_file = open_source_file(&pub_a, &pins, &reader, "keep");
    pins.reader_retired(&first, &reader).unwrap();
    pins.begin_retirement(&first).unwrap();
    assert!(pub_a.retire(&mut pins).is_err());
    assert!(pins.finish_retirement(&first).is_err());
    drop(held_file);
    pub_a.retire(&mut pins).unwrap();
    pins.finish_retirement(&first).unwrap();
    grant.seq += 1;
    let second = pins.begin_write(grant.clone()).unwrap();
    let b = Snapshot::new([
        file("keep", b"anchor"),
        file("change", b"B"),
        ("link".into(), Source::Symlink(Path::new("change"))),
    ])
    .unwrap();
    mirror.prepare(&second, &b).unwrap();
    expect_snapshot(&mut pins, &second, &grant, &b);
    let mut pub_b = mirror
        .publish(
            &mut pins,
            (&second, &grant),
            &MountIntent::plan(temp.path()).unwrap(),
            Path::new(VIEW),
            [11; 32],
            CAP,
        )
        .unwrap();
    assert!(pub_a.claim(&pins, &grant).is_err());
    exercise_b(&pub_b, &pins, &grant);
    pins.publish(&second, &grant, []).unwrap();
    pins.begin_retirement(&second).unwrap();
    pub_b.retire(&mut pins).unwrap();
    pins.finish_retirement(&second).unwrap();
}

fn expect_snapshot(
    pins: &mut LanePins,
    generation: &Generation,
    owner: &Registration,
    snapshot: &Snapshot<'_>,
) {
    pins.expect_source(
        generation,
        owner,
        SourceIntent {
            manifest: snapshot.manifest().digest(),
            policy: [11; 32],
            logical_root: VIEW.into(),
        },
    )
    .unwrap();
}

#[test]
#[ignore = "requires an approved unprivileged FUSE mount"]
fn next_writer_waits_for_provider_retirement_and_reuses_the_sealed_pack() {
    let (temp, _, mut pins, owner) = fixture();
    let parent = File::open(temp.path()).unwrap();
    let a = pins.begin_write(owner.clone()).unwrap();
    let mut mirror = Mirror::create(&mut pins, (&a, &owner), &parent, OsStr::new("stage")).unwrap();
    let initial = Snapshot::new([file("change", b"A")]).unwrap();
    mirror.prepare(&a, &initial).unwrap();
    expect_snapshot(&mut pins, &a, &owner, &initial);
    let cached = mirror
        .capture_cache_source(
            CacheSourceUse::Eligible {
                view_policy: [11; 32],
            },
            &pins,
            (&a, &owner),
            CAP,
        )
        .unwrap()
        .unwrap();
    let mut active = cached
        .publish(
            &mut pins,
            &owner,
            &MountIntent::plan(temp.path()).unwrap(),
            Path::new(VIEW),
        )
        .unwrap();
    let held_file = open_source_file(&active, &pins, &owner, "change");
    pins.publish(&a, &owner, []).unwrap();
    let next = Registration {
        seq: owner.seq + 1,
        ..owner
    };
    assert_eq!(
        pins.begin_write(next.clone()),
        Err(crate::lanes::PinError::Busy)
    );
    assert!(active.retire(&mut pins).is_err());
    assert_eq!(
        pins.begin_write(next.clone()),
        Err(crate::lanes::PinError::Busy)
    );
    drop(held_file);
    active.retire(&mut pins).unwrap();

    let b = pins.begin_write(next.clone()).unwrap();
    advance_and_evict(&mut mirror, cached, &mut pins, (&b, &next), temp.path());
}

#[test]
#[ignore = "requires an approved unprivileged FUSE mount"]
fn managed_cargo_binds_the_cwd_and_manifest_to_its_granted_source() {
    use crate::lanes::ManagedCargo;
    use std::ffi::OsString;

    let (temp, lane, mut pins, owner) = fixture();
    let parent = File::open(temp.path()).unwrap();
    let mut mirror = Mirror::create_unclaimed(lane, &parent, OsStr::new("stage")).unwrap();
    let generation = pins.begin_write(owner.clone()).unwrap();
    let a = Snapshot::new([file(
        "Cargo.toml",
        b"[package]\nname='a'\nversion='0.1.0'\n",
    )])
    .unwrap();
    mirror.prepare(&generation, &a).unwrap();
    expect_snapshot(&mut pins, &generation, &owner, &a);
    let plan = MountIntent::plan(temp.path()).unwrap();
    let mut published = mirror
        .publish(
            &mut pins,
            (&generation, &owner),
            &plan,
            Path::new(VIEW),
            [11; 32],
            CAP,
        )
        .unwrap();
    let other = temp.path().join("other");
    fs::create_dir(&other).unwrap();
    fs::write(
        other.join("Cargo.toml"),
        b"[package]\nname='b'\nversion='0.1.0'\n",
    )
    .unwrap();
    let build = |cwd: &Path, manifest: &Path| {
        let argv = [
            OsString::from("/managed/bin/cargo"),
            "test".into(),
            "--target-dir".into(),
            temp.path().join("output").into(),
            "--config".into(),
            format!("build.build-dir={:?}", temp.path().join("intermediate")).into(),
            "--manifest-path".into(),
            manifest.into(),
        ];
        ManagedCargo::from_argv(argv.to_vec(), cwd.into()).unwrap()
    };
    let grant = published.claim(&pins, &owner).unwrap();
    assert!(
        build(plan.path(), Path::new("Cargo.toml"))
            .verify_source_paths(&grant)
            .is_ok()
    );
    assert!(
        build(&other, Path::new("Cargo.toml"))
            .verify_source_paths(&grant)
            .is_err()
    );
    assert!(
        build(plan.path(), &other.join("Cargo.toml"))
            .verify_source_paths(&grant)
            .is_err()
    );
    drop(grant);
    pins.publish(&generation, &owner, []).unwrap();
    published.retire(&mut pins).unwrap();
}

#[test]
#[ignore = "requires a protected FUSE publication and a user systemd manager"]
fn a_stalled_source_grant_start_spends_only_its_cutoff() {
    use crate::bounded_io::stalls::Point;
    stalled_source_grant_start(&[
        Point::CapProbe,
        Point::AckCreate,
        Point::AckOwnerWrite,
        Point::AdmissionIdentity,
        Point::AdmissionCheck,
        Point::StageWrite,
        Point::SubmissionCheck,
    ]);
}

#[test]
#[ignore = "requires a protected FUSE publication and a user systemd manager"]
fn a_stalled_source_grant_confirmation_releases_admission() {
    stalled_source_grant_start(&[crate::bounded_io::stalls::Point::ConfirmCheck]);
}

fn stalled_source_grant_start(points: &[crate::bounded_io::stalls::Point]) {
    use crate::lanes::SourceIntent;
    let (temp, lane, _, _) = fixture();
    let (store, mut lease, _) = crate::launch::tests::planned(temp.path());
    use std::os::unix::fs::DirBuilderExt;
    let lane_root = temp.path().join("lane");
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&lane_root)
        .unwrap();
    let control = lane_root.join("control");
    fs::create_dir(&control).unwrap();
    let mut pins = LanePins::open(
        lane,
        crate::RunId::new("startup-stalls").unwrap(),
        &control,
        MountIntent::plan(&control).unwrap().parent_identity(),
    )
    .unwrap();
    let owner = lease.registration();
    let generation = pins.begin_write(owner.clone()).unwrap();
    let root = File::open(&lane_root).unwrap();
    let mut mirror = Mirror::create(
        &mut pins,
        (&generation, &owner),
        &root,
        OsStr::new("staging"),
    )
    .unwrap();
    let snapshot = Snapshot::new([file("keep", b"proof")]).unwrap();
    mirror.prepare(&generation, &snapshot).unwrap();
    let plan = MountIntent::plan(&lane_root).unwrap();
    pins.expect_source(
        &generation,
        &owner,
        SourceIntent {
            manifest: snapshot.manifest().digest(),
            policy: [11; 32],
            logical_root: VIEW.into(),
        },
    )
    .unwrap();
    let mut published = mirror
        .publish(
            &mut pins,
            (&generation, &owner),
            &plan,
            Path::new(VIEW),
            [11; 32],
            CAP,
        )
        .unwrap();
    let source = published.claim(&pins, &owner).unwrap();
    for &point in points {
        assert_start_stall(&source, &store, &mut lease, point);
    }
    drop(source);
    pins.publish(&generation, &owner, []).unwrap();
    published.retire(&mut pins).unwrap();
    lease.release().unwrap();
}

fn assert_start_stall(
    source: &SourceGrant<'_>,
    store: &crate::store::Store,
    lease: &mut crate::Lease,
    point: crate::bounded_io::stalls::Point,
) {
    use crate::bounded_io::MonotonicDeadline;
    use std::time::Instant;
    let ready = store.root().join("stalled-launch-payload");
    use crate::bounded_io::stalls::Point;
    let confirm = point == Point::ConfirmCheck;
    let budget = if confirm {
        Duration::from_secs(1)
    } else {
        Duration::from_millis(350)
    };
    let ((error, elapsed), resume) = crate::bounded_io::stalls::with(point, || {
        let cutoff = MonotonicDeadline::after(budget).unwrap();
        let started = Instant::now();
        let error = source
            .launch_before(
                lease,
                &["/usr/bin/touch".into(), ready.clone().into_os_string()],
                |_| panic!("the stalled start reached launcher setup"),
                cutoff,
            )
            .expect_err("decline the stalled start");
        (error, started.elapsed())
    });
    assert!(error.cause.contains("deadline"), "{error:?}");
    assert!(elapsed < budget + Duration::from_secs(1));
    assert!(!ready.exists());
    let admission = store
        .admission_until(Instant::now() + Duration::from_millis(800))
        .expect("the paused worker must leave unrelated admission available");
    let record = store.launch_record(lease.run()).unwrap().unwrap();
    let expected = if matches!(point, Point::SubmissionCheck | Point::ConfirmCheck) {
        crate::store::Stage::Launching
    } else {
        crate::store::Stage::Admitted
    };
    assert_eq!(record.stage, expected);
    assert!(record.slice.is_none());
    admission.release().unwrap();
    resume.release();
}

fn advance_and_evict(
    mirror: &mut Mirror,
    mut cached: CachedSource,
    pins: &mut LanePins,
    owner: (&Generation, &Registration),
    parent: &Path,
) {
    let (b, next) = owner;
    let delta = SourceDelta::from_verified_changes(
        cached.manifest_digest().unwrap(),
        SystemTime::now(),
        [(
            "change".into(),
            SourceChange::File {
                bytes: b"B",
                executable: true,
            },
        )],
    )
    .unwrap();
    cached.advance(pins, owner, &delta, CAP).unwrap();
    let expected = Snapshot::new([file("change", b"B")]).unwrap();
    assert_eq!(
        cached.manifest_digest().unwrap(),
        expected.manifest().digest()
    );
    expect_snapshot(pins, b, next, &expected);
    let plan = MountIntent::plan(parent).unwrap();
    let mut active = cached.publish(pins, next, &plan, Path::new(VIEW)).unwrap();
    let request = active
        .claim(pins, next)
        .unwrap()
        .mount_request(CAP)
        .unwrap()
        .provider()
        .to_path_buf();
    assert_eq!(fs::read(request.join("change")).unwrap(), b"B");
    pins.publish(b, next, []).unwrap();
    pins.begin_retirement(b).unwrap();
    assert_eq!(mirror.evict(pins, b), Err(Errno::BUSY));
    active.retire(pins).unwrap();
    drop(cached);
    assert!(pins.finish_retirement(b).is_err());
    assert_eq!(fs::read(parent.join("stage/change")).unwrap(), b"A");
    mirror.evict(pins, b).unwrap();
    pins.finish_retirement(b).unwrap();
    assert!(!parent.join("stage").exists());
}

fn rejects_alternative_providers(
    approved: &PublishedSource,
    other: &Mirror,
    pins: &LanePins,
    generation: &Generation,
    owner: &Registration,
    parent: &Path,
) {
    for tree in [
        other.freeze_source(generation, CAP).unwrap(),
        Arc::clone(approved.tree.as_ref().unwrap()),
    ] {
        let plan = MountIntent::plan(parent).unwrap();
        let mut alternative =
            PublishedSource::mount(tree, generation, &plan, Path::new(VIEW), [11; 32], |_| {
                Ok(())
            })
            .unwrap();
        let mount = alternative.mount.as_mut().unwrap();
        let bytes = fs::read(mount.path().join("change")).unwrap();
        assert!(bytes == b"unexpected" || bytes == b"A");
        assert!(alternative.claim(pins, owner).is_err());
        alternative.mount.as_mut().unwrap().retire().unwrap();
    }
    assert!(approved.claim(pins, owner).is_ok());
}

fn exercise_a(publication: &PublishedSource, pins: &LanePins, owner: &Registration, stage: &Path) {
    let grant = publication.claim(pins, owner).unwrap();
    let request = grant.mount_request(CAP).unwrap();
    let root = File::open(request.provider()).unwrap();
    assert_eq!(
        grant.verify_entered(&root).unwrap().identity(),
        grant.provider_root()
    );
    assert_eq!(grant.view_policy(), [11; 32]);
    assert_eq!(
        grant.verify_current_namespace(&root).unwrap().identity(),
        grant.provider_root()
    );
    assert!(grant.verify_entered(File::open(stage).unwrap()).is_err());
    let live = request.provider().join("keep");
    assert_eq!(
        fs::metadata(&live).unwrap().modified().unwrap(),
        UNIX_EPOCH + STAMP
    );
    assert_eq!(fs::read(&live).unwrap(), b"anchor");
    let staged = stage.join("keep");
    fs::write(&staged, b"outside edit").unwrap();
    assert_eq!(fs::read(&live).unwrap(), b"anchor");
    fs::write(&staged, b"anchor").unwrap();
    File::open(staged)
        .unwrap()
        .set_times(FileTimes::new().set_modified(UNIX_EPOCH + STAMP))
        .unwrap();
    assert!(fs::write(&live, b"in-view edit").is_err());
    for (traced, substituted) in [(false, false), (true, false), (false, true)] {
        run_in_bwrap(&request, grant.provider_root(), traced, substituted);
    }
}

fn open_source_file(
    publication: &PublishedSource,
    pins: &LanePins,
    owner: &Registration,
    name: &str,
) -> File {
    let grant = publication.claim(pins, owner).unwrap();
    let request = grant.mount_request(CAP).unwrap();
    File::open(request.provider().join(name)).unwrap()
}

fn exercise_b(publication: &PublishedSource, pins: &LanePins, owner: &Registration) {
    let grant = publication.claim(pins, owner).unwrap();
    let request = grant.mount_request(CAP).unwrap();
    assert_eq!(
        fs::metadata(request.provider().join("keep"))
            .unwrap()
            .modified()
            .unwrap(),
        UNIX_EPOCH + STAMP
    );
    assert!(
        fs::metadata(request.provider().join("change"))
            .unwrap()
            .modified()
            .unwrap()
            > UNIX_EPOCH + STAMP
    );
    assert_eq!(fs::read(request.provider().join("link")).unwrap(), b"B");
    assert!(!request.provider().join("old").exists());
}

fn run_in_bwrap(request: &SourceMount<'_>, root: RootIdentity, traced: bool, substituted: bool) {
    let mut command = Command::new("/usr/bin/bwrap");
    command.args([
        "--unshare-user",
        "--unshare-pid",
        "--unshare-ipc",
        "--unshare-net",
        "--disable-userns",
        "--cap-drop",
        "ALL",
        "--die-with-parent",
        "--clearenv",
    ]);
    command.args([
        "--ro-bind",
        "/usr",
        "/usr",
        "--symlink",
        "usr/lib",
        "/lib",
        "--symlink",
        "usr/lib64",
        "/lib64",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
    ]);
    command.args([
        "--size",
        &request.private_shm_bytes().to_string(),
        "--tmpfs",
        "/dev/shm",
        "--ro-bind",
    ]);
    command.arg(request.provider()).arg(request.logical_root());
    if substituted {
        command
            .arg("--tmpfs")
            .arg(request.logical_root().join("sub"));
        command.args(["--setenv", "FG_SOURCE_TEST_SUBSTITUTED", "1"]);
    }
    command.args(["--setenv", "FG_SOURCE_TEST_DEV", &root.device.to_string()]);
    command.args(["--setenv", "FG_SOURCE_TEST_INO", &root.inode.to_string()]);
    command
        .args(["--ro-bind"])
        .arg(std::env::current_exe().unwrap())
        .arg("/check");
    command.arg("--");
    if traced {
        command.args(["/usr/bin/strace", "-qq", "-f", "-e", "openat"]);
    }
    let result = command
        .args([
            "/check",
            "check_source_in_entered_namespace",
            "--ignored",
            "--nocapture",
        ])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
}

#[test]
#[ignore = "run inside the owned publication fixture's namespace"]
fn check_source_in_entered_namespace() {
    let expected = RootIdentity {
        device: std::env::var("FG_SOURCE_TEST_DEV")
            .unwrap()
            .parse()
            .unwrap(),
        inode: std::env::var("FG_SOURCE_TEST_INO")
            .unwrap()
            .parse()
            .unwrap(),
        mount: 0,
        birth: None,
    };
    let root = Path::new(VIEW);
    let file = File::open(root).unwrap();
    let paths = ["keep", "link", "change", "old", "sub", "sub/kept"].map(PathBuf::from);
    if std::env::var_os("FG_SOURCE_TEST_SUBSTITUTED").is_some() {
        let error = check_projection(&file, expected, paths.iter().map(PathBuf::as_path), None)
            .unwrap_err();
        assert_eq!(error.raw_os_error(), Some(Errno::XDEV.raw_os_error()));
        check_projection(&file, expected, std::iter::empty(), None).unwrap();
        assert_eq!(
            projection::without_submounts(&file)
                .unwrap_err()
                .raw_os_error(),
            Some(Errno::XDEV.raw_os_error())
        );
        return;
    }
    let actual =
        check_projection(&file, expected, paths.iter().map(PathBuf::as_path), None).unwrap();
    projection::without_submounts(&file).unwrap();
    assert_ne!(actual.mount, 0);
    assert_eq!(fs::read(root.join("link")).unwrap(), b"A");
    assert_eq!(
        fs::metadata(root.join("keep")).unwrap().modified().unwrap(),
        UNIX_EPOCH + STAMP
    );
    assert_eq!(
        fs::write(root.join("keep"), b"tamper")
            .unwrap_err()
            .raw_os_error(),
        Some(Errno::ROFS.raw_os_error())
    );
    let witness = Path::new("/dev/shm/fast-gate-source-entry-proof");
    assert!(!witness.exists());
    fs::write(witness, b"local to this entry").unwrap();
}
