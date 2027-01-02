//! The checkout's own programs stay on disk even after a failed edit.

use super::{LIB, project, run};
use crate::common::kinds::kind;
use crate::common::{self, Sample, code, write};
use std::fs;
use std::path::Path;

/// Gives the machine this much memory for builds.
fn ram_budget(sample: &Sample, budget: &str) {
    let home = sample.home.path().join("fastgate");
    let settings = format!("reserve: {{ disk-floor: 0KiB }}\nram: {{ budget: {budget} }}\n");
    write(&home, "fastgate.yaml", &settings);
}

#[test]
fn native_cargo_uses_disk_when_the_ram_budget_is_zero() {
    let sample = project();
    ram_budget(&sample, "0GiB");
    let (doc, exit) = run(&sample, &[], &[]);
    assert_eq!(exit, 0, "{doc}");
    let target = &doc["targets"][0];
    assert_eq!(target["build_placement"], "disk", "{doc}");
    assert!(target["build_placement_reason"].is_string());
    if !common::guard_off() {
        let reason = "`ram.budget` in `~/.fastgate/fastgate.yaml` is zero";
        assert_eq!(target["build_placement_reason"], reason);
    }
    assert!(sample.dir.path().join("target/debug").is_dir());
}

#[test]
fn native_cargo_uses_an_explicit_ram_budget_and_reports_the_checkout() {
    let sample = project();
    ram_budget(&sample, "2GiB");
    let (doctor, out) = sample.json(&["doctor"]);
    assert_eq!(code(&out), 0, "{doctor}");
    let budget = doctor["ram_cache"]["effective_bytes"]
        .as_u64()
        .expect("RAM budget");
    let runtime = sample.runtime();
    let space = rustix::fs::statvfs(&runtime).expect("fixture tmpfs space");
    let free = space.f_bavail.saturating_mul(space.f_frsize);
    if common::guard_off() || common::has_swap() || free < 2 << 30 {
        return;
    }
    edit(&sample);
    let (doctor, out) = sample.json(&["doctor"]);
    assert_eq!(code(&out), 0, "{doctor}");
    let ram = &doctor["ram_cache"];
    assert_eq!(ram["effective_bytes"], budget);
    assert_eq!(ram["occupied_bytes"], ram["rust"]["occupied_bytes"]);
    assert_eq!(ram["reserved_growth_bytes"], 0);
    assert_eq!(ram["recipes"]["occupied_bytes"], 0);
    let holding = &ram["checkouts"][0];
    assert_eq!(
        holding["checkout"],
        sample.dir.path().to_str().expect("checkout path")
    );
    assert!(
        holding["retained_bytes"]
            .as_u64()
            .is_some_and(|bytes| bytes > 0),
        "{doctor}"
    );
    assert_eq!(holding["reserved_growth_bytes"], 0, "{doctor}");
    let idle = holding["idle_ms"].as_u64().expect("idle checkout");
    assert_eq!(holding["empty_in_ms"], 14_400_000 - idle);
    common::conforms(&sample, &["doctor"], &doctor);
    live_size_and_expiry(&sample);
}

fn live_size_and_expiry(sample: &Sample) {
    let (status, out) = sample.json(&["status", "--machine"]);
    assert_eq!(code(&out), 0, "{status}");
    // The live view uses the last compiler measurements. Doctor also
    // measures filesystem overhead after the writer leaves.
    let bytes = status["status"]["machine"]["ram_cache"]["occupied_bytes"]
        .as_u64()
        .unwrap();
    assert!(bytes > 0, "{status}");
    let machine = &status["status"]["machine"];
    assert!(machine.get("ram_build_bytes").is_none());
    let (queue, out) = sample.json(&["queue"]);
    assert_eq!(code(&out), 0, "{queue}");
    assert_eq!(queue["ram_cache"], machine["ram_cache"]);
    assert_eq!(queue["ram_cache"]["effective_bytes"], 2_u64 << 30);
    assert_eq!(queue["ram_cache"]["rust"]["occupied_bytes"], bytes);
    common::conforms(sample, &["queue"], &queue);
    common::conforms(sample, &["status"], &status);
    // A fixture has no user manager. A later command must read a changed
    // policy before applying the old deadline.
    let observe = |after: &str| {
        let config = format!("ram: {{ budget: 2GiB, empty-after: {after} }}\n");
        write(sample.home.path(), "fastgate/fastgate.yaml", &config);
        let (doc, out) = sample.json(&["doctor"]);
        assert_eq!(code(&out), 0, "{doc}");
        doc["ram_cache"]["checkouts"].clone()
    };
    let held = observe("never");
    assert!(held[0]["idle_ms"].is_number(), "{held}");
    assert!(held[0]["empty_in_ms"].is_null());
    assert_eq!(observe("1ms"), serde_json::json!([]));
}

