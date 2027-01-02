use super::folder::{queue_folder, queue_root};
use super::*;
use std::fs::DirBuilder;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::fs::PermissionsExt;

mod last_use;
mod names;

fn private_dir(path: &Path) -> io::Result<()> {
    DirBuilder::new().mode(0o700).create(path)
}

fn fixture() -> tempfile::TempDir {
    tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in("/dev/shm")
        .expect("test root")
}

fn registration() -> Registration {
    Registration {
        run: fastgate_base::RunId::new("fixture").expect("ID"),
        seq: 1,
        ledger_root: None,
    }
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
        TempLimits::for_memory(16 * MIB),
    )
    .expect("live claim");
    let live_path = live.path.clone();
    // Lose the launcher lock while a descendant still holds the cgroup.
    drop(live);

    let dead = TempRun::start(
        root,
        registration(),
        Owner::Slice(root.join("gone")),
        TempLimits::for_memory(16 * MIB),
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
fn two_queues_with_the_same_run_number_keep_apart_folders() {
    let fixture = fixture();
    let base = tree::open_dir(fixture.path()).expect("base");
    let roots: Vec<PathBuf> = ["a-queue", "b-queue"]
        .iter()
        .map(|id| {
            let name = queue_folder(id).expect("name");
            queue_root(&base, OsStr::new(&name)).expect("queue root");
            fixture.path().join(name)
        })
        .collect();
    let runs: Vec<TempRun> = roots
        .iter()
        .map(|root| {
            TempRun::start(
                root,
                registration(),
                Owner::Slice(fixture.path().join("gone")),
                TempLimits::for_memory(16 * MIB),
            )
            .expect("claim")
        })
        .collect();
    let paths: Vec<PathBuf> = runs.iter().map(|r| r.path.clone()).collect();
    assert_eq!(
        paths[0].file_name(),
        paths[1].file_name(),
        "the same run number"
    );
    assert_ne!(paths[0], paths[1]);
    let mut runs = runs.into_iter();
    drop(runs.next());
    let kept = runs.next().expect("second");
    sweep(&roots[0]).expect("sweep");
    assert!(!paths[0].exists(), "the first queue's ended run is gone");
    assert!(paths[1].exists(), "the other queue's run is left alone");
    drop(kept);
    assert!(queue_folder("../up").is_err());
}

#[test]
fn tmpdir_and_registered_scratch_have_separate_caps() {
    let fixture = fixture();
    let root = fixture.path();
    let mut temp = TempRun::start(
        root,
        registration(),
        Owner::Slice(root.join("fake")),
        TempLimits::for_memory(8 * MIB),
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
    let usage = temp
        .finish()
        .expect("retire")
        .expect("complete measurement");
    assert_eq!(usage.tmpdir_peak_bytes, 3 * MIB);
    assert_eq!(usage.scratch_peak_bytes, MIB);
    let line = usage.line();
    let receipt = TempUsage::from_line(line.strip_prefix("tmpfs ").expect("event"));
    assert_eq!(receipt, Some(usage));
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

    let temp = TempRun::start(
        root,
        registration(),
        owner(),
        TempLimits::for_memory(8 * MIB),
    )
    .expect("bound run");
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
        TempLimits::for_memory(16 * MIB),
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
fn an_incomplete_scratch_sample_still_enforces_the_cap() {
    let fixture = fixture();
    let root = fixture.path();
    let slice = root.join("slice");
    private_dir(&slice).expect("fake cgroup");
    std::fs::write(slice.join("memory.stat"), "shmem 12345\n").expect("kernel reading");
    let mut temp = TempRun::start(
        root,
        registration(),
        Owner::Slice(slice),
        TempLimits {
            tmpdir: 3 * MIB,
            scratch: MIB / 2,
        },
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

    assert_eq!(temp.usage.shmem_peak_bytes, Some(12345));
    assert_eq!(temp.usage.scratch_peak_bytes, MIB);
    assert_eq!(temp.finish().expect("retire"), None);
}

#[test]
fn recipe_reservations_count_hard_links_once_and_never_charge_scratch() {
    let lab = fixture();
    let root = lab.path();
    let mut temp = TempRun::start(
        root,
        registration(),
        Owner::Slice(root.join("gone")),
        TempLimits::for_memory(8 * MIB),
    )
    .unwrap();
    let folder = root.join("output");
    private_dir(&folder).unwrap();
    let watch = recipe::Watch::install(&temp.directory, &folder, MIB, MIB).unwrap();
    std::fs::write(folder.join("one"), vec![1; MIB as usize]).unwrap();
    std::fs::hard_link(folder.join("one"), folder.join("again")).unwrap();
    assert_eq!(temp.sample().unwrap(), None);
    assert_eq!(temp.usage.scratch_peak_bytes, 0);
    std::fs::write(folder.join("more"), b"overflow").unwrap();
    let reason = temp.sample().unwrap().unwrap();
    assert!(reason.contains("recipe RAM cache"), "{reason}");
    watch.end(true).unwrap();
    let usage = temp.finish().unwrap().unwrap();
    assert_eq!(usage.recipe, Recipe::Over);
    assert_eq!(TempUsage::from_line(&usage.line()[6..]), Some(usage));
    assert!(folder.join("one").exists());
}

#[test]
fn a_recipe_that_ended_before_the_first_sample_still_reports_its_limit() {
    for over in [false, true] {
        let lab = fixture();
        let root = lab.path();
        let mut temp = TempRun::start(
            root,
            registration(),
            Owner::Slice(root.join("gone")),
            TempLimits::for_memory(8 * MIB),
        )
        .unwrap();
        let folder = root.join("output");
        private_dir(&folder).unwrap();
        recipe::Watch::install(&temp.directory, &folder, MIB, MIB)
            .unwrap()
            .end(over)
            .unwrap();
        temp.final_recipes();
        assert_eq!(
            temp.usage.recipe,
            if over { Recipe::Over } else { Recipe::Used }
        );
    }
}
