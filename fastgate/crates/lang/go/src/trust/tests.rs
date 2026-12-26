use super::*;

struct Fixture {
    cache: tempfile::TempDir,
    root: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let fixture = Self {
            cache: tempfile::tempdir().expect("cache"),
            root: tempfile::tempdir().expect("module"),
        };
        fastgate_base::test_git::git(fixture.root.path(), &["init", "-q"]);
        fixture.write("go.mod", "module m\n");
        fixture.write("data.txt", "good");
        fixture
    }

    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.root.path().join(name), text).expect("file");
    }

    fn start(&self) -> Trust {
        self.start_forgetting(false)
    }

    fn start_forgetting(&self, forget: bool) -> Trust {
        let packages = ["./...".to_owned()];
        Trust::start(self.cache.path(), self.root.path(), &packages, forget).expect("start")
    }

    /// One run that saves results, with `during` in its middle.
    fn run(&self, during: impl FnOnce()) -> (String, Option<String>) {
        let trust = self.start();
        let skip = trust.skip();
        during();
        (skip, trust.finish(true).expect("finish"))
    }
}

#[test]
fn results_count_until_a_file_changes_during_a_run() {
    let fixture = Fixture::new();
    let (first, changed) = fixture.run(|| ());
    assert_eq!(changed, None);
    fixture.write("data.txt", "between two runs");
    assert_eq!(fixture.run(|| ()), (first.clone(), None));
    fixture.write("main.go", "package m");
    let seen = fixture.run(|| fixture.write("main.go", "package m // edited"));
    assert_eq!(
        seen,
        (first.clone(), None),
        "Go keys its own files by content"
    );

    let (_, changed) = fixture.run(|| fixture.write("data.txt", "during"));
    assert_eq!(changed.as_deref(), Some("data.txt"));
    let (after, changed) = fixture.run(|| ());
    assert_ne!(after, first);
    assert_eq!(changed, None);
    assert_eq!(fixture.run(|| ()).0, after, "the new results count again");
    let (_, changed) = fixture.run(|| fixture.write("new.txt", "a new file"));
    assert_eq!(changed.as_deref(), Some("new.txt"));
    assert_ne!(fixture.run(|| ()).0, after);
}

/// A run told that a file Go keys by size and time changed unseen leaves every earlier result
/// alone, once; the results it saves count for the runs after it.
#[test]
fn a_run_that_forgets_leaves_every_earlier_result_alone() {
    let fixture = Fixture::new();
    let before = fixture.run(|| ()).0;
    let forgot = fixture.start_forgetting(true);
    let skip = forgot.skip();
    assert_ne!(skip, before, "the results saved before are left alone");
    assert_eq!(forgot.finish(true), Ok(None));
    assert_eq!(fixture.run(|| ()).0, skip, "the new results count again");
}

#[test]
fn a_go_file_that_tests_read_as_data_counts() {
    let fixture = Fixture::new();
    std::fs::create_dir(fixture.root.path().join("testdata")).expect("folder");
    fixture.write("testdata/input.go", "package input");
    let (_, changed) = fixture.run(|| fixture.write("testdata/input.go", "package other"));
    assert_eq!(changed.as_deref(), Some("testdata/input.go"));
}

#[test]
fn a_killed_run_retires_results_only_if_its_files_changed() {
    let fixture = Fixture::new();
    let killed = fixture.start().skip();
    let after = fixture.run(|| ()).0;
    assert_eq!(after, killed);
    drop(fixture.start());
    fixture.write("data.txt", "maybe during the killed run");
    let (skip, _) = fixture.run(|| ());
    assert_ne!(skip, after);
    assert_eq!(fixture.run(|| ()).0, skip, "it counts once");
}

#[test]
fn a_run_beside_this_one_is_left_alone() {
    let fixture = Fixture::new();
    let beside = fixture.start();
    assert_eq!(fixture.run(|| ()), (beside.skip(), None));
    assert!(beside.open.exists());
    assert_eq!(beside.finish(true), Ok(None));
}

