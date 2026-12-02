//! Cargo's explicit integration targets must account for every Rust source under `tests/`.

mod modules;
mod workspace;

use std::path::Path;
use std::process::Command;

#[test]
fn every_integration_test_source_belongs_to_a_harness() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let unregistered = workspace::unregistered(&root).unwrap_or_else(|error| panic!("{error}"));
    assert!(
        unregistered.is_empty(),
        "Unregistered integration-test sources. Declare each as a mod in a registered harness, \
         or list standalone fixture data in package.metadata.integration-tests.fixture-data:\n{}",
        unregistered.join("\n")
    );
}

#[test]
fn an_orphan_is_reported_until_a_registered_harness_reaches_it() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let tests = root.join("member/tests");
    std::fs::create_dir_all(tests.join("runners")).unwrap();
    std::fs::create_dir_all(root.join("member/src")).unwrap();
    std::fs::write(root.join("member/src/lib.rs"), "").unwrap();
    std::fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = ['member']").unwrap();
    std::fs::write(
        root.join("member/Cargo.toml"),
        "[package]\nname = 'member'\nversion = '0.0.0'\nedition = '2024'\nautotests = false\n\
         [[test]]\nname = 'integration'\npath = 'tests/main.rs'\n\
         [package.metadata.integration-tests]\nfixture-data = ['tests/fixture.rs']",
    )
    .unwrap();
    std::fs::write(tests.join("main.rs"), "mod runners;").unwrap();
    std::fs::write(tests.join("fixture.rs"), "standalone fixture data").unwrap();
    let group = tests.join("runners/mod.rs");
    std::fs::write(
        tests.join("runners/orphan.rs"),
        "#[test] fn failing_test() { panic!(\"registered body ran\"); }",
    )
    .unwrap();

    for declaration in ["", "#[cfg(any())] mod orphan;"] {
        std::fs::write(&group, declaration).unwrap();
        assert_eq!(
            workspace::unregistered(root).unwrap(),
            ["member/tests/runners/orphan.rs"]
        );
    }
    std::fs::write(group, "mod orphan;").unwrap();
    assert!(workspace::unregistered(root).unwrap().is_empty());
    assert_registered_test_runs(root);
}

fn assert_registered_test_runs(root: &Path) {
    let output = Command::new(env!("CARGO"))
        .current_dir(root)
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .env_remove("CARGO_BUILD_BUILD_DIR")
        .args(["test", "--offline", "--test", "integration", "--target-dir"])
        .arg(root.join("target"))
        .arg("--config")
        .arg("build.build-dir=\"target\"")
        .output()
        .expect("run the registered fixture");
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(
        !output.status.success()
            && report.contains("runners::orphan::failing_test")
            && report.contains("registered body ran"),
        "{report}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
