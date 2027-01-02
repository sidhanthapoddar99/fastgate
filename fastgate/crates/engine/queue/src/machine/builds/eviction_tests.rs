use super::*;
use fastgate_base::test_wait::HUNG;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

const BUILD: &str = r#"
fn main() {
    std::fs::write("entered", "").unwrap();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(300);
    while !std::path::Path::new("release").exists() {
        assert!(std::time::Instant::now() < end, "the test did not release Cargo");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}
"#;

#[test]
fn either_cargo_lock_alone_keeps_an_idle_bucket() {
    let temp = fixture_tmpfs();
    let store = Store::at(&temp.path().join("queue")).expect("shared queue");
    let cache = fixture_cache(&store, temp.path());
    let profile = cache.dir.join("debug");
    fs::create_dir(&profile).unwrap();
    let artifact = profile.join("retained");
    fs::write(&artifact, [1; 4096]).unwrap();
    drop(cache);
    let next = temp.path().join("next");
    fs::create_dir(&next).unwrap();
    for name in [".cargo-build-lock", ".cargo-artifact-lock"] {
        let lock = fs::File::create(profile.join(name)).unwrap();
        let _lock = fastgate_base::fs::flock::FileLock::try_exclusive(lock).unwrap();
        assert!(claim(&store, 8192, 8192, &next, None).is_err(), "{name}");
        assert!(artifact.is_file());
    }
    let _next = claim(&store, 8192, 8192, &next, None).expect("both locks are now free");
}

#[test]
fn a_cargo_build_in_another_checkout_keeps_its_explicit_target() {
    let temp = fixture_tmpfs();
    let store = Store::at(&temp.path().join("queue")).expect("shared queue");
    let cache = fixture_cache(&store, temp.path());
    let target = cache.dir.clone();
    let artifact = target.join("retained");
    fs::write(&artifact, [1; 4096]).expect("retained file");
    let held_artifact = fs::File::open(&artifact).expect("hold artifact descriptor");
    drop(cache);
    let external = temp.path().join("external");
    fs::create_dir_all(external.join("src")).unwrap();
    fs::write(external.join("src/lib.rs"), "").unwrap();
    fs::write(external.join("build.rs"), BUILD).unwrap();
    fs::write(
        external.join("Cargo.toml"),
        "[package]\nname = 'external'\nversion = '0.0.0'\nedition = '2024'\n",
    )
    .unwrap();

    let mut cargo = Command::new(env!("CARGO"))
        .args(["build", "--offline", "--target-dir"])
        .arg(&target)
        .current_dir(&external)
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start external Cargo");
    let end = Instant::now() + HUNG;
    let entered = external.join("entered");
    while !entered.is_file()
        && Instant::now() < end
        && cargo.try_wait().expect("Cargo status").is_none()
    {
        std::thread::sleep(Duration::from_millis(20));
    }
    let ready = entered.is_file();
    let next = temp.path().join("next");
    fs::create_dir(&next).unwrap();
    let budget = 32 << 20;
    let attempted = ready.then(|| claim(&store, budget, budget, &next, None));
    let survives = artifact.is_file();
    fs::write(external.join("release"), "").unwrap();
    let outcome = cargo.wait_with_output().expect("Cargo exit");
    assert!(
        ready && outcome.status.success(),
        "{}",
        String::from_utf8_lossy(&outcome.stderr)
    );

    let refused = attempted
        .unwrap()
        .err()
        .expect("Cargo's lock should keep the target");
    assert!(refused.to_string().contains("has no room"), "{refused}");
    assert!(survives);
    assert_eq!(held_artifact.metadata().unwrap().nlink(), 1);
    drop(held_artifact);
    let _next = claim(&store, budget, budget, &next, None).expect("can evict after Cargo exits");
    assert!(!artifact.exists());
}

#[test]
fn stalled_removal_declines_ram_at_the_deadline_without_holding_admission() {
    let temp = fixture_tmpfs();
    let store = Store::at(&temp.path().join("queue")).expect("shared queue");
    let old = fixture_cache(&store, temp.path());
    let artifact = old.dir.join("retained");
    fs::write(&artifact, [1; 4096]).unwrap();
    drop(old);
    let next = temp.path().join("next");
    fs::create_dir(&next).unwrap();
    let (entered, stall) = mpsc::channel();
    let (resume, blocked) = mpsc::channel();
    let (complete, result) = mpsc::channel();
    let peer = store.clone();
    let ends = Instant::now() + Duration::from_secs(2);
    let attempt = std::thread::spawn(move || {
        let admission = peer.admission().expect("producer admission");
        let _stall = disk::install_eviction_stall(Some((entered, blocked)));
        let cutoff = MonotonicDeadline::from_instant(ends).expect("placement deadline");
        let claim = claim_before(
            admission,
            cutoff,
            peer,
            Claim {
                budget: 8192,
                grant: 8192,
                recipe: None,
            },
            next,
            None,
        );
        complete
            .send(claim.err().map(|error| error.kind()))
            .unwrap();
    });
    stall
        .recv_timeout(Duration::from_secs(5))
        .expect("eviction reached the stall");
    // An attempt that held it would give it back at its own end, and no sooner.
    let other = store
        .admission_for_start(Some(ends))
        .expect("another admission succeeds during the stalled removal");
    other.release().unwrap();
    assert_eq!(
        result
            .recv_timeout(Duration::from_secs(4))
            .expect("bounded placement reply"),
        Some(io::ErrorKind::TimedOut)
    );
    resume.send(()).unwrap();
    attempt.join().unwrap();
    assert!(
        artifact.is_file(),
        "an expired worker has no authority to remove a target"
    );
}

const BUDGET: u64 = 1 << 20;
const GRANT: u64 = 8192;

fn checkout(temp: &tempfile::TempDir, name: &str) -> PathBuf {
    let path = temp.path().join(name);
    fs::create_dir(&path).expect("checkout");
    path.canonicalize().expect("canonical checkout")
}

/// What the inventory says the checkout's folder holds.
fn held(store: &Store, checkout: &Path) -> u64 {
    let view = inventory(Some(store)).expect("inventory");
    let holding = view.checkouts.iter().find(|h| h.checkout == checkout);
    holding.expect("the checkout's folder").retained_bytes
}

#[test]
fn an_idle_folder_is_walked_once_after_its_writer_retires() {
    let temp = fixture_tmpfs();
    let store = Store::at(&temp.path().join("queue")).expect("store");
    let [a, b, c] = ["a", "b", "c"].map(|name| checkout(&temp, name));
    let first = claim(&store, BUDGET, GRANT, &a, None).expect("a");
    let a_target = first.dir.clone();
    super::tests::end_with(&store, first, 4096);
    disk::take_walks();
    let second = claim(&store, BUDGET, GRANT, &b, None).expect("b");
    let b_target = second.dir.clone();
    assert_eq!(disk::take_walks(), [a_target], "a's writer retired");
    drop(second);
    let _third = claim(&store, BUDGET, GRANT, &c, None).expect("c");
    assert_eq!(
        disk::take_walks(),
        [b_target],
        "a kept the size it was walked to"
    );
}

#[test]
fn a_write_between_settle_and_retirement_is_counted() {
    let temp = fixture_tmpfs();
    let store = Store::at(&temp.path().join("queue")).expect("store");
    let [a, b] = ["a", "b"].map(|name| checkout(&temp, name));
    let cache = claim(&store, BUDGET, GRANT, &a, None).expect("a");
    fs::write(cache.dir.join("early"), [1; 4096]).expect("output before the settle");
    let bucket = cache.dir.parent().expect("bucket").to_owned();
    let mut entry = disk::entry(&bucket, &cache.boot).expect("entry");
    cache
        .settle(&bucket, &mut entry, 4096, Some(1))
        .expect("settled");
    fs::write(cache.dir.join("late"), [1; 8192]).expect("output after the settle");
    drop(cache);
    let _next = claim(&store, BUDGET, GRANT, &b, None).expect("b");
    assert!(held(&store, &a) >= 12288);
}

#[test]
fn a_folder_claimed_again_is_walked_after_its_next_writer_retires() {
    let temp = fixture_tmpfs();
    let store = Store::at(&temp.path().join("queue")).expect("store");
    let [a, b, c] = ["a", "b", "c"].map(|name| checkout(&temp, name));
    let first = claim(&store, BUDGET, GRANT, &a, None).expect("a");
    let a_target = first.dir.clone();
    super::tests::end_with(&store, first, 4096);
    drop(claim(&store, BUDGET, GRANT, &b, None).expect("b walks a"));
    let again = claim(&store, BUDGET, GRANT, &a, None).expect("a again");
    fs::write(again.dir.join("crashed"), [1; 8192]).expect("output of a run that never settles");
    drop(again);
    disk::take_walks();
    let _next = claim(&store, BUDGET, GRANT, &c, None).expect("c");
    assert!(
        disk::take_walks().contains(&a_target),
        "the claim forgot a's size"
    );
    assert!(held(&store, &a) >= 12288);
}

#[test]
fn inventory_never_records_an_idle_size() {
    let temp = fixture_tmpfs();
    let store = Store::at(&temp.path().join("queue")).expect("store");
    let [a, b] = ["a", "b"].map(|name| checkout(&temp, name));
    let first = claim(&store, BUDGET, GRANT, &a, None).expect("a");
    let bucket = super::tests::end_with(&store, first, 4096);
    let boot = crate::store::boot_id().expect("boot");
    assert_eq!(held(&store, &a), 4096);
    assert_eq!(disk::entry(&bucket, boot).expect("entry").idle, None);
    let _next = claim(&store, BUDGET, GRANT, &b, None).expect("b");
    assert_eq!(disk::entry(&bucket, boot).expect("entry").idle, Some(4096));
}
