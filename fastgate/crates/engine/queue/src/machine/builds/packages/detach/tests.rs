use super::*;
use crate::builds::packages::{
    self, CONTROL, Cache, Kind, journal, parent, policy, tests::fixture,
};
use crate::builds::{fixture_cache, inventory};
use fastgate_base::test_wait::HUNG;
use std::fs::{self, File};
use std::path::PathBuf;
use std::sync::{Barrier, mpsc};
use tempfile::TempDir;

const OLD: u64 = 256 * 1024;
const UNIT: u64 = 32 * 1024;

struct Pair {
    root: TempDir,
    current: Cache,
    dir: PathBuf,
    old: PathBuf,
}

impl Pair {
    fn new() -> Self {
        Self::with_threshold(None)
    }

    fn with_threshold(threshold: Option<&str>) -> Self {
        let (root, mut current, dir) = fixture();
        // No slower fallback may hide a refusal in these tests.
        drop(current.saver.take());
        let old = idle(&current, root.path(), threshold);
        let bucket = parent(&current.dir).unwrap();
        let mut entry = disk::entry(bucket, &current.boot).unwrap();
        let pool = entry.packages.as_mut().unwrap();
        pool.budget = CONTROL + OLD;
        pool.policy = policy::parse(threshold, None).unwrap();
        disk::save(bucket, &entry).unwrap();
        Self {
            root,
            current,
            dir,
            old,
        }
    }

    fn reserve(&self, name: &str) -> io::Result<File> {
        packages::reserve(&self.dir.join(name), self.root.path(), UNIT)
    }

    fn usage(&self) -> Usage {
        let _lock = packages::lock(&self.old).unwrap();
        packages::usage(parent(&self.current.dir).unwrap(), &self.current.boot)
            .unwrap()
            .0
    }

    fn retired(&self) -> PathBuf {
        fs::read_dir(parent(&self.old).unwrap())
            .unwrap()
            .flatten()
            .map(|item| item.path())
            .find(|path| journal::pending(path))
            .unwrap()
    }

    fn finish(&self, resume: impl FnOnce()) {
        let retiring = self.retired();
        let pin = File::open(retiring.join("pin")).unwrap();
        resume();
        let _finished = FileLock::exclusive(pin).unwrap();
        assert!(!retiring.exists());
        assert_eq!(self.usage().retiring, 0);
    }
}

fn idle(cache: &Cache, root: &Path, threshold: Option<&str>) -> PathBuf {
    let checkout = root.join("old");
    fs::create_dir(&checkout).unwrap();
    let b = fixture_cache(&cache.store, &checkout);
    let bucket = parent(&b.dir).unwrap();
    let key = Path::new("workspace/lib");
    fs::create_dir_all(b.dir.join(key)).unwrap();
    fs::write(b.dir.join(key).join("object"), vec![1; OLD as usize]).unwrap();
    let mut entry = disk::entry(bucket, &cache.boot).unwrap();
    let mut pool = Pool {
        policy: policy::parse(threshold, None).unwrap(),
        ..Pool::default()
    };
    pool.claim(key, root, OLD, 0, Kind::Notes("app".into()), "")
        .unwrap();
    let slot = pool.slots.get_mut(key).unwrap();
    slot.bytes = OLD;
    slot.work_us = 1_000_000;
    entry.packages = Some(pool);
    entry.retained = OLD;
    entry.idle = Some(OLD);
    entry.growth = 0;
    disk::save(bucket, &entry).unwrap();
    bucket.to_path_buf()
}

#[test]
fn first_claim_uses_the_slot_before_any_files_are_unlinked() {
    let pair = Pair::new();
    let (entered, waiting) = mpsc::channel();
    let (resume, blocked) = mpsc::channel();
    let _stall = disk::install_eviction_stall(Some((entered, blocked)));
    let _compiler = pair.reserve("first").unwrap();
    waiting.recv_timeout(HUNG).unwrap();
    assert!(!pair.old.exists());
    assert!(pair.retired().join("target/workspace/lib/object").is_file());
    let used = pair.usage();
    assert_eq!(used.live(), CONTROL + UNIT * 3 / 2);
    assert_eq!(used.used, used.live() + OLD);
    let report = inventory(Some(&pair.current.store)).unwrap();
    assert_eq!(report.usage.total.occupied_bytes, OLD);
    assert_eq!(report.checkouts.len(), 1);
    assert!(pair.current.placement_report().0.is_empty());
    pair.finish(|| drop(resume));
}

