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
fn a_new_unit_takes_memory_at_the_size_of_another_build_and_loses_its_notes_only_once() {
    let (temp, cache, dir) = fixture();
    let bucket = parent(&cache.dir).unwrap();
    let unit = dir.join("app");
    let unknown = reserve_new(&unit, temp.path(), 0).unwrap_err();
    assert_eq!(unknown.to_string(), "no earlier build of it on the disk");
    let compiler = reserve_new(&unit, temp.path(), 8192).unwrap();
    let entry = disk::entry(bucket, &cache.boot).unwrap();
    assert_eq!(entry.growth, CONTROL + 12288);
    // It fails, and leaves a folder without notes.
    fs::create_dir(&unit).unwrap();
    finish_compiler(compiler);
    let compiler = reserve_new(&unit, temp.path(), 8192).unwrap();
    fs::write(unit.join("notes"), [1; 4096]).unwrap();
    finish_compiler(compiler);

    // Another build needs the room, and the disk gets no copy.
    let (_, mut entry) = usage(bucket, &cache.boot).unwrap();
    let key = Path::new("workspace/app");
    save::remove(bucket, entry.payload, key).unwrap();
    let pool = entry.packages.as_mut().unwrap();
    pool.slots.get_mut(key).unwrap().bytes = 0;
    disk::save(bucket, &entry).unwrap();
    assert!(reserve_new(&unit, temp.path(), 8192).is_err());
    assert_eq!(cache.placement_summary().units_in_ram, 0);
    // The next notes are on the disk, and seed a session in memory.
    assert!(reserve(&unit, temp.path(), 8192).is_ok());
}

