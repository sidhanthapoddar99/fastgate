//! A run whose slice met its hard memory cap passes when its target passed, because its own file
//! cache fills the cap. Its pass is not stored, because a reused pass stands for many later runs.

use super::*;

/// Reads the file `$git_dir/pressure` names once, through the page cache, so the run's slice
/// fills to its cap and the kernel reclaims: `max` events, no OOM, a passing exit.
const PRESSURE: &str = r#"if [ -f "$git_dir/pressure" ]; then
    pressure=$(cat "$git_dir/pressure")
    rm "$git_dir/pressure"
    cat "$pressure" >/dev/null
fi
"#;

#[test]
fn a_run_whose_file_cache_filled_its_memory_cap_passes_and_stores_no_pass() {
    if crate::common::guard_off() {
        return;
    }
    let f = Fixture::new();
    f.write(
        "fastgate.toml",
        &CONFIG.replace("memory = \"512MiB\"", "memory = \"128MiB\""),
    );
    let junit = "printf '%s\\n' '<testsuite";
    f.write(
        "reporter",
        &REPORTER.replace(junit, &format!("{PRESSURE}{junit}")),
    );
    // Written past the page cache, on a disk, so the target's read charges every page to its run.
    let disk = tempfile::tempdir_in("/var/tmp").unwrap();
    let pressure = disk.path().join("pressure");
    let written = Command::new("dd")
        .arg("if=/dev/zero")
        .arg(format!("of={}", pressure.display()))
        .args(["bs=1M", "count=256", "oflag=direct", "status=none"])
        .status()
        .unwrap();
    assert!(written.success());
    f.write(".git/pressure", pressure.to_str().unwrap());

    let capped = f.invoke(&["run", "--cache", "--json", "t"], "one");
    let doc: Value = serde_json::from_slice(&capped.stdout).unwrap();
    assert_eq!(f.count(), 1, "{doc}");
    assert_eq!(code(&capped), 0, "{doc}");
    assert_eq!(doc["targets"][0]["status"], "passed", "{doc}");
    assert!(
        doc["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["code"] == "FG8035" && item["severity"] == "warning"),
        "{doc}"
    );
    let why = f.invoke(&["why", "t", "--json"], "one");
    let note =
        serde_json::from_slice::<Value>(&why.stdout).unwrap()["explanation"]["cache"].clone();

    let next = f.run("one");
    assert!(next["targets"][0].get("reused").is_none(), "{next}");
    assert!(next["targets"][0]["cache"]["origin"].is_null(), "{next}");
    assert_eq!(f.count(), 2, "{next}");
    assert!(
        note["why"]
            .as_str()
            .is_some_and(|why| why.contains("the run hit its hard memory cap")),
        "{note}"
    );
}

/// Once, starts a child in a scope of its own in the run's slice, beside the target's own slice,
/// and so under the run's unit, capped well below the run's cap. The kernel kills the child for memory,
/// and the target goes on to pass, as a test that tolerates a killed child does.
const KILLED_CHILD: &str = r#"if [ -f "$git_dir/kill" ]; then
    rm "$git_dir/kill"
    own=$(sed -n 's/^0:://p' /proc/self/cgroup)
    slice=$(basename "$(dirname "$(dirname "$own")")")
    if [ ! -S "${XDG_RUNTIME_DIR:-}/systemd/private" ]; then
        export XDG_RUNTIME_DIR=/run/user/$(id -u)
    fi
    unset DBUS_SESSION_BUS_ADDRESS
    systemd-run --user --scope --quiet --collect --expand-environment=no --slice="$slice" \
        -p MemoryMax=64M -p MemorySwapMax=0 -p OOMPolicy=continue -- \
        sh -c 'x=$(head -c 268435456 /dev/zero | tr "\0" a)' || true
fi
"#;

/// A test can pass while a process of the run was killed for memory, so a kill anywhere under the
/// run's unit stores no pass, even one that never reached the run's own cap.
#[test]
fn a_run_with_a_process_killed_for_memory_stores_no_pass() {
    if crate::common::guard_off() {
        return;
    }
    let f = Fixture::new();
    let junit = "printf '%s\\n' '<testsuite";
    f.write(
        "reporter",
        &REPORTER.replace(junit, &format!("{KILLED_CHILD}{junit}")),
    );
    f.write(".git/kill", "");

    let killed = f.run("one");
    assert_eq!(f.count(), 1, "{killed}");
    let why = f.invoke(&["why", "t", "--json"], "one");
    let note =
        serde_json::from_slice::<Value>(&why.stdout).unwrap()["explanation"]["cache"].clone();
    assert!(
        note["why"]
            .as_str()
            .is_some_and(|why| why.contains("for memory")),
        "{note}"
    );

    let next = f.run("one");
    assert!(next["targets"][0].get("reused").is_none(), "{next}");
    assert_eq!(f.count(), 2, "{next}");
}
