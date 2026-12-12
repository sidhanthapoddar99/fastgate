use super::*;
use serde_json::json;

const MISMATCH: &str = "error[E0308]: mismatched types\n --> a/src/lib.rs:1:21\n  |\n\
    1 | pub fn a() -> u32 { \"no\" }\n  |               ---   ^^^^ expected `u32`, found `&str`\n\
    \x20 |               |\n\nerror: aborting due to 1 previous error\n";

fn plain(text: &str) -> String {
    text.to_owned()
}

fn message(rendered: &str) -> Value {
    json!({
        "reason": "compiler-message",
        "package_id": "path+file:///w/a#0.1.0",
        "message": {"level": "error", "message": "m", "rendered": rendered},
    })
}

fn text(rendered: &str) -> String {
    first(rendered, None).expect("an error").text
}

#[test]
fn one_error_reads_the_same_as_a_message_and_as_printed() {
    let from_json = read(&message(MISMATCH), &plain).expect("an error");
    assert_eq!(
        from_json,
        ToolError {
            text: "error[E0308]: mismatched types (expected `u32`, found `&str`)".into(),
            place: Some(Location::file("a/src/lib.rs").at(1, 21)),
        }
    );
    let stderr = format!("   Compiling a v0.0.0 (/w/a)\n{MISMATCH}error: could not compile `a`\n");
    assert_eq!(printed(stderr.as_bytes(), &plain), Some(from_json));
}

#[test]
fn a_warning_is_no_error() {
    let warning = json!({"reason": "compiler-message", "message": {"level": "warning"}});
    assert_eq!(read(&warning, &plain), None);
    assert_eq!(printed(b"warning: unused\n", &plain), None);
}

#[test]
fn a_message_of_several_lines_is_read_whole_and_another_places_mark_is_no_label() {
    let said = |second: &str| format!("error: first\n       {second}\n --> a.rs:1:1\n  |\n");
    assert_eq!(text(&said("A")), "error: first A");
    assert_ne!(text(&said("A")), text(&said("B")));
    let two = "error: bad pair\n --> a.rs:1:1\n  |\n1 | f(a, b)\n  | ^ - the other\n";
    assert_eq!(text(two), "error: bad pair");
}

#[test]
fn a_failed_link_says_the_linkers_words_or_names_its_package() {
    let failed = |why: &str| {
        let notes = format!("  = note:  \"cc\" \"/tmp/rustcX/a.o\"\n  = note: {why}\n");
        let rendered = format!("error: linking with `cc` failed: exit status: 1\n  |\n{notes}\n");
        read(&message(&rendered), &plain).expect("an error").text
    };
    assert_eq!(
        failed("rust-lld: error: undefined symbol: nope_a"),
        "error: linking failed: undefined symbol: nope_a"
    );
    assert_eq!(
        failed("collect2: error: ld returned 1 exit status"),
        "error: linking with `cc` failed: exit status: 1 (package `a`)"
    );
}

#[test]
fn a_failed_build_script_says_why_and_where() {
    let failed = |stderr: &str| {
        let cargo = format!(
            "   Compiling a v0.1.0 (/w/a)\nerror: failed to run custom build command for \
             `a v0.1.0 (/w/a)`\n\nCaused by:\n  process didn't exit successfully: `/t/b` (exit \
             status: 101)\n  --- stdout\n  error: not this\n\n{stderr}warning: build failed\n"
        );
        printed(cargo.as_bytes(), &plain).expect("an error")
    };
    let panicked = failed(
        "  --- stderr\n\n  thread 'main' (71) panicked at a/build.rs:1:13:\n  no libfoo\n  note: \
         run with `RUST_BACKTRACE=1` environment variable to display a backtrace\n",
    );
    assert_eq!(
        panicked,
        ToolError {
            text: "error: failed to run custom build command for `a`: no libfoo".into(),
            place: Some(Location::file("a/build.rs").at(1, 13)),
        }
    );
    assert_eq!(
        failed("  --- stderr\n  looking\n  no libbar\n").text,
        "error: failed to run custom build command for `a`: no libbar"
    );
    assert_eq!(
        failed("").text,
        "error: failed to run custom build command for `a`"
    );
}

#[test]
fn a_secret_is_hidden_before_anything_is_cut() {
    let redact = |text: &str| text.replace("secret", "*");
    let error = read(&message("error: the secret\n"), &redact).expect("an error");
    assert_eq!(error.text, "error: the *");
}

#[test]
fn a_package_id_names_its_package() {
    for (id, name) in [
        ("path+file:///w/a#0.1.0", "a"),
        ("path+file:///w/folder#a@0.1.0", "a"),
        (
            "registry+https://github.com/rust-lang/crates.io-index#serde@1.0.0",
            "serde",
        ),
    ] {
        assert_eq!(package_name(id), name);
    }
}
