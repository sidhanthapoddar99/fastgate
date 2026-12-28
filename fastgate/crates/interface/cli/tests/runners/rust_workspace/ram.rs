//! The checkout's own programs stay on disk even after a failed edit.

use super::{LIB, project, run};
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
    let budget = doctor["ram_builds"]["effective_bytes"]
        .as_u64()
        .expect("RAM budget");
    let runtime = sample.runtime();
    let space = rustix::fs::statvfs(&runtime).expect("fixture tmpfs space");
    let free = space.f_bavail.saturating_mul(space.f_frsize);
    let swap = fs::read_to_string("/proc/swaps").expect("host swap status");
    if common::guard_off()
        || swap.lines().skip(1).any(|line| !line.trim().is_empty())
        || free < 2 << 30
    {
        return;
    }
    edit(&sample);
    let (doctor, out) = sample.json(&["doctor"]);
    assert_eq!(code(&out), 0, "{doctor}");
    let ram = &doctor["ram_builds"];
    assert_eq!(ram["effective_bytes"], budget);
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
}

fn edit(sample: &Sample) {
    let runtime = sample.runtime();
    let vars = [(
        "FASTGATE_PRIVATE_QUEUE",
        runtime.to_str().expect("runtime path"),
    )];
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