#[test]
fn after_a_compile_that_failed_the_session_on_the_disk_tells_the_size() {
    let (temp, cache, dir) = fixture();
    let unit = dir.join("app");
    let compiler = reserve(&unit, temp.path(), 8192).unwrap();
    fs::create_dir(&unit).unwrap();
    // A link with a long path takes a page.
    fs::write(unit.join("link"), [1; 4096]).unwrap();
    finish_compiler(compiler);
    let _again = reserve(&unit, temp.path(), 8192).unwrap();
    let entry = disk::entry(parent(&cache.dir).unwrap(), &cache.boot).unwrap();
    assert_eq!(entry.growth, CONTROL + 12288);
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
        "",
    )
    .unwrap();
    let b = borrow(
        &dir.join("app-test"),
        temp.path(),
        434_580_480,
        Kind::Notes("app".into()),
        "",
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
    assert!(!needs_saver(root, &cache.boot));
    let unit = dir.join("app");
    let pin = reserve(&unit, temp.path(), 4096).unwrap();
    fs::create_dir(&unit).unwrap();
    fs::write(unit.join("part"), b"new").unwrap();
    policy::compiled(&unit, Some(std::time::Duration::from_secs(1))).unwrap();
    finish_compiler(pin);
    usage(bucket, &cache.boot).unwrap();
    assert!(needs_saver(root, &cache.boot));
    let root = root.to_owned();
    let boot = cache.boot.clone();
    drop(cache);
    save::shutdown(&root, &boot, |_, _, _| panic!("saved cheap notes")).unwrap();
    assert!(!needs_saver(&root, &boot));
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
        "",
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

#[test]
fn unit_counts_track_notes_retries_fallbacks_and_reset_each_run() {
    let (temp, cache, dir) = fixture();
    let a = dir.join("a");
    let b = dir.join("b");
    // One refused (size 0) and one granted -> 1 of 2 in RAM.
    let err = reserve(&b, temp.path(), 0).unwrap_err();
    assert_eq!(err.to_string(), "no earlier build of it on the disk");
    let pin_a = reserve(&a, temp.path(), 4096).unwrap();
    let summary = cache.placement_summary();
    assert_eq!((summary.units, summary.units_in_ram), (2, 1));
    assert_eq!(
        summary.disk_reasons,
        vec![("no earlier build of it on the disk".to_owned(), 1)]
    );

    // Same crate asked twice counts once.
    finish_compiler(pin_a);
    let pin_a = reserve(&a, temp.path(), 4096).unwrap();
    let summary = cache.placement_summary();
    assert_eq!((summary.units, summary.units_in_ram), (2, 1));

    // Refused, then granted -> in RAM (2 of 2).
    let pin_b = reserve(&b, temp.path(), 4096).unwrap();
    let summary = cache.placement_summary();
    assert_eq!((summary.units, summary.units_in_ram), (2, 2));
    assert!(summary.disk_reasons.is_empty());

    // Output requests never change note unit counts.
    let _ = reserve_output(&dir.join("out-0"), temp.path(), 4096, false);
    assert_eq!(cache.placement_summary().units, 2);

    // Granted, then retry -> SSD.
    finish_compiler(pin_b);
    retry(&b).unwrap();
    let summary = cache.placement_summary();
    assert_eq!((summary.units, summary.units_in_ram), (2, 1));
    assert_eq!(
        summary.disk_reasons,
        vec![("no space left on the RAM disk".to_owned(), 1)]
    );

    // Granted, then seed fallback -> SSD.
    finish_compiler(pin_a);
    fallback(&a, "seed failed").unwrap();
    let summary = cache.placement_summary();
    assert_eq!((summary.units, summary.units_in_ram), (2, 0));
    assert_eq!(summary.disk_reasons.len(), 2);

    // A new run begins at 0.
    let bucket = parent(&cache.dir).unwrap().to_owned();
    let mut entry = disk::entry(&bucket, &cache.boot).unwrap();
    entry.slice = None;
    disk::save(&bucket, &entry).unwrap();
    let store = cache.store.clone();
    drop(cache);
    let mut next = fixture_cache(&store, temp.path());
    next.packages(unchanged).unwrap();
    let summary = next.placement_summary();
    assert_eq!((summary.units, summary.units_in_ram), (0, 0));
    assert!(summary.disk_reasons.is_empty());
}

/// A compiler of the check `writer` that replaces or adds the file `name` of `unit`.
fn compile(unit: &Path, source: &Path, (writer, name, bytes): (&str, &str, usize)) {
    let kind = Kind::Notes("app".into());
    let pin = borrow(unit, source, 8192, kind, writer).unwrap();
    fs::create_dir_all(unit).unwrap();
    fs::write(unit.join(name), vec![1; bytes]).unwrap();
    finish_compiler(pin);
}

#[test]
fn each_check_is_told_what_its_own_compilers_wrote_to_memory() {
    let (temp, cache, dir) = fixture();
    let bucket = parent(&cache.dir).unwrap();
    let (a, b) = (dir.join("a"), dir.join("b"));
    compile(&a, temp.path(), ("rust.a", "old", 4096));
    compile(&b, temp.path(), ("rust.b", "part", 8192));
    assert_eq!(cache.placement_summary().written, None, "not measured yet");
    usage(bucket, &cache.boot).unwrap();
    let written = |cache: &Cache| cache.placement_summary().written.unwrap();
    let first = [("rust.a".to_owned(), 4096), ("rust.b".to_owned(), 8192)];
    assert_eq!(written(&cache), first.clone().into());

    // rustc keeps an unchanged file of its last session, which writes nothing.
    let hour = std::time::Duration::from_secs(3600);
    let old = File::options().write(true).open(a.join("old")).unwrap();
    old.set_modified(std::time::SystemTime::now() - hour)
        .unwrap();
    compile(&a, temp.path(), ("rust.b", "new", 12288));
    usage(bucket, &cache.boot).unwrap();
    let again = [first[0].clone(), ("rust.b".to_owned(), 8192 + 12288)];
    assert_eq!(written(&cache), again.into());
}

#[test]
fn checkout_outputs_share_the_budget_and_an_archive_needs_a_measured_seed() {
    let (temp, cache, dir) = fixture();
    let bucket = parent(&cache.dir).unwrap();
    let mut entry = disk::entry(bucket, &cache.boot).unwrap();
    entry.packages.as_mut().unwrap().budget = CONTROL + 100_000;
    disk::save(bucket, &entry).unwrap();
    let notes = dir.join("notes");
    let archive = dir.join("link-a");
    let borrow = |bytes, program| reserve_link(&archive, temp.path(), &notes, bytes, program);
    assert!(borrow(0, false).is_err());
    let held = reserve(&notes, temp.path(), 16_384).unwrap();
    assert!(borrow(0, true).is_err());
    assert!(borrow(100_000, true).is_err());
    let (linked, available) = borrow(0, false).unwrap();
    assert_eq!(available, 24_576);
    finish_compiler(linked);
    finish_compiler(held);
}

#[test]
fn repeated_small_edits_only_risk_the_latest_session_at_shutdown() {
    use std::time::Duration;
    let (temp, cache, dir) = fixture();
    let bucket = parent(&cache.dir).unwrap();
    let root = parent(bucket).unwrap().to_owned();
    let unit = dir.join("app");
    for edit in 1..=12 {
        let pin = reserve(&unit, temp.path(), 4096).unwrap();
        fs::create_dir_all(&unit).unwrap();
        fs::write(unit.join("part"), [edit; 4096]).unwrap();
        policy::compiled(&unit, Some(Duration::from_secs(6))).unwrap();
        finish_compiler(pin);
        usage(bucket, &cache.boot).unwrap();
    }
    let boot = cache.boot.clone();
    drop(cache);
    let bytes = save::shutdown(&root, &boot, |_, _, _| {
        panic!("saved twelve edits' time for one short session")
    })
    .unwrap();
    assert_eq!(bytes, 0);
    assert!(!needs_saver(&root, &boot));
}
