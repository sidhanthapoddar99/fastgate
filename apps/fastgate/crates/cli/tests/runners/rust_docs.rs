//! Stable Cargo doctest selection through the new Rust runner.

use crate::common::{Sample, code, fixture, stdout};
use std::fs;

const LIBRARY: &str = r#"
/// An ordinary example.
///
/// ```
/// println!("test result: example output");
/// assert_eq!(2 + 2, 4);
/// ```
pub fn ordinary() {}

/// An independent compile-fail example.
///
/// ```compile_fail
/// let _: u32 = "text";
/// ```
pub fn supplemental() {}

#[test]
fn doctest_only_does_not_execute_a_native_case() {
    panic!("unselected native case");
}
"#;

#[test]
fn doctest_only_uses_stable_rustdoc_and_applies_the_cli_filter() {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = 'rustdoc-fixture'\nversion = '0.1.0'\nedition = '2024'\n",
    )
    .unwrap();
    fs::write(
        root.join("Cargo.lock"),
        "version = 4\n\n[[package]]\nname = 'rustdoc-fixture'\nversion = '0.1.0'\n",
    )
    .unwrap();
    fs::write(
        root.join("fastgate.toml"),
        "[target.docs]\nrunner = 'rust'\ndoc = true\nfilter = 'ordinary'\nbudget = '2s'\n",
    )
    .unwrap();
    fs::write(root.join("src/lib.rs"), LIBRARY).unwrap();
    fs::write(
        root.join("build.rs"),
        r#"fn main() {
    assert!(std::env::var_os("RUSTC_BOOTSTRAP").is_none());
}
"#,
    )
    .unwrap();
    let home = sample.home.path().join("fastgate");
    let run = |selection: &[&str]| {
        let mut args = vec!["run", "docs", "--json"];
        args.extend_from_slice(selection);
        let output = fixture::run(root, &home, &args, &[("RUST_TEST_NOCAPTURE", "1")]);
        let json: serde_json::Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|why| panic!("{why}: {}", stdout(&output)));
        let log = fs::read_to_string(json["targets"][0]["log"].as_str().unwrap()).unwrap();
        (code(&output), json, log)
    };
    let pass = |selection: &[&str], case| {
        let (exit, json, log) = run(selection);
        assert_eq!(exit, 0, "{json}");
        assert_eq!(json["cases"]["passed"], 1, "{json}");
        log.lines()
            .filter_map(|line| line.strip_prefix("test ")?.strip_suffix(" ... ok"))
            .find(|line| line.contains(&format!(" - {case} (line ")))
            .unwrap_or_else(|| panic!("missing case {case} in {log}"))
            .to_owned()
    };
    let ordinary = pass(&[], "ordinary");
    pass(&["--filter", "supplemental"], "supplemental");
    let exact_id = format!("rustdoc/rustdoc-fixture {ordinary}");
    for selection in [["--case", &exact_id], ["--filter", "ordinary (line"]] {
        let (exit, json, log) = run(&selection);
        assert_eq!(exit, 3, "{json}");
        assert_eq!(json["cases"]["selected"], 0, "{json}");
        let diagnostics = json["diagnostics"].as_array().unwrap();
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| { diagnostic["next"] == "fastgate run --filter NAME_FRAGMENT" }),
            "{json}"
        );
        assert!(!log.contains("Doc-tests"), "{log}");
    }
}
