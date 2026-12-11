//! A run whose slice met its hard memory cap stores no pass, even when its target passed, because
//! an allocation the cap refused can still end in a passing exit.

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
fn a_run_that_hit_its_hard_memory_cap_stores_no_pass() {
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
    assert_eq!(code(&capped), 3, "{doc}");
    assert!(
        doc["diagnostics"].as_array().unwrap().iter().any(|item| {
            item["code"] == "FG8024"
                && item["cause"]
                    .as_str()
                    .is_some_and(|why| why.contains("hard memory cap"))
        }),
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
