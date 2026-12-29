use super::super::{Store, fixture_cache, fixture_tmpfs};
use super::*;
use std::sync::atomic::AtomicU64;

fn unchanged(_: &Path, _: &Path, _: &AtomicU64) -> io::Result<Publish> {
    Ok(Box::new(|| Ok(())))
}

// The real wrapper gives rustc an inheritable descriptor. In a parallel
// test another child may inherit it, so dropping our copy alone does not
// reliably mark the end of a simulated compiler.
pub(super) fn finish_compiler(pin: File) {
    pin.unlock().unwrap();
}

pub(super) fn fixture() -> (tempfile::TempDir, Cache, PathBuf) {
    with_stage(unchanged)
}

pub(super) fn with_stage(stage: Stage) -> (tempfile::TempDir, Cache, PathBuf) {
    let temp = fixture_tmpfs();
    let store = Store::at(&temp.path().join("queue")).unwrap();
    let mut cache = fixture_cache(&store, temp.path());
    cache.packages(stage).unwrap();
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
    finish_compiler(compiler);
    assert!(reserve(&b, temp.path(), bytes).is_ok());
}

#[test]
fn finished_growth_is_measured_before_the_next_claim_and_a_hot_hit_reserves_again() {
    let (temp, cache, dir) = fixture();
    let a = dir.join("a");
    let compiler = reserve(&a, temp.path(), 4096).unwrap();
    fs::create_dir(&a).unwrap();
    fs::write(a.join("new"), [1; 8192]).unwrap();
    finish_compiler(compiler);
    let _reader = reserve(&a, temp.path(), 0).unwrap();
    let entry = disk::entry(parent(&cache.dir).unwrap(), &cache.boot).unwrap();
    assert_eq!(entry.growth, CONTROL + 12288);
    assert_eq!(entry.retained, 8192);
    assert!(cache.placement_report().0[0].contains("2048 bytes"));
}

#[test]
fn each_compiler_reserves_only_its_unit_with_the_old_generation_already_counted() {
    let (temp, cache, dir) = fixture();
    let bucket = parent(&cache.dir).unwrap();
    let mut entry = disk::entry(bucket, &cache.boot).unwrap();
    let pool = entry.packages.as_mut().unwrap();
    pool.budget = 12 << 30;
    pool.grant = 6 << 30;
    let old = 5_810_941_952;
    let idle = 3_991_900_160 + 1_041_174_528;
    let other = temp.path().join("idle");
    fs::create_dir(&other).unwrap();
    let b = super::super::claim(&cache.store, pool.budget, pool.grant, &other, None).unwrap();
    let path = parent(&b.dir).unwrap();
    let mut previous = disk::entry(path, &cache.boot).unwrap();
    previous.retained = idle;
    previous.idle = Some(idle);
    previous.growth = 0;
    disk::save(path, &previous).unwrap();
    drop(b);
    pool.initial = old;
    entry.retained = old;
    fs::write(temp.path().join("memory.max"), (64u64 << 30).to_string()).unwrap();
    disk::save(bucket, &entry).unwrap();
    let a = borrow(
        &dir.join("app-lib"),
        temp.path(),
        400_000_000,
        Kind::Notes("app".into()),
    )
    .unwrap();
    let b = borrow(
        &dir.join("app-test"),
        temp.path(),
        434_580_480,
        Kind::Notes("app".into()),
    )
    .unwrap();
    let entry = disk::entry(bucket, &cache.boot).unwrap();
    assert_eq!(entry.retained, old);
    assert_eq!(entry.growth, CONTROL + 1_251_870_720);
    assert!(entry.retained + idle + entry.growth < 12 << 30);
    assert!(entry.retained + idle + 2 * entry.growth > 12 << 30);
    assert_eq!(
        usage(bucket, &cache.boot).unwrap().0.used,
        old + idle + entry.growth
    );
    drop((a, b));
}

#[test]
fn shutdown_discards_cheap_notes_and_leaves_nothing_to_arm() {
    let (temp, cache, dir) = fixture();
    let bucket = parent(&cache.dir).unwrap();
    let root = parent(bucket).unwrap();
    assert!(!save::dirty(root, &cache.boot).unwrap());
    let unit = dir.join("app");
    let pin = reserve(&unit, temp.path(), 4096).unwrap();
    fs::create_dir(&unit).unwrap();
    fs::write(unit.join("part"), b"new").unwrap();
    policy::compiled(&unit, Some(std::time::Duration::from_secs(1))).unwrap();
    finish_compiler(pin);
    usage(bucket, &cache.boot).unwrap();
    assert!(save::dirty(root, &cache.boot).unwrap());
    let root = root.to_owned();
    let boot = cache.boot.clone();
    drop(cache);
    save::shutdown(&root, &boot, |_, _, _| panic!("saved cheap notes")).unwrap();
    assert!(!save::dirty(&root, &boot).unwrap());
}

#[test]
fn notes_first_protects_unclaimed_notes_and_counts_a_promotion_only_once() {
    let (temp, cache, dir) = fixture();
    let bucket = parent(&cache.dir).unwrap();
    let mut entry = disk::entry(bucket, &cache.boot).unwrap();
    let pool = entry.packages.as_mut().unwrap();
    pool.initial = 4096;
    pool.budget = CONTROL + 200_000;
    pool.claim(
        Path::new("workspace/lib"),
        temp.path(),
        120_000,
        0,
        Kind::Notes("app".into()),
    )
    .unwrap();
    disk::save(bucket, &entry).unwrap();
    let output = dir.join("unit-0");
    assert!(reserve_output(&output, temp.path(), 10_000, false).is_err());
    finish_compiler(reserve(&dir.join("lib"), temp.path(), 120_000).unwrap());
    let first = reserve_output(&output, temp.path(), 4096, false).unwrap();
    fs::create_dir(&output).unwrap();
    fs::write(output.join("lib"), [0; 4096]).unwrap();
    finish_compiler(first);
    let again = reserve_output(&output, temp.path(), 0, false).unwrap();
    finish_compiler(again);
    usage(bucket, &cache.boot).unwrap();
    assert_eq!(cache.placement_report().1, 4096);
    released(&output, 1234).unwrap();
    assert_eq!(cache.placement_report().2, 1234);
}
