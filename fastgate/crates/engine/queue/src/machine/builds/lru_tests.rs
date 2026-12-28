use super::*;
use fastgate_base::test_wait::HUNG;
use std::sync::mpsc;

fn writer() -> Option<(Registration, PathBuf)> {
    Some((
        Registration {
            run: fastgate_base::RunId::new("lru-writer").unwrap(),
            seq: 1,
            ledger_root: None,
        },
        PathBuf::from("/not-a-cgroup"),
    ))
}

fn checkout(root: &Path, name: &str) -> PathBuf {
    let p = root.join(name);
    fs::create_dir(&p).unwrap();
    p
}

fn idle(store: &Store, root: &Path, name: &str, stamp: u64) -> PathBuf {
    let path = checkout(root, name);
    let file = fixture_idle(store, &path, 4096);
    let bucket = file.parent().unwrap().parent().unwrap();
    let mut entry = disk::entry(bucket, crate::store::boot_id().unwrap()).unwrap();
    entry.used_at = stamp;
    disk::save(bucket, &entry).unwrap();
    file
}

#[test]
fn lru_claim_takes_only_the_oldest_idle_owner() {
    let temp = fixture_tmpfs();
    let root = temp.path();
    let store = Store::at(&root.join("queue")).unwrap();
    let young = idle(&store, root, "young", 20);
    let old = idle(&store, root, "old", 10);
    let peer = checkout(root, "peer");
    let cache = claim(&store, 12288, 8192, &peer, writer()).unwrap();
    assert!(!old.exists());
    assert!(young.exists());
    assert_eq!(cache.growth(), 8192);
}

#[test]
fn lru_extension_keeps_its_own_payload() {
    let temp = fixture_tmpfs();
    let root = temp.path();
    let store = Store::at(&root.join("queue")).unwrap();
    let old = idle(&store, root, "old", 10);
    let peer = checkout(root, "peer");
    let mut cache = claim(&store, 12288, 4096, &peer, writer()).unwrap();
    let ours = cache.directory().join("our-file");
    fs::write(&ours, "mine").unwrap();
    cache.grant = 12288;
    cache.reserve_for_load(6144).unwrap();
    assert_eq!(cache.growth(), 12288);
    assert!(ours.exists());
    assert!(!old.exists());
}

#[test]
fn lru_claim_refuses_without_dropping_anything_when_a_pin_leaves_too_little() {
    let temp = fixture_tmpfs();
    let root = temp.path();
    let store = Store::at(&root.join("queue")).unwrap();
    let held = claim(&store, 1 << 20, 8192, root, None).unwrap();
    let file = idle(&store, root, "idle", 1);
    let peer = checkout(root, "peer");
    assert!(claim(&store, 16384, 12288, &peer, writer()).is_err());
    assert!(file.exists());
    assert!(held.directory().exists());
}

pub(super) fn stall(stall: Option<disk::EvictionStall>) {
    if let Some((entered, resume)) = stall {
        let _ = entered.send(());
        let _ = resume.recv();
    }
}

/// Keep the removal pinned after publication so the next claim sees the overlap.
fn paused_removal(store: &Store, root: &Path) -> (Cache, mpsc::Sender<()>) {
    idle(store, root, "old", 10);
    let peer = checkout(root, "peer");
    let (entered, started) = mpsc::channel();
    let (resume, blocked) = mpsc::channel();
    let _guard = disk::install_eviction_stall(Some((entered, blocked)));
    let cache = claim(store, 8192, 6144, &peer, writer()).unwrap();
    started.recv_timeout(HUNG).unwrap();
    (cache, resume)
}

#[test]
fn lru_claim_returns_with_an_accounted_removal_still_running() {
    let temp = fixture_tmpfs();
    let store = Store::at(&temp.path().join("queue")).unwrap();
    let (mut cache, resume) = paused_removal(&store, temp.path());
    let view = inventory(Some(&store)).unwrap();
    assert_eq!(view.occupied_bytes, 4096);
    assert_eq!(view.checkouts.len(), 1);
    assert_eq!(view.checkouts[0].reserved_growth_bytes, 6144);
    assert_eq!(idle_bytes(&store), 0, "no credit for the next admission");
    assert!(!idle_for_admission(&store, 1, None));
    cache.grant = 8192;
    cache.reserve_for_load(4096).unwrap();
    assert_eq!(cache.growth(), 8192);
    resume.send(()).unwrap();
}

