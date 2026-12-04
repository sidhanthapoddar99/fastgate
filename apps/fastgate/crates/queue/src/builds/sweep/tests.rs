use super::*;
use rustix::fs::{FlockOperation, flock};
use std::fs::{self, File};
use std::os::unix::fs::MetadataExt;

mod safety;

const OLD: &str = "s-a-1-a";
const CURRENT: &str = "s-b-2-b";

struct Fixture {
    temp: tempfile::TempDir,
    root: PathBuf,
    profile: PathBuf,
    krate: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("target");
        let profile = root.join("debug");
        let krate = profile.join("incremental/sample-1");
        fs::create_dir_all(&krate).unwrap();
        fs::create_dir(profile.join(".fingerprint")).unwrap();
        fs::write(
            root.join("CACHEDIR.TAG"),
            "Signature: 8a477f597d28d172789f06886806bc55\n# This file is a cache directory tag created by cargo.\n",
        )
        .unwrap();
        for name in CARGO_LOCKS {
            File::create(profile.join(name)).unwrap();
        }
        for (name, lock) in [(OLD, "s-a-1.lock"), (CURRENT, "s-b-2.lock")] {
            let path = krate.join(name);
            fs::create_dir(&path).unwrap();
            fs::write(path.join("dep-graph.bin"), [1; 8192]).unwrap();
            fs::write(path.join("work-products.bin"), [1; 8192]).unwrap();
            File::create(krate.join(lock)).unwrap();
        }
        Self {
            temp,
            root,
            profile,
            krate,
        }
    }

    fn sweep(&self, apply: bool, all_incremental: bool) -> Report {
        run(
            &[self.root.clone()].into(),
            Options {
                apply,
                all_incremental,
            },
        )
    }

    fn goals(&self) -> std::collections::BTreeMap<u64, Goal> {
        [(
            fs::metadata(&self.root).unwrap().dev(),
            Goal {
                floor: u64::MAX,
                stop: u64::MAX,
            },
        )]
        .into()
    }
}

#[test]
fn dry_run_keeps_each_session_and_apply_keeps_the_newest() {
    let f = Fixture::new();
    let dry = f.sweep(false, false);
    assert_eq!((dry.candidates, dry.removed), (1, 0));
    assert!(dry.reclaimable_bytes > 0 && f.krate.join(OLD).is_dir());
    let applied = f.sweep(true, false);
    assert_eq!(applied.removed, 1);
    assert_eq!(applied.reclaimed_bytes, dry.reclaimable_bytes);
    assert!(!f.krate.join(OLD).exists());
    assert!(f.krate.join(CURRENT).is_dir());
    assert_eq!(f.sweep(true, true).removed, 1);
    assert!(f.profile.join(".fingerprint").is_dir());
}

#[test]
fn checkout_sweep_counts_each_retained_build_once_and_reclaims_its_idle_state() {
    let f = Fixture::new();
    let cargo_tag = fs::read(f.root.join("CACHEDIR.TAG")).unwrap();
    let staged = f.temp.path().join("staged");
    fs::rename(&f.root, &staged).unwrap();
    fs::create_dir(&f.root).unwrap();
    let retained = f.root.join(format!("fastgate-build-{}", "a".repeat(64)));
    fs::rename(staged, &retained).unwrap();
    fs::write(retained.join("CACHEDIR.TAG"), checkout::RETAINED_TAG).unwrap();
    let profile = retained.join("debug");
    fs::remove_file(profile.join(".cargo-lock")).unwrap();
    fs::remove_file(profile.join(".cargo-artifact-lock")).unwrap();
    let roots = [f.temp.path().to_path_buf()];
    assert_eq!(
        retained_cargo_scratch(&roots[0]).unwrap(),
        [retained.join("tmp")]
    );
    let preview = Options {
        all_incremental: true,
        ..Options::default()
    };
    assert_eq!(run_checkouts(&roots, preview).candidates, 1);
    fs::write(f.root.join("CACHEDIR.TAG"), cargo_tag).unwrap();
    assert_eq!(run_checkouts(&roots, preview).candidates, 1);
    let options = Options {
        apply: true,
        all_incremental: true,
    };
    let lock = File::open(profile.join(".cargo-build-lock")).unwrap();
    flock(&lock, FlockOperation::NonBlockingLockShared).unwrap();
    let busy = run_checkouts(&roots, options);
    assert_eq!(busy.removed, 0, "{busy:?}");
    assert!(busy.skipped.iter().any(|row| row.path == profile));
    drop(lock);
    let report = pressure::sweep(f.temp.path(), &f.goals(), &|_| Ok(0));
    assert_eq!(report.removed, 1, "{report:?}");
    assert!(!profile.join("incremental").exists());
    assert!(profile.join(".fingerprint").is_dir());
}

