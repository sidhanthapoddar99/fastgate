//! A Go fixture compiles only its own code, because its cache holds the standard library already.

use super::project;
use crate::common::go_seed::{self, Library};
use crate::common::{Sample, stderr};
use std::fs::File;
use std::path::Path;
use std::time::SystemTime;

#[test]
fn a_go_fixture_compiles_only_its_own_package() {
    let sample = project("package fixture\nimport \"testing\"\nfunc TestQuiet(t *testing.T) {}\n");
    compiles_only_the_fixture(
        &sample,
        &go_seed::cache_of(sample.home.path(), &Library::ALL),
    );
}

/// Go trims every entry unused for five days when it closes a cache it has not trimmed today, so a
/// seed older than that must not lose a fixture the entries its first command left unused.
#[test]
fn a_fixture_cache_keeps_entries_older_than_go_trims() {
    let sample = project("package fixture\nimport \"testing\"\nfunc TestQuiet(t *testing.T) {}\n");
    let cache = go_seed::cache_of(sample.home.path(), &Library::ALL);
    let month_ago = SystemTime::now() - std::time::Duration::from_secs(30 * 86_400);
    for (path, output) in go_seed::entries(&cache) {
        if !output {
            File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(month_ago)
                .unwrap();
        }
    }
    compiles_only_the_fixture(&sample, &cache);
}

/// Runs the fixture's tests in `cache`, trimmed and then ordinary, and checks that each compiled
/// only the fixture's package and its test main.
#[track_caller]
fn compiles_only_the_fixture(sample: &Sample, cache: &Path) {
    for library in Library::ALL {
        let out = go_seed::go(sample.home.path(), cache)
            .current_dir(sample.dir.path())
            .args(["test", "-x", "-p=2", "-count=1"])
            .args(library.flags())
            .arg(".")
            .output()
            .expect("run go test");
        let log = stderr(&out);
        assert!(out.status.success(), "{log}");
        assert_eq!(
            compiled(&log),
            ["example.test/fixture", "main"],
            "{library:?}"
        );
    }
}

/// The packages `go test -x` compiled, by the import path each compile names.
fn compiled(log: &str) -> Vec<&str> {
    let mut packages: Vec<_> = log
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            words.next()?.ends_with("/compile").then_some(())?;
            words.skip_while(|word| *word != "-p").nth(1)
        })
        .collect();
    packages.sort_unstable();
    packages
}
