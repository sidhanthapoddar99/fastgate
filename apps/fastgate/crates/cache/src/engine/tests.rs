use super::*;
use fastgate_store::{Located, Source, Store};
use std::{
    cell::Cell,
    fs,
    os::unix::fs::PermissionsExt,
    time::{Duration, UNIX_EPOCH},
};

const BOOT: &str = "11111111-1111-1111-1111-111111111111";
const OTHER_BOOT: &str = "22222222-2222-2222-2222-222222222222";

fn home(root: &std::path::Path) -> Home {
    Home::open(&Located {
        path: root.join("home"),
        source: Source::Variable,
    })
    .unwrap()
}

#[test]
fn memo_requires_the_same_stamp_boot_and_wall_clock() {
    let dir = tempfile::tempdir().unwrap();
    let home = home(dir.path());
    memo::remember(&home, &[1; 32], BOOT, 200, &[2; 32]);

    assert_eq!(memo::lookup(&home, &[1; 32], BOOT, 200), Some([2; 32]));
    assert_eq!(memo::lookup(&home, &[3; 32], BOOT, 200), None);
    assert_eq!(memo::lookup(&home, &[1; 32], OTHER_BOOT, 200), None);
    assert_eq!(memo::lookup(&home, &[1; 32], BOOT, 199), None);
}

#[test]
fn memo_publication_skips_a_busy_store() {
    let dir = tempfile::tempdir().unwrap();
    let home = home(dir.path());
    let mut writer = Store::open(&home).unwrap();
    writer
        .batch(|_| {
            memo::remember(&home, &[1; 32], BOOT, 200, &[2; 32]);
            Ok(())
        })
        .unwrap();
    assert_eq!(memo::lookup(&home, &[1; 32], BOOT, 200), None);
    memo::remember(&home, &[1; 32], BOOT, 200, &[2; 32]);
    assert_eq!(memo::lookup(&home, &[1; 32], BOOT, 200), Some([2; 32]));
}

#[test]
fn a_write_open_that_succeeds_leaves_bytes_intact_and_always_rehashes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("image");
    fs::write(&path, b"image").unwrap();
    let home = home(dir.path());
    let calls = Cell::new(0);

    for _ in 0..2 {
        let mut file = File::open(&path).unwrap();
        assert!(!write_denied(&file));
        let observation = Observation::verified(&file);
        assert!(observation.is_none());
        let full = |image: &mut File| {
            calls.set(calls.get() + 1);
            hash(image)
        };
        let actual = digest(&mut file, &home, observation, Memo::Kept, full).unwrap();
        assert_eq!(actual, <Hash>::from(Sha256::digest(b"image")));
    }
    assert_eq!(calls.get(), 2);
    assert_eq!(fs::read(path).unwrap(), b"image");
}

#[test]
fn a_running_image_reuses_a_memo_only_with_a_complete_observation() {
    let dir = tempfile::tempdir().unwrap();
    let home = home(dir.path());
    let mut running = File::open("/proc/self/exe").unwrap();
    let Some(observation) = Observation::verified(&running) else {
        assert_eq!(engine_digest(&home).unwrap(), hash(&mut running).unwrap());
        return;
    };

    assert!(write_denied(&running));
    let expected = hash(&mut running).unwrap();
    let now = observation.recheck(&running).unwrap();
    memo::remember(
        &home,
        &observation.stamp.key,
        &observation.boot,
        now,
        &expected,
    );
    let observation = Observation::verified(&running).unwrap();
    let actual = digest(&mut running, &home, Some(observation), Memo::Kept, |_| {
        panic!("a valid running-image memo must skip the full hash")
    })
    .unwrap();
    assert_eq!(actual, expected);
}

