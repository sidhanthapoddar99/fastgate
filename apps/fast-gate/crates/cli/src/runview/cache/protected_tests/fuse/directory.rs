use super::*;
use fast_gate_cache::Key;
use fast_gate_queue::{
    lanes::{CacheSourceUse, CachedSource, Generation, PublishedSource, SourceChange, SourceDelta},
    model::Registration,
};
use std::os::unix::fs::DirEntryExt;

const POLICY: [u8; 32] = [13; 32];
const RETURNING: &str = "assets/returning";

#[test]
#[ignore = "requires the native FUSE provider"]
fn a_real_directory_key_survives_a_restored_manifest() {
    let f = Fixture::new();
    let root = f.dir.path().join("listing-lane");
    fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
    let lane = LanePool::new(f.project.clone(), NonZeroU16::MIN)
        .choose(BuildKey([0; 32]), &[LaneStatus::Empty])
        .unwrap()
        .unwrap()
        .lane;
    let mut pins = LanePins::open(
        lane,
        RunId::new("listing-epoch").unwrap(),
        &root,
        MountIntent::plan(&root).unwrap().parent_identity(),
    )
    .unwrap();
    let mut writer = Registration {
        run: RunId::new("listing-writer").unwrap(),
        seq: 1,
    };
    let mut generation = pins.begin_write(writer.clone()).unwrap();
    let (mut mirror, mut source) = freeze_listing(&mut pins, (&generation, &writer), &root);
    let original = source.manifest_digest().unwrap();
    let cold = list(&f, &mut pins, (&generation, &writer), &source, &root);
    for change in [
        SourceChange::Remove,
        SourceChange::File {
            bytes: b"A",
            executable: false,
        },
    ] {
        writer.seq += 1;
        generation = pins.begin_write(writer.clone()).unwrap();
        let base = source.manifest_digest().unwrap();
        let delta = SourceDelta::from_verified_changes(
            base,
            SystemTime::now(),
            [(RETURNING.into(), change)],
        )
        .unwrap();
        source
            .advance(&pins, (&generation, &writer), &delta, CAP)
            .unwrap();
        let (updated, inode) = list(&f, &mut pins, (&generation, &writer), &source, &root);
        if inode.is_none() {
            assert_ne!(updated, cold.0);
        } else {
            assert_ne!(
                inode, cold.1,
                "the native inode changed when the name returned"
            );
            assert_eq!(source.manifest_digest().unwrap(), original);
            assert_eq!(updated, cold.0);
        }
    }
    pins.begin_retirement(&generation).unwrap();
    mirror.evict(&mut pins, &generation).unwrap();
    pins.finish_retirement(&generation).unwrap();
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
    f: &Fixture,
    pins: &mut LanePins,
    (generation, writer): (&Generation, &Registration),
    source: &CachedSource,
    root: &Path,
) -> (Key, Option<u64>) {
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
    let measured = read_listing(f, &published, pins, writer);
    pins.publish(generation, writer, []).unwrap();
    published.retire(pins).unwrap();
    measured
}

fn read_listing(
    f: &Fixture,
    source: &PublishedSource,
    pins: &LanePins,
    writer: &Registration,
) -> (Key, Option<u64>) {
    let grant = source.claim(pins, writer).unwrap();
    let mount = grant.mount_request(CAP).unwrap();
    let root = mount.provider();
    let entries = fs::read_dir(root.join("assets")).unwrap();
    let inode = entries
        .map(Result::unwrap)
        .find(|entry| entry.file_name() == "returning")
        .map(|entry| entry.ino());
    let listing = Input {
        path: "assets".into(),
        kind: InputKind::Directory,
    };
    let snapshot = fast_gate_cache::Snapshot::take(
        root,
        &context("native listing"),
        &BTreeSet::from([listing]),
        &f.home.case_keys().unwrap(),
        SystemTime::now() + Duration::from_secs(3),
    )
    .unwrap();
    (snapshot.key().clone(), inode)
}
