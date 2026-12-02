use super::*;
use crate::lanes::mirror::tests::fixture;
use crate::lanes::{Snapshot, Source};
use std::ffi::OsStr;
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
    let (temp, _lane, mut pins, grant) = fixture();
    let reader = RunId::new("reader").unwrap();
    let generation = pins.begin_write(grant.clone()).unwrap();
    let parent = File::open(temp.path()).unwrap();
    let mut mirror = Mirror::create(
        &mut pins,
        (&generation, &grant),
        &parent,
        OsStr::new("source"),
    )
    .unwrap();
    prepare(&mut mirror, &generation);
    let other = temp.path().join("other");
    fs::write(&other, b"outer").unwrap();
    pins.publish(&generation, &grant, [reader.clone()]).unwrap();
    assert_eq!(mirror.evict(&mut pins, &generation), Err(Errno::STALE));
    assert!(pins.begin_retirement(&generation).is_err());
    pins.reader_did_not_start(&generation, &reader).unwrap();
    pins.begin_retirement(&generation).unwrap();
    mirror.evict(&mut pins, &generation).unwrap();
    pins.finish_retirement(&generation).unwrap();
    assert!(!temp.path().join("source").exists());
    assert_eq!(fs::read(&other).unwrap(), b"outer");
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
}

#[test]
fn swapped_root_and_even_byte_identical_descendants_are_refused() {
    let (temp, _lane, mut pins, grant) = fixture();
    let generation = pins.begin_write(grant.clone()).unwrap();
    let parent = File::open(temp.path()).unwrap();
    let mut mirror = Mirror::create(
        &mut pins,
        (&generation, &grant),
        &parent,
        OsStr::new("source"),
    )
    .unwrap();
    prepare(&mut mirror, &generation);
    pins.publish(&generation, &grant, []).unwrap();
    pins.begin_retirement(&generation).unwrap();

    let original = temp.path().join("original");
    let source = temp.path().join("source");
    fs::rename(&source, &original).unwrap();
    fs::create_dir(&source).unwrap();
    fs::write(source.join("foreign"), b"sentinel").unwrap();
    assert_eq!(mirror.evict(&mut pins, &generation), Err(Errno::STALE));
    assert_eq!(fs::read(source.join("foreign")).unwrap(), b"sentinel");

    fs::rename(&source, temp.path().join("foreign-tree")).unwrap();
    fs::rename(&original, &source).unwrap();
    let tracked = source.join("pkg/tracked");
    let moved = temp.path().join("saved-input");
    fs::rename(&tracked, &moved).unwrap();
    fs::write(&tracked, b"ours").unwrap();
    assert_eq!(mirror.evict(&mut pins, &generation), Err(Errno::STALE));
    assert_eq!(fs::read(&tracked).unwrap(), b"ours");
    assert_eq!(fs::read(&moved).unwrap(), b"ours");
}

#[test]
fn unknown_entries_and_quarantine_collisions_keep_the_foreign_objects() {
    let (temp, _lane, mut pins, grant) = fixture();
    let generation = pins.begin_write(grant.clone()).unwrap();
    let parent = File::open(temp.path()).unwrap();
    let mut mirror = Mirror::create(
        &mut pins,
        (&generation, &grant),
        &parent,
        OsStr::new("source"),
    )
    .unwrap();
    prepare(&mut mirror, &generation);
    pins.publish(&generation, &grant, []).unwrap();
    pins.begin_retirement(&generation).unwrap();
    fs::write(temp.path().join("source/pkg/stray"), b"unknown").unwrap();
    assert_eq!(mirror.evict(&mut pins, &generation), Err(Errno::STALE));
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
    let (temp, _lane, mut pins, grant) = fixture();
    let generation = pins.begin_write(grant.clone()).unwrap();
    let parent = File::open(temp.path()).unwrap();
    let mut mirror = Mirror::create(
        &mut pins,
        (&generation, &grant),
        &parent,
        OsStr::new("source"),
    )
    .unwrap();
    prepare(&mut mirror, &generation);
    let Contents::Prepared(_, manifest) = &mirror.contents else {
        panic!("source was not prepared");
    };
    tree::verify(&mirror.root.fd, manifest, &mirror.inventory).unwrap();
    let path = Path::new("pkg/tracked");
    let file = temp.path().join("source").join(path);
    fs::rename(&file, temp.path().join("saved-original")).unwrap();
    fs::write(&file, b"ours").unwrap();
    assert_eq!(
        tree::remove_entry(&mirror.root.fd, path, mirror.inventory[path]),
        Err(Errno::STALE),
    );
    assert_eq!(fs::read(&file).unwrap(), b"ours");
}

