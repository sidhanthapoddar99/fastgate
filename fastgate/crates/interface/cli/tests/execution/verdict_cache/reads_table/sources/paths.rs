//! Known file paths enter the key. An unresolved macro produces one warning per checkout.
//! A project can declare an ignored input explicitly even when the scanner cannot name it.

use super::{
    BROKEN_GUIDE, FALSE, GUIDE, append, doctested, fails_once_changed, kept, package, ran, run,
    write,
};
use crate::common::{Sample, assert_reused};
use serde_json::Value;

#[test]
fn a_guide_inside_its_package_that_git_ignores_counts_by_content() {
    // Git ignores it, and fastgate would drop it as a log.
    let sample = doctested(|dir| {
        append(dir, ".gitignore", "/crates/a/guide.log\n");
        write(dir, "crates/a/guide.log", GUIDE);
        let top = "#![cfg_attr(doctest, doc = include_str!(\"../guide.log\"))]";
        package(dir, "a", top, "");
    });
    fails_once_changed(&sample, ("crates/a/guide.log", BROKEN_GUIDE.1), FALSE);
}

#[test]
fn a_guide_named_from_the_package_s_folder_counts_by_content() {
    // The same with `include-ignored`, which counts it whatever the scan finds.
    for declared in ["", "include-ignored = ['docs/guide.md']\n"] {
        let sample = doctested(|dir| {
            let config = format!("[target.rust]\nrunner = 'rust'\nbudget = '30s'\n{declared}");
            crate::common::write_project(dir.join("fastgate.toml"), config).unwrap();
            append(dir, ".gitignore", "/docs/guide.md\n");
            write(dir, "docs/guide.md", GUIDE);
            let path = "concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../../docs/guide.md\")";
            let top = format!("#![cfg_attr(doctest, doc = include_str!({path}))]");
            package(dir, "a", &top, "");
        });
        fails_once_changed(&sample, BROKEN_GUIDE, FALSE);
    }
}

#[test]
fn a_computed_guide_path_warns_and_observation_vetoes_the_pass() {
    let tops = [
        "#![cfg_attr(doctest, doc = include_str!(concat!(\"../../../docs/\", env!(\"CARGO_PKG_NAME\"), \".md\")))]",
        "#[cfg(doctest)]\nmacro_rules! guided { ($name:literal) => {\n    \
         #[doc = include_str!(concat!(\"../../../docs/\", $name))] pub fn guided() {}\n}; }\n\
         #[cfg(doctest)]\nguided!(\"a.md\");",
    ];
    for top in tops {
        let sample = doctested(|dir| {
            append(dir, ".gitignore", "/docs/a.md\n");
            write(dir, "docs/a.md", GUIDE);
            package(dir, "a", top, "");
        });
        uncertain_guide(&sample, "docs/a.md", true);
    }
}

#[test]
fn a_file_macro_passed_as_an_argument_warns_and_the_real_read_vetoes() {
    // The call shows the tracked decoy, and rustdoc reads the ignored guide the body names.
    let sample = doctested(|dir| {
        std::fs::remove_file(dir.join(".fastgate/reads.toml")).unwrap();
        append(dir, ".gitignore", "/docs/actual.md\n");
        write(dir, "docs/decoy.md", "decoy\n");
        write(dir, "docs/actual.md", GUIDE);
        let top = "#[cfg(doctest)]\nmacro_rules! guide {\n    ($read:ident ! ($unused:literal)) => {\n        \
                   #[doc = $read!(\"../../../docs/actual.md\")]\n        pub struct Guide;\n    };\n}\n\
                   #[cfg(doctest)]\nguide!(include_str!(\"../../../docs/decoy.md\"));";
        package(dir, "a", top, "");
    });
    uncertain_guide(&sample, "docs/actual.md", true);
}

#[test]
fn a_file_macro_past_a_comment_in_doc_text_keys_an_ignored_file() {
    for call in [
        "include /* source */ !(\"../../../docs/example.rs\");",
        "include // source\n/// !(\"../../../docs/example.rs\");",
    ] {
        let sample = doctested(|dir| {
            append(dir, ".gitignore", "/docs/example.rs\n");
            write(dir, "docs/example.rs", "\"ok\"\n");
            let block = format!(
                "/// ```\n/// let v: &str = {call}\n/// assert_eq!(v.trim(), \"ok\");\n/// ```\npub fn shared() {{}}"
            );
            package(dir, "a", &block, "");
        });
        fails_once_changed(&sample, ("docs/example.rs", "\"bad\"\n"), "left: \"bad\"");
    }
}

