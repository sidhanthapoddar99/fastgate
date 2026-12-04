use super::*;
use std::os::unix::fs::PermissionsExt;

fn fixture() -> tempfile::TempDir {
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    tempfile::tempdir_in(target).unwrap()
}

fn evidence(version: u8) -> Evidence {
    Evidence {
        environment: [0; 32],
        tools: BTreeMap::from([(Probe::Cargo, [version; 32])]),
    }
}

fn runner_digest(config: &str) -> [u8; 32] {
    use fastgate_config::{Find, LoadOptions};

    let fixture = fixture();
    let file = fixture.path().join("fastgate.toml");
    std::fs::write(&file, config).unwrap();
    let loaded = fastgate_config::load(&LoadOptions::files_only(Find::File(file))).unwrap();
    runner_environment(&loaded)
}

#[test]
fn tool_path_changes_count_but_a_new_bare_target_does_not() {
    let base = r#"
[target.main]
runner = "command"
command = ["true"]
env = { PATH = "/tools/first/bin" }
"#;
    let added = r#"
[target.extra]
runner = "command"
command = ["true"]
"#;
    assert_eq!(
        runner_digest(base),
        runner_digest(&format!("{base}{added}"))
    );
    assert_ne!(
        runner_digest(base),
        runner_digest(&base.replace("/tools/first/bin", "/tools/second/bin")),
    );
}

#[test]
fn nested_part_and_prepare_wrappers_are_tool_inputs() {
    let base = r#"
[target.parent]
runner = "parts"
parts = ["leaf"]

[target.leaf]
selection = "opt-in"
runner = "command"
command = ["true"]
needs = ["prepare"]
wrap = ["env", "RUSTUP_TOOLCHAIN=test-leaf"]

[step.prepare]
command = ["true"]
wrap = ["env", "RUSTUP_TOOLCHAIN=test-prepare"]
"#;
    for value in ["test-leaf", "test-prepare"] {
        assert_ne!(
            runner_digest(base),
            runner_digest(&base.replace(value, "changed")),
        );
    }
}

#[test]
fn checkout_local_paths_compare_by_location_relative_to_the_checkout() {
    let initial = Path::new("/worktrees/slot-14");
    let replay = Path::new("/scratch/replay");
    let mut first = Sha256::new();
    let mut second = Sha256::new();
    tool_path(&mut first, initial, &initial.join("bin"));
    tool_path(&mut second, replay, &replay.join("bin"));
    assert_eq!(first.finalize(), second.finalize());
}

#[test]
fn case_results_without_a_tool_proof_cannot_be_trusted() {
    let reports = fixture();
    let context = fixture();
    let reason = bind(reports.path(), context.path(), false).unwrap_err();
    assert_eq!(reason.code.id, POSTSUBMIT_TOOLS.id);
    assert!(reason.cause.contains("did not prove tool startup"));
}

#[test]
fn exact_replay_requires_the_original_tool_identity() {
    let first = fixture();
    let changed = fixture();
    let matching = fixture();
    let context = fixture();
    save(first.path(), &evidence(1)).unwrap();
    save(changed.path(), &evidence(2)).unwrap();
    save(matching.path(), &evidence(1)).unwrap();
    bind(first.path(), context.path(), false).unwrap();
    let reason = bind(changed.path(), context.path(), true).unwrap_err();
    assert_eq!(reason.code.id, POSTSUBMIT_TOOLS.id);
    bind(matching.path(), context.path(), true).unwrap();
}

#[test]
fn a_tool_that_cannot_start_in_a_fixture_has_no_identity() {
    let fixture = fixture();
    let cargo = fixture.path().join("cargo");
    std::fs::write(fixture.path().join("tool-unavailable"), "").unwrap();
    std::fs::write(
        &cargo,
        "#!/bin/sh\n[ ! -f \"$HOME/tool-unavailable\" ] || exit 1\necho 'cargo-nextest 0.1.0'\n",
    )
    .unwrap();
    std::fs::set_permissions(&cargo, std::fs::Permissions::from_mode(0o755)).unwrap();
    let result = identity(
        Probe::Nextest,
        fixture.path(),
        Some(fixture.path().as_os_str()),
    );
    let reason = result.unwrap_err();
    assert_eq!(reason.code.id, POSTSUBMIT_TOOLS.id);
    assert!(reason.cause.contains("cargo nextest --version"));
}
