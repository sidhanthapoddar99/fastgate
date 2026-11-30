use super::*;
use crate::lanes::mirror::tests::fixture;
use crate::lanes::{Snapshot, Source};
use std::ffi::OsStr;
use std::fs::File;

const CAP: NonZeroU64 = NonZeroU64::new(64).unwrap();

fn file(path: &str, bytes: &'static [u8]) -> (PathBuf, Source<'static>) {
    (
        path.into(),
        Source::File {
            bytes,
            executable: false,
        },
    )
}

fn eligible() -> CacheSourceUse {
    CacheSourceUse::Eligible {
        view_policy: [1; 32],
    }
}

#[test]
fn delta_matches_a_cold_snapshot_and_retains_only_live_packs() {
    let (temp, lane, mut pins, mut owner) = fixture();
    let parent = File::open(temp.path()).unwrap();
    let mut base = Mirror::create(lane.clone(), &parent, OsStr::new("base")).unwrap();
    let a = pins.begin_write(owner.clone()).unwrap();
    let original = Snapshot::new([
        file("keep", b"same"),
        file("gone/old", b"old"),
        file("change", b"x"),
    ])
    .unwrap();
    base.prepare(&a, &original).unwrap();
    let mut cache = base
        .capture_cache_source(eligible(), &pins, (&a, &owner), CAP)
        .unwrap()
        .unwrap();
    assert_eq!(cache.retained_bytes().unwrap(), 8);
    pins.publish(&a, &owner, []).unwrap();
    owner.seq += 1;
    let b = pins.begin_write(owner.clone()).unwrap();
    let digest = cache.manifest_digest().unwrap();
    let delta = SourceDelta::from_verified_changes(
        digest,
        SystemTime::now(),
        [
            ("gone/old".into(), SourceChange::Remove),
            (
                "change".into(),
                SourceChange::File {
                    bytes: b"new",
                    executable: false,
                },
            ),
            (
                "created/sub/file".into(),
                SourceChange::File {
                    bytes: b"addition",
                    executable: false,
                },
            ),
        ],
    )
    .unwrap();
    assert!(
        cache
            .advance(&pins, (&b, &owner), &delta, NonZeroU64::new(18).unwrap())
            .is_err()
    );
    assert_eq!(cache.manifest_digest().unwrap(), digest);
    cache.advance(&pins, (&b, &owner), &delta, CAP).unwrap();
    assert_eq!(cache.retained_bytes().unwrap(), 19);

    let expected = Snapshot::new([
        file("created/sub/file", b"addition"),
        file("change", b"new"),
        file("keep", b"same"),
    ])
    .unwrap();
    let mut cold = Mirror::create(lane, &parent, OsStr::new("cold")).unwrap();
    cold.prepare(&b, &expected).unwrap();
    let reset = cold
        .capture_cache_source(eligible(), &pins, (&b, &owner), CAP)
        .unwrap()
        .unwrap();
    assert_eq!(
        cache.manifest_digest().unwrap(),
        reset.manifest_digest().unwrap()
    );
    assert_eq!(reset.retained_bytes().unwrap(), 15);
}

#[test]
fn skipped_sources_and_stale_or_partial_updates_have_no_authority() {
    let (temp, lane, mut pins, mut owner) = fixture();
    let parent = File::open(temp.path()).unwrap();
    let mut mirror = Mirror::create(lane, &parent, OsStr::new("stage")).unwrap();
    let a = pins.begin_write(owner.clone()).unwrap();
    assert!(
        mirror
            .capture_cache_source(CacheSourceUse::Ineligible, &pins, (&a, &owner), CAP)
            .unwrap()
            .is_none()
    );
    mirror
        .prepare(&a, &Snapshot::new([file("known", b"v")]).unwrap())
        .unwrap();
    let mut cache = mirror
        .capture_cache_source(eligible(), &pins, (&a, &owner), CAP)
        .unwrap()
        .unwrap();
    pins.publish(&a, &owner, []).unwrap();
    owner.seq += 1;
    let b = pins.begin_write(owner.clone()).unwrap();
    let stale = SourceDelta::from_verified_changes([0; 32], SystemTime::now(), []).unwrap();
    assert!(cache.advance(&pins, (&b, &owner), &stale, CAP).is_err());
    let wrong_path = SourceDelta::from_verified_changes(
        cache.manifest_digest().unwrap(),
        SystemTime::now(),
        [("unknown".into(), SourceChange::Remove)],
    )
    .unwrap();
    assert!(
        cache
            .advance(&pins, (&b, &owner), &wrong_path, CAP)
            .is_err()
    );
    assert!(cache.manifest_digest().is_err());
    assert!(
        cache
            .publish(&mut pins, &owner, temp.path(), Path::new("/source"))
            .is_err()
    );
}

#[test]
fn an_outstanding_view_reference_prevents_advance() {
    let (temp, lane, mut pins, mut owner) = fixture();
    let parent = File::open(temp.path()).unwrap();
    let mut mirror = Mirror::create(lane, &parent, OsStr::new("stage")).unwrap();
    let a = pins.begin_write(owner.clone()).unwrap();
    mirror
        .prepare(&a, &Snapshot::new([file("known", b"v")]).unwrap())
        .unwrap();
    let mut cache = mirror
        .capture_cache_source(eligible(), &pins, (&a, &owner), CAP)
        .unwrap()
        .unwrap();
    let installed = Arc::clone(cache.tree.as_ref().unwrap());
    pins.publish(&a, &owner, []).unwrap();
    owner.seq += 1;
    let b = pins.begin_write(owner.clone()).unwrap();
    let delta = SourceDelta::from_verified_changes(
        cache.manifest_digest().unwrap(),
        SystemTime::now(),
        [(
            "known".into(),
            SourceChange::File {
                bytes: b"new",
                executable: false,
            },
        )],
    )
    .unwrap();
    assert_eq!(
        cache
            .advance(&pins, (&b, &owner), &delta, CAP)
            .unwrap_err()
            .raw_os_error(),
        Some(Errno::BUSY.raw_os_error())
    );
    drop(installed);
    cache.advance(&pins, (&b, &owner), &delta, CAP).unwrap();
    assert_eq!(cache.retained_bytes().unwrap(), 3);
}
