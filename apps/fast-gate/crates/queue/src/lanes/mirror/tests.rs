use super::*;
use crate::lanes::{BuildKey, LanePool, LaneStatus};
use crate::model::{Registration, RunId};
use fast_gate_home::ProjectId;
use std::fs::{self, File, FileTimes};
use std::num::NonZeroU16;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

pub(in crate::lanes) fn fixture() -> (
    tempfile::TempDir,
    LaneId,
    crate::lanes::LanePins,
    Registration,
) {
    let temp = tempfile::tempdir().unwrap();
    let id = ProjectId::explicit("project").unwrap();
    let pool = LanePool::new(id, NonZeroU16::MIN);
    let lane = pool
        .choose(BuildKey([0; 32]), &[LaneStatus::Empty])
        .unwrap()
        .unwrap()
        .lane;
    let pins = crate::lanes::LanePins::empty(lane.clone(), RunId::new("controller").unwrap());
    let grant = Registration {
        run: RunId::new("writer").unwrap(),
        seq: 1,
        ledger_root: None,
    };
    (temp, lane, pins, grant)
}

fn file<'a>(path: &str, bytes: &'a [u8]) -> (PathBuf, Source<'a>) {
    (
        path.into(),
        Source::File {
            bytes,
            executable: false,
        },
    )
}

#[test]
fn reconcile_keeps_unchanged_mtime_and_exactly_matches_new_snapshot() {
    let (temp, lane, mut pins, mut grant) = fixture();
    let parent = File::open(temp.path()).unwrap();
    let mut mirror = Mirror::create_unclaimed(lane, &parent, OsStr::new("source")).unwrap();
    let a = Snapshot::new([
        file("src/keep", b"same"),
        file("src/change", b"A"),
        file("extras/sub/file", b"old"),
    ])
    .unwrap();
    let first = pins.begin_write(grant.clone()).unwrap();
    mirror.prepare(&first, &a).unwrap();
    let root = temp.path().join("source");
    let old_time = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    for name in ["src/keep", "src/change"] {
        File::open(root.join(name))
            .unwrap()
            .set_times(FileTimes::new().set_modified(old_time))
            .unwrap();
    }
    let a_digest = mirror.verify(&first).unwrap().digest();
    pins.publish(&first, &grant, []).unwrap();
    grant.seq += 1;
    let second = pins.begin_write(grant).unwrap();
    let b = Snapshot::new([
        ("src/link".into(), Source::Symlink(Path::new("change"))),
        (
            "src/change".into(),
            Source::File {
                bytes: b"B",
                executable: true,
            },
        ),
        file("src/keep", b"same"),
    ])
    .unwrap();
    let root_identity = mirror.root_identity();
    mirror.prepare(&second, &b).unwrap();
    assert_eq!(mirror.root_identity(), root_identity);
    let b_digest = mirror.verify(&second).unwrap().digest();
    assert_eq!(b_digest, b.manifest().digest());
    assert_ne!(a_digest, b_digest);
    assert_eq!(
        fs::metadata(root.join("src/keep"))
            .unwrap()
            .modified()
            .unwrap(),
        old_time
    );
    assert!(
        fs::metadata(root.join("src/change"))
            .unwrap()
            .modified()
            .unwrap()
            > old_time
    );
    assert_eq!(
        fs::metadata(root.join("src/change"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o755
    );
    assert_eq!(fs::read(root.join("src/link")).unwrap(), b"B");
    assert!(!root.join("extras").exists());
    assert!(mirror.verify(&first).is_err());
    assert!(mirror.prepare(&first, &a).is_err());
}

#[test]
fn unexpected_entry_and_escaping_link_withhold_verification() {
    let (temp, lane, mut pins, grant) = fixture();
    let parent = File::open(temp.path()).unwrap();
    let mut mirror = Mirror::create_unclaimed(lane.clone(), &parent, OsStr::new("source")).unwrap();
    let generation = pins.begin_write(grant).unwrap();
    let snapshot = Snapshot::new([file("tracked", b"project")]).unwrap();
    mirror.prepare(&generation, &snapshot).unwrap();
    fs::write(temp.path().join("source/stray"), b"untouched").unwrap();
    assert!(mirror.verify(&generation).is_err());
    assert_eq!(
        fs::read(temp.path().join("source/stray")).unwrap(),
        b"untouched"
    );

    let mut escape = Mirror::create_unclaimed(lane, &parent, OsStr::new("escape")).unwrap();
    let link = Snapshot::new([("alias".into(), Source::Symlink(Path::new("../outside")))]).unwrap();
    fs::write(temp.path().join("outside"), b"outside").unwrap();
    assert_eq!(
        escape.prepare_with(&generation, &link, |_| Ok(())),
        Err(Errno::XDEV)
    );
    assert!(escape.verify(&generation).is_err());
    assert!(escape.prepare(&generation, &snapshot).is_err());
}

#[test]
fn input_manifest_rejects_aliases_and_reserved_paths() {
    for bad in [
        "",
        "..",
        "/a",
        "./a",
        "a//b",
        "a/../b",
        ".env",
        "sub/.env.local",
        ".git/config",
        ".cswap/input",
    ] {
        assert!(Snapshot::new([file(bad, b"value")]).is_err(), "{bad:?}");
    }
    assert!(Snapshot::new([file("a", b"one"), file("a", b"two")]).is_err());
    assert!(Snapshot::new([file("a/b", b"one"), file("a", b"two")]).is_err());
    let first = Snapshot::new([file("a", b"one"), file("b", b"two")]).unwrap();
    let reordered = Snapshot::new([file("b", b"two"), file("a", b"one")]).unwrap();
    assert_eq!(first.manifest().digest(), reordered.manifest().digest());
}
