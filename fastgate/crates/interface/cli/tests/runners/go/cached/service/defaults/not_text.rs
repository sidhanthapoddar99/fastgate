//! A variable that is not UTF-8 stops the Go guard only when Go reads it.
use super::*;
use std::os::unix::ffi::OsStrExt;

fn go_tests() -> Service {
    Service::new(|_| {
        r#"
[target.tests]
runner = "command"
cache-inputs = "never"
command = ["go", "test", "./..."]
"#
        .into()
    })
}

#[test]
fn a_variable_go_does_not_read_leaves_a_go_command_its_flags() {
    let guard = go_tests();
    let odd = OsStr::from_bytes(b"\xff\xfe-not-text");
    let (doc, code) = guard.check_with(&["tests"], &[("ODD_TOKEN", odd)]);
    assert_eq!(code, 0, "{doc}");
    let calls = fs::read_to_string(guard.dir.path().join("calls")).unwrap();
    assert!(
        calls
            .lines()
            .any(|line| line.starts_with("test ./... -count=1")),
        "{calls}"
    );
}

#[test]
fn a_variable_go_reads_that_is_not_text_stops_a_go_command() {
    let guard = go_tests();
    let odd = OsStr::from_bytes(b"\xff\xfe-not-text");
    let (doc, code) = guard.check_with(&["tests"], &[("GOWORK", odd)]);
    assert_eq!(code, 3, "{doc}");
    assert!(
        doc.to_string().contains("`GOWORK` is not valid UTF-8"),
        "{doc}"
    );
}
