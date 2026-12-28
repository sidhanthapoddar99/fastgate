use super::super::{Store, fixture_cache, fixture_tmpfs};
use super::*;
use std::sync::atomic::AtomicU64;

fn unchanged(_: &Path, _: &Path, _: &AtomicU64) -> io::Result<Publish> {
    Ok(Box::new(|| Ok(())))
}

pub(super) fn fixture() -> (tempfile::TempDir, Cache, PathBuf) {
    let temp = fixture_tmpfs();
    let store = Store::at(&temp.path().join("queue")).unwrap();
    let mut cache = fixture_cache(&store, temp.path());
    cache.packages(unchanged, |_, _| Ok(())).unwrap();
    let bucket = parent(&cache.dir).unwrap();
    let mut entry = disk::entry(bucket, &cache.boot).unwrap();
    entry.growth = CONTROL;
    entry.slice = Some(temp.path().to_owned());
    fs::write(temp.path().join("memory.max"), "1048576").unwrap();
    fs::write(temp.path().join("memory.current"), "4096").unwrap();
    fs::write(
        temp.path().join("memory.stat"),
        "anon 4096\nfile 0\nshmem 0\nkernel 0\ninactive_file 0\n",
    )
    .unwrap();
    disk::save(bucket, &entry).unwrap();
    let dir = cache.dir.join("workspace");
    fs::create_dir(&dir).unwrap();
    (temp, cache, dir)
}

#[test]
fn unmeasured_and_overlapping_compilers_cannot_spend_the_same_room() {
    let (temp, cache, dir) = fixture();
    let a = dir.join("a");
    let b = dir.join("b");
    assert!(reserve(&a, temp.path(), 0).is_err());
    let bytes = 200 * 1024;
    let compiler = reserve(&a, temp.path(), bytes).unwrap();
    assert!(reserve(&b, temp.path(), bytes).is_err());
    let bucket = parent(&cache.dir).unwrap();
    let entry = disk::entry(bucket, &cache.boot).unwrap();
    assert_eq!(entry.growth, CONTROL + bytes * 3 / 2);
    drop(compiler);
    assert!(reserve(&b, temp.path(), bytes).is_ok());
}

#[test]
fn finished_growth_is_measured_before_the_next_claim_and_a_hot_hit_reserves_again() {
    let (temp, cache, dir) = fixture();
    let a = dir.join("a");
    let compiler = reserve(&a, temp.path(), 4096).unwrap();
    fs::create_dir(&a).unwrap();
    fs::write(a.join("new"), [1; 8192]).unwrap();
    drop(compiler);
    let _reader = reserve(&a, temp.path(), 0).unwrap();
    let entry = disk::entry(parent(&cache.dir).unwrap(), &cache.boot).unwrap();
    assert_eq!(entry.growth, CONTROL + 12288);
    assert_eq!(entry.retained, 8192);
    assert!(cache.placement_notes()[0].contains("2048 bytes"));
}
