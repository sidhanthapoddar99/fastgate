use super::*;
use std::process::Command;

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
        // No variable of the caller's may name another checkout.
        let made = Command::new("git")
            .args(["init", "-q"])
            .current_dir(fixture.root.path())
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .status();
        assert!(made.expect("git").success());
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
    fn run(&self, during: impl FnOnce()) -> (Option<String>, Option<String>) {
        let trust = self.start();
        let skip = trust.skip();
        during();
        (skip, trust.finish(true).expect("finish"))
    }
}

#[test]
fn results_count_until_a_file_changes_during_a_run() {
    let fixture = Fixture::new();
    assert_eq!(fixture.run(|| ()), (None, None));
    fixture.write("data.txt", "between two runs");
    assert_eq!(fixture.run(|| ()), (None, None));
    fixture.write("main.go", "package m");
    let seen = fixture.run(|| fixture.write("main.go", "package m // edited"));
    assert_eq!(seen, (None, None), "Go keys its own files by content");

    let (_, changed) = fixture.run(|| fixture.write("data.txt", "during"));
    assert_eq!(changed.as_deref(), Some("data.txt"));
    let (after, changed) = fixture.run(|| ());
    assert!(after.is_some() && changed.is_none());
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
    assert_eq!(fixture.run(|| ()), (None, None));
    let forgot = fixture.start_forgetting(true);
    let skip = forgot.skip();
    assert!(skip.is_some(), "the results saved before are left alone");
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
fn a_run_that_was_killed_counts_as_one_whose_files_changed() {
    let fixture = Fixture::new();
    drop(fixture.start());
    assert_eq!(fixture.run(|| ()), (None, None), "nothing changed since");
    drop(fixture.start());
    fixture.write("data.txt", "maybe during the killed run");
    let (skip, _) = fixture.run(|| ());
    assert!(skip.is_some());
    assert_eq!(fixture.run(|| ()).0, skip, "it counts once");
}

#[test]
fn a_run_beside_this_one_is_left_alone() {
    let fixture = Fixture::new();
    let beside = fixture.start();
    assert_eq!(fixture.run(|| ()), (None, None));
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

/// A platform that gives no time of a file's last status change cannot tell.
#[test]
#[cfg(unix)]
fn a_change_that_kept_size_and_time_is_seen_by_its_status_change() {
    let fixture = Fixture::new();
    let data = fixture.root.path().join("data.txt");
    let set = |age: u64| {
        let at = std::time::SystemTime::now() - std::time::Duration::from_secs(age);
        let file = std::fs::File::options().write(true).open(&data);
        file.and_then(|file| file.set_modified(at)).expect("time");
    };
    set(3600);
    let before = fixture.run(|| ()).0;
    assert!(before.is_some());
    assert_eq!(fixture.run(|| ()).0, before);
    std::thread::sleep(std::time::Duration::from_millis(20));
    fixture.write("data.txt", "evil");
    set(3600);
    assert_ne!(fixture.run(|| ()).0, before);
}
