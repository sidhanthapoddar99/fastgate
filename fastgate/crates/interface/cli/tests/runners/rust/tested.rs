//! How long a target says that it tested.

use crate::common::cargo::{generate_lockfile, write_workspace};
use crate::common::{LIGHT_JOBS, Sample, code, commit, fixture};
use serde_json::Value;

/// Two targets share one build, and one of its crates takes long. The other target tests its own
/// binary early and then waits for the build, which is no testing.
#[test]
fn the_wait_for_a_shared_build_is_no_test_time() {
    let sample = Sample::new();
    let root = sample.dir.path();
    let tests = "#[test] fn one() {}\n#[test] fn two() {}\n";
    let crates = [
        ("quick", "", tests),
        ("beside", "", tests),
        ("slow", "", tests),
    ];
    write_workspace(root, &crates);
    sample.write(
        "slow/build.rs",
        "fn main() { std::thread::sleep(std::time::Duration::from_secs(4)); }\n",
    );
    sample.write(
        "fastgate.toml",
        &crate::common::bounded(
            "[target.first]\nrunner = 'rust'\npackages = ['quick']\nlib = true\n\
         [target.second]\nrunner = 'rust'\npackages = ['beside', 'slow']\nlib = true\n",
        ),
    );
    sample.write(".gitignore", "/target\n");
    generate_lockfile(root);
    commit(root, "a shared build");
    let out = fixture::run(
        root,
        &sample.home.path().join("fastgate"),
        &["run", "first", "second", "--json"],
        &[LIGHT_JOBS],
    );
    let doc: Value = serde_json::from_slice(&out.stdout).expect("the run's document");
    assert_eq!(code(&out), 0, "{doc:#}");
    let times = |key: &str| -> Vec<u64> {
        let targets = doc["targets"].as_array().expect("targets");
        let times = targets
            .iter()
            .filter_map(|target| target["phases"][key].as_u64());
        times.collect()
    };
    assert!(times("build_ms").iter().any(|ms| *ms >= 4_000), "{doc:#}");
    assert_eq!(times("test_ms").len(), 2, "{doc:#}");
    assert!(times("test_ms").iter().all(|ms| *ms < 3_000), "{doc:#}");
}