#[test]
fn three_simultaneous_claims_share_one_detachment() {
    let pair = Pair::with_threshold(Some("never"));
    let start = Barrier::new(3);
    let (entered, waiting) = mpsc::channel();
    let held = std::thread::scope(|scope| {
        let handles = ["lib", "test", "integration"].map(|name| {
            let entered = entered.clone();
            let (pair, start) = (&pair, &start);
            scope.spawn(move || {
                let (resume, blocked) = mpsc::channel();
                let _stall = disk::install_eviction_stall(Some((entered, blocked)));
                start.wait();
                (pair.reserve(name).unwrap(), resume)
            })
        });
        handles.map(|handle| handle.join().unwrap())
    });
    waiting.recv_timeout(HUNG).unwrap();
    let used = pair.usage();
    assert_eq!(used.retiring, OLD);
    assert_eq!(used.live(), CONTROL + 3 * UNIT * 3 / 2);
    assert!(pair.current.placement_report().0.is_empty());
    pair.finish(|| drop(held));
}

#[test]
fn a_checkout_or_compiler_pin_keeps_the_tree_in_place() {
    let pair = Pair::new();
    let owner = disk::pin(&pair.old).unwrap();
    assert!(pair.reserve("busy").is_err());
    drop(owner);
    let _reader =
        packages::reader(&pair.old.join("target/workspace/lib"), pair.root.path()).unwrap();
    assert!(pair.reserve("reading").is_err());
    assert!(pair.old.join("target/workspace/lib/object").is_file());
}

#[test]
fn a_crash_after_detach_never_exposes_the_retired_generation() {
    let pair = Pair::new();
    let (_, mut jobs) = pair.usage().prepare(UNIT).unwrap();
    jobs[0].detach().unwrap();
    drop(jobs);
    let tombstone = pair.retired();
    assert!(!pair.old.exists());
    assert!(disk::entry(&tombstone, &pair.current.boot).is_err());
    assert_eq!(pair.usage().retiring, OLD);
    let next = fixture_cache(&pair.current.store, &pair.root.path().join("old"));
    assert!(!tombstone.exists());
    assert_eq!(next.directory().parent().unwrap(), pair.old);
    assert!(!next.directory().join("workspace/lib/object").exists());
}

#[test]
fn a_tree_with_valuable_notes_or_an_output_needs_the_saver() {
    let pair = Pair::new();
    let mut entry = disk::entry(&pair.old, &pair.current.boot).unwrap();
    for (output, work_us) in [(false, policy::SAVE_AFTER_US), (true, 0)] {
        let slot = entry
            .packages
            .as_mut()
            .unwrap()
            .slots
            .values_mut()
            .next()
            .unwrap();
        slot.output = output;
        slot.work_us = work_us;
        disk::save(&pair.old, &entry).unwrap();
        assert!(pair.reserve("new").is_err());
        assert!(pair.old.is_dir());
    }
}

#[test]
fn a_failed_reservation_restores_the_original_name() {
    let pair = Pair::new();
    let (_, jobs) = pair.usage().prepare(UNIT).unwrap();
    let entry = disk::entry(parent(&pair.current.dir).unwrap(), &pair.current.boot).unwrap();
    let _lock = packages::lock(&pair.old).unwrap();
    let error = publish(&pair.root.path().join("missing"), &entry, jobs).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    assert!(pair.old.join("target/workspace/lib/object").is_file());
    assert!(disk::entry(&pair.old, &pair.current.boot).is_ok());
}

#[test]
fn detaching_never_substitutes_for_physical_room() {
    let pair = Pair::new();
    fs::write(pair.root.path().join("memory.current"), "1048576").unwrap();
    assert!(pair.reserve("tight").is_err());
    assert!(pair.old.join("target/workspace/lib/object").is_file());
}

