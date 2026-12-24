//! A version manager can leave an executable shim even on a machine without Go.
use super::*;

fn without_go(config: &str) -> Service {
    let guard = Service::new(|_| config.into());
    fs::write(guard.dir.path().join("bin/go"), "#!/bin/sh\nexit 127\n").unwrap();
    guard
}

#[test]
fn unusable_go_shim_leaves_an_unrelated_command_alone_and_warns() {
    let guard = without_go(
        r#"
[target.plain]
runner = "command"
cache-inputs = "never"
command = ["sh", "-c", 'test -z "${GOFLAGS+x}"']
"#,
    );
    let (doc, code) = guard.check(&["plain"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 1, "{doc}");
    assert!(
        doc["diagnostics"]
            .to_string()
            .contains("without changing GOFLAGS"),
        "{doc}"
    );
}

#[test]
fn unusable_go_shim_does_not_block_a_non_go_shared_step() {
    let guard = without_go(
        r#"
[step.prepare]
command = ["sh", "-c", 'test -z "${GOFLAGS+x}"']
[target.one]
runner = "command"
needs = ["prepare"]
cache-inputs = "never"
command = ["true"]
env = { GOENV = "off" }
[target.two]
runner = "command"
needs = ["prepare"]
cache-inputs = "never"
command = ["true"]
env = { GOENV = "off" }
"#,
    );
    let (doc, code) = guard.check(&["one", "two"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["steps"][0]["passed"], true, "{doc}");
    assert!(
        doc["diagnostics"]
            .to_string()
            .contains("without changing GOFLAGS"),
        "{doc}"
    );
}

#[test]
fn unusable_go_shim_still_blocks_a_go_command() {
    let guard = without_go(
        r#"
[target.tests]
runner = "command"
cache-inputs = "never"
command = ["go", "test", "./..."]
"#,
    );
    let (doc, code) = guard.check(&["tests"]);
    assert_eq!(code, 3, "{doc}");
    assert!(doc.to_string().contains("env GOFLAGS"), "{doc}");
}

#[test]
fn unusable_go_shim_does_not_turn_a_message_into_a_go_call() {
    let guard = without_go(
        r#"
[target.plain]
runner = "command"
container-images = ["fixture:1"]
command = ["sh", "-c", "echo go test"]
"#,
    );
    let (doc, code) = guard.check(&["plain"]);
    assert_eq!(code, 0, "{doc}");
    assert!(
        doc["diagnostics"]
            .to_string()
            .contains("without changing GOFLAGS"),
        "{doc}"
    );
    let (again, code) = guard.check(&["plain"]);
    assert_eq!(code, 0, "{again}");
    assert!(again["targets"][0]["reused"].is_null(), "{again}");
}

/// `go` is the stand-in of a version manager that has no Go for the project.
fn without_a_version(config: &str) -> Service {
    let guard = without_go(config);
    let bin = guard.dir.path().join("bin");
    let mise = "#!/bin/sh\ntest \"$1\" = config && echo '[]'\n";
    common::write_script(&bin.join("mise"), mise);
    fs::remove_file(bin.join("go")).unwrap();
    std::os::unix::fs::symlink(bin.join("mise"), bin.join("go")).unwrap();
    guard
}

#[test]
fn a_stand_in_without_a_go_version_costs_no_pass_and_no_warning() {
    let guard = without_a_version(
        r#"
[target.plain]
runner = "command"
container-images = ["fixture:1"]
command = ["sh", "-c", "echo go test"]
"#,
    );
    for state in ["fresh", "reused"] {
        let (doc, code) = guard.check(&["plain"]);
        assert_eq!(code, 0, "{doc}");
        assert_eq!(doc["targets"][0]["cache"]["state"], state, "{doc}");
        assert!(!doc["diagnostics"].to_string().contains("GOFLAGS"), "{doc}");
    }
}

#[test]
fn a_go_command_behind_a_stand_in_without_a_version_says_what_to_do() {
    let guard = without_a_version(
        r#"
[target.tests]
runner = "command"
cache-inputs = "never"
command = ["go", "test", "./..."]
"#,
    );
    let (doc, code) = guard.check(&["tests"]);
    assert_eq!(code, 3, "{doc}");
    assert!(
        doc.to_string().contains("Choose a Go version there"),
        "{doc}"
    );
}

/// Two commands in one folder can choose different versions by their own variables, so each has an
/// answer of its own.
#[test]
fn a_version_that_only_one_target_sets_reaches_only_its_go() {
    let guard = without_a_version(
        r#"
[target.none]
runner = "command"
cache-inputs = "never"
command = ["sh", "-c", 'test -z "${GOFLAGS+x}"']
[target.own]
runner = "command"
cache-inputs = "never"
command = ["sh", "-c", 'test "$GOFLAGS" = -count=1']
env = { MISE_GO_VERSION = "1" }
"#,
    );
    let mise = "#!/bin/sh\ntest -n \"$MISE_GO_VERSION\" && echo\n";
    common::write_script(&guard.dir.path().join("bin/mise"), mise);
    let (doc, code) = guard.check(&["none", "own"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 2, "{doc}");
}
