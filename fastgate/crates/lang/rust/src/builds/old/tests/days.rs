//! Green build days, independent of file times and the current checkout.

use super::*;
use std::os::fd::AsFd;

impl Fixture {
    fn lane(&self) -> Folder {
        Folder {
            build: self.path("target"),
            workspace: None,
            lane: Some(self.dir.clone()),
        }
    }

    fn unit(&self, package: &str, hash: u64) -> PathBuf {
        let name = format!("target/debug/build/{package}/{hash:016x}");
        self.write(&format!("{name}/fingerprint/invoked.timestamp"), "");
        self.write(&format!("{name}/out/lib.rlib"), "made");
        self.path(&name)
    }

    fn days(&self, day: u64, units: &[(&Path, u64)]) {
        let mut seen = BTreeMap::new();
        for (path, last) in units {
            let key = path.strip_prefix(self.path("target")).unwrap();
            let name = key.parent().unwrap().file_name().unwrap().to_str().unwrap();
            seen.insert(key, (*last, name));
        }
        let record = serde_json::json!({"calendar": 10, "day": day, "units": seen});
        self.write("building-days.json", &record.to_string());
    }
}

#[test]
fn building_days_remove_old_package_and_compiler_units_only_after_five_builds() {
    let f = Fixture::new();
    let package = f.unit("dep", 1);
    let compiler = f.unit("other", 2);
    let current = f.unit("dep", 3);
    let unknown = f.unit("new", 4);
    let lane = f.lane();
    assert_eq!(lane.clean(None, RULE).versions, 0);
    for day in [5, 6] {
        f.days(day, &[(&package, 1), (&compiler, 1), (&current, day)]);
        let old = if day == 6 { 2 } else { 0 };
        assert_eq!(lane.size(RULE).old_versions, old);
        assert_eq!(lane.clean(None, RULE).versions, old);
        assert_eq!(package.exists(), day != 6);
        assert_eq!(compiler.exists(), day != 6);
        assert!(current.exists() && unknown.exists());
    }
}

#[test]
fn building_days_keep_active_worktrees_and_matching_incremental_versions() {
    let f = Fixture::new();
    let a = f.unit("app", 1);
    let b = f.unit("app", 2);
    let expired = f.unit("app", 3);
    f.versions("debug", "app", 4, 24);
    f.days(10, &[(&a, 8), (&b, 10), (&expired, 5)]);
    let lane = f.lane();
    let held = hold_lane(&f.dir).unwrap();
    // A fork in another thread duplicates the descriptor until the child calls exec.
    let _child = held.as_fd().try_clone_to_owned().unwrap();
    assert!(lane.clean(None, RULE).busy);
    assert!(expired.exists());
    drop(held);
    assert_eq!(lane.clean(None, RULE).versions, 3);
    assert!(a.exists() && b.exists() && !expired.exists());
    assert_eq!(f.there("debug", "app"), BTreeSet::from([0, 1]));
}

#[test]
fn building_days_resume_after_an_interrupted_cleanup_without_half_a_unit() {
    let f = Fixture::new();
    let live = f.unit("current", 1);
    let old = f.unit("obsolete", 2);
    f.days(8, &[(&live, 8), (&old, 1)]);
    let lane = f.lane();
    assert!(lane.make_aside());
    assert!(lane.move_aside(&f.path("target/debug"), RULE));
    assert!(!old.exists() && live.join("out/lib.rlib").exists());
    let left = lane.left();
    assert_eq!(left.len(), 1);
    assert!(left[0].join("fingerprint/invoked.timestamp").is_file());
    assert_eq!(lane.clean(None, RULE).versions, 1);
    assert!(lane.left().is_empty());
    assert!(live.exists());
}

#[test]
fn building_days_keep_unrecognised_and_linked_folders() {
    let f = Fixture::new();
    let real = f.unit("real", 1);
    let alias = f.path("target/debug/build/link");
    symlink(real.parent().unwrap(), &alias).unwrap();
    let bad = f.path("target/debug/build/real/0000000000000002");
    fs::create_dir_all(&bad).unwrap();
    f.days(8, &[(&alias.join("0000000000000001"), 1), (&bad, 1)]);
    assert_eq!(f.lane().clean(None, RULE).versions, 0);
    assert!(real.exists() && bad.exists());
}

