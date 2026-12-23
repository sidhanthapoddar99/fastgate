use super::*;
use fastgate_base::fs::flock::open_lock_file;

const KEY: &str = "0123456789abcdef0123456789abcdef";

/// Sets every time of what is right in `dir`, and of `dir`, to `days` ago.
fn age(dir: &Path, days: u64) {
    let at = SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60 + 60);
    let times = fs::FileTimes::new().set_accessed(at).set_modified(at);
    let inside = fs::read_dir(dir).expect("a folder").flatten();
    for path in inside.map(|entry| entry.path()).chain([dir.to_owned()]) {
        let file = File::open(path).expect("a file");
        file.set_times(times).expect("its times");
    }
}

fn cache(names: &[&str]) -> tempfile::TempDir {
    let cache = tempfile::tempdir().expect("a folder");
    for name in names {
        let dir = cache.path().join(name);
        fs::create_dir(&dir).expect("a folder");
        fs::write(dir.join(".rustc_info.json"), "12345").expect("a file");
        age(&dir, 3);
    }
    cache
}

fn gone(pruned: &Pruned) -> Vec<&str> {
    pruned.folders.iter().map(|row| &*row.id).collect()
}

#[test]
fn an_older_folder_goes_by_the_age_of_its_last_use_alone() {
    let (rust, mypy) = (format!("rust-checkout-{KEY}"), format!("mypy-{KEY}"));
    let hints = format!("ruff-format-skipped-{KEY}");
    let cache = cache(&[&rust, &mypy, &hints, "clippy-other"]);
    for mark in ["lock", "judged"] {
        let mark = cache.path().join(&mypy).with_extension(mark);
        fs::write(mark, "").expect("what lies beside it");
    }
    let rows = list(cache.path());
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(rows.iter().all(|row| row.checkout.is_empty()), "{rows:?}");
    // mypy's mark is of now, and a day is left for a read that the system did not note.
    assert!(gone(&clean(cache.path(), 3, How::Whole)).is_empty());
    assert_eq!(gone(&clean(cache.path(), 2, How::Whole)), [&*rust]);
    fs::remove_file(cache.path().join(&mypy).with_extension("judged")).expect("no mark");
    assert_eq!(gone(&clean(cache.path(), 2, How::Preview)), [&*mypy]);
    assert_eq!(gone(&clean(cache.path(), 2, How::Whole)), [&*mypy]);
    let left = fs::read_dir(cache.path()).expect("the cache").flatten();
    let mut left: Vec<_> = left.map(|entry| entry.file_name()).collect();
    left.sort();
    assert_eq!(left, ["clippy-other", &*hints], "its lock goes with it");
}

#[test]
fn a_folder_that_a_check_shares_is_shown_as_in_use() {
    let cache = tempfile::tempdir().expect("a folder");
    let dir = cache.path().join("checkout-one");
    let busy = || list(cache.path())[0].busy;
    let check = upkeep::share(&dir, cache.path()).expect("a check");
    assert!(busy());
    drop(check);
    assert!(!busy());
}

#[test]
fn a_read_of_an_older_folder_or_a_build_in_it_keeps_it() {
    let rust = format!("rust-checkout-{KEY}");
    let cache = cache(&[&rust]);
    let dir = cache.path().join(&rust);
    let info = File::open(dir.join(".rustc_info.json")).expect("a file");
    let now = fs::FileTimes::new().set_accessed(SystemTime::now());
    info.set_times(now).expect("a read");
    assert!(gone(&clean(cache.path(), 2, How::Whole)).is_empty());
    let profile = dir.join("for-x/x/debug");
    fs::create_dir_all(&profile).expect("a profile");
    let lock = open_lock_file(&profile.join(CARGO_LOCKS[0])).expect("Cargo's lock");
    let build = FileLock::exclusive(lock).expect("a build");
    age(&dir, 3);
    let looked = clean(cache.path(), 2, How::Whole);
    assert!(looked.busy && gone(&looked).is_empty(), "{looked:?}");
    drop(build);
    assert_eq!(gone(&clean(cache.path(), 2, How::Whole)), [&*rust]);
}
