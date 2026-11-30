use super::*;
use crate::lanes::{LaneId, LaneJournal};
use crate::model::RunId;
use std::os::unix::fs::PermissionsExt;

struct Fixture {
    _root: tempfile::TempDir,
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
    fn new() -> Self {
        let (root, lane, _, owner) = fixture();
        let private = |name| {
            let path = root.path().join(name);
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
            _root: root,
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
    let mut fixture = Fixture::new();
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
    let mut fixture = Fixture::new();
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
    let mut fixture = Fixture::new();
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
