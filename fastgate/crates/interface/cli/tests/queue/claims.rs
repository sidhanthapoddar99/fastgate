//! Runs inside `queue exec`, and processes a command leaves behind.

use super::*;
use crate::common::{code, stderr, stdout};
use serde_json::Value;

#[test]
fn processes_a_command_leaves_behind_are_stopped_and_named() {
    let s = sample();
    let out = s.run(&[
        "queue",
        "exec",
        "--json",
        "--edit",
        "--memory",
        "64MiB",
        "--",
        "sh",
        "-c",
        "sleep 600 >/dev/null 2>&1 & exit 0",
    ]);
    assert_eq!(code(&out), 0, "{}{}", stderr(&out), stdout(&out));
    let doc: Value = serde_json::from_slice(&out.stdout).expect("one document");
    assert_eq!(doc["exec"]["left"], 1, "{doc:#}");
    let codes: Vec<&str> = doc["diagnostics"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| d["code"].as_str())
        .collect();
    assert!(codes.contains(&"FG8020"), "{doc:#}");
}

#[test]
fn an_inherited_run_refuses_conflicting_prepare_recipes_before_any_step() {
    let s = sample();
    std::fs::write(
        s.dir.path().join("fastgate.toml"),
        r#"
[step.a]
command = ["sh", "-ec", ': > prepare-a.started; printf a > "$FASTGATE_RUN_DIR/value"']

[step.b]
command = ["sh", "-ec", ': > prepare-b.started; printf b > "$FASTGATE_RUN_DIR/value"']

[target.both]
runner = "command"
needs = ["a", "b"]
command = ["sh", "-ec", 'test "$(cat "$FASTGATE_RUN_DIR/value")" = b']

[target.first]
runner = "command"
needs = ["a"]
command = ["sh", "-ec", 'test "$(cat "$FASTGATE_RUN_DIR/value")" = a']
"#,
    )
    .expect("prepare fixture");
    let out = s.run(&[
        "queue",
        "exec",
        "--memory",
        "128MiB",
        "--",
        env!("CARGO_BIN_EXE_fastgate"),
        "run",
        "--json",
        "both",
        "first",
    ]);
    assert_eq!(code(&out), 3, "{}{}", stdout(&out), stderr(&out));
    // The outer queue command appends its text receipt after the child's JSON.
    let doc = serde_json::Deserializer::from_slice(&out.stdout)
        .into_iter::<Value>()
        .next()
        .expect("nested run report")
        .expect("nested run JSON");
    let cause = doc["diagnostics"][0]["cause"]
        .as_str()
        .expect("refusal cause");
    assert_eq!(doc["diagnostics"][0]["code"], "FG8011", "{doc}");
    assert!(
        cause.contains("`both` needs [a, b] and `first` needs [a]"),
        "{doc}"
    );

    let runs = s.home.path().join("fastgate/logs");
    let step_logged = std::fs::read_dir(runs)
        .unwrap()
        .flatten()
        .flat_map(|project| {
            std::fs::read_dir(project.path())
                .into_iter()
                .flatten()
                .flatten()
        })
        .map(|entry| entry.path())
        .any(|run| run.join("step.a.log").exists() || run.join("step.b.log").exists());
    assert!(!step_logged, "{doc}");
    for marker in ["prepare-a.started", "prepare-b.started"] {
        assert!(!s.dir.path().join(marker).exists(), "{marker}: {doc}");
    }
}

#[test]
fn an_inherited_run_checks_a_cargo_destination_missing_from_its_parent() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let s = sample();
    let root = s.dir.path();
    fs::write(
        s.home.path().join("fastgate/fastgate.toml"),
        GLOBAL.replace("0KiB", "1MiB"),
    )
    .expect("disk floor");
    fs::create_dir(root.join(".cargo")).expect("Cargo configuration");
    // The proc mount supplies a deterministic zero-capacity destination. The fake Cargo would
    // create output only in this test directory if an unguarded producer starts.
    fs::write(
        root.join(".cargo/config.toml"),
        "[build]\ntarget-dir = '/proc'\n",
    )
    .expect("volume");
    fs::write(root.join("Cargo.toml"), "[package]\nname = 'fixture'\n").expect("manifest");
    let tool = root.join("cargo");
    fs::write(
        &tool,
        "#!/bin/sh\n/usr/bin/touch cargo-producer-started\nexit 1\n",
    )
    .expect("tool");
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o700)).expect("executable");
    fs::write(
        root.join("fastgate.toml"),
        format!(
            r#"
[target.rust-fixture]
runner = "rust"
manifest = "Cargo.toml"
env = {{ PATH = {:?} }}
"#,
            root
        ),
    )
    .expect("runner");
    let out = s.run(&[
        "queue",
        "exec",
        "--memory",
        "32MiB",
        "--",
        env!("CARGO_BIN_EXE_fastgate"),
        "run",
        "rust-fixture",
    ]);
    assert_ne!(code(&out), 0, "nested run was blocked");
    let diagnostic = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), stderr(&out));
    assert!(
        diagnostic.contains("/proc") && diagnostic.contains("disk floor"),
        "{diagnostic}"
    );
    assert!(!root.join("cargo-producer-started").exists());
}

#[test]
fn a_native_build_checks_cargos_forced_tmpdir_before_starting_cargo() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let s = sample();
    let root = s.dir.path();
    fs::write(
        s.home.path().join("fastgate/fastgate.toml"),
        GLOBAL.replace("0KiB", "1MiB"),
    )
    .expect("disk floor");
    fs::create_dir(root.join(".cargo")).expect("Cargo config");
    fs::create_dir(root.join("src")).expect("native source");
    fs::write(root.join("src/lib.rs"), "#[test] fn example() {}\n").expect("native test");
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = 'tmpdir-fixture'\nedition = '2024'\n",
    )
    .expect("manifest");
    fs::write(
        root.join(".cargo/config.toml"),
        "[env.TMPDIR]\nvalue = '/proc'\nforce = true\n",
    )
    .expect("destination with no usable bytes");
    let path = std::env::join_paths(std::iter::once(root.to_path_buf()).chain(
        std::env::split_paths(&std::env::var_os("PATH").expect("PATH")),
    ))
    .expect("tool path");
    let tool = root.join("cargo");
    fs::write(
        &tool,
        format!(
            "#!/bin/sh\n/usr/bin/touch cargo-producer-started\nexec \"{}\" \"$@\"\n",
            env!("CARGO")
        ),
    )
    .expect("Cargo start marker");
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o700)).expect("executable");
    fs::write(
        root.join("fastgate.toml"),
        format!(
            r#"
[target.rust-fixture]
runner = "rust"
manifest = "Cargo.toml"
env = {{ PATH = {:?}, TMPDIR = "/tmp" }}
"#,
            path.to_str().expect("UTF-8 path")
        ),
    )
    .expect("native runner");
    let (doc, out) = s.json(&["run", "rust-fixture"]);
    assert_eq!(code(&out), 3, "{doc:#}");
    let diagnosis = doc["diagnostics"].to_string();
    assert!(
        diagnosis.contains("/proc") && diagnosis.contains("disk floor"),
        "{doc:#}"
    );
    assert!(!root.join("cargo-producer-started").exists());
}
