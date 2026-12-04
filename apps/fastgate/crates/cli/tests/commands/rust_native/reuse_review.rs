//! Inputs that affect a Clippy verdict independently of the Rust files it checked.

use super::{CONFIG, LIB, configure_project, git, report};
use crate::common::{
    LIGHT_JOBS, Sample, code, fx_shadow,
    warm::{settle_input, settle_inputs, until_hit},
};
use serde_json::Value;
use std::{fs, path::Path};

const FULL_GATE: &[&str] = &["gate", "--all"];
const BYPASS_GATE: &[&str] = &["gate", "--all", "--rerun"];
const HEADER: &str = "pub const HEADER: &[u8; 1] = include_bytes!(\"flag.bin\");\n";
const BUILD_MODE: &str = r#"fn main() {
    println!("cargo::rerun-if-changed=generator.mode");
    let mode = std::fs::read_to_string("generator.mode").unwrap();
    assert_eq!(mode.trim(), "ready", "generator.mode must contain ready");
}
"#;
const BUILD_BANNER: &str = r#"fn main() {
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    std::fs::write(out.join("banner.txt"), "generated banner\n").unwrap();
}
"#;

fn project() -> Sample {
    // Keep Cargo's fixture home and checkout as siblings. Their shared ancestor is already
    // outside the recorded traversal, so other fixtures can come and go there.
    configure_project(Sample::with_home(
        tempfile::tempdir().expect("a sibling home for the recorded Cargo fixture"),
    ))
}

fn ignore(root: &Path, path: &str) {
    let file = root.join(".gitignore");
    let previous = fs::read_to_string(&file).unwrap();
    fs::write(file, format!("{previous}/{path}\n")).unwrap();
}

fn commit(root: &Path) {
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "set up compiler inputs"]);
}

fn lint(doc: &Value) -> &Value {
    &doc["rungs"][0]
}

fn decision(doc: &Value) -> Option<&str> {
    lint(doc)["details"]["cache"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["target"] == "clippy")
        .and_then(|entry| entry["decision"].as_str())
}

fn clippy_decision(doc: &Value, expected: &str) {
    assert_eq!(decision(doc), Some(expected), "{doc:#}");
}

fn warm(sample: &Sample) {
    fx_shadow::enable_reuse(sample);
    fx_shadow::prepare_compiler_outputs(sample);
    until_hit(
        sample,
        &[],
        || recorded_report(sample, FULL_GATE, 0),
        |doc| decision(doc) == Some("hit"),
    );
}

fn assert_lint_failure(doc: &Value, finding: &str) {
    let lint = lint(doc);
    assert_eq!(lint["status"], "failed", "{lint:#}");
    let findings = &lint["details"]["units"][0]["findings"];
    assert!(findings.to_string().contains(finding), "{lint:#}");
}

fn requires_fresh_failure(sample: &Sample, finding: &str) {
    assert_lint_failure(&recorded_report(sample, BYPASS_GATE, 1), finding);
    let doc = recorded_report(sample, FULL_GATE, 1);
    assert_lint_failure(&doc, finding);
    clippy_decision(&doc, "miss");
}

#[test]
fn an_unsearchable_cargo_test_output_does_not_refuse_the_gate_scan() {
    let sample = project();
    let root = sample.dir.path();
    ignore(root, "target/");
    commit(root);
    let retained = |hex: &str| {
        root.join("target")
            .join(format!("fastgate-build-{}", hex.repeat(64)))
    };
    let tagged = retained("a");
    fs::create_dir_all(&tagged).unwrap();
    fs::write(
        tagged.join("CACHEDIR.TAG"),
        "Signature: 8a477f597d28d172789f06886806bc55\n# This file is a cache directory tag created by fastgate.\n",
    )
    .unwrap();
    for (path, refused) in [
        (tagged.join("tmp/old-test/worktree/sub"), false),
        (root.join("target/tmp/old-test/worktree/sub"), false),
        (retained("b").join("tmp/old-test/worktree/sub"), true),
        (root.join("source/blocked-directory"), true),
    ] {
        let Some(doc) = gate_with_closed_directory(&sample, &path) else {
            return;
        };
        assert_eq!(
            doc.to_string().contains("scan refused: permission denied"),
            refused,
            "{}: {doc:#}",
            path.display()
        );
        let check = &doc["rungs"][1]["details"]["cache"];
        assert_eq!(check.to_string().contains("same gate invocation"), !refused);
    }
}

