use super::*;
use crate::lanes::mirror::tests::fixture;
use crate::lanes::{Snapshot, Source};
use std::fs::{self, File};
use std::path::Path;

fn prepare(mirror: &mut Mirror, generation: &Generation) {
    let snapshot = Snapshot::new([
        (
            "pkg/tracked".into(),
            Source::File {
                bytes: b"ours",
                executable: false,
            },
        ),
        (
            "local-link".into(),
            Source::Symlink(Path::new("pkg/tracked")),
        ),
    ])
    .unwrap();
    mirror.prepare(generation, &snapshot).unwrap();
}

#[test]
fn eviction_waits_for_pins_and_removes_just_one_owned_tree() {
    let (temp, lane, mut pins, grant) = fixture();
    let reader = RunId::new("reader").unwrap();
    let generation = pins.begin_write(grant.clone()).unwrap();
    let parent = File::open(temp.path()).unwrap();
    let mut mirror = Mirror::create(lane, &parent, OsStr::new("source")).unwrap();
    prepare(&mut mirror, &generation);
    let other = temp.path().join("other");
    fs::write(&other, b"outer").unwrap();
    pins.publish(&generation, &grant, [reader.clone()]).unwrap();
    assert_eq!(mirror.evict(&pins, &generation), Err(Errno::STALE));
    assert!(pins.begin_retirement(&generation).is_err());
    pins.reader_did_not_start(&generation, &reader).unwrap();
    pins.begin_retirement(&generation).unwrap();
    mirror.evict(&pins, &generation).unwrap();
    pins.finish_retirement(&generation).unwrap();
    assert!(!temp.path().join("source").exists());
    assert_eq!(fs::read(&other).unwrap(), b"outer");
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
}

#[test]
fn swapped_root_and_even_byte_identical_descendants_are_refused() {
    let (temp, lane, mut pins, grant) = fixture();
    let generation = pins.begin_write(grant.clone()).unwrap();
    let parent = File::open(temp.path()).unwrap();
    let mut mirror = Mirror::create(lane, &parent, OsStr::new("source")).unwrap();
    prepare(&mut mirror, &generation);
    pins.publish(&generation, &grant, []).unwrap();
    pins.begin_retirement(&generation).unwrap();

    let original = temp.path().join("original");
    let source = temp.path().join("source");
    fs::rename(&source, &original).unwrap();
    fs::create_dir(&source).unwrap();
    fs::write(source.join("foreign"), b"sentinel").unwrap();
    assert_eq!(mirror.evict(&pins, &generation), Err(Errno::STALE));
    assert_eq!(fs::read(source.join("foreign")).unwrap(), b"sentinel");

    fs::rename(&source, temp.path().join("foreign-tree")).unwrap();
    fs::rename(&original, &source).unwrap();
    let tracked = source.join("pkg/tracked");
    let moved = temp.path().join("saved-input");
    fs::rename(&tracked, &moved).unwrap();
    fs::write(&tracked, b"ours").unwrap();
    assert_eq!(mirror.evict(&pins, &generation), Err(Errno::STALE));
    assert_eq!(fs::read(&tracked).unwrap(), b"ours");
    assert_eq!(fs::read(&moved).unwrap(), b"ours");
}

#[test]
fn unknown_entries_and_quarantine_collisions_keep_the_foreign_objects() {
    let (temp, lane, mut pins, grant) = fixture();
    let generation = pins.begin_write(grant.clone()).unwrap();
    let parent = File::open(temp.path()).unwrap();
    let mut mirror = Mirror::create(lane, &parent, OsStr::new("source")).unwrap();
    prepare(&mut mirror, &generation);
    pins.publish(&generation, &grant, []).unwrap();
    pins.begin_retirement(&generation).unwrap();
    fs::write(temp.path().join("source/pkg/stray"), b"unknown").unwrap();
    assert_eq!(mirror.evict(&pins, &generation), Err(Errno::STALE));
    assert_eq!(
        fs::read(temp.path().join("source/pkg/stray")).unwrap(),
        b"unknown"
    );

    let foreign = temp.path().join("quarantine");
    fs::write(&foreign, b"foreign").unwrap();
    assert_eq!(
        mirror.root.quarantine(OsStr::new("quarantine")),
        Err(Errno::EXIST)
    );
    assert_eq!(fs::read(&foreign).unwrap(), b"foreign");
    assert!(temp.path().join("source/pkg/tracked").exists());
}

#[test]
fn unlink_rechecks_identity_after_tree_verification() {
    let (temp, lane, mut pins, grant) = fixture();
    let generation = pins.begin_write(grant).unwrap();
    let parent = File::open(temp.path()).unwrap();
    let mut mirror = Mirror::create(lane, &parent, OsStr::new("source")).unwrap();
    prepare(&mut mirror, &generation);
    let Contents::Prepared(_, manifest, inventory) = &mirror.contents else {
        panic!("source was not prepared");
    };
    tree::verify(&mirror.root.fd, manifest, inventory).unwrap();
    let path = Path::new("pkg/tracked");
    let file = temp.path().join("source").join(path);
    fs::rename(&file, temp.path().join("saved-original")).unwrap();
    fs::write(&file, b"ours").unwrap();
    assert_eq!(
        tree::remove_entry(
            &mirror.root.fd,
            path,
            &manifest.entries[path],
            inventory[path]
        ),
        Err(Errno::STALE),
    );
    assert_eq!(fs::read(&file).unwrap(), b"ours");
}
