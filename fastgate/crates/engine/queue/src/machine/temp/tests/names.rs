//! Which number a run's folder gets, and when a number is free again.

use super::*;

fn start(root: &Path, owner: Owner) -> TempRun {
    TempRun::start(root, registration(), owner, TempLimits::for_memory(8 * MIB)).expect("claim")
}

fn gone(root: &Path) -> Owner {
    Owner::Slice(root.join("gone"))
}

fn name(temp: &TempRun) -> String {
    temp.claim.name().to_string_lossy().into_owned()
}

#[test]
fn runs_one_after_the_other_share_a_name_and_runs_at_once_do_not() {
    let fixture = fixture();
    let root = fixture.path();
    let first = start(root, gone(root));
    let second = start(root, gone(root));
    assert_eq!(
        (name(&first), name(&second)),
        ("run-0".into(), "run-1".into())
    );
    let data = first.path.join(DATA);
    std::fs::write(data.join("old"), "old").expect("a file of the first run");
    first.finish().expect("first run ends");
    let third = start(root, gone(root));
    assert_eq!(name(&third), "run-0", "the lowest free number");
    let left = std::fs::read_dir(third.path.join(DATA)).expect("data");
    assert_eq!(left.count(), 0, "nothing of the first run is left");
    third.finish().expect("third run ends");
    second.finish().expect("second run ends");
    assert_eq!(std::fs::read_dir(root).expect("root").count(), 0);
}

/// A Unix socket's path may have 107 characters on Linux, and .NET allows 103. The test platform of
/// .NET puts a pipe with a name of 46 characters into `TMPDIR`.
#[test]
fn a_tests_folder_leaves_room_for_the_name_of_a_socket() {
    let queue = fastgate_base::random::uuid().expect("a queue's identity");
    let folder = Path::new("/dev/shm")
        .join(format!(".fastgate-{}", u32::MAX))
        .join(queue_folder(&queue).expect("name"))
        .join(format!("{PREFIX}0"))
        .join(DATA);
    let taken = folder.as_os_str().len() + "/".len();
    assert!(taken + 46 <= 103, "{taken}: {}", folder.display());
}

#[test]
fn a_queue_also_clears_the_folder_that_its_whole_identity_named() {
    let fixture = fixture();
    let queue = fastgate_base::random::uuid().expect("a queue's identity");
    let now = fixture.path().join(queue_folder(&queue).expect("name"));
    let before = fixture.path().join(format!("{QUEUE_PREFIX}{queue}"));
    for folder in [&now, &before] {
        private_dir(folder).expect("queue folder");
    }
    let ended = [&now, &before].map(|root| start(root, gone(root)).path.clone());
    sweep_queue(&now, &queue).expect("sweep");
    for folder in ended {
        assert!(!folder.exists(), "{} is left", folder.display());
    }
    std::fs::remove_dir_all(&before).expect("no earlier folder");
    sweep_queue(&now, &queue).expect("a queue that never had one");
}

#[test]
fn runs_that_start_at_the_same_moment_never_share_a_name() {
    let fixture = fixture();
    let root = fixture.path();
    let barrier = std::sync::Barrier::new(16);
    let claims: Vec<_> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..16)
            .map(|_| {
                scope.spawn(|| {
                    barrier.wait();
                    start(root, gone(root))
                })
            })
            .collect();
        threads
            .into_iter()
            .map(|thread| thread.join().expect("a claim"))
            .collect()
    });
    let names: std::collections::BTreeSet<_> = claims.iter().map(name).collect();
    assert_eq!(names.len(), 16, "{names:?}");
}

#[test]
fn a_number_whose_processes_may_live_stays_taken_after_its_launcher_died() {
    let fixture = fixture();
    let root = fixture.path();
    let slice = root.join("slice");
    private_dir(&slice).expect("slice");
    let events = slice.join("cgroup.events");
    std::fs::write(&events, "populated 1\n").expect("live");
    let left = start(root, Owner::Slice(slice));
    let kept = left.path.join(DATA).join("kept");
    std::fs::write(&kept, "kept").expect("a file of the live tree");
    drop(left);
    sweep(root).expect("sweep beside a live tree");
    let next = start(root, gone(root));
    assert_eq!(name(&next), "run-1");
    assert!(kept.exists());
    next.finish().expect("retire");
    std::fs::write(&events, "populated 0\n").expect("the tree ended");
    sweep(root).expect("sweep after the tree");
    assert_eq!(name(&start(root, gone(root))), "run-0");
}

/// What a launcher did in `root` before it died.
type Crash = fn(&Path);

/// A launcher can die at each step between the claim and the clean-up. The number it held is not
/// given out before a sweep, and is free after one.
#[test]
fn a_crash_at_any_step_holds_the_number_until_a_sweep_frees_it() {
    let steps: [(&str, Crash); 4] = [
        ("claimed", |root| {
            drop(Claim::reserve(root, registration(), gone(root)).expect("reserve"));
        }),
        ("folder made", |root| {
            let claim = Claim::reserve(root, registration(), gone(root)).expect("reserve");
            private_dir(&root.join(claim.0.name())).expect("mkdir");
        }),
        ("running", |root| drop(start(root, gone(root)))),
        ("folder removed", |root| {
            let temp = start(root, gone(root));
            std::fs::remove_dir_all(&temp.path).expect("clean-up of the folder");
        }),
    ];
    for (step, crash) in steps {
        let fixture = fixture();
        let root = fixture.path();
        crash(root);
        let beside = start(root, gone(root));
        assert_eq!(name(&beside), "run-1", "{step}");
        beside.finish().expect("retire");
        sweep(root).expect(step);
        assert_eq!(name(&start(root, gone(root))), "run-0", "{step}");
    }
}

#[test]
fn a_folder_with_no_claim_is_never_used_or_removed() {
    let fixture = fixture();
    let root = fixture.path();
    let unowned = root.join("run-0");
    private_dir(&unowned).expect("a folder nobody claimed");
    let keep = unowned.join("keep");
    std::fs::write(&keep, "keep").expect("its file");
    let temp = start(root, gone(root));
    assert_eq!(name(&temp), "run-1");
    temp.finish().expect("retire");
    sweep(root).expect("sweep");
    assert!(keep.exists());
}

#[test]
fn a_leftover_named_by_an_earlier_version_is_swept() {
    let fixture = fixture();
    let root = fixture.path();
    let temp = start(root, gone(root));
    let old = "run-0a1b2c3d-0000-4000-8000-0123456789ab";
    let text = std::fs::read_to_string(root.join(".claim-run-0")).expect("claim");
    std::fs::write(
        root.join(format!(".claim-{old}")),
        text.replace("\"run-0\"", &format!("\"{old}\"")),
    )
    .expect("an old claim");
    std::fs::rename(&temp.path, root.join(old)).expect("an old folder");
    std::fs::remove_file(root.join(".claim-run-0")).expect("only the old claim");
    drop(temp);
    sweep(root).expect("sweep");
    assert_eq!(std::fs::read_dir(root).expect("root").count(), 0);
}