fn gate_with_closed_directory(sample: &Sample, path: &Path) -> Option<Value> {
    use std::os::unix::fs::PermissionsExt;

    fs::create_dir_all(path).unwrap();
    let directory = fs::File::open(path).unwrap();
    let original = directory.metadata().unwrap().permissions();
    settle_inputs(sample, &[]);
    directory
        .set_permissions(fs::Permissions::from_mode(0o000))
        .unwrap();
    if fs::read_dir(path).is_ok() {
        // This user can read directories despite the mode bits.
        directory.set_permissions(original).unwrap();
        return None;
    }
    // Restore the directory before checking the result so the fixture can always retire.
    let outcome = std::panic::catch_unwind(|| {
        settle_input(&directory, path);
        report(sample, BYPASS_GATE, 0)
    });
    directory.set_permissions(original).unwrap();
    Some(outcome.unwrap_or_else(|why| std::panic::resume_unwind(why)))
}

#[test]
fn ignored_non_rust_dependency_invalidates_a_clippy_hit() {
    ignored_compiler_input(false);
}

fn ignored_compiler_input(shadow: bool) {
    let sample = project();
    let root = sample.dir.path();
    let flag = "src/flag.bin";
    ignore(root, flag);
    fs::write(root.join("src/lib.rs"), format!("{LIB}{HEADER}")).unwrap();
    commit(root);
    fs::write(root.join(flag), b"x").unwrap();
    git(root, &["check-ignore", "--", flag]);
    prepare(&sample, shadow);

    fs::write(root.join(flag), b"xx").unwrap();
    if shadow {
        let doc = recorded_report(&sample, BYPASS_GATE, 1);
        assert_lint_failure(&doc, "E0308");
        fx_shadow::check_path(&sample, &lint(&doc)["details"], "lint", "clippy", flag);
    } else {
        requires_fresh_failure(&sample, "E0308");
    }
}

#[test]
fn a_warmed_text_dependency_stays_out_of_clippy_coverage() {
    text_input_coverage(false);
}

fn text_input_coverage(shadow: bool) {
    let sample = project();
    let root = sample.dir.path();
    let (clippy, _) = CONFIG.split_once("[target.format]").unwrap();
    fs::write(root.join("fastgate.toml"), clippy).unwrap();
    fs::write(root.join("src/sample.rs"), "fn sample() {}\n").unwrap();
    fs::write(
        root.join("src/lib.rs"),
        format!("{LIB}pub const SAMPLE: &str = include_str!(\"sample.rs\");\n// fixture-deps: src/sample.rs\n"),
    )
    .unwrap();
    commit(root);
    prepare(&sample, shadow);

    fs::write(root.join("src/sample.rs"), "fn broken( {\n").unwrap();
    let doc = if shadow {
        recorded_report(&sample, &["gate", "--changed", "--rerun"], 3)
    } else {
        recorded_report(&sample, &["gate", "--changed"], 3)
    };
    for rung in &doc["rungs"].as_array().unwrap()[..2] {
        assert_eq!(rung["status"], "could-not-run", "{rung:#}");
        assert!(
            rung["details"]["diagnostics"]
                .to_string()
                .contains("src/sample.rs"),
            "{rung:#}"
        );
    }
    if shadow {
        let doc = recorded_report(&sample, BYPASS_GATE, 0);
        fx_shadow::check_path(
            &sample,
            &lint(&doc)["details"],
            "lint",
            "clippy",
            "src/sample.rs",
        );
    }
}

