use super::word;
use crate::common::{self, Sample, code, fixture, guard_off};
use serde_json::Value;
use std::fs;
use std::process::Output;

#[test]
fn a_flexible_gate_leaf_leaves_each_waiting_sibling_its_minimum_width() {
    if guard_off() {
        return;
    }
    let sample = project(
        r#"read -r start < ".git/$1"; test "$start" = ready"#,
        r#"
use std::io::Write;
let (send, ready) = std::sync::mpsc::channel();
std::thread::spawn(move || {
    let peers = ["oracle", "wrappers"].map(|name| {
        std::fs::OpenOptions::new().write(true).open(format!(".git/{name}")).unwrap()
    });
    send.send(peers).unwrap();
});
// Neither reader can give up its grant before both have started beside Rust.
let peers = ready.recv_timeout(std::time::Duration::from_secs(300))
    .expect("both sibling jobs must start while Rust holds its grant");
for mut peer in peers {
    writeln!(peer, "ready").unwrap();
}
"#,
    );
    for name in ["oracle", "wrappers"] {
        super::fifo(&sample.dir.path().join(".git").join(name));
    }
    let doc = suite(&sample);
    let held = fs::read_to_string(sample.dir.path().join(".git/wide-memory")).unwrap();
    let held = held.parse::<u64>().unwrap();
    assert_eq!(
        held,
        4 << 30,
        "a Rust leaf gets the run's limit, {held} bytes: {doc}"
    );
}

#[test]
fn rust_discovery_and_cases_get_a_separate_memory_limit_from_cargo_jobs() {
    if guard_off() {
        return;
    }
    let sample = project(
        "true",
        r#"std::fs::write(".git/case-threads", std::env::var("RUST_TEST_THREADS").unwrap()).unwrap();"#,
    );
    let root = sample.dir.path();
    let jobs = format!("{LIMIT}, env: {{ CARGO_BUILD_JOBS: '64' }}");
    sample.write(CORE, &suite_config("true", &jobs));
    fs::write(
        root.join("build.rs"),
        r#"fn main() {
    std::fs::write(".git/compiler-jobs", std::env::var("CARGO_BUILD_JOBS").unwrap()).unwrap();
}"#,
    )
    .unwrap();

    let doc = gate(&sample, &["core.a-wide"], "3500MiB");
    let read = |name: &str| fs::read_to_string(root.join(".git").join(name)).unwrap();
    assert_eq!(
        (read("case-threads"), read("compiler-jobs")),
        ("4".into(), "1".into()),
        "{doc:#}"
    );
}

/// A small build and a small case take less than the size that each is charged, so the run's hard
/// limit decides, and not that size.
#[test]
fn a_run_with_less_memory_than_a_build_or_a_case_is_charged_still_runs_them() {
    if guard_off() {
        return;
    }
    let sample = project("true", "");
    for memory in ["1800MiB", "1400MiB"] {
        let doc = gate(&sample, &["core.a-wide"], memory);
        assert_eq!(doc["cases"]["passed"], 1, "{memory}: {doc:#}");
    }
}

fn suite(sample: &Sample) -> Value {
    gate(sample, &["--only", "tests"], "4GiB")
}

fn gate(sample: &Sample, selection: &[&str], memory: &str) -> Value {
    let out = gate_output(sample, selection, memory);
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(code(&out), 0, "{doc:#}");
    doc
}

fn gate_output(sample: &Sample, selection: &[&str], memory: &str) -> Output {
    let root = sample.dir.path();
    let (mut command, _runtime) = fixture::command(root, &sample.home.path().join("fastgate"));
    command
        .args([
            "run",
            "--delta",
            "HEAD",
            "--max-threads",
            "4",
            "--max-memory",
            memory,
            "--json",
        ])
        .args(selection)
        // This suite tests a specific grant. A busy enclosing run can otherwise
        // reduce it or leave too little free memory for admission.
        .envs([common::LIGHT_JOBS, common::FIXED_QUEUE])
        .output()
        .unwrap()
}

/// The boundary of the samples, and how long its Rust tests may take.
const CORE: &str = ".fastgate/boundaries/core.yaml";
const LIMIT: &str = "limit: 45s";

fn project(peer: &str, rust_case: &str) -> Sample {
    let sample = Sample::with_config(&[]);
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
    sample.write(CORE, &suite_config(peer, LIMIT));
    sample
}

/// The Rust tests, whose group has the options `wide`, beside two commands that run `peer`.
fn suite_config(peer: &str, wide: &str) -> String {
    let peer = word(peer);
    let of =
        |name| format!("  {name}: {{ type: test, run: [/bin/sh, -ec, {peer}, peer, {name}] }}\n");
    let peers = ["oracle", "wrappers"].map(of).concat();
    format!(
        "language: rust\npaths: ['**']\nlint: false\nformat: false\ntypecheck: false\n\
         test:\n  a-wide: {{ {wide} }}\ncustom:\n{peers}"
    )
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