fn edit(sample: &Sample) {
    let runtime = sample.runtime();
    let queue = runtime.to_str().expect("runtime path");
    // Cargo keeps no incremental files by itself where `CI` is set.
    let vars = [
        ("FASTGATE_PRIVATE_QUEUE", queue),
        ("CARGO_INCREMENTAL", "1"),
    ];
    let (doc, exit) = run(sample, &[], &vars);
    assert_eq!(exit, 0, "{doc}");
    let disk = sample.dir.path().join("target/debug");
    assert!(
        disk.join("build").is_dir(),
        "test programs must survive a restart"
    );
    assert_eq!(doc["targets"][0]["build_placement"], "disk", "{doc}");
    let seed = disk.join("incremental");
    let before = sessions(&seed);
    assert!(!before.is_empty(), "the disk build must seed an edit");
    let changed = LIB.replace("fn duplicate() {}", "fn duplicate() { assert!(false); }");
    write(sample.dir.path(), "src/lib.rs", &changed);
    let (doc, exit) = run(sample, &[], &vars);
    assert_eq!(exit, 1, "a failing edit must run its own program: {doc}");
    assert_eq!(doc["targets"][0]["build_placement"], "ram", "{doc}");
    assert_eq!(
        sessions(&seed),
        before,
        "the compiler overwrote the disk seed"
    );
    assert!(failed_program(&disk), "the failing test program was lost");
}

/// Cargo keeps the failing harness alongside the other outputs for this package.
fn failed_program(profile: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let units = profile.join("build/cargo-fixture");
    fs::read_dir(units).unwrap().any(|unit| {
        let path = unit.unwrap().path().join("out");
        fs::read_dir(path).unwrap().any(|entry| {
            let file = entry.unwrap();
            file.file_name()
                .to_string_lossy()
                .starts_with("cargo_fixture-")
                && file.metadata().unwrap().permissions().mode() & 0o111 != 0
        })
    })
}

fn sessions(dir: &std::path::Path) -> std::collections::BTreeSet<std::path::PathBuf> {
    fs::read_dir(dir)
        .unwrap()
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("cargo_fixture-")
        })
        .flat_map(|entry| fs::read_dir(entry.path()).unwrap().flatten())
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect()
}

#[test]
fn a_gate_learns_from_a_disk_gate_with_another_compiler_width() {
    learn_from_gate(false);
}

#[test]
fn a_gate_also_learns_when_every_test_ran_but_one_failed() {
    learn_from_gate(true);
}

fn learn_from_gate(failed: bool) {
    if common::guard_off() || common::has_swap() {
        return;
    }
    let sample = project();
    ram_budget(&sample, "2GiB");
    sample.machine("cpu=4 memory=8GiB");
    if failed {
        fs::remove_file(sample.dir.path().join("src/main.rs")).unwrap();
        fs::remove_file(sample.dir.path().join("tests/integration.rs")).unwrap();
        write(
            sample.dir.path(),
            "src/lib.rs",
            "#[test] fn fails() { assert!(false); }",
        );
    }
    let first = gate(&sample, "1", i32::from(failed));
    assert_eq!(first["build_placement"], "disk", "{first}");
    assert_eq!(first["compiler_jobs"]["start"], 1, "{first}");
    write(
        sample.dir.path(),
        "src/lib.rs",
        &format!("{LIB}\n// edited\n"),
    );
    let second = gate(&sample, "2", 0);
    assert_eq!(second["compiler_jobs"]["start"], 2, "{second}");
    assert_eq!(second["build_placement"], "ram", "{second}");
}

