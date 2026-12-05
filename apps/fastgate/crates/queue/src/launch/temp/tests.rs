use super::*;
use std::fs::DirBuilder;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::fs::PermissionsExt;

fn private_dir(path: &Path) -> io::Result<()> {
    DirBuilder::new().mode(0o700).create(path)
}

fn fixture() -> tempfile::TempDir {
    tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in("/tmp")
        .expect("test root")
}

fn budget(grant: u64) -> TempBudget {
    TempBudget::new(TempLimits::for_memory(grant), grant, None)
}

fn registration() -> Registration {
    Registration {
        run: crate::RunId::new("fixture").expect("ID"),
        seq: 1,
        ledger_root: None,
    }
}

#[test]
fn exact_queue_tmpdir_can_be_claimed_once_and_rechecked_for_emptiness() {
    let fixture = fixture();
    let temp = TempRun::start(
        fixture.path(),
        registration(),
        Owner::Slice(fixture.path().join("scope")),
        budget(16 * MIB),
    )
    .expect("claim");
    let tmpdir = temp.path.join(DATA);
    let claim =
        |path: &Path| read::fresh(&temp.path, &temp.directory, &temp.claim, path.as_os_str());
    assert!(
        claim(fixture.path()).is_err(),
        "an override cannot be credited"
    );
    let foreign = tmpdir.join("foreign");
    std::fs::write(&foreign, "").expect("pre-existing entry");
    assert!(
        claim(&tmpdir).is_err(),
        "an occupied TMPDIR cannot be credited"
    );
    std::fs::remove_file(&foreign).expect("remove fixture entry");
    let proof = claim(&tmpdir).expect("the exact empty TMPDIR");
    assert_eq!(proof.path(), tmpdir);
    proof.check_empty().expect("still empty");
    assert!(
        claim(&tmpdir).is_err(),
        "a second recorder cannot share TMPDIR"
    );
    std::fs::write(&foreign, "").expect("late entry");
    assert!(
        proof.check_empty().is_err(),
        "recheck refused the late entry"
    );
    temp.finish().expect("retire temp fixture");
}

#[test]
fn a_replacement_tmpdir_cannot_use_the_original_queue_claim() {
    let fixture = fixture();
    let temp = TempRun::start(
        fixture.path(),
        registration(),
        Owner::Slice(fixture.path().join("scope")),
        budget(16 * MIB),
    )
    .expect("claim");
    let tmpdir = temp.path.join(DATA);
    std::fs::rename(&tmpdir, temp.path.join("original")).expect("retain old inode");
    private_dir(&tmpdir).expect("replacement directory");
    assert!(read::fresh(&temp.path, &temp.directory, &temp.claim, tmpdir.as_os_str()).is_err());
    temp.finish().expect("retire temp fixture");
}

#[test]
fn a_sweep_removes_only_claims_whose_tree_is_gone() {
    let fixture = fixture();
    let root = fixture.path();
    let live_tree = root.join("live-slice");
    std::fs::create_dir(&live_tree).expect("slice");
    std::fs::write(live_tree.join("cgroup.events"), "populated 1\n").expect("live");
    let live = TempRun::start(
        root,
        registration(),
        Owner::Slice(live_tree),
        budget(16 * MIB),
    )
    .expect("live claim");
    let live_path = live.path.clone();
    // Lose the launcher lock while a descendant still holds the cgroup.
    drop(live);

    let dead = TempRun::start(
        root,
        registration(),
        Owner::Slice(root.join("gone")),
        budget(16 * MIB),
    )
    .expect("dead claim");
    let dead_path = dead.path.clone();
    let outside = root.join("outside");
    std::fs::write(&outside, "keep").expect("outside file");
    std::os::unix::fs::symlink(&outside, dead.path.join(DATA).join("link")).expect("link");
    sweep(root).expect("sweep");
    assert!(dead_path.exists(), "the in-process claim lock is held");
    let unclaimed = root.join("run-unclaimed");
    private_dir(&unclaimed).expect("unclaimed dir");
    let dead_name = dead_path.file_name().expect("name");
    let unclaimed_name = unclaimed.file_name().expect("name");
    std::fs::copy(
        root.join(claim::sidecar(dead_name)),
        root.join(claim::sidecar(unclaimed_name)),
    )
    .expect("copied sidecar");
    drop(dead);
    sweep(root).expect("sweep");
    assert!(!dead_path.exists());
    assert!(live_path.exists());
    assert!(unclaimed.exists());
    assert_eq!(
        std::fs::read_to_string(outside).expect("outside intact"),
        "keep"
    );
}

