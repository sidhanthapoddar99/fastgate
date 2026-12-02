use super::*;
use crate::lanes::{BuildKey, LaneId, LanePool, LaneStatus};
use crate::model::RunId;
use rustix::fs::{FileType, RawDir, SeekFrom, seek};
use std::mem::MaybeUninit;
use std::num::NonZeroU16;
use std::os::unix::fs::MetadataExt;

#[test]
#[ignore = "requires an approved unprivileged FUSE mount"]
fn getdents_and_seek_are_stable_across_slots_and_generations() {
    let (temp, lane, _, mut owner) = fixture();
    let first_root = temp.path().join("lane-0");
    let second_root = temp.path().join("lane-1");
    let mut first = durable_pins(&first_root, lane.clone());
    let mut second = durable_pins(&second_root, other_slot(&lane));
    let a = first.begin_write(owner.clone()).unwrap();
    let independent = second.begin_write(owner.clone()).unwrap();
    let a_source = source(b"A");
    let (_first_mirror, mut warm) = capture(&first_root, &mut first, (&a, &owner), &a_source);
    let (_second_mirror, cold) =
        capture(&second_root, &mut second, (&independent, &owner), &a_source);

    let initial = listings(&first_root, &mut first, (&a, &owner), &warm);
    let cross_slot = listings(&second_root, &mut second, (&independent, &owner), &cold);
    assert_ne!(a.lane(), independent.lane());
    assert_eq!(initial, cross_slot);

    owner.seq += 1;
    let b = first.begin_write(owner.clone()).unwrap();
    advance(&mut warm, &mut first, (&b, &owner), &source(b"B"), b"B");
    let edited = listings(&first_root, &mut first, (&b, &owner), &warm);
    assert_eq!(edited.root, initial.root);
    assert_eq!(edited.nested[..2], initial.nested[..2]);
    assert_ne!(edited.nested[2].inode, initial.nested[2].inode);

    owner.seq += 1;
    let restored = first.begin_write(owner.clone()).unwrap();
    advance(&mut warm, &mut first, (&restored, &owner), &a_source, b"A");
    assert_eq!(
        listings(&first_root, &mut first, (&restored, &owner), &warm),
        initial
    );
}

fn other_slot(lane: &LaneId) -> LaneId {
    LanePool::new(lane.project().clone(), NonZeroU16::new(2).unwrap())
        .choose(BuildKey([0; 32]), &[LaneStatus::Held, LaneStatus::Empty])
        .unwrap()
        .unwrap()
        .lane
}

fn durable_pins(root: &Path, lane: LaneId) -> LanePins {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().mode(0o700).create(root).unwrap();
    let control = root.join("control");
    fs::DirBuilder::new().mode(0o700).create(&control).unwrap();
    let identity = RootIdentity::durable(File::open(&control).unwrap()).unwrap();
    LanePins::open(lane, RunId::new("listings").unwrap(), &control, identity).unwrap()
}