#[test]
fn cancelled_writer_can_retire_a_predecessor_staging_tree() {
    let (temp, _, mut pins, mut writer) = fixture();
    let parent = File::open(temp.path()).unwrap();
    let a = pins.begin_write(writer.clone()).unwrap();
    let mut mirror =
        Mirror::create(&mut pins, (&a, &writer), &parent, OsStr::new("source")).unwrap();
    prepare(&mut mirror, &a);
    pins.publish(&a, &writer, []).unwrap();
    writer.seq += 1;
    let b = pins.begin_write(writer.clone()).unwrap();
    pins.discard_writer(&b, &writer).unwrap();
    pins.begin_retirement(&b).unwrap();
    assert!(pins.finish_retirement(&b).is_err());
    assert_eq!(mirror.evict(&mut pins, &a), Err(Errno::STALE));
    mirror.evict(&mut pins, &b).unwrap();
    pins.finish_retirement(&b).unwrap();
    assert!(!temp.path().join("source").exists());
}

#[test]
fn partial_write_and_interrupted_unlink_preserve_owned_cleanup_progress() {
    let (temp, _, mut pins, writer) = fixture();
    let a = pins.begin_write(writer.clone()).unwrap();
    let parent = File::open(temp.path()).unwrap();
    let mut mirror =
        Mirror::create(&mut pins, (&a, &writer), &parent, OsStr::new("source")).unwrap();
    let source = temp.path().join("source");
    let snapshot = Snapshot::new(["a", "z"].map(|name| {
        (
            name.into(),
            Source::File {
                bytes: b"complete",
                executable: false,
            },
        )
    }))
    .unwrap();
    assert_eq!(
        mirror.prepare_with(&a, &snapshot, |path| {
            if path == Path::new("z") {
                fs::write(source.join(path), b"part").unwrap();
                return Err(Errno::NOSPC);
            }
            Ok(())
        }),
        Err(Errno::NOSPC)
    );
    assert_eq!(fs::read(source.join("z")).unwrap(), b"part");
    assert!(mirror.verify(&a).is_err());
    pins.discard_writer(&a, &writer).unwrap();
    pins.begin_retirement(&a).unwrap();
    assert_eq!(
        mirror.evict_with(&mut pins, &a, |path| {
            if path == Path::new("a") {
                Err(Errno::AGAIN)
            } else {
                Ok(())
            }
        }),
        Err(Errno::AGAIN)
    );
    let quarantine = temp.path().join(&mirror.root.name);
    assert!(quarantine.join("a").exists());
    assert!(!quarantine.join("z").exists());
    assert!(pins.finish_retirement(&a).is_err());

    let foreign = quarantine.join("foreign");
    fs::write(&foreign, b"keep").unwrap();
    assert_eq!(mirror.evict(&mut pins, &a), Err(Errno::STALE));
    assert_eq!(fs::read(&foreign).unwrap(), b"keep");
    fs::rename(&foreign, temp.path().join("foreign")).unwrap();
    mirror.evict(&mut pins, &a).unwrap();
    pins.finish_retirement(&a).unwrap();
    assert!(!quarantine.exists());
    assert_eq!(fs::read(temp.path().join("foreign")).unwrap(), b"keep");
}