#[test]
fn tmpdir_and_registered_scratch_have_separate_caps() {
    let fixture = fixture();
    let root = fixture.path();
    let mut temp = TempRun::start(
        root,
        registration(),
        Owner::Slice(root.join("fake")),
        budget(8 * MIB),
    )
    .expect("claim");
    let scratch = root.join("runner");
    private_dir(&scratch).expect("scratch");
    std::fs::write(scratch.join(CLAIM), "").expect("claim marker");
    std::fs::write(
        temp.path.join(SCRATCH).join("runner"),
        scratch.as_os_str().as_bytes(),
    )
    .expect("register");
    let tmp = temp.path.join(DATA).join("tmp");
    std::fs::write(&tmp, vec![1; 3 * MIB as usize]).expect("bounded fixture file");
    let over = temp.sample().expect("sample").expect("temp limit");
    assert!(over.contains("TMPDIR memory cap exceeded"), "{over}");
    std::fs::remove_file(tmp).expect("release temp");
    std::fs::write(scratch.join("raw"), vec![1; MIB as usize]).expect("bounded scratch file");
    let over = temp.sample().expect("sample").expect("scratch limit");
    assert!(
        over.contains("runner scratch memory cap exceeded"),
        "{over}"
    );
    let usage = temp.finish().expect("retire");
    assert_eq!(usage.tmpdir_peak_bytes, 3 * MIB);
    assert_eq!(usage.scratch_peak_bytes, MIB);
    assert!(
        scratch.exists(),
        "scratch is removed by its own claim owner"
    );
}

#[test]
fn a_sweep_repairs_tempdir_interrupted_before_binding_or_after_directory_removal() {
    let fixture = fixture();
    let root = fixture.path();
    let owner = || Owner::Slice(root.join("absent"));
    let (claim, lock) =
        Claim::reserve(root, registration(), owner()).expect("reserve before mkdir");
    let path = root.join(claim.name());
    let marker = root.join(claim::sidecar(claim.name()));
    assert!(marker.exists() && !path.exists());
    private_dir(&path).expect("mkdir before binding");
    // A fork in another test may still hold this open file description until exec.
    let _inherited_lock = lock
        .file()
        .try_clone()
        .expect("duplicate the reservation descriptor");
    drop(lock);
    sweep(root).expect("finish an interrupted reservation");
    assert!(!path.exists() && !marker.exists());

    let temp = TempRun::start(root, registration(), owner(), budget(8 * MIB)).expect("bound run");
    let marker = root.join(claim::sidecar(temp.claim.name()));
    std::fs::remove_dir_all(&temp.path).expect("folder removed before sidecar");
    assert!(marker.exists());
    drop(temp);
    sweep(root).expect("remove leftover sidecar");
    assert!(!marker.exists());
}

