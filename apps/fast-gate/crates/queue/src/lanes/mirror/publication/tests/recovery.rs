use super::*;
use crate::lanes::{LaneId, LaneJournal};
use crate::model::RunId;
use std::os::unix::fs::PermissionsExt;
use std::time::Instant;

struct Fixture {
    control: PathBuf,
    control_identity: RootIdentity,
    parent: PathBuf,
    plan: MountIntent,
    pins: LanePins,
    owner: Registration,
    generation: Generation,
    mirror: Mirror,
}

impl Fixture {
    fn new(root: &Path) -> Self {
        let (_, lane, _, owner) = fixture();
        let private = |name| {
            let path = root.join(name);
            fs::create_dir(&path).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
            path
        };
        let control = private("control");
        let parent = private("payload");
        let control_identity = RootIdentity::durable(File::open(&control).unwrap()).unwrap();
        let mut pins = LanePins::open(
            lane,
            RunId::new("recovery-test").unwrap(),
            &control,
            control_identity,
        )
        .unwrap();
        let generation = pins.begin_write(owner.clone()).unwrap();
        let mut mirror = Mirror::create(
            &mut pins,
            (&generation, &owner),
            File::open(&parent).unwrap(),
            OsStr::new("stage"),
        )
        .unwrap();
        let snapshot = Snapshot::new([file("input", b"owned")]).unwrap();
        mirror.prepare(&generation, &snapshot).unwrap();
        expect_snapshot(&mut pins, &generation, &owner, &snapshot);
        let plan = MountIntent::plan(&parent).unwrap();
        Self {
            control,
            control_identity,
            parent,
            plan,
            pins,
            owner,
            generation,
            mirror,
        }
    }

    fn publish(&mut self) -> io::Result<PublishedSource> {
        self.mirror.publish(
            &mut self.pins,
            (&self.generation, &self.owner),
            &self.plan,
            Path::new(VIEW),
            [11; 32],
            CAP,
        )
    }
}

#[test]
fn an_occupied_mount_name_leaves_the_lane_ready_to_retry() {
    let root = tempfile::tempdir().unwrap();
    let mut fixture = Fixture::new(root.path());
    fs::write(fixture.plan.path(), "foreign").unwrap();
    assert!(fixture.publish().is_err());
    assert_eq!(fs::read(fixture.plan.path()).unwrap(), b"foreign");
    assert!(
        !fixture
            .pins
            .owns_startup(&fixture.generation, &fixture.plan)
    );
    let journal = fixture.pins.journal().unwrap();
    let journal = journal.lock().unwrap();
    let owner = journal.active().unwrap();
    assert!(journal.object(owner, fixture.plan.label()).is_err());
    drop(journal);
    fixture
        .pins
        .discard_writer(&fixture.generation, &fixture.owner)
        .unwrap();
    fixture.pins.begin_retirement(&fixture.generation).unwrap();
}

#[test]
#[ignore = "requires an approved unprivileged FUSE mount"]
fn failed_provider_commit_detaches_the_real_mount_before_returning() {
    let root = tempfile::tempdir().unwrap();
    let mut fixture = Fixture::new(root.path());
    let record = fixture.control.join("ownership.json");
    let saved = fixture.control.join("before-provider.json");
    let path = fixture.plan.path().to_owned();
    let (record_for_cut, saved_for_cut) = (record.clone(), saved.clone());
    super::super::claims::before_publish(move || {
        assert_eq!(fs::read(path.join("input"))?, b"owned");
        fs::rename(&record_for_cut, &saved_for_cut)?;
        fs::create_dir(&record_for_cut)
    });

    assert!(fixture.publish().is_err());
    fixture.plan.verify_absent().unwrap();
    assert!(
        !fixture
            .pins
            .owns_startup(&fixture.generation, &fixture.plan)
    );

    fs::remove_dir(&record).unwrap();
    fs::rename(&saved, &record).unwrap();
    drop(fixture.mirror);
    drop(fixture.pins);
    let lane = fixture.generation.lane().clone();
    let mut journal = LaneJournal::open(&fixture.control, fixture.control_identity, &lane).unwrap();
    journal.recover().unwrap();
    assert_eq!(fs::read_dir(fixture.parent).unwrap().count(), 0);
}

#[test]
#[ignore = "requires an approved unprivileged FUSE mount"]
fn detach_holds_the_same_lane_lock_until_cleanup_finishes() {
    let root = tempfile::tempdir().unwrap();
    let mut fixture = Fixture::new(root.path());
    let foreign = fixture.plan.path().to_owned();
    fs::write(&foreign, "foreign").unwrap();
    assert!(fixture.publish().is_err());
    fixture.plan = MountIntent::plan(&fixture.parent).unwrap();
    let mut publication = fixture.publish().unwrap();
    fixture
        .pins
        .publish(&fixture.generation, &fixture.owner, [])
        .unwrap();

    let lane: LaneId = fixture.generation.lane().clone();
    let journal = fixture.pins.journal().unwrap();
    publication
        .retire_with(&mut fixture.pins, |mount| {
            mount.retire_after_observation(|| {
                let reopen = LaneJournal::open(&fixture.control, fixture.control_identity, &lane);
                assert_eq!(
                    reopen.err().unwrap().raw_os_error(),
                    Some(Errno::WOULDBLOCK.raw_os_error())
                );
                assert!(matches!(
                    journal.try_lock(),
                    Err(std::sync::TryLockError::WouldBlock)
                ));
            })
        })
        .unwrap();
    fixture.plan.verify_absent().unwrap();
    assert_eq!(fs::read(foreign).unwrap(), b"foreign");
}

