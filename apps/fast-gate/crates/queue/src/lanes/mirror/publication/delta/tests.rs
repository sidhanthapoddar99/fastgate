use super::*;
use crate::lanes::mirror::tests::fixture;
use crate::lanes::{CargoAnchor, ManagedCargo, RetiredCargo, Snapshot, Source, SourceIntent};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, FileTimes};
use std::time::{Duration, Instant};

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
fn retained_cargo_anchors_fence_delta_and_full_capture() {
    let (temp, lane, mut pins, mut owner) = fixture();
    let parent = File::open(temp.path()).unwrap();
    let root = temp.path().join("base");
    let mut mirror = Mirror::create_unclaimed(lane, &parent, OsStr::new("base")).unwrap();
    let a = pins.begin_write(owner.clone()).unwrap();
    let old = Snapshot::new([file("change", b"A")]).unwrap();
    mirror.prepare(&a, &old).unwrap();
    let now = SystemTime::now();
    let old_stamp = now - Duration::from_secs(10);
    set_stamp(&root, old_stamp);
    set_stamp(&root.join("change"), old_stamp);
    let mut cache = mirror
        .capture_cache_source(eligible(), &pins, (&a, &owner), CAP)
        .unwrap()
        .unwrap();
    let intent = SourceIntent {
        manifest: old.manifest().digest(),
        policy: [1; 32],
        logical_root: "/source".into(),
    };
    pins.expect_source(&a, &owner, intent.clone()).unwrap();
    let plan = MountIntent::plan(temp.path()).unwrap();
    pins.start_publication(&a, &owner, &plan).unwrap();
    pins.bind_publication(&a, &owner, &intent, &plan, mirror.root_identity())
        .unwrap();
    let target = timed_output(temp.path(), "target", now - Duration::from_secs(7));
    let build_start = now - Duration::from_secs(3);
    let build = timed_output(temp.path(), "build", build_start);
    let managed = |build, profile| {
        ManagedCargo::from_argv(cargo_arguments(&target, build, profile), temp.path().into())
    };
    assert!(managed(None, "test").is_err());
    let exact = managed(Some(&build), "test").unwrap();
    assert!(
        pins.record_cargo(RetiredCargo::fixture(&a, &owner, &exact, [3; 32]))
            .is_err()
    );
    pins.record_cargo(RetiredCargo::fixture(&a, &owner, &exact, intent.manifest))
        .unwrap();
    pins.publish(&a, &owner, []).unwrap();
    pins.retire_publication(&a, &intent, mirror.root_identity())
        .unwrap();
    pins.finish_publication(&a, &intent, mirror.root_identity())
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    let anchor = check_placement(&pins, &a, deadline, temp.path(), (&target, &build), &exact);
    owner.seq += 1;
    let changed = Snapshot::new([file("change", b"B")]).unwrap();
    assert!(
        pins.begin_warm_write(owner.clone(), anchor, changed.manifest().digest())
            .is_err()
    );
    let anchor = CargoAnchor::capture(&pins, &a, deadline).unwrap();
    let b = pins
        .begin_warm_write(owner.clone(), anchor, intent.manifest)
        .unwrap();

    let too_old = now - Duration::from_secs(5);
    let base = cache.manifest_digest().unwrap();
    let changes = || {
        [(
            "change".into(),
            SourceChange::File {
                bytes: b"B",
                executable: false,
            },
        )]
    };
    for stamp in [too_old, build_start] {
        let delta = SourceDelta::from_verified_changes(base, stamp, changes()).unwrap();
        assert!(cache.advance(&pins, (&b, &owner), &delta, CAP).is_err());
    }
    assert_eq!(cache.manifest_digest().unwrap(), base);
    let new = Snapshot::new([file("change", b"B")]).unwrap();
    mirror.prepare(&b, &new).unwrap();
    set_stamp(&root.join("change"), too_old);
    assert!(mirror.verify_for_cargo(&pins, &b).is_err());
    assert!(
        mirror
            .capture_cache_source(eligible(), &pins, (&b, &owner), CAP)
            .is_err()
    );
    set_stamp(&root.join("change"), now);
    assert!(mirror.verify_for_cargo(&pins, &b).is_err());
    let fresh = SourceDelta::from_verified_changes(base, now, changes()).unwrap();
    assert!(cache.advance(&pins, (&b, &owner), &fresh, CAP).is_err());
    let unchanged = SourceDelta::from_verified_changes(base, now, []).unwrap();
    cache.advance(&pins, (&b, &owner), &unchanged, CAP).unwrap();
    assert_eq!(cache.manifest_digest().unwrap(), old.manifest().digest());

    pins.discard_writer(&b, &owner).unwrap();
    assert_eq!(
        CargoAnchor::capture(&pins, &b, deadline).err(),
        Some(Errno::BUSY)
    );
}