/// A caller that credits without running reads a kept digest, and with none hashes the image, and
/// either way makes and changes no file in the home's store folder.
#[test]
fn a_read_only_digest_keeps_no_memo_and_makes_no_store_file() {
    let dir = tempfile::tempdir().unwrap();
    let home = home(dir.path());
    let mut running = File::open("/proc/self/exe").unwrap();
    let Some(observation) = Observation::verified(&running) else {
        assert_eq!(
            engine_digest_read_only(&home).unwrap(),
            hash(&mut running).unwrap()
        );
        return;
    };
    let expected = hash(&mut File::open("/proc/self/exe").unwrap()).unwrap();
    drop(Store::open(&home).unwrap());
    let store = home.path(fastgate_store::Area::Store);
    let before = folder(store.parent().unwrap());
    let actual = digest(&mut running, &home, Some(observation), Memo::ReadOnly, hash).unwrap();
    assert_eq!(actual, expected);
    assert_eq!(folder(store.parent().unwrap()), before);

    let observation = Observation::verified(&running).unwrap();
    let (stamp, boot) = (observation.stamp.key, observation.boot.clone());
    let now = observation.recheck(&running).unwrap();
    assert_eq!(memo::lookup_unchanged(&home, &stamp, &boot, now), None);
    memo::remember(&home, &stamp, &boot, now, &expected);
    let before = folder(store.parent().unwrap());
    let kept = |_: &mut File| -> io::Result<Hash> { panic!("a kept digest must skip the hash") };
    let observation = Observation::verified(&running).unwrap();
    let actual = digest(&mut running, &home, Some(observation), Memo::ReadOnly, kept).unwrap();
    assert_eq!(actual, expected);
    assert_eq!(folder(store.parent().unwrap()), before);
}

/// Each entry of a folder with its length and modification time, and the folder's own time.
fn folder(path: &std::path::Path) -> Vec<(std::ffi::OsString, u64, std::time::SystemTime)> {
    let mut entries: Vec<_> = fs::read_dir(path)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let meta = entry.metadata().unwrap();
            (entry.file_name(), meta.len(), meta.modified().unwrap())
        })
        .collect();
    entries.sort();
    let meta = fs::metadata(path).unwrap();
    entries.push((".".into(), 0, meta.modified().unwrap()));
    entries
}

#[test]
fn replacement_and_metadata_changes_do_not_share_image_stamps() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("image");
    fs::write(&path, b"old").unwrap();
    let mut pinned = File::open(&path).unwrap();
    let Some(original) = Stamp::read(&pinned) else {
        assert!(Observation::verified(&pinned).is_none());
        return;
    };

    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    let chmod = Stamp::read(&pinned).unwrap();
    assert_ne!(original, chmod);
    let time = UNIX_EPOCH + Duration::from_secs(1);
    File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(time)
        .unwrap();
    assert_ne!(chmod, Stamp::read(&pinned).unwrap());

    let replacement = dir.path().join("rebuilt");
    fs::write(&replacement, b"new").unwrap();
    fs::rename(replacement, &path).unwrap();
    let mut replacement = File::open(&path).unwrap();
    assert_ne!(
        Stamp::read(&pinned).unwrap(),
        Stamp::read(&replacement).unwrap()
    );
    assert_ne!(hash(&mut pinned).unwrap(), hash(&mut replacement).unwrap());
}

#[test]
fn a_changed_descriptor_stamp_refuses_an_existing_memo() {
    let dir = tempfile::tempdir().unwrap();
    let home = home(dir.path());
    let path = dir.path().join("image");
    fs::write(&path, b"old").unwrap();
    let mut image = File::open(&path).unwrap();
    let Some(stamp) = Stamp::read(&image) else {
        return;
    };
    let began = clock_ns(ClockId::Realtime).unwrap();
    memo::remember(&home, &stamp.key, BOOT, began, &[7; 32]);
    assert_eq!(memo::lookup(&home, &stamp.key, BOOT, began), Some([7; 32]));
    let observation = Observation {
        stamp,
        boot: BOOT.into(),
        began,
    };

    fs::write(&path, b"new bytes").unwrap();
    let actual = digest(&mut image, &home, Some(observation), Memo::Kept, hash).unwrap();
    assert_eq!(actual, <Hash>::from(Sha256::digest(b"new bytes")));
}