const PENDING_ROOT: &str = "FAST_GATE_TEST_PENDING_SOURCE";
const PENDING_CHILD: &str =
    "lanes::mirror::publication::tests::recovery::hold_starter_after_mount_fixture";

#[test]
#[ignore = "requires an approved unprivileged FUSE mount"]
fn replay_recovers_a_starter_killed_before_first_mount_observation() {
    let root = tempfile::tempdir().unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", PENDING_CHILD, "--ignored"])
        .env_clear()
        .env(PENDING_ROOT, root.path())
        .spawn()
        .unwrap();
    let marker = root.path().join("ready");
    let end = Instant::now() + Duration::from_secs(5);
    let path = loop {
        if let Ok(path) = fs::read_to_string(&marker) {
            break PathBuf::from(path);
        }
        if child.try_wait().unwrap().is_some() {
            panic!("the starter exited before the mount cut");
        }
        if Instant::now() >= end {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("the starter did not reach the mount cut");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let parent = File::open(root.path().join("payload")).unwrap();
    let name = path.file_name().unwrap().to_str().unwrap();
    let label = format!(
        "fast-gate-source-{}",
        name.strip_prefix(".source-").unwrap()
    );
    let observed = projection::publication_mount(&path, &parent, &label);
    let pid = rustix::process::pidfd_open(
        rustix::process::Pid::from_raw(child.id() as i32).unwrap(),
        rustix::process::PidfdFlags::empty(),
    )
    .unwrap();
    rustix::process::pidfd_send_signal(&pid, rustix::process::Signal::KILL).unwrap();
    assert!(!child.wait().unwrap().success());
    assert!(observed.unwrap().is_some());

    let (_, lane, _, _) = fixture();
    let control = root.path().join("control");
    let identity = RootIdentity::durable(File::open(&control).unwrap()).unwrap();
    let mut journal = LaneJournal::open(&control, identity, &lane).unwrap();
    let claim = journal.object(journal.active().unwrap(), &label).unwrap();
    assert!(matches!(
        &claim.kind,
        crate::lanes::journal::Kind::MountPending { .. }
    ));
    assert!(claim.provider.is_none());
    journal.recover().unwrap();
    drop(journal);
    assert!(!path.exists());
    let mut pins =
        LanePins::open(lane, RunId::new("successor").unwrap(), &control, identity).unwrap();
    assert!(
        pins.begin_write(Registration {
            run: RunId::new("next").unwrap(),
            seq: 2,
            ledger_root: None,
        })
        .is_ok()
    );
}

#[test]
#[ignore = "run under the killed-before-observation fixture"]
fn hold_starter_after_mount_fixture() {
    let root = PathBuf::from(std::env::var_os(PENDING_ROOT).unwrap());
    let mut fixture = Fixture::new(&root);
    let path = fixture.plan.path().to_str().unwrap().to_owned();
    super::super::mount::after_mount(move || {
        fs::write(root.join("ready.tmp"), path).unwrap();
        fs::rename(root.join("ready.tmp"), root.join("ready")).unwrap();
        loop {
            std::thread::park();
        }
    });
    let _publication = fixture.publish().expect("the test pauses after mounting");
}

#[test]
#[ignore = "requires an approved unprivileged FUSE mount"]
fn pending_mount_replay_preserves_a_foreign_label() {
    let root = tempfile::tempdir().unwrap();
    let fixture = Fixture::new(root.path());
    let guard = fixture.pins.journal().unwrap();
    let mut journal = guard.lock().unwrap();
    let owner = journal.active().cloned().unwrap();
    let plan = fixture.plan;
    journal
        .reserve(&owner, [(plan.label().into(), plan.claim().unwrap())])
        .unwrap();
    let source = super::super::filesystem::ReadOnlySource::new(
        fixture
            .mirror
            .freeze_source(&fixture.generation, CAP)
            .unwrap(),
    );
    let mut foreign =
        Mount::publish_claimed(
            source,
            &plan.relabel("foreign-fixture"),
            |event| match event {
                Bind::Base(root) => journal.bind(&owner, plan.label(), root),
                Bind::Pending => journal.mount_pending(&owner, plan.label()),
                Bind::Provider(_) => Ok(()),
            },
        )
        .unwrap();

    assert_eq!(
        journal.recover().unwrap_err().raw_os_error(),
        Some(Errno::STALE.raw_os_error())
    );
    assert_eq!(fs::read(plan.path().join("input")).unwrap(), b"owned");
    foreign.retire().unwrap();
    journal.recover().unwrap();
    assert!(journal.active().is_none());
}