fn source(bytes: &'static [u8]) -> Snapshot<'static> {
    Snapshot::new([
        file("é", b"bytes"),
        file("sub/stable", bytes),
        file("base", b"unchanged"),
        file("sub/z", b"more"),
        file("sub/zz", b"more"),
    ])
    .unwrap()
}

fn capture(
    parent: &Path,
    pins: &mut LanePins,
    owner: (&Generation, &Registration),
    snapshot: &Snapshot<'_>,
) -> (Mirror, CachedSource) {
    let mut mirror = Mirror::create(
        pins,
        owner,
        File::open(parent).unwrap(),
        OsStr::new("stage"),
    )
    .unwrap();
    mirror.prepare(owner.0, snapshot).unwrap();
    expect_snapshot(pins, owner.0, owner.1, snapshot);
    let source = mirror
        .capture_cache_source(
            CacheSourceUse::Eligible {
                view_policy: [11; 32],
            },
            pins,
            owner,
            CAP,
        )
        .unwrap()
        .unwrap();
    (mirror, source)
}

fn advance(
    cached: &mut CachedSource,
    pins: &mut LanePins,
    owner: (&Generation, &Registration),
    expected: &Snapshot<'_>,
    bytes: &[u8],
) {
    let delta = SourceDelta::from_verified_changes(
        cached.manifest_digest().unwrap(),
        SystemTime::now(),
        [(
            "sub/stable".into(),
            SourceChange::File {
                bytes,
                executable: true,
            },
        )],
    )
    .unwrap();
    cached.advance(pins, owner, &delta, CAP).unwrap();
    assert_eq!(
        cached.manifest_digest().unwrap(),
        expected.manifest().digest()
    );
    expect_snapshot(pins, owner.0, owner.1, expected);
}

#[derive(Debug, Eq, PartialEq)]
struct Listings {
    root: Vec<Record>,
    nested: Vec<Record>,
    projection: DirectoryProjection,
}

fn listings(
    parent: &Path,
    pins: &mut LanePins,
    owner: (&Generation, &Registration),
    cached: &CachedSource,
) -> Listings {
    let plan = MountIntent::plan(parent).unwrap();
    let mut publication = cached
        .publish(pins, owner.1, &plan, Path::new(VIEW))
        .unwrap();
    let captured = inspect(&publication.claim(pins, owner.1).unwrap(), plan.path());
    pins.publish(owner.0, owner.1, []).unwrap();
    publication.retire(pins).unwrap();
    captured
}

fn inspect(grant: &SourceGrant<'_>, path: &Path) -> Listings {
    let root = File::open(path).unwrap();
    let entered = grant.verify_current_namespace(&root).unwrap();
    let projection = grant.directory_projection().unwrap();
    assert_eq!(projection.version(), 1);
    assert_eq!(entered.directory_projection(), Some(projection));
    let root = read_and_resume(&root, &[b".", b"..", b"base", b"sub", "é".as_bytes()]);
    let nested = read_and_resume(
        &File::open(path.join("sub")).unwrap(),
        &[b".", b"..", b"stable", b"z", b"zz"],
    );
    for directory in [&root[0], &root[1], &root[3], &nested[0], &nested[1]] {
        assert_eq!(directory.kind, FileType::Directory);
    }
    for file in [&root[2], &root[4], &nested[2], &nested[3], &nested[4]] {
        assert_eq!(file.kind, FileType::RegularFile);
    }
    assert_eq!(root[0].inode, 1);
    assert_eq!(root[1].inode, root[0].inode);
    assert_eq!(nested[0].inode, root[3].inode);
    assert_eq!(nested[1].inode, root[0].inode);
    assert_eq!(
        fs::metadata(path.join("sub/stable")).unwrap().ino(),
        nested[2].inode
    );
    Listings {
        root,
        nested,
        projection,
    }
}

#[derive(Debug, Eq, PartialEq)]
struct Record {
    name: Vec<u8>,
    kind: FileType,
    inode: u64,
    cookie: u64,
}

fn read_and_resume(dir: &File, names: &[&[u8]]) -> Vec<Record> {
    let records = getdents(dir);
    assert_eq!(
        records
            .iter()
            .map(|r| r.name.as_slice())
            .collect::<Vec<_>>(),
        names
    );
    seek(dir, SeekFrom::Start(0)).unwrap();
    assert_eq!(getdents(dir), records);
    for (index, record) in records.iter().enumerate() {
        assert_eq!(record.cookie, (index + 1) as u64);
        seek(dir, SeekFrom::Start(record.cookie)).unwrap();
        assert_eq!(getdents(dir), records[index + 1..]);
    }
    records
}

fn getdents(dir: &File) -> Vec<Record> {
    let mut buffer = [MaybeUninit::uninit(); 96];
    let mut entries = RawDir::new(dir, &mut buffer);
    let mut records = Vec::new();
    while let Some(entry) = entries.next() {
        let entry = entry.unwrap();
        records.push(Record {
            name: entry.file_name().to_bytes().to_vec(),
            kind: entry.file_type(),
            inode: entry.ino(),
            cookie: entry.next_entry_cookie(),
        });
    }
    records
}
