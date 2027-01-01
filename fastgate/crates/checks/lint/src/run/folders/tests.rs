use super::*;
use fastgate_base::fs::flock::open_lock_file;
use fastgate_base::fs::upkeep::{DAY_MS, How, KEPT, Notes};
use fastgate_base::time::now_ms;
use std::time::Duration;

const KEY: &str = "0123456789abcdef0123456789abcdef";

/// Sets every time of what is in `dir`, and of `dir`, to `days` ago.
fn age(dir: &Path, days: u64) {
    for path in fs::read_dir(dir).expect("a folder").flatten() {
        if path.path().is_dir() {
            age(&path.path(), days);
        } else {
            set(&path.path(), days);
        }
    }
    set(dir, days);
}

fn set(path: &Path, days: u64) {
    let at = SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60 + 60);
    let times = fs::FileTimes::new().set_accessed(at).set_modified(at);
    let file = File::open(path).expect("a file");
    file.set_times(times).expect("its times");
}

/// A lint cache with folders `names` that nobody used for 31 days.
fn cache(names: &[&str]) -> tempfile::TempDir {
    let cache = tempfile::tempdir().expect("a folder");
    for name in names {
        let dir = cache.path().join(name);
        fs::create_dir_all(dir.join("debug/deps")).expect("a folder");
        fs::write(dir.join(".rustc_info.json"), "12345").expect("a file");
        age(&dir, 31);
    }
    cache
}

/// What goes when a look on the day before saw the same.
fn cleaned(cache: &Path, how: How) -> Pruned {
    let mut first = Look::new(
        cache,
        How::Preview,
        Notes::default(),
        (now_ms() - DAY_MS, KEPT),
    );
    clean(cache, false, &mut first);
    let mut second = Look::new(cache, how, first.into_notes(), (now_ms(), KEPT));
    clean(cache, false, &mut second)
}

fn gone(pruned: &Pruned) -> Vec<&str> {
    pruned.folders.iter().map(|row| &*row.id).collect()
}

#[test]
fn an_older_folder_goes_after_thirty_days_without_use_and_its_locks_stay() {
    let (rust, mypy) = (format!("rust-checkout-{KEY}"), format!("mypy-{KEY}"));
    let hints = format!("ruff-format-skipped-{KEY}");
    // One link to the driver, whose use leaves no trace in the folder.
    let driver = format!("clippy-{KEY}");
    let cache = cache(&[&rust, &mypy, &hints, &driver, "checkout-other"]);
    let beside = |mark: &str| cache.path().join(&mypy).with_extension(mark);
    for mark in ["lock", "judged"] {
        fs::write(beside(mark), "").expect("what lies beside it");
    }
    let rows = list(cache.path());
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(rows.iter().all(|row| row.checkout.is_empty()), "{rows:?}");
    for days in [4, 28] {
        age(&cache.path().join(&rust), days);
        let kept = cleaned(cache.path(), How::Whole);
        assert!(gone(&kept).is_empty(), "{days} days: {kept:?}");
    }
    age(&cache.path().join(&rust), 32);
    // mypy's mark is of now.
    assert_eq!(gone(&cleaned(cache.path(), How::Whole)), [&*rust]);
    set(&beside("judged"), 32);
    assert_eq!(gone(&cleaned(cache.path(), How::Preview)), [&*mypy]);
    assert_eq!(gone(&cleaned(cache.path(), How::Whole)), [&*mypy]);
    // Two runs of an older fastgate may wait for each other at the lock.
    assert!(beside("lock").exists());
    for stays in [&*driver, "checkout-other", &hints] {
        assert!(cache.path().join(stays).exists(), "{stays}");
    }
}

#[test]
fn a_folder_that_a_check_shares_is_shown_as_in_use() {
    let cache = tempfile::tempdir().expect("a folder");
    let dir = cache.path().join(format!("{CHECKOUT}-{KEY}"));
    let busy = || list(cache.path())[0].busy;
    let check = upkeep::share(&dir, cache.path()).expect("a check");
    assert!(busy());
    drop(check);
    assert!(!busy());
}

#[test]
fn a_use_deep_in_an_older_folder_or_an_open_file_there_keeps_it() {
    let rust = format!("rust-checkout-{KEY}");
    let cache = cache(&[&rust]);
    let dir = cache.path().join(&rust);
    let stays = |why: &str| {
        let looked = cleaned(cache.path(), How::Whole);
        assert!(gone(&looked).is_empty(), "{why}: {looked:?}");
        looked.busy
    };
    let info = File::open(dir.join(".rustc_info.json")).expect("a file");
    let now = fs::FileTimes::new().set_accessed(SystemTime::now());
    info.set_times(now).expect("a read");
    drop(info);
    stays("Cargo read it");
    age(&dir, 31);
    fs::write(dir.join("debug/deps/crate.rmeta"), "").expect("a build");
    set(&dir.join("debug/deps"), 31);
    stays("Cargo wrote there");
    let profile = dir.join("for-x/x/debug");
    fs::create_dir_all(&profile).expect("a profile");
    let lock = open_lock_file(&profile.join(CARGO_LOCKS[0])).expect("Cargo's lock");
    let build = FileLock::exclusive(lock).expect("a build");
    age(&dir, 31);
    assert!(stays("a build has it"));
    drop(build);
    let open = File::open(dir.join("debug/deps/crate.rmeta")).expect("a file");
    if cfg!(target_os = "linux") {
        assert!(stays("a program reads there"));
    }
    drop(open);
    assert_eq!(gone(&cleaned(cache.path(), How::Whole)), [&*rust]);
}

/// On a full disk nobody waits for the age of a folder that no fastgate of today reads.
#[test]
fn with_all_of_them_an_older_folder_of_today_goes_but_not_one_in_use() {
    let (rust, mypy) = (format!("rust-checkout-{KEY}"), format!("mypy-{KEY}"));
    let cache = cache(&[&rust, &mypy]);
    age(&cache.path().join(&rust), 0);
    let own = cache.path().join(format!("{CHECKOUT}-{KEY}"));
    drop(upkeep::share(&own, cache.path()).expect("a check of today"));
    let lock = cache.path().join(&mypy).with_extension("lock");
    let check = FileLock::exclusive(open_lock_file(&lock).expect("its lock")).expect("a check");
    let notes = Notes::default();
    let mut look = Look::new(cache.path(), How::Whole, notes, (now_ms(), KEPT));
    let pruned = clean(cache.path(), true, &mut look);
    assert_eq!(gone(&pruned), [&*rust]);
    assert!(pruned.busy && cache.path().join(&mypy).exists());
    assert!(own.exists(), "today's folders go by their own rule");
    drop(check);
}
