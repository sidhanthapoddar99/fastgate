use super::*;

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

#[test]
fn lru_claim_returns_with_an_accounted_removal_still_running() {
    let temp = fixture_tmpfs();
    let root = temp.path();
    let store = Store::at(&root.join("queue")).unwrap();
    let _old = idle(&store, root, "old", 10);
    let peer = checkout(root, "peer");
    let (entered, started) = std::sync::mpsc::channel();
    let (resume, blocked) = std::sync::mpsc::channel();
    let _guard = disk::install_eviction_stall(Some((entered, blocked)));
    let mut cache = claim(&store, 8192, 6144, &peer, writer()).unwrap();
    started
        .recv_timeout(fastgate_base::test_wait::HUNG)
        .unwrap();
    let view = inventory(Some(&store)).unwrap();
    assert_eq!(view.occupied_bytes, 4096);
    assert_eq!(view.checkouts.len(), 1);
    cache.grant = 8192;
    cache.reserve_for_load(4096).unwrap();
    assert_eq!(cache.growth(), 8192);
    resume.send(()).unwrap();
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
