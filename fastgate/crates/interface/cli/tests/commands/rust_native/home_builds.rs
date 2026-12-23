//! The builds that lints keep in fastgate's home go when their checkout is gone, and nothing else
//! does.

use super::*;
use crate::common::{conforms, stderr};
use fastgate_queue::disk::Space;
use std::path::{Path, PathBuf};

/// A project whose lint built once in its own checkout, and once in a second one.
struct Case {
    sample: Sample,
    other: PathBuf,
    _folder: tempfile::TempDir,
}

impl Case {
    fn new(sample: Sample) -> Self {
        let sample = configure_project(sample);
        let folder = tempfile::tempdir().expect("a folder");
        let case = Self {
            other: folder.path().join("other"),
            sample,
            _folder: folder,
        };
        case.lint(case.sample.dir.path(), "first");
        case.second_checkout("second");
        assert_eq!(case.folders().len(), 2);
        case
    }

    /// Adds the second checkout, and lints a `change` there that no other lint passed.
    fn second_checkout(&self, change: &str) {
        let other = self.other.to_str().expect("a path");
        git(
            self.sample.dir.path(),
            &["worktree", "add", "-f", "--detach", other],
        );
        self.lint(&self.other, change);
    }

    /// Lints a change in the checkout at `root`, and gives what stood on stderr.
    fn lint(&self, root: &Path, change: &str) -> String {
        fs::write(root.join("src/lib.rs"), format!("{LIB}// {change}\n")).expect("a change");
        let env = [crate::common::LIGHT_JOBS];
        let out = self.sample.run_in(root, &["lint"], &env);
        assert_eq!(code(&out), 0, "{out:?}");
        stderr(&out)
    }

    fn home(&self) -> PathBuf {
        self.sample.home.path().join("fastgate")
    }

    fn cache(&self) -> PathBuf {
        self.home().join("cache")
    }

    /// The folders of the checkouts in the lint cache, with what a cleanup left.
    fn folders(&self) -> Vec<PathBuf> {
        let projects = fs::read_dir(self.cache()).expect("the projects");
        let caches = projects.map(|project| project.expect("a project").path().join("lint"));
        let folders = caches
            .filter_map(|cache| fs::read_dir(cache).ok())
            .flatten();
        folders
            .map(|folder| folder.expect("a folder").path())
            .collect()
    }

    fn a_day_later(&self) {
        fs::write(self.cache().join(".builds-cleaned"), "0").expect("the time of the last one");
    }

    fn set(&self, config: &str) {
        fs::write(self.home().join("fastgate.toml"), config).expect("the config");
    }
}

const GONE: &str = "fastgate: removed 1 build folder that nobody needs (";

#[test]
fn a_lint_removes_the_builds_of_a_checkout_that_is_gone_once_a_day_and_says_so() {
    let case = Case::new(Sample::new());
    let root = case.sample.dir.path();
    let said = |change: &str| case.lint(root, change).contains(GONE);
    assert!(!said("both are there"));
    case.a_day_later();
    assert!(!said("both are there a day later"));
    fs::remove_dir_all(&case.other).expect("a checkout that goes");
    assert!(!said("they were cleaned today"));
    let (status, _) = case.sample.json(&["cache", "status"]);
    conforms(&case.sample, &["cache", "status"], &status);
    let row = |doc: &Value, project: &str| doc.pointer(project).cloned().expect("the builds");
    let rows = row(&status, "/projects/0/lint_builds");
    let mut checkouts: Vec<_> = rows.as_array().expect("rows").iter().collect();
    checkouts.sort_by_key(|row| row["checkout"] != *root.to_str().expect("a path"));
    assert_eq!(checkouts.len(), 2, "{status:#}");
    assert_eq!(
        checkouts[1]["checkout"],
        *case.other.to_str().expect("a path")
    );
    assert!(checkouts[1]["bytes"].as_u64() > Some(0), "{status:#}");
    let (asked, _) = case.sample.json(&["cache", "prune"]);
    conforms(&case.sample, &["cache", "prune"], &asked);
    let (_, project) = asked["projects"]
        .as_object()
        .expect("projects")
        .iter()
        .next()
        .expect("one");
    let shown = project["lint_builds"].as_array().expect("rows");
    assert_eq!(
        (shown.len(), &shown[0]["checkout"]),
        (1, &checkouts[1]["checkout"])
    );
    assert_eq!(case.folders().len(), 2, "a preview removes nothing");
    case.a_day_later();
    assert!(said("the next day"));
    assert_eq!(case.folders().len(), 1);
}

