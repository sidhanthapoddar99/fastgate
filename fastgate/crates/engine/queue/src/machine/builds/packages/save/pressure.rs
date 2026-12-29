use super::*;
use crate::builds::packages::Pool;

fn job(tree: &str, package: &str, age: u64, bytes: u64, output: bool) -> Job {
    let identity = Identity { dev: 0, ino: 0 };
    let slot = Slot {
        source: tree.into(),
        identity,
        stamp: age,
        estimate: bytes,
        output,
        program: false,
        package: package.into(),
        bytes,
        pending: 0,
        work_us: 0,
    };
    Job {
        bucket: tree.into(),
        payload: identity,
        key: package.into(),
        slot,
        active: tree == "a",
        discard: false,
        used_at: if tree == "a" { 1 } else { 2 },
        age,
    }
}

#[test]
fn shutdown_prefers_recent_worktrees_notes_then_libraries_even_when_packed() {
    let mut program = job("b", "test", 12, 10, true);
    program.slot.program = true;
    let mut jobs = [
        program,
        job("a", "lib", 1, 10, true),
        job("a", "old", 10, 10, false),
        job("b", "new", 2, 10, false),
    ];
    jobs.sort_by_key(Job::shutdown_order);
    assert_eq!(jobs.map(|j| j.slot.package), ["new", "old", "lib", "test"]);
}

#[test]
fn the_idle_tree_gives_up_whole_packages_then_packs_before_active_notes_leave() {
    let pool = Pool {
        budget: 12 << 30,
        ..Pool::default()
    };
    let mut jobs = [
        job("a", "waiting", 1, 5_810_941_952, false),
        job("b", "lib", 4, 1_041_174_528, true),
        job("b", "old", 2, 1_000_000_000, false),
        job("b", "new", 3, 1_991_900_160, false),
        job("b", "old", 2, 1_000_000_000, false),
    ];
    assert!(jobs.iter().map(|j| j.slot.bytes).sum::<u64>() < pool.budget);
    jobs.sort_by(|a, b| a.rank().cmp(&b.rank()));
    let plan = order(&jobs);
    assert_eq!(plan[0].units.len(), 2);
    assert_eq!(plan[1].units[0].slot.package, "new");
    assert!(matches!(plan[2].action, Action::Pack));
    assert_eq!(plan[2].units[0].slot.bytes, 1_041_174_528);
    assert!(matches!(plan[3].action, Action::Save));
    assert_eq!(plan[4].units[0].bucket, Path::new("a"));
}

#[test]
fn trials_release_idle_outputs_first_then_one_whole_tree_at_a_time() {
    let mut jobs = [
        job("a", "live", 10, 1, false),
        job("b", "program", 3, 1, true),
        job("c", "young", 5, 1, false),
        job("b", "lib", 2, 1, false),
        job("b", "test", 4, 1, false),
    ];
    jobs[2].used_at = 3;
    jobs.sort_by(|a, b| a.rank().cmp(&b.rank()));
    let plan = idle_trees(&jobs, Outputs::NotesFirst);
    assert_eq!(plan.len(), 3);
    assert!(plan[0].units[0].slot.output);
    assert_eq!(plan[1].units.len(), 2);
    assert_eq!(plan[1].units[0].bucket, Path::new("b"));
    assert_eq!(plan[2].units[0].bucket, Path::new("c"));
}

#[test]
fn shutdown_and_pressure_share_the_package_threshold() {
    use crate::builds::packages::{Kind, tests::fixture, trial};
    let (temp, cache, dir) = fixture();
    let bucket = parent(&cache.dir).unwrap();
    let root = parent(bucket).unwrap();
    let mut entry = disk::entry(bucket, &cache.boot).unwrap();
    let pool = entry.packages.as_mut().unwrap();
    // A library and test in the same package together reach five seconds.
    for (unit, package, seconds) in [
        ("lib", "app", 3),
        ("test", "app", 2),
        ("cheap", "other", 4),
        ("current", "app", 0),
    ] {
        let key = PathBuf::from("workspace").join(unit);
        pool.claim(&key, temp.path(), 4096, 0, Kind::Notes(package.into()))
            .unwrap();
        let slot = pool.slots.get_mut(&key).unwrap();
        slot.bytes = 4096;
        slot.work_us = seconds * 1_000_000;
        std::fs::create_dir(dir.join(unit)).unwrap();
    }
    for (threshold, count) in [("0", 3), ("5", 2), ("20", 0), ("60", 0), ("never", 0)] {
        entry.packages.as_mut().unwrap().trial =
            trial::parse(Some(threshold), Some("never")).unwrap();
        disk::save(bucket, &entry).unwrap();
        let jobs = candidates(root, &cache.boot).unwrap();
        assert_eq!(jobs.iter().filter(|j| !j.discard).count(), count);
    }
    entry.packages.as_mut().unwrap().trial = trial::parse(Some("5"), Some("never")).unwrap();
    disk::save(bucket, &entry).unwrap();
    let root = root.to_owned();
    let boot = cache.boot.clone();
    drop(cache);
    let copied = shutdown(&root, &boot, |ram, _, bytes| {
        assert!(ram.ends_with("lib") || ram.ends_with("test"));
        bytes.fetch_add(4096, Ordering::Relaxed);
        Ok(Box::new(|| Ok(())))
    })
    .unwrap();
    assert_eq!(copied, 8192);
    assert!(!dirty(&root, &boot).unwrap());
}
