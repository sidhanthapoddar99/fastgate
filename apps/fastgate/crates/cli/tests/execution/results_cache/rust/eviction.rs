use super::{Sample, common, fs, prepare, run_named};
use fastgate_home::ProjectId;
use std::path::PathBuf;

const NAMES: [&str; 3] = ["t", "second", "third"];

#[test]
#[ignore = "requires the user systemd manager, on-disk checkout, and Rust toolchain"]
fn all_three_declared_passes_survive_a_forced_ram_bucket_eviction() {
    // Keep the fixture on checkout disk, outside the app's inherited Cargo settings.
    let logs = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../../logs");
    let fixture = Sample::on_disk_at(&logs);
    prepare_targets(&fixture);
    let run = |name, flag| {
        let (doc, out) = run_named(&fixture, name, flag, &[("FASTGATE_SEED_BUILDS", "0")]);
        assert_eq!(common::code(&out), 0, "{doc}");
        doc
    };
    let native = run("t", "--no-cache");
    assert_eq!(
        native["targets"][0]["build_placement"], "ram-build-dir",
        "{native}"
    );
    for name in NAMES {
        let prime = run(name, "--cache");
        assert_eq!(prime["cache"][0]["decision"], "miss", "{}", prime["cache"]);
        let warm = run(name, "--cache");
        assert_eq!(warm["cache"][0]["decision"], "hit", "{}", warm["cache"]);
    }
    let bucket = bucket(&fixture);
    assert!(bucket.is_dir(), "expected RAM bucket {}", bucket.display());

    // The completed runs use a private ledger, and the fixture has no other writers.
    fs::rename(&bucket, fixture.runtime().join("evicted")).unwrap();
    assert!(!bucket.exists());
    for name in NAMES {
        let repeat = run(name, "--cache");
        assert_eq!(repeat["cache"][0]["decision"], "hit", "{}", repeat["cache"]);
        assert_eq!(repeat["cases"]["passed"], 1, "{repeat}");
    }
}

fn prepare_targets(fixture: &Sample) {
    prepare(fixture, "nextest");
    let path = fixture.dir.path().join("fastgate.toml");
    let mut config = fs::read_to_string(&path)
        .unwrap()
        .replace("env = { CARGO_BUILD_BUILD_DIR = \"target\" }\n", "");
    for name in &NAMES[1..] {
        config.push_str(&format!(
            r#"
[target.{name}]
runner = "rust"
cache-inputs = "declared"
lib = true
target-dir = "target"
reads = ["src/**", "Cargo.toml"]
"#
        ));
    }
    fs::write(path, config).unwrap();
}

fn bucket(fixture: &Sample) -> PathBuf {
    let checkout = fixture.dir.path().canonicalize().unwrap();
    let name = ProjectId::from_git_common_dir(&checkout).folder_name();
    fixture
        .runtime()
        .join("fastgate/queue/v1/ram-builds-v2")
        .join(name)
}