fn prepare(sample: &Sample, shadow: bool) {
    if shadow {
        fx_shadow::enable(sample);
        fx_shadow::prepare_compiler_outputs(sample);
        recorded_report(sample, BYPASS_GATE, 0);
    } else {
        warm(sample);
    }
}

fn recorded_report(sample: &Sample, args: &[&str], expected: i32) -> Value {
    let rustup = fx_shadow::rustup_home(sample);
    let env = [
        LIGHT_JOBS,
        ("FASTGATE_CACHE_SAMPLE_BPS", "0"),
        ("PATH", &fx_shadow::path(sample)),
        ("FG_FIXTURE_EXCLUSIVE_ARTIFACTS", "1"),
        ("RUSTUP_HOME", rustup.to_str().unwrap()),
    ];
    let (doc, out) = sample.json_with_closed_inheritance(args, &env);
    assert_eq!(code(&out), expected, "{doc}");
    doc
}

#[test]
#[ignore = "requires the closed recorder for forced-fresh FX acceptance"]
fn fx_shadow_clippy_ignored_compiler_input() {
    ignored_compiler_input(true);
}

#[test]
#[ignore = "requires the closed recorder for forced-fresh FX acceptance"]
fn fx_shadow_clippy_text_coverage() {
    text_input_coverage(true);
}

fn add_path_dependency(root: &Path) {
    let config = CONFIG.replace(
        "runner = \"clippy\"",
        "runner = \"clippy\"\nargs = [\"--package=app\"]",
    );
    fs::write(root.join("fastgate.toml"), config).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = ['model']\n[package]\nname = \"app\"\nedition = '2024'\n[dependencies]\nmodel = { path = 'model' }\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("model/src")).unwrap();
    fs::write(
        root.join("model/Cargo.toml"),
        "[package]\nname = \"model\"\nedition = '2024'\n",
    )
    .unwrap();
    fs::write(root.join("model/src/lib.rs"), HEADER).unwrap();
    fs::write(
        root.join("src/lib.rs"),
        format!("{LIB}pub use model::HEADER;\n"),
    )
    .unwrap();
}

#[test]
fn ignored_dep_info_input_of_an_unselected_path_dependency_invalidates_a_hit() {
    let sample = project();
    let root = sample.dir.path();
    let flag = "model/src/flag.bin";
    add_path_dependency(root);
    ignore(root, flag);
    commit(root);
    fs::write(root.join(flag), b"x").unwrap();
    git(root, &["check-ignore", "--", flag]);
    warm(&sample);

    fs::write(root.join(flag), b"xx").unwrap();
    requires_fresh_failure(&sample, "model/src/lib.rs");
}

#[test]
fn ignored_build_script_execution_input_invalidates_a_clippy_hit() {
    let sample = project();
    let root = sample.dir.path();
    let mode = "generator.mode";
    fs::write(root.join("build.rs"), BUILD_MODE).unwrap();
    ignore(root, mode);
    commit(root);
    fs::write(root.join(mode), "ready\n").unwrap();
    git(root, &["check-ignore", "--", mode]);
    warm(&sample);

    fs::write(root.join(mode), "invalid\n").unwrap();
    requires_fresh_failure(&sample, "generator.mode must contain ready");
}

#[test]
fn a_cold_build_can_read_its_own_generated_input_and_pass() {
    let sample = project();
    let root = sample.dir.path();
    fs::write(root.join("build.rs"), BUILD_BANNER).unwrap();
    fs::write(
        root.join("src/lib.rs"),
        format!("{LIB}pub const BANNER: &str = include_str!(concat!(env!(\"OUT_DIR\"), \"/banner.txt\"));\n"),
    )
    .unwrap();
    commit(root);
    let doc = report(&sample, FULL_GATE, 0);
    assert_eq!(lint(&doc)["status"], "passed", "{doc:#}");
}
