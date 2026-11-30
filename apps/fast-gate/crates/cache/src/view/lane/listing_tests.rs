use super::*;
use crate::{Context, Input, InputKind, Key, Prepared};
use fast_gate_home::{CaseKeys, Home, Located, ProjectId, Source as HomeSource};
use fast_gate_queue::{
    RunId,
    lanes::{
        BuildKey, CacheSourceUse, CachedSource, Generation, LaneId, LanePins, LanePool, LaneStatus,
        Mirror, MountIntent, PublishedSource, Snapshot, Source, SourceChange, SourceDelta,
        SourceIntent,
    },
    model::Registration,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs::{self, File},
    num::{NonZeroU16, NonZeroU64},
    os::unix::fs::{DirBuilderExt, DirEntryExt},
    path::Path,
    time::{Duration, SystemTime},
};

const POLICY: [u8; 32] = [13; 32];
const RETURNING: &str = "assets/returning";
const LOGICAL: &str = "/lane-source";
const CAP: NonZeroU64 = NonZeroU64::new(1 << 20).unwrap();

#[test]
#[ignore = "requires the native FUSE provider"]
fn projected_directory_keys_follow_content_and_travel_between_slots() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::open(&Located {
        path: dir.path().join("home"),
        source: HomeSource::Variable,
    })
    .unwrap();
    let keys = home.case_keys().unwrap();
    let pool = LanePool::new(
        ProjectId::explicit("listings").unwrap(),
        NonZeroU16::new(2).unwrap(),
    );
    let first_root = dir.path().join("lane-0");
    let second_root = dir.path().join("lane-1");
    let mut pins = open_lane(&pool, &first_root, &[LaneStatus::Empty, LaneStatus::Held]);
    let mut second = open_lane(&pool, &second_root, &[LaneStatus::Held, LaneStatus::Empty]);
    let mut writer = Registration {
        run: RunId::new("listing-writer").unwrap(),
        seq: 1,
        ledger_root: None,
    };
    let mut generation = pins.begin_write(writer.clone()).unwrap();
    let (mut mirror, mut source) = freeze_listing(&mut pins, (&generation, &writer), &first_root);
    let cold = list(
        &keys,
        &mut pins,
        (&generation, &writer),
        &source,
        &first_root,
    );

    let copy = second.begin_write(writer.clone()).unwrap();
    let (mut copy_mirror, copy_source) =
        freeze_listing(&mut second, (&copy, &writer), &second_root);
    assert_ne!(generation.lane(), copy.lane());
    assert_eq!(
        list(
            &keys,
            &mut second,
            (&copy, &writer),
            &copy_source,
            &second_root
        ),
        cold
    );
    retire(&mut second, &copy, &mut copy_mirror);

    for bytes in [b"B", b"A"] {
        writer.seq += 1;
        generation = pins.begin_write(writer.clone()).unwrap();
        advance(&pins, (&generation, &writer), &mut source, bytes);
        let actual = list(
            &keys,
            &mut pins,
            (&generation, &writer),
            &source,
            &first_root,
        );
        assert_eq!(actual.0 == cold.0, bytes == b"A");
        assert_eq!(actual.1 == cold.1, bytes == b"A");
    }
    retire(&mut pins, &generation, &mut mirror);
}

fn open_lane(pool: &LanePool, root: &Path, slots: &[LaneStatus]) -> LanePins {
    fs::DirBuilder::new().mode(0o700).create(root).unwrap();
    let lane: LaneId = pool.choose(BuildKey([0; 32]), slots).unwrap().unwrap().lane;
    LanePins::open(
        lane,
        RunId::new("listing-epoch").unwrap(),
        root,
        MountIntent::plan(root).unwrap().parent_identity(),
    )
    .unwrap()
}

fn advance(
    pins: &LanePins,
    owner: (&Generation, &Registration),
    source: &mut CachedSource,
    bytes: &[u8],
) {
    let delta = SourceDelta::from_verified_changes(
        source.manifest_digest().unwrap(),
        SystemTime::now(),
        [(
            RETURNING.into(),
            SourceChange::File {
                bytes,
                executable: false,
            },
        )],
    )
    .unwrap();
    source.advance(pins, owner, &delta, CAP).unwrap();
}

fn retire(pins: &mut LanePins, generation: &Generation, mirror: &mut Mirror) {
    pins.begin_retirement(generation).unwrap();
    mirror.evict(pins, generation).unwrap();
    pins.finish_retirement(generation).unwrap();
}

fn freeze_listing(
    pins: &mut LanePins,
    owner: (&Generation, &Registration),
    root: &Path,
) -> (Mirror, CachedSource) {
    let snapshot = Snapshot::new(["assets/anchor", RETURNING].map(|name| {
        (
            name.into(),
            Source::File {
                bytes: b"A",
                executable: false,
            },
        )
    }))
    .unwrap();
    let mut mirror = Mirror::create(
        pins,
        owner,
        File::open(root).unwrap(),
        OsStr::new("listing"),
    )
    .unwrap();
    mirror.prepare(owner.0, &snapshot).unwrap();
    let source = mirror
        .capture_cache_source(
            CacheSourceUse::Eligible {
                view_policy: POLICY,
            },
            pins,
            owner,
            CAP,
        )
        .unwrap()
        .unwrap();
    (mirror, source)
}

fn list(
    keys: &CaseKeys,
    pins: &mut LanePins,
    (generation, writer): (&Generation, &Registration),
    source: &CachedSource,
    root: &Path,
) -> (Key, u64) {
    pins.expect_source(
        generation,
        writer,
        SourceIntent {
            manifest: source.manifest_digest().unwrap(),
            policy: POLICY,
            logical_root: LOGICAL.into(),
        },
    )
    .unwrap();
    let plan = MountIntent::plan(root).unwrap();
    let mut published = source
        .publish(pins, writer, &plan, Path::new(LOGICAL))
        .unwrap();
    let measured = read_listing(keys, &published, pins, writer);
    pins.publish(generation, writer, []).unwrap();
    published.retire(pins).unwrap();
    measured
}

fn read_listing(
    keys: &CaseKeys,
    source: &PublishedSource,
    pins: &LanePins,
    writer: &Registration,
) -> (Key, u64) {
    let grant = source.claim(pins, writer).unwrap();
    let mount = grant.mount_request(CAP).unwrap();
    let root = mount.provider();
    let entries = fs::read_dir(root.join("assets")).unwrap();
    let inode = entries
        .map(Result::unwrap)
        .find(|entry| entry.file_name() == "returning")
        .expect("the edit keeps the same directory names")
        .ino();
    let view = LaneSource::from_grant(&grant, CAP, Instant::now() + Duration::from_secs(10))
        .expect("verified listing provider");
    let run = RunIdentity {
        run_id: writer.run.to_string(),
        target: "listing".into(),
        lane: "whole".into(),
    };
    let context = Context {
        unit: &run.target,
        lane: &run.lane,
        config: b"native listing",
        fast_gate_binary: [42; 32],
        toolchain: &BTreeMap::new(),
        derived: &BTreeMap::new(),
        environment: &BTreeMap::new(),
    };
    let paths = BTreeSet::from([Input {
        path: "assets".into(),
        kind: InputKind::Directory,
    }]);
    let ready = Prepared::start(
        &view,
        &run,
        &context,
        &paths,
        keys,
        SystemTime::now() + Duration::from_secs(3),
    )
    .unwrap();
    (ready.before.key().clone(), inode)
}
