use super::run_with_sample_rate;
use crate::common::{Sample, code};
use std::{fs, path::Path};

#[test]
#[ignore = "requires the user systemd manager and Go"]
fn go_cache_rechecks_the_retained_executable_and_declared_sources() {
    let fixture = Sample::new();
    let root = fixture.dir.path();
    fs::write(
        root.join("go.mod"),
        "module test.local/cache-fixture\n\ngo 1.21\n",
    )
    .unwrap();
    let source = root.join("fixture_test.go");
    fs::write(
        &source,
        "package fixture\nimport \"testing\"\nfunc TestCheck(t *testing.T) {}\n",
    )
    .unwrap();
    fs::write(
        root.join("fast-gate.toml"),
        r#"
[target.t]
runner = "go"
cache-inputs = "declared"
packages = ["."]
threads = 1
owns = ["go.mod", "*.go"]
env = { GOENV = "off", GOTOOLCHAIN = "local", CGO_ENABLED = "0" }
"#,
    )
    .unwrap();

    let (prime, out) = run_with_sample_rate(&fixture, "0");
    assert_eq!(code(&out), 0, "{prime}");
    assert_eq!(prime["cache"][0]["decision"], "miss", "{prime}");
    let (hit, out) = run_with_sample_rate(&fixture, "0");
    assert_eq!(code(&out), 0, "{hit}");
    assert_eq!(hit["cache"][0]["decision"], "hit", "{hit}");

    let artifacts = Path::new(prime["run_dir"].as_str().unwrap()).join("t/go-executables");
    let executable = fs::read_dir(artifacts)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::remove_file(executable).unwrap();
    let (rechecked, out) = run_with_sample_rate(&fixture, "0");
    assert_eq!(code(&out), 0, "{rechecked}");
    assert_eq!(rechecked["cache"][0]["decision"], "miss", "{rechecked}");

    fs::write(source, "package fixture\nimport \"testing\"\nfunc TestCheck(t *testing.T) { t.Fatal(\"planted\") }\n").unwrap();
    let (changed, out) = run_with_sample_rate(&fixture, "0");
    assert_eq!(code(&out), 1, "{changed}");
    assert_eq!(changed["targets"][0]["status"], "failed", "{changed}");
}