#[test]
fn a_valid_claim_does_not_authorize_removing_a_replacement_directory() {
    let fixture = fixture();
    let root = fixture.path();
    let temp = TempRun::start(
        root,
        registration(),
        Owner::Slice(root.join("gone")),
        budget(16 * MIB),
    )
    .expect("bound claim");
    let claimed = temp.path.clone();
    let marker_name = claim::sidecar(temp.claim.name());
    let marker = root.join(&marker_name);
    let handle = tree::open_dir(root).expect("root handle");
    // Model a previous-boot claim so this inode proof does not depend on a live owner probe.
    let sweep_claim = || {
        claim::sweep_one(
            &handle,
            &marker_name,
            "00000000-0000-0000-0000-000000000000",
        )
    };
    let original = root.join("displaced");
    // Keep the old inode allocated, so the replacement must have a different inode.
    std::fs::rename(&claimed, &original).expect("move the original directory");
    private_dir(&claimed).expect("replace it under the same valid name");
    let keep = claimed.join("unowned");
    std::fs::write(&keep, "keep").expect("replacement data");
    drop(temp);
    let refused = sweep_claim().expect_err("the replacement inode must be refused");
    assert_eq!(
        refused.raw_os_error(),
        Some(rustix::io::Errno::STALE.raw_os_error())
    );
    assert!(marker.is_file(), "the inode mismatch preserves the claim");
    assert_eq!(
        std::fs::read_to_string(keep).expect("replacement data"),
        "keep"
    );
    std::fs::rename(&claimed, root.join("replacement")).expect("move the replacement aside");
    std::fs::rename(original, &claimed).expect("restore the original inode");
    sweep_claim().expect("retry with the verified inode");
    assert!(!claimed.exists() && !marker.exists());
}

#[test]
fn an_unmeasured_scratch_root_keeps_its_first_path_and_cgroup_charge() {
    let fixture = fixture();
    let root = fixture.path();
    let slice = root.join("slice");
    private_dir(&slice).expect("fake cgroup");
    std::fs::write(slice.join("memory.stat"), "shmem 12345\n").expect("kernel reading");
    let mut temp = TempRun::start(
        root,
        registration(),
        Owner::Slice(slice),
        TempBudget::new(
            TempLimits {
                tmpdir: 3 * MIB,
                scratch: MIB / 2,
            },
            8 * MIB,
            Some(7 * MIB),
        ),
    )
    .expect("claim");
    let scratch = root.join("runner");
    private_dir(&scratch).expect("scratch");
    std::fs::write(scratch.join(CLAIM), "").expect("claim marker");
    std::fs::write(
        temp.path.join(SCRATCH).join("runner"),
        scratch.as_os_str().as_bytes(),
    )
    .expect("register");
    let blocked = scratch.join("private\nfolder");
    DirBuilder::new()
        .mode(0o000)
        .create(&blocked)
        .expect("unreadable subtree");
    assert_eq!(temp.sample().expect("accounting continues"), None);
    let renamed = scratch.join("still-private");
    std::fs::rename(&blocked, &renamed).expect("rename unreadable directory");
    std::fs::write(scratch.join("raw"), vec![1; MIB as usize]).expect("over-cap file");
    let over = temp.sample().expect("sample").expect("scratch limit");
    std::fs::set_permissions(&renamed, std::fs::Permissions::from_mode(0o700)).expect("restore");
    assert!(
        over.contains("runner scratch memory cap exceeded"),
        "{over}"
    );

    let usage = temp.finish().expect("retire");
    let line = usage.line().expect("format receipt");
    assert_eq!(line.lines().count(), 1);
    let decoded = TempUsage::from_line(line.strip_prefix("tmpfs ").expect("event"));
    assert_eq!(decoded.as_ref(), Some(&usage));
    let receipt = serde_json::to_value(usage).expect("receipt");
    assert_eq!(receipt["shmem_peak_bytes"], 12345);
    assert_eq!(receipt["scratch_peak_bytes"], MIB);
    assert_eq!(receipt["scratch_limit_bytes"], MIB / 2);
    assert_eq!(
        receipt["unmeasured"],
        serde_json::json!([{
            "kind": "runner_scratch",
            "root": scratch,
            "first_unreadable_path": blocked,
            "charged_bytes": 7 * MIB,
            "charge_source": "memory_max",
        }])
    );
}
