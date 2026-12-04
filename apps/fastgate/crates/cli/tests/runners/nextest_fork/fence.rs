use super::project;
use crate::common::{LIGHT_JOBS, assert_json_exit, fixture, guard_off};
use std::{fs, process::Command};

const WRAPPER: &str = concat!(
    include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../../scripts/gate/_queue-fd.sh"
    )),
    r#"
export FIXTURE_FENCE=$1 FIXTURE_INHERITED=$2
shift 2
exec 91>"$FIXTURE_FENCE" 92<"$FIXTURE_INHERITED"
/usr/bin/flock --nonblock 91
pid=$BASHPID
FG_CTL_FENCE_COPIES=$(fg_queue_fence_copies "$pid" 91)
export FG_CTL_FENCE_COPIES
status=0
"$@" || status=$?
exit "$status"
"#,
);

const CASE: &str = r#"
#[test]
fn receives_only_the_workload_fd() {
    let fence = std::env::var_os("FIXTURE_FENCE").unwrap();
    let inherited = std::env::var_os("FIXTURE_INHERITED").unwrap();
    let paths: Vec<_> = std::fs::read_dir("/proc/self/fd").unwrap()
        .filter_map(|entry| std::fs::read_link(entry.unwrap().path()).ok()).collect();
    assert!(!paths.iter().any(|path| path.as_os_str() == fence), "{paths:?}");
    assert!(paths.iter().any(|path| path.as_os_str() == inherited), "{paths:?}");
    let lock = std::process::Command::new("/usr/bin/flock")
        .args(["--nonblock", "--conflict-exit-code", "73"])
        .arg(fence)
        .arg("/bin/true")
        .status()
        .unwrap();
    assert_eq!(lock.code(), Some(73), "the wrapper still owns the flock");
}
"#;

#[test]
fn ordinary_embedded_cases_close_only_verified_ctl_fence_copies() {
    if guard_off() {
        return;
    }
    let sample = project(CASE);
    let root = sample.dir.path();
    let home = sample.home.path().join("fastgate");
    let (fixture, _runtime) = fixture::command(root, &home);
    let inherited = sample.home.path().join("inherited");
    fs::write(&inherited, b"fixture").unwrap();
    let mut command = Command::new("/bin/bash");
    for (name, value) in fixture.get_envs() {
        match value {
            Some(value) => command.env(name, value),
            None => command.env_remove(name),
        };
    }
    let output = command
        .current_dir(root)
        .env_remove("FG_RUST_CASE_RECORDING")
        .env(LIGHT_JOBS.0, LIGHT_JOBS.1)
        .args(["-pec", WRAPPER, "ctl-fence-fixture"])
        .arg(sample.home.path().join("fence"))
        .arg(inherited)
        .arg(fixture.get_program())
        .args(["run", "--no-cache", "--no-fail-fast", "rust", "--json"])
        .output()
        .unwrap();
    let report = assert_json_exit(&output, 0);
    assert_eq!(report["targets"][0]["tool"], "fastgate nextest 0.9.152");
    assert_eq!(report["cases"]["passed"], 1);
}
