use crate::common::cargo::{generate_lockfile, write_workspace};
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
let peers = ready.recv_timeout(std::time::Duration::from_secs(15))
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
    let mut config = crate::common::project_text(root.join("fastgate.toml")).unwrap();
    config.push_str("\n[target.a-wide.env]\nCARGO_BUILD_JOBS = '64'\n");
    crate::common::write_project(root.join("fastgate.toml"), config).unwrap();
    fs::write(
        root.join("build.rs"),
        r#"fn main() {
    std::fs::write(".git/compiler-jobs", std::env::var("CARGO_BUILD_JOBS").unwrap()).unwrap();
}"#,
    )
    .unwrap();

    let doc = gate(&sample, &["--test-target", "a-wide"], "3500MiB");
    let read = |name: &str| fs::read_to_string(root.join(".git").join(name)).unwrap();
    assert_eq!(
        (read("case-threads"), read("compiler-jobs")),
        ("2".into(), "1".into()),
        "{doc:#}"
    );
}

#[test]
fn a_native_rust_leaf_with_less_than_one_case_of_memory_refuses_to_run() {
    if guard_off() {
        return;
    }
    let sample = project("true", "");
    let root = sample.dir.path();
    fs::write(
        root.join("build.rs"),
        r#"fn main() { std::fs::write(".git/started-cargo", []).unwrap(); }"#,
    )
    .unwrap();
    let out = gate_output(&sample, &["--test-target", "a-wide"], "1400MiB");
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(code(&out), 3, "{doc:#}");
    assert!(
        doc.to_string().contains("cannot fund one Rust case"),
        "{doc:#}"
    );
    assert!(!root.join(".git/started-cargo").exists());
}

/// One case fits in the memory and one compiler job does not, so nothing may start: a job that
/// no memory funds would run past the limit.
#[test]
fn a_native_rust_leaf_with_less_than_one_compiler_job_of_memory_refuses_to_build() {
    if guard_off() {
        return;
    }
    let sample = project("true", "");
    let root = sample.dir.path();
    fs::write(
        root.join("build.rs"),
        r#"fn main() { std::fs::write(".git/started-cargo", []).unwrap(); }"#,
    )
    .unwrap();
    let out = gate_output(&sample, &["--test-target", "a-wide"], "1800MiB");
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(code(&out), 3, "{doc:#}");
    assert!(!root.join(".git/started-cargo").exists());
}

/// The grant has four threads, and its memory funds two Rust cases at once. `first` holds three of
/// the threads and ends at once, so the run lends them to `later`, but only as many as the memory
/// funds cases for.
#[test]
fn a_gate_lends_no_more_slots_than_its_memory_funds_cases() {
    if guard_off() {
        return;
    }
    const CASE: &str = r#"
fn case() {
    let git = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../.git");
    let seats = ["seat-a", "seat-b"].map(|seat| git.join(seat));
    let mine = seats.iter().find(|seat| std::fs::File::create_new(seat).is_ok());
    let mine = mine.expect("more cases ran at once than the memory funds");
    std::thread::sleep(std::time::Duration::from_millis(100));
    if seats.iter().all(|seat| seat.exists()) {
        std::fs::write(git.join("two-at-once"), "").unwrap();
    }
    std::fs::remove_file(mine).unwrap();
}
"#;
    let cases = (0..16).map(|n| format!("#[test] fn case_{n}() {{ case(); }}\n"));
    let later = format!("{CASE}{}", cases.collect::<String>());
    let sample = Sample::new();
    let root = sample.dir.path();
    write_workspace(root, &[("later", "", later.as_str())]);
    generate_lockfile(root);
    let config = "[target.first]\nrunner = 'command'\nthreads = 3\ncommand = ['true']\n\
                  [target.later]\nrunner = 'rust'\npackages = ['later']\n";
    crate::common::write_project(root.join("fastgate.toml"), config).unwrap();
    gate(&sample, &["--test-all"], "3500MiB");
    assert!(root.join(".git/two-at-once").exists());
}

fn suite(sample: &Sample) -> Value {
    gate(sample, &["--test-all"], "4GiB")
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
            "gate",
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
    crate::common::write_project(root.join("fastgate.toml"), suite_config(peer)).unwrap();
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