fn gate(sample: &Sample, threads: &str, exit: i32) -> serde_json::Value {
    let rustup = common::host_rustup_home();
    let (doc, out) = sample.json_env(
        &[
            "run",
            "--no-cache",
            "--max-threads",
            threads,
            "--max-memory",
            "6GiB",
        ],
        &[("CARGO_INCREMENTAL", "1"), ("RUSTUP_HOME", &rustup)],
    );
    assert_eq!(code(&out), exit, "{doc}");
    kind(&doc, "tests")["targets"][0].clone()
}

#[test]
fn clear_ram_frees_idle_builds_while_another_checkout_compiles() {
    use std::os::unix::net::UnixListener;

    if common::guard_off() || common::has_swap() {
        return;
    }
    let idle = project();
    ram_budget(&idle, "2GiB");
    edit(&idle);
    let busy = project();
    let runtime = idle.runtime();
    let env = [
        ("FASTGATE_PRIVATE_QUEUE", runtime.to_str().unwrap()),
        ("CARGO_INCREMENTAL", "1"),
    ];
    ram_budget(&busy, "2GiB");
    let (first, exit) = run(&busy, &[], &env);
    assert_eq!(exit, 0, "{first}");
    let socket = busy.dir.path().join("compile.sock");
    let listen = UnixListener::bind(&socket).unwrap();
    hold_build(&busy);
    let (cleared, out) = std::thread::scope(|scope| {
        let build = scope.spawn(|| run(&busy, &[], &env));
        let peer = await_compiler(&listen);
        fs::remove_file(&socket).unwrap();
        let cleared = idle.json(&["cache", "clear-ram"]);
        drop(peer);
        let (done, exit) = build.join().unwrap();
        assert_eq!(exit, 0, "{done}");
        assert_eq!(done["targets"][0]["build_placement"], "ram", "{done}");
        cleared
    });
    assert_eq!(code(&out), 0, "{cleared}");
    common::conforms(&idle, &["cache", "clear-ram"], &cleared);
    assert!(cleared["freed_bytes"].as_u64().unwrap() > 0);
    only_busy_remains(&idle, &busy);
}

fn only_busy_remains(idle: &Sample, busy: &Sample) {
    let (doc, out) = idle.json(&["doctor"]);
    assert_eq!(code(&out), 0, "{doc}");
    let left = doc["ram_cache"]["checkouts"].as_array().unwrap();
    assert_eq!(left.len(), 1, "{doc}");
    assert_eq!(left[0]["checkout"], busy.dir.path().to_str().unwrap());
}

fn await_compiler(listen: &std::os::unix::net::UnixListener) -> std::os::unix::net::UnixStream {
    use rustix::event::{PollFd, PollFlags, poll};
    let timeout = fastgate_base::test_wait::HUNG.try_into().unwrap();
    let pending = poll(&mut [PollFd::new(listen, PollFlags::IN)], Some(&timeout)).unwrap();
    assert_eq!(pending, 1, "build script did not start");
    listen.accept().unwrap().0
}

fn hold_build(sample: &Sample) {
    let script = r#"fn main() {
        use std::io::Read;
        println!("cargo:rerun-if-changed=build.rs");
        if !std::path::Path::new("compile.sock").exists() { return; }
        let mut peer = std::os::unix::net::UnixStream::connect("compile.sock").unwrap();
        peer.set_read_timeout(Some(std::time::Duration::from_secs(30))).unwrap();
        assert_eq!(peer.read(&mut [0]).unwrap(), 0);
    }"#;
    write(sample.dir.path(), "build.rs", script);
}
