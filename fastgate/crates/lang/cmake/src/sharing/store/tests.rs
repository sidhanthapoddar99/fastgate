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

/// Keeps `bytes` as an output made at `name` beside the store.
fn put(dir: &Path, store: &Store, name: &str, bytes: &[u8]) -> Hash {
    let made = dir.join(name);
    fs::write(&made, bytes).expect("an output");
    let hash = <Hash>::from(Sha256::digest(bytes));
    store.put(&made, &hash).expect("kept");
    hash
}

/// Whether the store's count is what a walk of it finds.
fn exact(store: &Store) -> bool {
    size::read(store.dir()) == Some(fastgate_base::fs::upkeep::bytes(store.dir()))
}

const MOST: u64 = 1 << 20;

#[test]
fn the_store_s_size_is_counted_as_files_come_and_go() {
    let (dir, store) = store();
    // With no count yet the store is walked once, and the count starts from what it found.
    assert!(store.settle_within(MOST).expect("settled"));
    assert!(exact(&store));
    let first = put(dir.path(), &store, "a.o", &[1; 300]);
    put(dir.path(), &store, "b.o", &[2; 500]);
    put(dir.path(), &store, "c.o", &[1; 300]);
    store.record(&[7; 32], &"what it read").expect("a record");
    store
        .record(&[7; 32], &"what it read")
        .expect("the same record");
    store.write("includes", &[3; 32], &vec!["a long name"; 10]);
    store.write("includes", &[3; 32], &vec!["short"; 2]);
    let header = dir.path().join("a.h");
    fs::write(&header, "int a;").expect("a header");
    std::thread::sleep(std::time::Duration::from_millis(20));
    let moment = clock::now(&store.tmp()).expect("the store's clock");
    let mut hashed = index::Index::load(store.dir());
    hashed.hash(&header, moment).expect("hashed");
    store.keep_index(&hashed);
    // An object whose bytes changed in place goes when it is taken.
    fs::write(store.object(&first), [9; 300]).expect("a write in place");
    let out = dir.path().join("out.o");
    assert!(!store.take(&first, &out, 0o644).expect("no file"));
    for _ in 0..2 {
        // The count follows every file, the index's fold too, so no walk is needed.
        assert!(!store.settle_within(MOST).expect("settled"));
        assert!(exact(&store));
    }
}

#[test]
fn the_store_is_walked_only_at_its_cap_or_without_a_count() {
    let (dir, store) = store();
    assert!(store.settle_within(MOST).expect("settled"));
    put(dir.path(), &store, "a.o", &[1; 300]);
    // A count at the cap is checked by a walk, which corrects it when the store is smaller.
    size::set(store.dir(), MOST).expect("a count");
    assert!(store.settle_within(MOST).expect("settled"));
    assert!(exact(&store));
    assert!(!store.settle_within(MOST).expect("settled"));
    // A store past the cap starts empty, and the next settle counts it again from a walk.
    let big = put(dir.path(), &store, "b.o", &vec![4; 2 * MOST as usize]);
    assert!(store.settle_within(MOST).expect("settled"));
    assert!(!store.object(&big).exists());
    assert!(store.settle_within(MOST).expect("settled"));
    assert!(exact(&store));
    // A damaged count is walked again.
    fs::write(store.dir().with_extension("size"), [0; 16]).expect("zeros");
    assert_eq!(size::read(store.dir()), None);
    assert!(store.settle_within(MOST).expect("settled"));
    assert!(exact(&store));
}