#[test]
fn any_busy_profile_lock_blocks_even_a_full_sweep() {
    let f = Fixture::new();
    for name in CARGO_LOCKS {
        let lock = File::open(f.profile.join(name)).unwrap();
        flock(&lock, FlockOperation::NonBlockingLockExclusive).unwrap();
        let report = f.sweep(true, true);
        assert_eq!(report.removed, 0);
        assert!(
            report
                .skipped
                .iter()
                .any(|row| row.path == f.profile && row.reason.contains("busy"))
        );
        assert!(f.krate.join(OLD).is_dir());
    }
}

#[test]
fn a_linked_incremental_directory_is_refused() {
    let f = Fixture::new();
    let outside = f.temp.path().join("outside");
    let incremental = f.profile.join("incremental");
    fs::rename(&incremental, &outside).unwrap();
    std::os::unix::fs::symlink(&outside, &incremental).unwrap();
    let report = f.sweep(true, true);
    assert_eq!(report.removed, 0);
    assert_eq!(report.skipped[0].path, f.profile);
    assert!(outside.join("sample-1").join(OLD).is_dir());
}

#[test]
fn locking_files_alone_cannot_prove_an_unrelated_folder_is_cargo() {
    let f = Fixture::new();
    fs::remove_file(f.root.join("CACHEDIR.TAG")).unwrap();
    let report = f.sweep(true, true);
    assert_eq!(report.removed, 0);
    assert_eq!(report.skipped[0].path, f.root);
    assert!(f.krate.join(OLD).is_dir());
}

#[test]
fn a_sweep_bound_to_another_filesystem_does_not_touch_the_profile() {
    let f = Fixture::new();
    let options = Options {
        apply: true,
        all_incremental: true,
    };
    let mut report = Report::new(options);
    run_on(
        &[f.root.clone()].into(),
        options,
        Some(&BTreeSet::new()),
        &mut report,
    );
    assert_eq!(report.removed, 0);
    assert!(f.krate.join(OLD).is_dir());
}

#[test]
fn pressure_saves_a_receipt_only_for_completed_removals() {
    let f = Fixture::new();
    let state = crate::builds::fixture_tmpfs();
    let store = crate::Store::at(&state.path().join("queue")).expect("private queue");
    let id = crate::RunId::new("sweep-fixture").expect("run id");
    let goals = [(
        fs::metadata(&f.root).unwrap().dev(),
        Goal {
            floor: u64::MAX,
            stop: u64::MAX,
        },
    )]
    .into();
    pressure(&store, &id, f.temp.path(), &goals);
    let receipt = Receipt::read(&store).unwrap().unwrap();
    assert_eq!(receipt.run, id.to_string());
    assert_eq!(receipt.removed, 1);
    assert!(receipt.all_incremental);
    assert!(receipt.reclaimed_bytes > 0);
    assert!(!f.profile.join(INCREMENTAL).exists());
    pressure(&store, &id, f.temp.path(), &goals);
    assert_eq!(Receipt::read(&store).unwrap(), Some(receipt));
}

#[test]
fn pressure_clears_the_oldest_profile_first_and_stops_at_the_margin() {
    let old = Fixture::new();
    let fresh = Fixture::new();
    fs::rename(fresh.krate.join(CURRENT), fresh.krate.join("s-z-2-b")).unwrap();
    // Move into the same proven target directory. Names sort opposite to age.
    let newer = old.root.join("aaa");
    fs::rename(fresh.profile, &newer).unwrap();
    let oldest = old.profile.join(INCREMENTAL);
    let goals = [(
        fs::metadata(&old.root).unwrap().dev(),
        Goal { floor: 5, stop: 10 },
    )]
    .into();
    let report = super::pressure::sweep(old.temp.path(), &goals, &|_| {
        Ok(if oldest.exists() { 1 } else { 10 })
    });
    assert_eq!(report.removed, 1);
    assert!(!oldest.exists());
    assert!(newer.join(INCREMENTAL).is_dir());
}

#[test]
fn a_recovered_floor_during_inventory_does_not_trigger_cleanup_for_the_margin() {
    let f = Fixture::new();
    let goals = [(
        fs::metadata(&f.root).unwrap().dev(),
        Goal { floor: 5, stop: 10 },
    )]
    .into();
    let report = super::pressure::sweep(f.temp.path(), &goals, &|_| Ok(5));
    assert_eq!(report.removed, 0);
    assert!(f.krate.join(CURRENT).is_dir());
}