fn check_placement(
    pins: &LanePins,
    generation: &Generation,
    deadline: Instant,
    parent: &Path,
    (target, build): (&Path, &Path),
    exact: &ManagedCargo,
) -> CargoAnchor {
    let anchor = CargoAnchor::capture(pins, generation, deadline).unwrap();
    assert!(anchor.verify_outputs(exact).is_ok());
    for (build, profile) in [(target, "test"), (build, "release")] {
        let other =
            ManagedCargo::from_argv(cargo_arguments(target, Some(build), profile), parent.into())
                .unwrap();
        assert!(anchor.verify_outputs(&other).is_err());
    }
    let moved = parent.join("original-build");
    fs::rename(build, &moved).unwrap();
    fs::create_dir(build).unwrap();
    assert!(CargoAnchor::capture(pins, generation, deadline).is_err());
    assert!(anchor.verify_outputs(exact).is_err());
    fs::remove_dir(build).unwrap();
    fs::rename(&moved, build).unwrap();
    anchor
}

fn set_stamp(path: &Path, stamp: SystemTime) {
    File::open(path)
        .unwrap()
        .set_times(FileTimes::new().set_modified(stamp))
        .unwrap();
}

fn timed_output(parent: &Path, name: &str, stamp: SystemTime) -> PathBuf {
    let output = parent.join(name);
    let unit = output.join("debug/.fingerprint/fixture-unit");
    fs::create_dir_all(&unit).unwrap();
    let invoked = unit.join("invoked.timestamp");
    File::create(&invoked).unwrap();
    set_stamp(&invoked, stamp);
    output
}

fn cargo_arguments(target: &Path, build: Option<&Path>, profile: &str) -> Vec<OsString> {
    let mut argv = vec![
        "/managed/bin/cargo".into(),
        "test".into(),
        "--target-dir".into(),
        target.into(),
        "--profile".into(),
        profile.into(),
    ];
    if let Some(build) = build {
        argv.extend([
            "--config".into(),
            format!("build.build-dir={:?}", build.to_str().unwrap()).into(),
        ]);
    }
    argv
}

#[test]
fn delta_matches_a_cold_snapshot_and_retains_only_live_packs() {
    let (temp, lane, mut pins, mut owner) = fixture();
    let parent = File::open(temp.path()).unwrap();
    let mut base = Mirror::create_unclaimed(lane.clone(), &parent, OsStr::new("base")).unwrap();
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
    let mut cold = Mirror::create_unclaimed(lane, &parent, OsStr::new("cold")).unwrap();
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
    let mut mirror = Mirror::create_unclaimed(lane, &parent, OsStr::new("stage")).unwrap();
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
            .publish(
                &mut pins,
                &owner,
                &MountIntent::plan(temp.path()).unwrap(),
                Path::new("/source")
            )
            .is_err()
    );
}

#[test]
fn an_outstanding_view_reference_prevents_advance() {
    let (temp, lane, mut pins, mut owner) = fixture();
    let parent = File::open(temp.path()).unwrap();
    let mut mirror = Mirror::create_unclaimed(lane, &parent, OsStr::new("stage")).unwrap();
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
