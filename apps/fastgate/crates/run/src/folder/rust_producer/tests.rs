use super::*;
use std::os::unix::fs::PermissionsExt;

fn checkout_fixture() -> tempfile::TempDir {
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(4)
        .unwrap();
    let fixtures = checkout.join("target");
    std::fs::create_dir_all(&fixtures).unwrap();
    tempfile::tempdir_in(fixtures).unwrap()
}

#[test]
fn only_the_exact_retired_generation_transfers_and_its_receiver_cleans_up() {
    let fixture = checkout_fixture();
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
    let [target, build] = fresh.artifact_paths().unwrap();
    assert_eq!(target, token.path().join("cargo-target"));
    assert_eq!(build, token.path().join("cargo-build"));
    std::fs::rename(&target, target.with_extension("replaced")).unwrap();
    Folder::claim(&target).unwrap();
    assert!(fresh.artifact_paths().is_err());
}

#[test]
fn exact_775_checkout_and_target_accept_one_live_private_group_proof() {
    let fixture = checkout_fixture();
    let root = fixture.path().canonicalize().unwrap();
    let target = root.join("target");
    std::fs::create_dir(&target).unwrap();
    set_mode(&root, 0o775);
    set_mode(&target, 0o775);
    let mut reads = 0;
    let lease = RustProducerLease::claim_with(
        root.clone(),
        producer_name(Path::new(""), "test"),
        &mut |uid, gid| {
            reads += 1;
            let passwd = format!("owner:x:{uid}:{gid}::/owner:/bin/sh\n");
            let groups = format!("owner:x:{gid}:\n");
            accounts::exclusive(passwd.as_bytes(), groups.as_bytes(), uid, gid)
        },
    )
    .unwrap();
    assert_eq!(reads, 1);
    assert!(lease.token().verify(&root).is_ok());
    set_mode(&target, 0o755);
    assert!(
        lease.token().verify(&root).is_err(),
        "the receipt binds the ancestor permissions"
    );
}

#[test]
fn world_writable_checkout_needs_sticky_and_producer_directories_remain_private() {
    let fixture = checkout_fixture();
    let root = fixture.path().canonicalize().unwrap();
    let name = producer_name(Path::new(""), "test");
    let mut unused = |_, _| panic!("a world-writable checkout must be checked before group lookup");
    set_mode(&root, 0o707);
    assert!(RustProducerLease::claim_with(root.clone(), name.clone(), &mut unused).is_err());
    set_mode(&root, 0o1707);
    let lease = RustProducerLease::claim_with(root.clone(), name, &mut unused).unwrap();
    let [target, _] = lease.token().artifact_paths();
    set_mode(&target, 0o770);
    assert!(lease.token().verify(&root).is_err());
    set_mode(&target, 0o700);
}

#[test]
fn refuses_wrong_groups_listed_members_and_shared_primary_groups() {
    let passwd = b"owner:x:1001:2001::/owner:/bin/sh\n";
    let groups = b"owner:x:2001:\n";
    assert!(accounts::exclusive(passwd, groups, 1001, 2001).is_ok());
    assert!(accounts::exclusive(passwd, b"shared:x:2002:\n", 1001, 2002).is_err());
    assert!(accounts::exclusive(passwd, b"owner:x:2001:member\n", 1001, 2001).is_err());
    assert!(
        accounts::exclusive(
            b"owner:x:1001:2001::/owner:/bin/sh\npeer:x:1002:2001::/peer:/bin/sh\n",
            groups,
            1001,
            2001
        )
        .is_err()
    );
    assert!(accounts::exclusive(passwd, b"owner:x:2001:\nalias:x:2001:\n", 1001, 2001).is_err());
}

fn set_mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}