#[test]
fn a_lint_in_json_and_a_prune_remove_them_too() {
    let case = Case::new(Sample::new());
    let root = case.sample.dir.path();
    fs::remove_dir_all(&case.other).expect("a checkout that goes");
    case.a_day_later();
    fs::write(root.join("src/lib.rs"), format!("{LIB}// json\n")).expect("a change");
    let out = case
        .sample
        .run_env(&["lint", "--json"], &[crate::common::LIGHT_JOBS]);
    assert_eq!((code(&out), &*stderr(&out)), (0, ""));
    assert_eq!(case.folders().len(), 1);
    case.second_checkout("again");
    fs::remove_dir_all(&case.other).expect("a checkout that goes");
    // An older fastgate's folder names no checkout.
    let older = case.folders()[0].with_file_name(format!("rust-checkout-{}", "0a".repeat(16)));
    fs::create_dir(&older).expect("an older folder");
    let text = |words: &[&str]| crate::common::stdout(&case.sample.run_env(words, &[]));
    let status = text(&["cache", "status"]);
    assert!(
        status.contains("lint build, checkout not known — 0 bytes"),
        "{status}"
    );
    let gone = format!("Removed lint build of {} — ", case.other.display());
    let pruned = text(&["cache", "prune", "--apply"]);
    assert!(pruned.contains(&gone), "{pruned}");
    assert_eq!(case.folders().len(), 2, "it was used today: {pruned}");
}

/// A floor above what is free where the checkout is, and below what can be free there.
fn floor(case: &Case) -> String {
    let none = fastgate_base::amount::Amount::Count(1);
    let space = Space::read(case.sample.dir.path(), none)
        .expect("a disk")
        .expect("its space");
    format!(
        "disk-floor = '{}%'\n",
        (space.available * 100 / space.total + 3).min(100)
    )
}

#[test]
fn a_run_or_a_lint_below_the_disk_floor_removes_them_and_names_the_prune() {
    let case = Case::new(Sample::in_target_dir());
    let root = case.sample.dir.path();
    let config = fs::read_to_string(root.join("fastgate.toml")).expect("the config");
    let short = config.replace("timeout = \"15s\"", "timeout = \"1s\"");
    let short = short.replace(
        "command = [\"true\"]",
        "command = [\"true\"]\ntimeout = \"1s\"",
    );
    fs::write(root.join("fastgate.toml"), short).expect("a short wait");
    let low = format!("[reserve]\n{}", floor(&case));
    let off = "[retention]\nold-builds-after-days = 0\n";
    for (words, config, left) in [
        (&["lint"][..], format!("{low}{off}"), 2),
        (&["lint"], low.clone(), 1),
        (&["run", "test", "--no-cache"], low.clone(), 1),
        (&["gate", "--no-cache"], low.clone(), 1),
    ] {
        case.set("[reserve]\ndisk-floor = '0KiB'\n");
        if !case.other.exists() {
            case.second_checkout(&format!("before {words:?}"));
        }
        fs::remove_dir_all(&case.other).expect("a checkout that goes");
        assert_eq!(case.folders().len(), 2);
        // It was cleaned today, and that does not matter here.
        case.set(&config);
        let out = case.sample.run_env(words, &[crate::common::LIGHT_JOBS]);
        let said = format!("{}{}", crate::common::stdout(&out), stderr(&out));
        assert_eq!(code(&out), 3, "{words:?}: {said}");
        assert!(said.contains("below the disk floor"), "{words:?}: {said}");
        assert!(said.contains("fastgate cache prune"), "{words:?}: {said}");
        assert_eq!(said.contains(GONE), left == 1, "{words:?}: {said}");
        assert_eq!(case.folders().len(), left, "{words:?}: {said}");
    }
}
