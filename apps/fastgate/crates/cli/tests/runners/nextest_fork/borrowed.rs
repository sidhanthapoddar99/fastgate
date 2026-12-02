use super::{Sample, project_at};
use crate::common::{code, fixture, stdout};
use serde_json::Value;
use std::{fs, io::Write, path::Path};

const BUILD: &str = r#"
fn main() {
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    std::fs::write(out.join("payload"), vec![1_u8; 32 << 20]).unwrap();
    std::fs::write("built-at", out.as_os_str().as_encoded_bytes()).unwrap();
}
"#;

const MEASURE: &str = r#"
group=$(cut -d: -f3 /proc/self/cgroup)
stat="/sys/fs/cgroup${group%/*}/memory.stat"
shmem() { awk '$1 == "shmem" { print $2; n++ } END { if (n != 1) exit 1 }' "$stat"; }
before=$(shmem)
"$1" run rust --no-cache --json > nested.json
after=$(shmem)
printf '%s %s\n' "$before" "$after" > shmem
"#;

#[test]
fn a_run_borrowing_a_lease_builds_on_disk_without_charging_build_shmem() {
    let sample = disk_project();
    let root = sample.dir.path();
    let home = sample.home.path().join("fastgate");
    let (mut cmd, _runtime) = fixture::command(root, &home);
    let binary = env!("CARGO_BIN_EXE_fastgate");
    let output = queue_exec(&mut cmd)
        .args(["sh", "-ec", MEASURE, "nested", binary])
        .output()
        .expect("enclosing queue exec");
    let log = queue_output(&output);
    let inner = fs::read_to_string(root.join("nested.json")).unwrap_or_default();
    assert_eq!(code(&output), 0, "{}\n{log}\n{inner}", stdout(&output));
    assert_build_used_disk(root);
}

#[test]
fn an_explicit_share_worker_builds_on_disk() {
    let sample = disk_project();
    let root = sample.dir.path();
    let home = sample.home.path().join("fastgate");
    let (mut cmd, _runtime) = fixture::command(root, &home);
    let output = queue_exec(&mut cmd)
        .args([
            env!("CARGO_BIN_EXE_fastgate"),
            "__run",
            r#"["rust"]"#,
            "run",
            "rust",
            "--no-cache",
            "--json",
        ])
        .output()
        .expect("explicit-share worker");
    let log = queue_output(&output);
    assert_eq!(code(&output), 0, "{}\n{log}", stdout(&output));
    let packet: Value = serde_json::from_str(&log).expect("worker packet");
    let target = &packet["document"]["targets"][0];
    assert_eq!(target["tool"], "fastgate nextest 0.9.152", "{packet}");
    assert_eq!(
        target["build_placement_reason"], "checkout builds preserve memory in the enclosing grant",
        "{target}"
    );
    assert!(
        fs::read_to_string(root.join("built-at"))
            .unwrap()
            .contains("/target/fastgate-build-")
    );
}

fn disk_project() -> Sample {
    let sample = project_at(Sample::on_disk(), "#[test] fn passes() {}\n");
    let root = sample.dir.path();
    fs::write(root.join("build.rs"), BUILD).expect("build script");
    writeln!(
        fs::OpenOptions::new()
            .append(true)
            .open(root.join("Cargo.toml"))
            .unwrap(),
        "\n[workspace]"
    )
    .expect("the sample is its own workspace");
    let home = sample.home.path().join("fastgate");
    fs::write(
        home.join("fastgate.toml"),
        "[reserve]\ndisk-floor = '0KiB'\n[builds]\nram-budget = '1GiB'\n",
    )
    .expect("enable the RAM build cache");
    sample
}

fn queue_exec(cmd: &mut std::process::Command) -> &mut std::process::Command {
    cmd.env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .env_remove("CARGO_BUILD_BUILD_DIR")
        .args(["queue", "exec", "--json", "--memory", "512MiB", "--"])
}

fn queue_output(output: &std::process::Output) -> String {
    let outer: Value = serde_json::from_slice(&output.stdout).expect("enclosing receipt");
    fs::read_to_string(outer["exec"]["output"].as_str().unwrap()).unwrap()
}

fn assert_build_used_disk(root: &Path) {
    let report: Value =
        serde_json::from_slice(&fs::read(root.join("nested.json")).unwrap()).unwrap();
    let target = &report["targets"][0];
    assert_eq!(target["tool"], "fastgate nextest 0.9.152", "{report}");
    let built_at = fs::read_to_string(root.join("built-at")).expect("Cargo OUT_DIR");
    let (before, after) = fs::read_to_string(root.join("shmem"))
        .expect("enclosing cgroup shmem samples")
        .split_once(' ')
        .map(|(before, after)| {
            (
                before.parse::<u64>().unwrap(),
                after.trim().parse::<u64>().unwrap(),
            )
        })
        .expect("before and after samples");
    // Reports and test scratch can use a few tmpfs pages. The build's 32 MiB file stays in OUT_DIR.
    assert!(
        after.saturating_sub(before) < 4 << 20,
        "shmem {before} -> {after}, build {built_at}"
    );
    assert_eq!(target["build_placement"], "disk", "{report}");
    let retained = Path::new(&built_at)
        .strip_prefix(root.join("target"))
        .unwrap();
    assert!(
        retained
            .iter()
            .next()
            .unwrap()
            .to_string_lossy()
            .starts_with("fastgate-build-"),
        "{built_at}\n{target}"
    );
    assert_eq!(
        fs::metadata(Path::new(&built_at).join("payload"))
            .unwrap()
            .len(),
        32 << 20
    );
}
