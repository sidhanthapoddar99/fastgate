use super::*;
use std::os::unix::fs::MetadataExt;

fn store() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().expect("a folder");
    let store = Store::at(dir.path().join("store"));
    store.make().expect("its folders");
    (dir, store)
}

#[test]
fn a_kept_file_comes_out_as_a_file_of_its_own() {
    let (dir, store) = store();
    let made = dir.path().join("a.o");
    fs::write(&made, "object").expect("an object");
    let hash = <Hash>::from(Sha256::digest(b"object"));
    store.put(&made, &hash).expect("kept");
    let out = dir.path().join("b.o");
    assert!(store.take(&hash, &out, 0o644).expect("taken"));
    assert_eq!(fs::read(&out).expect("its bytes"), b"object");
    let ino = |path: &Path| fs::metadata(path).expect("a file").ino();
    assert_ne!(ino(&out), ino(&store.object(&hash)));
}

#[test]
fn a_kept_file_that_was_changed_in_place_is_dropped() {
    let (dir, store) = store();
    let made = dir.path().join("a.o");
    fs::write(&made, "object").expect("an object");
    let hash = <Hash>::from(Sha256::digest(b"object"));
    store.put(&made, &hash).expect("kept");
    // A tool that writes the build's object in place writes the store's too, when they are one.
    fs::write(store.object(&hash), "objecz").expect("a write in place");
    let out = dir.path().join("b.o");
    assert!(!store.take(&hash, &out, 0o644).expect("no file"));
    assert!(!out.exists());
    assert!(!store.object(&hash).exists());
}

#[test]
fn records_under_a_key_come_newest_first_and_a_broken_one_is_none() {
    let (_dir, store) = store();
    let key = [7; 32];
    store.record(&key, &1).expect("one");
    std::thread::sleep(std::time::Duration::from_millis(20));
    store.record(&key, &2).expect("two");
    let path = store.dir.join("keys").join(hex(&key)).join("broken.json");
    fs::write(path, [0; 8]).expect("zeros");
    assert_eq!(store.records::<u32>(&key), [2, 1]);
}

#[test]
fn a_second_compile_of_a_key_waits_for_the_first() {
    let (_dir, store) = store();
    let key = [1; 32];
    let (first, waited) = store.lock(&key);
    assert!(first.is_some() && !waited);
    let other = store.clone();
    let second = std::thread::spawn(move || other.lock(&key).1);
    std::thread::sleep(std::time::Duration::from_millis(50));
    drop(first);
    assert!(second.join().expect("the second"));
}
