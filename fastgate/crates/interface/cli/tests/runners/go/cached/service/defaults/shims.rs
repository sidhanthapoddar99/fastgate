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
