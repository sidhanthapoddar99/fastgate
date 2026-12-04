use super::*;

#[test]
fn only_the_exact_retired_generation_transfers_and_its_receiver_cleans_up() {
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(4)
        .unwrap();
    let fixtures = checkout.join("target");
    std::fs::create_dir_all(&fixtures).unwrap();
    let fixture = tempfile::tempdir_in(fixtures).unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let name = producer_name(Path::new(""), "test");
    let first = RustProducerLease::claim_named(root.clone(), name.clone()).unwrap();
    let token = first.token().clone();
    let file = token.path().join("fingerprint");
    std::fs::write(&file, "only this generation").unwrap();
    assert!(RustProducerLease::receive_retired(&root, "test", &token).is_err());
    first.handoff();
    drop(first);
    assert!(RustProducerLease::receive_retired(&root, "other", &token).is_err());
    let received = RustProducerLease::receive_retired(&root, "test", &token).unwrap();
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "only this generation"
    );
    drop(received);
    assert!(!file.exists());
    let fresh = RustProducerLease::claim_named(root.clone(), name).unwrap();
    assert_eq!(fresh.token().path(), token.path());
    assert!(RustProducerLease::receive_retired(&root, "test", &token).is_err());
}