#[test]
fn without_a_git_checkout_no_saved_result_counts() {
    let cache = tempfile::tempdir().expect("cache");
    let root = tempfile::tempdir().expect("module");
    std::fs::write(root.path().join("go.mod"), "module m\n").expect("module");
    let packages = ["./...".to_owned()];
    assert!(Trust::start(cache.path(), root.path(), &packages, false).is_err());
}

#[test]
fn a_pattern_outside_the_module_widens_the_files_to_the_checkout() {
    let fixture = Fixture::new();
    let module = fixture.root.path().join("module");
    std::fs::create_dir(&module).expect("folder");
    std::fs::write(module.join("go.mod"), "module n\n").expect("module");
    let scope = |packages: &[&str]| {
        let packages: Vec<_> = packages.iter().map(|one| (*one).to_owned()).collect();
        scope(&module, &packages).expect("scope")
    };
    assert_eq!(scope(&["./...", "."]), module);
    let top = Repo::open(&module).expect("repo").top;
    for pattern in ["../...", "m/...", "./x/../../.."] {
        assert_eq!(scope(&[pattern]), top, "{pattern}");
    }
}

/// Change only the status time, then replace the bytes under the exact same Go key.
fn preserved_time(during: bool) {
    let fixture = Fixture::new();
    let data = fixture.root.path().join("data.txt");
    let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    let restore = || {
        let file = std::fs::File::options().write(true).open(&data);
        file.and_then(|file| file.set_modified(at)).expect("time");
    };
    restore();
    let before = fixture.run(|| ()).0;
    assert_eq!(fixture.run(restore), (before.clone(), None));
    let replace = || {
        fixture.write("data.txt", "evil");
        restore();
    };
    if during {
        let (skip, changed) = fixture.run(replace);
        assert_eq!(skip, before);
        assert_eq!(changed.as_deref(), Some("data.txt"));
    } else {
        replace();
    }
    let after = fixture.run(|| ()).0;
    assert_ne!(after, before);
    assert_eq!(fixture.run(|| ()).0, after);
}

#[test]
fn preserved_time_between_runs_only_invalidates_changed_bytes() {
    preserved_time(false);
}

#[test]
fn preserved_time_during_a_run_only_invalidates_changed_bytes() {
    preserved_time(true);
}

#[test]
fn a_cache_without_content_evidence_starts_with_a_fresh_key() {
    let fixture = Fixture::new();
    let first = fixture.start();
    let folder = first.folder.clone();
    let skip = first.skip();
    first.finish(true).unwrap();
    std::fs::remove_dir_all(folder).unwrap();
    assert_ne!(fixture.run(|| ()).0, skip);
}

#[test]
fn a_backdated_replacement_in_a_worktree_cannot_supply_another_worktrees_answer() {
    let fixture = Fixture::new();
    let dir = fixture.root.path();
    let git = |args: &[&str]| fastgate_base::test_git::git(dir, args);
    git(&["add", "."]);
    git(&["commit", "-qm", "inputs"]);
    let other = tempfile::tempdir().unwrap();
    let linked = other.path().join("linked");
    git(&[
        "worktree",
        "add",
        "-q",
        "--detach",
        linked.to_str().unwrap(),
    ]);
    let key = |tree: &Path, value: &str| {
        let file = tree.join("data.txt");
        std::fs::write(&file, value).unwrap();
        let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        std::fs::File::options()
            .write(true)
            .open(file)
            .unwrap()
            .set_modified(at)
            .unwrap();
        let run = Trust::start(fixture.cache.path(), tree, &[".".into()], false).unwrap();
        let key = run.skip();
        run.finish(true).unwrap();
        key
    };
    let first = key(dir, "good");
    let second = key(&linked, "evil");
    assert_ne!(first, second);
    assert_ne!(fixture.run(|| ()).0, second);
}
