//! Clippy credits a changed file only when the crate's module tree reaches it.

use super::{CONFIG, LIB, fs, git, project, report};
use crate::common::Sample;
use serde_json::Value;

/// Clippy is the only native checker. `lib` follows the default crate root, the mock compiler
/// lists `deps` in the crate's dep-info, and `files` are committed beside it.
fn crate_with(lib: &str, deps: &[&str], files: &[(&str, &str)]) -> Sample {
    let sample = project();
    let root = sample.dir.path();
    let (without_format, _) = CONFIG.split_once("[target.format]").unwrap();
    crate::common::write_project(root.join("fastgate.toml"), without_format).unwrap();
    let marker = format!("// fixture-deps: {}\n", deps.join(" "));
    fs::write(root.join("src/lib.rs"), format!("{LIB}{lib}{marker}")).unwrap();
    edit(&sample, files);
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "module fixture"]);
    sample
}

fn edit(sample: &Sample, files: &[(&str, &str)]) {
    for (path, text) in files {
        let path = sample.dir.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
}

fn native_rungs(doc: &Value) -> &[Value] {
    &doc["rungs"].as_array().unwrap()[..2]
}

#[test]
fn a_rust_file_embedded_as_text_stays_uncovered() {
    let sample = crate_with(
        "pub const SAMPLE: &str = include_str!(\"sample.rs\");\n",
        &["src/sample.rs"],
        &[("src/sample.rs", "fn sample() {}\n")],
    );
    edit(&sample, &[("src/sample.rs", "fn broken( {\n")]);
    let doc = report(&sample, &["gate", "--changed"], 3);
    for rung in native_rungs(&doc) {
        assert_eq!(rung["status"], "could-not-run", "{rung}");
        let diagnostics = rung["details"]["diagnostics"].to_string();
        assert!(diagnostics.contains("src/sample.rs"), "{rung}");
    }
}

#[test]
fn an_attributed_module_stays_covered() {
    let sample = crate_with(
        "/// The public API.\n#[allow(dead_code)]\npub mod api;\n",
        &["src/api.rs"],
        &[("src/api.rs", "pub fn api() {}\n")],
    );
    edit(
        &sample,
        &[("src/api.rs", "pub fn api() { /* changed */ }\n")],
    );
    let doc = report(&sample, &["gate", "--changed"], 0);
    for rung in native_rungs(&doc) {
        assert_eq!(rung["status"], "passed", "{rung}");
    }
}

#[test]
fn a_path_module_and_its_sibling_child_stay_covered() {
    // A `#[path]` file resolves its own `mod` declarations beside itself, as a `mod.rs` does.
    let sample = crate_with(
        "#[path = \"generated/api_impl.rs\"]\nmod api;\n",
        &["src/generated/api_impl.rs", "src/generated/helper.rs"],
        &[
            ("src/generated/api_impl.rs", "mod helper;\n"),
            ("src/generated/helper.rs", "pub fn help() {}\n"),
        ],
    );
    edit(
        &sample,
        &[
            ("src/generated/api_impl.rs", "mod helper;\n// changed\n"),
            (
                "src/generated/helper.rs",
                "pub fn help() { /* changed */ }\n",
            ),
        ],
    );
    let doc = report(&sample, &["gate", "--changed"], 0);
    for rung in native_rungs(&doc) {
        assert_eq!(rung["status"], "passed", "{rung}");
    }
}