/// Package `a`'s build script writes `gen.rs` in `OUT_DIR`, which its library brings in at `path`.
fn built(path: &str) -> Sample {
    doctested(|dir| {
        let script = "fn main() {\n    let out = std::env::var(\"OUT_DIR\").unwrap();\n    \
                      std::fs::write(format!(\"{out}/gen.rs\"), \"pub fn made() {}\\n\").unwrap();\n    \
                      println!(\"cargo:rerun-if-changed=build.rs\");\n}\n";
        write(dir, "crates/a/build.rs", script);
        let top = format!("include!(concat!(env!(\"OUT_DIR\"), \"{path}\"));");
        package(dir, "a", &top, "");
    })
}

#[test]
fn a_file_the_build_script_writes_below_out_dir_keeps_the_pass() {
    let sample = built("/gen.rs");
    ran(&sample);
    kept(&sample);
}

#[test]
fn a_file_above_out_dir_warns_and_stores_a_pass() {
    // This one leads back to the same file, but a path that climbs out of `OUT_DIR` can lead to
    // any file.
    let sample = built("/../out/gen.rs");
    warned(&sample, "crates/a/src/lib.rs");
}

pub(super) fn scan_warnings(report: &Value) -> Vec<&Value> {
    report["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["code"] == "FG4022")
        .collect()
}

/// The first run warns exactly once. A cache hit in the same checkout warns no more.
#[track_caller]
fn warning(first: &Value, file: &str) -> String {
    let warnings = scan_warnings(first);
    assert_eq!(warnings.len(), 1, "{first}");
    assert_eq!(warnings[0]["severity"], "warning", "{first}");
    let cause = warnings[0]["cause"].as_str().expect("warning cause");
    let located = cause.split('`').skip(1).step_by(2).any(|span| {
        let Some((path, line)) = span.rsplit_once(':') else {
            return false;
        };
        path.ends_with(file) && line.parse::<usize>().is_ok_and(|n| n > 0)
    });
    assert!(located, "{cause}");
    cause.to_owned()
}

fn warned(sample: &Sample, file: &str) -> String {
    let cause = warning(&ran(sample), file);
    let (exit, report, counts) = run(sample);
    assert_eq!((exit, counts), (0, [0, 0]), "{report}");
    assert_reused(&report, &["rust"]);
    assert!(scan_warnings(&report).is_empty(), "{report}");
    cause
}

/// The scanner is advisory. An actual observed open of an omitted file vetoes
/// both attempts, even after the once-per-checkout scan warning has been shown.
#[track_caller]
pub(super) fn observed(sample: &Sample, path: &str, expect_warning: bool) {
    for attempt in 0..2 {
        let report = ran(sample);
        if attempt == 0 && expect_warning {
            warning(&report, "crates/a/src/lib.rs");
        } else if attempt == 1 {
            assert!(scan_warnings(&report).is_empty(), "{report}");
        }
        assert!(
            report["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["code"] == "FG2048"
                    && item["cause"].as_str().unwrap().contains(path)),
            "{report}"
        );
    }
}

#[track_caller]
pub(super) fn uncertain_guide(sample: &Sample, path: &str, expect_warning: bool) {
    observed(sample, path, expect_warning);
    sample.write(path, BROKEN_GUIDE.1);
    super::fails_with(sample, FALSE);
}

#[test]
fn explicitly_including_a_computed_ignored_guide_invalidates_the_saved_pass() {
    let sample = doctested(|dir| {
        append(dir, ".gitignore", "/docs/a.md\n");
        append(dir, "fastgate.toml", "include-ignored = ['docs/a.md']\n");
        write(dir, "docs/a.md", GUIDE);
        let top = r#"#![cfg_attr(doctest, doc = include_str!(concat!("../../../docs/", env!("CARGO_PKG_NAME"), ".md")))]"#;
        package(dir, "a", top, "");
    });
    warned(&sample, "crates/a/src/lib.rs");
    sample.write("docs/a.md", BROKEN_GUIDE.1);
    super::fails_with(&sample, FALSE);
}

#[test]
fn indented_python_in_included_text_warns_once_and_reuses() {
    let sample = doctested(|dir| {
        // The quote is harmless in a Python comment. As indented Markdown it starts
        // a Rust string with no closing quote in the possible doctest.
        write(
            dir,
            "docs/sample.py",
            "if True:\n\n    # include a single \" in this comment\n    print(42)\n",
        );
        let top = r#"const PYTHON: &str = include_str!("../../../docs/sample.py");"#;
        package(dir, "a", top, r#"assert!(PYTHON.contains("include"));"#);
    });
    let cause = warned(&sample, "docs/sample.py");
    assert!(cause.contains("docs/sample.py:3`"), "{cause}");
    sample.write("docs/notes.md", "another tracked edit\n");
    kept(&sample);
    sample.write("data/input.txt", "ok\n\n");
    let next = ran(&sample);
    assert!(scan_warnings(&next).is_empty(), "{next}");
    kept(&sample);
}
