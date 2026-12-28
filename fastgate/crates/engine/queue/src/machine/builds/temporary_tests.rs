use super::*;

fn writer(dir: &Path) -> Option<(Registration, PathBuf)> {
    Some((
        Registration {
            run: fastgate_base::RunId::new("new-owner").unwrap(),
            seq: 1,
            ledger_root: None,
        },
        dir.to_owned(),
    ))
}

fn finish(cache: Cache) {
    let bucket = cache.directory().parent().unwrap().to_owned();
    fs::write(cache.directory().join("artifact"), [1; 4096]).unwrap();
    cache.complete(true).unwrap();
    assert!(!bucket.exists());
}

#[test]
fn temporary_claim_uses_only_the_remaining_budget_and_keeps_the_neighbour() {
    let temp = fixture_tmpfs();
    let root = temp.path();
    let store = Store::at(&root.join("queue")).unwrap();
    let artifact = fixture_idle(&store, root, 4096);
    let peer = root.join("peer");
    fs::create_dir(&peer).unwrap();
    let budget = EDIT + 4096;
    assert!(claim(&store, budget - 1, budget, &peer, writer(&peer)).is_err());
    let mut cache = claim(&store, budget, budget, &peer, writer(&peer)).unwrap();
    assert_eq!(cache.growth(), EDIT);
    cache.reserve_for_load(budget).unwrap();
    assert_eq!(cache.growth(), EDIT);
    let seed = root.join("seed");
    fs::write(&seed, "old").unwrap();
    std::os::unix::fs::symlink(&seed, cache.directory().join("link")).unwrap();
    finish(cache);
    assert_eq!(fs::read(seed).unwrap(), b"old");
    assert!(artifact.is_file());
}

#[test]
fn temporary_claim_on_extension_releases_only_the_new_payload() {
    let temp = fixture_tmpfs();
    let root = temp.path();
    let store = Store::at(&root.join("queue")).unwrap();
    let held = claim(&store, 3 * EDIT, EDIT, root, None).unwrap();
    let peer = root.join("peer");
    fs::create_dir(&peer).unwrap();
    let mut cache = claim(&store, 3 * EDIT, EDIT, &peer, writer(&peer)).unwrap();
    // Model the opening reservation below a larger grant without requiring 4 GiB.
    cache.grant = 3 * EDIT;
    cache.reserve_for_load(2 * EDIT).unwrap();
    assert_eq!(cache.growth(), 2 * EDIT);
    assert_eq!(held.growth(), EDIT);
    finish(cache);
    assert!(held.directory().exists());
}

#[test]
fn temporary_claim_is_charged_while_live_and_recovered_after_a_kill() {
    let temp = fixture_tmpfs();
    let root = temp.path();
    let store = Store::at(&root.join("queue")).unwrap();
    let artifact = fixture_idle(&store, root, 4096);
    let peer = root.join("peer");
    fs::create_dir(&peer).unwrap();
    let budget = EDIT + 4096;
    let slice = Path::new(crate::machine::units::systemd::cgroup::ROOT).join("gone.slice");
    let cache = claim(&store, budget, budget, &peer, writer(&slice)).unwrap();
    let dir = cache.directory().to_owned();
    fs::write(dir.join("abandoned"), [0; 4096]).unwrap();
    let view = inventory(Some(&store)).unwrap();
    assert_eq!(
        view.checkouts
            .iter()
            .map(|c| c.reserved_growth_bytes)
            .sum::<u64>(),
        EDIT
    );
    assert!(claim(&store, budget, budget, &peer, writer(&peer)).is_err());
    assert!(dir.is_dir());
    drop(cache);
    let next = claim(&store, budget, budget, &peer, writer(&peer)).unwrap();
    assert!(!dir.exists());
    assert!(artifact.is_file());
    next.decline().unwrap();
}

#[test]
fn temporary_claim_does_not_replace_a_returning_owner_on_refusal() {
    let temp = fixture_tmpfs();
    let root = temp.path();
    let store = Store::at(&root.join("queue")).unwrap();
    let artifact = fixture_idle(&store, root, 4096);
    let peer = root.join("peer");
    fs::create_dir(&peer).unwrap();
    let held = claim(&store, 3 * EDIT, EDIT, &peer, None).unwrap();
    let mut warm = claim(&store, 3 * EDIT, 3 * EDIT, root, writer(root)).unwrap();
    assert!(warm.reserve_for_load(2 * EDIT).is_err());
    assert_eq!(warm.directory(), artifact.parent().unwrap());
    warm.decline().unwrap();
    assert!(artifact.is_file());
    assert!(held.directory().exists());
}