#[test]
fn building_days_remember_a_unit_of_an_existing_lane_before_aging_it() {
    let f = Fixture::new();
    let unit = f.unit("existing", 42);
    f.days(9, &[]);
    assert_eq!(f.lane().clean(None, RULE).versions, 0);
    let bytes = fs::read(f.path("building-days.json")).unwrap();
    let record: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        record["units"]["debug/build/existing/000000000000002a"][0],
        9
    );
    assert!(unit.exists());
}

#[test]
fn building_days_alternate_compilers_and_features_across_a_holiday() {
    let f = Fixture::new();
    let mut days = super::super::days::Days::default();
    let mut units = BTreeMap::new();
    for compiler in 1..=2 {
        for features in 1..=2 {
            let unit = f.unit("app", 10 * compiler + features);
            let key = unit.strip_prefix(f.path("target")).unwrap().to_owned();
            units.insert(key, "app".to_owned());
        }
    }
    let lane = f.lane();
    for (i, key) in units.keys().cycle().take(12).enumerate() {
        let calendar = 100 + i as u64 * 7;
        let built = BTreeMap::from([(key.clone(), "app".to_owned())]);
        assert!(days.update(calendar, true, built.clone()));
        assert!(!days.update(calendar, true, built.clone()));
        assert!(!days.update(calendar + 6, false, built));
        assert!(days.save(&f.dir));
        assert_eq!(lane.clean(None, RULE).versions, 0);
        assert!(units.keys().all(|key| lane.build.join(key).exists()));
    }
}

#[test]
fn only_idle_marked_helper_folders_go_and_a_build_protects_them() {
    let f = Fixture::new();
    let folder = f.lane();
    let make = |digit: &str, age: u64, valid: bool| {
        let key = digit.repeat(32);
        let name = format!("target/fastgate-bins/{key}");
        let marker = f.write(
            &format!("{name}/.fastgate-helper"),
            if valid { &key } else { "other" },
        );
        let then = SystemTime::now() - std::time::Duration::from_secs(age * 24 * HOUR);
        File::open(marker).unwrap().set_modified(then).unwrap();
        f.write(&format!("{name}/debug/.cargo-lock"), "");
        f.path(&name)
    };
    let old = make("a", 8, true);
    let recent = make("b", 6, true);
    let wrong = make("?", 8, true);
    let foreign = make("c", 8, false);
    let missing = make("d", 8, true);
    fs::remove_file(missing.join(".fastgate-helper")).unwrap();
    assert_eq!(folder.size(RULE).old_versions, 1);
    let held = hold(&old.join("debug")).unwrap();
    assert!(folder.clean(None, RULE).busy);
    assert!(old.exists());
    drop(held);
    assert_eq!(folder.clean(None, RULE).versions, 1);
    assert!(!old.exists());
    assert!(recent.exists() && wrong.exists() && foreign.exists() && missing.exists());
}

#[test]
fn a_retired_unit_with_a_symlink_is_deleted_without_following_the_link() {
    let f = Fixture::new();
    let unit = f.path("target/debug/build/sys/0000000000000001");
    f.write(
        "target/debug/build/sys/0000000000000001/run/invoked.timestamp",
        "",
    );
    f.write(
        "target/debug/build/sys/0000000000000001/out/lib.rlib",
        "made",
    );
    let outside_file = f.write("outside/file.txt", "keep");
    let outside_inside = f.write("outside_dir/inside.txt", "stay");
    symlink(&outside_file, unit.join("out/file-link")).unwrap();
    symlink(outside_inside.parent().unwrap(), unit.join("out/dir-link")).unwrap();
    f.days(6, &[(&unit, 1)]);
    let cleaned = f.lane().clean(None, RULE);
    assert!(cleaned.failed.is_empty(), "{cleaned:?}");
    assert_eq!((cleaned.versions, cleaned.bytes), (1, 4), "{cleaned:?}");
    assert!(!unit.exists() && f.lane().left().is_empty());
    assert_eq!(fs::read_to_string(outside_file).unwrap(), "keep");
    assert_eq!(fs::read_to_string(outside_inside).unwrap(), "stay");
}