#[test]
fn retiring_files_cannot_pay_for_another_reservation() {
    let temp = fixture_tmpfs();
    let store = Store::at(&temp.path().join("queue")).unwrap();
    let (cache, resume) = paused_removal(&store, temp.path());
    let root = disk::root(&store).unwrap();
    let _catalogue = disk::lock_catalogue(&root).unwrap();
    let mut scan = scan_caches(&store, &root, &cache.boot, None).unwrap();
    assert_eq!((scan.used, scan.pending), (6144, 6144));
    // Only 2 KiB remain in the budget. The 4 KiB on their way out are
    // neither a second eviction candidate nor free blocks on tmpfs.
    assert!(scan.room(16384, 2049, 8192).is_err(), "over budget");
    assert!(scan.room(8191, 2048, 8192).is_err(), "over tmpfs capacity");
    assert!(scan.room(8192, 2048, 8192).unwrap().is_empty());
    resume.send(()).unwrap();
}

#[test]
fn an_idle_folder_can_free_budget_but_cannot_promise_free_blocks() {
    let temp = fixture_tmpfs();
    let store = Store::at(&temp.path().join("queue")).unwrap();
    let file = idle(&store, temp.path(), "old", 10);
    let root = disk::root(&store).unwrap();
    let _catalogue = disk::lock_catalogue(&root).unwrap();
    let boot = crate::store::boot_id().unwrap();
    let mut scan = scan_caches(&store, &root, boot, None).unwrap();
    assert!(scan.room(8191, 8192, 8192).is_err());
    assert!(file.is_file());
    assert_eq!(scan.room(8192, 8192, 8192).unwrap().len(), 1);
}

#[test]
fn a_waiting_run_cannot_spend_the_pages_being_unlinked() {
    use fastgate_schedule::{Limits, Request, Wait, model::Machine};

    const GIB: u64 = 1 << 30;
    let temp = fixture_tmpfs();
    let store = Store::at(&temp.path().join("queue")).unwrap();
    let (_cache, resume) = paused_removal(&store, temp.path());
    let mut queue = crate::Queue::new(store, Limits::fixture(0));
    queue.scopes = false;
    queue.probe = crate::Probe::Fixed(Machine::fixed(8, 64 * GIB, 64 * GIB));
    // The host has ample memory. The parent slice still pays for the retiring file.
    let slice = checkout(temp.path(), "limited.slice");
    fs::write(slice.join("memory.max"), (2 * GIB).to_string()).unwrap();
    fs::write(slice.join("memory.current"), (GIB + 4096).to_string()).unwrap();
    let stats = format!("anon {GIB}\nfile 4096\nshmem 4096\nkernel 0\ninactive_file 0\n");
    fs::write(slice.join("memory.stat"), stats).unwrap();
    queue.cgroups = vec![slice];
    let admit = |name, bytes| queue.admit(Request::fixture(name, 1, bytes), Wait::No, &mut |_| {});
    let error = admit("too-large", GIB).unwrap_err();
    assert_eq!(error.code.id, fastgate_diag::codes::queue::WOULD_WAIT.id);
    let _lease = admit("fits", GIB - 4096).expect("the remaining free pages");
    resume.send(()).unwrap();
}

#[test]
fn the_next_claim_finishes_removal_after_process_exit() {
    const CHILD: &str = "FG_TEST_EXIT_DURING_RAM_REMOVAL";
    if let Some(root) = std::env::var_os(CHILD) {
        let root = PathBuf::from(root);
        let store = Store::at(&root.join("queue")).unwrap();
        let (_cache, _resume) = paused_removal(&store, &root);
        // Exit with the pin still held, before the first unlink.
        std::process::exit(0);
    }

    let temp = fixture_tmpfs();
    let root = temp.path();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "machine::builds::lru_tests::the_next_claim_finishes_removal_after_process_exit",
        ])
        .env(CHILD, root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let store = Store::at(&root.join("queue")).unwrap();
    let stage = disk::root(&store)
        .unwrap()
        .read_dir()
        .unwrap()
        .map(|item| item.unwrap().path())
        .find(|path| journal::pending(path))
        .expect("the interrupted removal must still be visible");
    assert!(stage.join("target/artifact").is_file());
    let next = fixture_cache(&store, &checkout(root, "next"));
    assert!(next.directory().is_dir());
    assert!(!stage.exists(), "the next claim finished the removal");
}

#[test]
fn lru_claim_checks_all_cargo_locks_before_detaching_any_owner() {
    let temp = fixture_tmpfs();
    let root = temp.path();
    let store = Store::at(&root.join("queue")).unwrap();
    let old = idle(&store, root, "old", 10);
    let busy = idle(&store, root, "busy", 20);
    let next = checkout(root, "next");
    let file = fs::File::create(busy.with_file_name(".cargo-lock")).unwrap();
    let lock = fastgate_base::fs::flock::FileLock::try_exclusive(file).unwrap();
    assert!(claim(&store, 12288, 12288, &next, writer()).is_err());
    assert!(old.exists() && busy.exists());
    drop(lock);
    let _cache = claim(&store, 12288, 12288, &next, writer()).unwrap();
    assert!(!old.exists() && !busy.exists());
}