#[test]
fn memory_admission_reclaims_a_package_tree_only_after_its_reader_leaves() {
    let pair = Pair::new();
    let store = &pair.current.store;
    let notes = pair.old.join("target/workspace/lib");
    let reader = packages::reader(&notes, pair.root.path()).unwrap();
    let mut running = std::sync::Weak::new();
    assert!(!crate::builds::idle_for_admission(
        store,
        UNIT,
        None,
        None,
        &mut running
    ));
    assert!(notes.is_dir());
    packages::tests::finish_compiler(reader);
    assert_eq!(crate::builds::idle_bytes(store), OLD);
    // A larger shortage must not keep every idle checkout in memory
    // while the queue also waits for a running checkout to finish.
    assert!(crate::builds::idle_for_admission(
        store,
        OLD + UNIT,
        None,
        None,
        &mut running
    ));
    assert!(!pair.old.exists());
    assert!(pair.current.directory().is_dir());
}

#[test]
fn a_due_checkout_saves_only_valuable_packages_and_retries_failed_copies() {
    use std::sync::atomic::{AtomicU64, Ordering};
    let pair = Pair::new();
    let store = &pair.current.store;
    let mut entry = disk::entry(&pair.old, &pair.current.boot).unwrap();
    let pool = entry.packages.as_mut().unwrap();
    pool.slots.values_mut().next().unwrap().work_us = policy::SAVE_AFTER_US;
    entry.used_at = 100;
    disk::save(&pair.old, &entry).unwrap();
    let fail = |_: &Path, _: &Path, _: &AtomicU64| Err(io::Error::other("disk full"));
    let sweep = |at, stage: packages::Stage| crate::builds::clear_idle(store, at, stage);
    assert_eq!(sweep(99, fail).unwrap(), 0);
    assert!(sweep(100, fail).is_err());
    assert!(pair.old.join("target/workspace/lib/object").is_file());
    let save = |_: &Path, disk: &Path, count: &AtomicU64| -> io::Result<packages::Publish> {
        count.fetch_add(OLD, Ordering::Relaxed);
        let saved = disk.join("saved");
        Ok(Box::new(move || fs::write(saved, b"saved")))
    };
    assert_eq!(sweep(100, save).unwrap(), OLD);
    assert!(pair.root.path().join("saved").is_file());
    assert!(!pair.old.exists());
    assert!(pair.current.directory().is_dir());
}

fn no_copy(_: &Path, _: &Path, _: &std::sync::atomic::AtomicU64) -> io::Result<packages::Publish> {
    panic!("must not publish into an unrelated disk tree")
}

#[test]
fn cleaned_or_replaced_sources_release_the_old_checkout() {
    for replace in [false, true] {
        let pair = Pair::new();
        let mut entry = disk::entry(&pair.old, &pair.current.boot).unwrap();
        let slot = entry
            .packages
            .as_mut()
            .unwrap()
            .slots
            .values_mut()
            .next()
            .unwrap();
        let source = pair.root.path().join("old/target");
        fs::create_dir(&source).unwrap();
        slot.source = source.clone();
        slot.identity = packages::Identity::of(&source.metadata().unwrap());
        slot.work_us = policy::SAVE_AFTER_US;
        disk::save(&pair.old, &entry).unwrap();
        fs::rename(&source, source.with_extension("previous")).unwrap();
        if replace {
            fs::create_dir(&source).unwrap();
            fs::write(source.join("new"), b"unrelated").unwrap();
        }
        assert_eq!(
            crate::builds::clear_idle(&pair.current.store, u64::MAX, no_copy).unwrap(),
            OLD
        );
        assert!(!pair.old.exists());
        if replace {
            assert_eq!(fs::read(source.join("new")).unwrap(), b"unrelated");
        }
    }
}

#[test]
fn admission_publishes_outside_the_read_cutoff() {
    let pair = Pair::with_threshold(Some("0"));
    let stage = |_: &Path,
                 disk: &Path,
                 _: &std::sync::atomic::AtomicU64|
     -> io::Result<packages::Publish> {
        if fastgate_base::bounded_io::call_cutoff().is_some() {
            return Err(io::Error::other("save inherited a read deadline"));
        }
        let marker = disk.join("published");
        Ok(Box::new(move || fs::write(marker, b"done")))
    };
    assert!(crate::builds::idle_for_admission(
        &pair.current.store,
        UNIT,
        None,
        Some(stage),
        &mut Default::default()
    ));
    assert!(pair.root.path().join("published").exists());
    assert!(!pair.old.exists());
}

