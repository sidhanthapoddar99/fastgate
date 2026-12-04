use crate::common::{self, Sample, code, fixture, guard_off};
use serde_json::Value;
use std::fs;

#[test]
fn the_native_rust_leaf_uses_the_memory_left_by_its_siblings() {
    if guard_off() {
        return;
    }
    let sample = project("true", "");
    let doc = suite(&sample);
    let held = fs::read_to_string(sample.dir.path().join(".git/wide-memory")).unwrap();
    let held = held.parse::<u64>().unwrap();
    assert!(held > 2 << 30 && held <= 3 << 30, "{held} bytes: {doc}");
}

#[test]
fn a_flexible_gate_leaf_leaves_each_waiting_sibling_its_minimum_width() {
    if guard_off() {
        return;
    }
    let sample = project(
        "while [ ! -f .git/wide-memory ]; do sleep 0.02; done; touch .git/$1",
        r#"
let stop = std::time::Instant::now() + std::time::Duration::from_secs(15);
while !(std::path::Path::new(".git/oracle").exists() && std::path::Path::new(".git/wrappers").exists()) {
    assert!(std::time::Instant::now() < stop, "both sibling jobs must start while Rust holds its grant");
    std::thread::park_timeout(std::time::Duration::from_millis(20));
}
"#,
    );
    suite(&sample);
}

fn suite(sample: &Sample) -> Value {
    let root = sample.dir.path();
    let (mut command, _runtime) = fixture::command(root, &sample.home.path().join("fastgate"));
    let out = command
        .args([
            "gate",
            "--test-all",
            "--no-cache",
            "--max-threads",
            "4",
            "--max-memory",
            "4GiB",
            "--json",
        ])
        .env(common::LIGHT_JOBS.0, common::LIGHT_JOBS.1)
        .output()
        .unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(code(&out), 0, "{doc:#}");
    doc
}

fn project(peer: &str, rust_case: &str) -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = 'suite-budget'\nversion = '0.1.0'\nedition = '2024'\n",
    )
    .unwrap();
    fixture::lock(root, "suite-budget");
    fs::write(
        root.join("src/lib.rs"),
        format!("{RUST_CASE_START}\n{rust_case}\n}}\n"),
    )
    .unwrap();
    fs::write(root.join("fastgate.toml"), suite_config(peer)).unwrap();
    sample
}

fn suite_config(peer: &str) -> String {
    let mut config = "[target.a-wide]\nrunner = 'rust'\ntimeout = '45s'\n".to_owned();
    for (name, width) in [("oracle", 2), ("wrappers", 1)] {
        config.push_str(&format!(
            "\n[target.{name}]\nrunner = 'command'\nthreads = {width}\ncommand = {}\n",
            serde_json::json!(["/bin/sh", "-ec", peer, "peer", name])
        ));
    }
    config
}

const RUST_CASE_START: &str = r#"
#[test]
fn witness() {
    let membership = std::fs::read_to_string("/proc/self/cgroup").unwrap();
    let path = membership.trim().strip_prefix("0::/").unwrap();
    let slice = std::path::Path::new("/sys/fs/cgroup").join(path);
    let held = slice.ancestors().filter_map(|dir| {
        std::fs::read_to_string(dir.join("memory.max")).ok()?.trim().parse::<u64>().ok()
    }).min().unwrap();
    std::fs::write(".git/wide-memory", held.to_string()).unwrap();
"#;