#[test]
fn interrupted_retirement_may_have_already_removed_the_ram_unit() {
    let pair = Pair::with_threshold(Some("0"));
    fs::remove_dir_all(pair.old.join("target/workspace/lib")).unwrap();
    crate::builds::clear_idle(&pair.current.store, u64::MAX, no_copy).unwrap();
    assert!(!pair.old.exists());
}

#[test]
fn clearing_waits_for_the_compilers_catalogue_transaction() {
    let pair = Pair::new();
    let store = &pair.current.store;
    let (started, ready) = mpsc::channel();
    let (sent, answer) = mpsc::channel();
    let held = packages::lock(&pair.old).unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            started.send(()).unwrap();
            sent.send(crate::builds::clear_idle(store, u64::MAX, no_copy))
                .unwrap();
        });
        ready.recv_timeout(HUNG).unwrap();
        let early = answer.recv_timeout(std::time::Duration::from_millis(50));
        drop(held);
        assert!(
            matches!(early, Err(mpsc::RecvTimeoutError::Timeout)),
            "{early:?}"
        );
        assert_eq!(answer.recv_timeout(HUNG).unwrap().unwrap(), OLD);
    });
    assert!(!pair.old.exists());
    assert!(pair.current.directory().is_dir());
}

mod admission;

fn siblings() -> Pair {
    let pair = Pair::new();
    let mut entry = disk::entry(&pair.old, &pair.current.boot).unwrap();
    let pool = entry.packages.as_mut().unwrap();
    let key = Path::new("workspace/test");
    fs::create_dir(pair.old.join("target").join(key)).unwrap();
    pool.claim(key, pair.root.path(), OLD, 0, Kind::Notes("app".into()), "")
        .unwrap();
    let slot = pool.slots.get_mut(key).unwrap();
    slot.bytes = OLD;
    slot.work_us = 40_000_000;
    pool.slots
        .get_mut(Path::new("workspace/lib"))
        .unwrap()
        .work_us = 30_000_000;
    entry.retained = OLD * 2;
    entry.idle = Some(OLD * 2);
    disk::save(&pair.old, &entry).unwrap();
    pair
}

#[test]
fn retry_keeps_the_combined_value_of_a_partially_saved_package() {
    let pair = siblings();
    let stage = |ram: &Path,
                 disk: &Path,
                 _: &std::sync::atomic::AtomicU64|
     -> io::Result<packages::Publish> {
        let dest = disk.join(ram.file_name().unwrap());
        if dest.ends_with("lib") && !disk.join("retry").exists() {
            return Err(io::Error::other("disk full"));
        }
        Ok(Box::new(move || fs::create_dir(dest)))
    };
    let clear = || crate::builds::clear_idle(&pair.current.store, u64::MAX, stage);
    assert!(clear().is_err());
    assert!(pair.root.path().join("test").exists());
    fs::create_dir(pair.root.path().join("retry")).unwrap();
    clear().unwrap();
    assert!(pair.root.path().join("lib").exists());
    assert!(!pair.old.exists());
}

#[test]
fn a_quarantined_neighbour_does_not_hide_retained_bytes() {
    let pair = Pair::new();
    let bytes = || crate::builds::retained_bytes(&pair.current.store).unwrap();
    assert_eq!(bytes(), OLD);
    fs::create_dir(parent(&pair.old).unwrap().join("quarantined")).unwrap();
    assert_eq!(bytes(), OLD);
}

#[test]
fn a_different_home_turning_ram_off_does_not_pin_or_measure_the_checkout() {
    let pair = Pair::new();
    let mut entry = disk::entry(&pair.old, &pair.current.boot).unwrap();
    entry.idle = None;
    entry.home = Some(pair.root.path().join("builder"));
    disk::save(&pair.old, &entry).unwrap();
    let other = pair.root.path().join("other");
    assert_eq!(
        crate::builds::clear_home(&pair.current.store, &other, no_copy).unwrap(),
        0
    );
    let untouched = disk::entry(&pair.old, &pair.current.boot).unwrap();
    assert!(untouched.idle.is_none());
    assert!(packages::needs_saver(
        parent(&pair.old).unwrap(),
        &pair.current.boot
    ));
}
