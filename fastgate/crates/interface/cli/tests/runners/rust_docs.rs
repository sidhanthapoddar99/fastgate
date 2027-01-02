//! Stable Cargo doctest selection through the new Rust runner.

use super::rust_pool::boundary;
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
    groups(
        &sample,
        "docs: { programs: [doc], only: [ordinary], case-limit: 2s }",
    );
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
        let mut args = vec!["run", "rust.docs", "--json"];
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

/// Writes the boundary `rust` with these groups of tests.
fn groups(sample: &Sample, groups: &str) {
    sample.config(&[("boundaries/rust.yaml", &boundary(groups))]);
}

/// A workspace whose packages `a` and `b` need `shared` with other features, so a call for one of
/// them alone builds `shared` again. `quiet` turns its doctests off, and they fail when they run.
fn workspace() -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    let write = |path: &str, text: &str| crate::common::write(root, path, text);
    let names = ["a", "b", "quiet", "shared"];
    let mut lock = "version = 4\n".to_owned();
    for name in names {
        let shared = match name {
            "a" => "shared = { path = '../shared', features = ['extra'] }\n",
            "b" => "shared = { path = '../shared' }\n",
            _ => "",
        };
        let more = match name {
            "quiet" => "[lib]\ndoctest = false\n",
            "shared" => "[features]\nextra = []\n",
            _ => "",
        };
        write(
            &format!("{name}/Cargo.toml"),
            &format!(
                "[package]\nname = '{name}'\nversion = '0.1.0'\nedition = '2024'\n[dependencies]\n{shared}{more}"
            ),
        );
        lock += &format!("\n[[package]]\nname = \"{name}\"\nversion = \"0.1.0\"\n");
        if !shared.is_empty() {
            lock += "dependencies = [\n \"shared\",\n]\n";
        }
    }
    write("Cargo.lock", &lock);
    write(
        "Cargo.toml",
        "[workspace]\nresolver = '3'\nmembers = ['a', 'b', 'quiet', 'shared']\n",
    );
    groups(&sample, "all: { case-limit: 20s }");
    // One path on every package's own lines, so only the package tells the cases apart.
    write("README.md", "```\nassert!(true);\n```\n");
    let library = |doctest: &str, body: &str| {
        format!(
            "#![doc = include_str!(\"../../README.md\")]\n/// ```\n/// {doctest}\n/// ```\npub fn f() {{ {body} }}\n#[test] fn unit() {{}}\n"
        )
    };
    write("a/src/lib.rs", &library("a::f();", "shared::extra();"));
    write(
        "b/src/lib.rs",
        &library(
            "assert!(std::env::var_os(\"FIXTURE_DOC_FAIL\").is_none());",
            "shared::f();",
        ),
    );
    write("quiet/src/lib.rs", &library("panic!(\"turned off\");", ""));
    write(
        "shared/src/lib.rs",
        &(library("shared::f();", "") + "#[cfg(feature = \"extra\")] pub fn extra() {}\n"),
    );
    sample
}

/// The exit code, the document and the check's log of a run over `sample`.
fn run_all(sample: &Sample, env: &[(&str, &str)]) -> (i32, serde_json::Value, String) {
    run_with(sample, &["run", "--only", "tests", "--json"], env)
}

/// The same for a run with these arguments, with the log of its first check.
fn run_with(
    sample: &Sample,
    args: &[&str],
    env: &[(&str, &str)],
) -> (i32, serde_json::Value, String) {
    let home = sample.home.path().join("fastgate");
    let output = fixture::run(sample.dir.path(), &home, args, env);
    let json: serde_json::Value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|why| panic!("{why}: {}", stdout(&output)));
    let log = fs::read_to_string(json["targets"][0]["log"].as_str().unwrap()).unwrap();
    (code(&output), json, log)
}

/// Four unit cases and two doctests in each of the three packages that have doctests.
const ALL: u32 = 4 + 2 * 3;
const OPENS: &str = "fastgate: doctests of package ";

#[test]
fn one_call_runs_every_packages_doctests_and_builds_no_package_again() {
    let sample = workspace();
    let (exit, json, log) = run_all(&sample, &[]);
    assert_eq!(exit, 0, "{json}");
    assert_eq!(json["cases"]["passed"], ALL, "{json}");
    assert_eq!(
        log.matches("\"reason\":\"build-finished\"").count(),
        1,
        "{log}"
    );
    assert_eq!(log.matches(OPENS).count(), 3, "{log}");
    assert!(log.contains("\"fresh\":true"), "{log}");
    // Nothing needs the library of `quiet`, so the check's build made only its test binary. It is
    // the one thing the call still builds.
    let mut built = log.lines().filter(|line| line.contains("\"fresh\":false"));
    assert!(built.all(|line| line.contains("/quiet#")), "{log}");
    assert!(!log.contains("test quiet/"), "{log}");
}

#[test]
fn a_failing_doctest_hides_no_other_package() {
    let sample = workspace();
    let (exit, json, _) = run_all(&sample, &[("FIXTURE_DOC_FAIL", "1")]);
    assert_eq!(exit, 1, "{json}");
    assert_eq!(json["cases"]["passed"], ALL - 1, "{json}");
    let case = json["failures"][0]["case"].as_str().unwrap();
    assert!(
        case.starts_with("rustdoc/b b/src/lib.rs - f (line "),
        "{case}"
    );
    // The file that rustdoc wrote for the example is gone, so the place is the example's own.
    let place = json["failures"][0]["location"].as_str().unwrap();
    assert!(place.starts_with("b/src/lib.rs:"), "{json}");
    let cause = json["failures"][0]["cause"].to_string();
    assert!(cause.contains("assertion failed"), "{cause}");
}

/// Adds `text` to the file at `path` of `sample`.
fn add(sample: &Sample, name: &str, text: &str) {
    let path = sample.dir.path().join(name);
    let whole = fs::read_to_string(&path).unwrap_or_default();
    sample.write(name, &(whole + text));
}

/// What says that a check's doctests did not run.
const NOT_RUN: &str = "the target's doctests did not run, because its tests did not build";

/// The workspace with a test of package `a` that does not compile.
fn broken() -> Sample {
    let sample = workspace();
    add(
        &sample,
        "a/tests/prices.rs",
        "#[test]\nfn total() { let x = (1; }\n",
    );
    sample
}

#[test]
fn tests_that_do_not_build_end_the_check_before_any_doctest() {
    let sample = broken();
    for args in [
        &["run", "--only", "tests", "--json"][..],
        &["run", "--only", "tests", "--json", "--no-fail-fast"],
    ] {
        let (exit, json, log) = run_with(&sample, args, &[]);
        assert_eq!(exit, 1, "{json}");
        let told = json["diagnostics"].as_array().unwrap();
        // The README that the code includes is in no boundary, which is a warning.
        let told: Vec<_> = told.iter().filter(|at| at["severity"] == "error").collect();
        assert_eq!(told.len(), 1, "{args:?}: {json}");
        assert_eq!(told[0]["code"], "FG6012", "{json}");
        assert_eq!(told[0]["location"]["file"], "a/tests/prices.rs", "{json}");
        let cause = told[0]["cause"].as_str().unwrap();
        assert!(cause.contains("mismatched closing"), "{json}");
        assert_eq!(told[0]["notes"], serde_json::json!([NOT_RUN]), "{json}");
        // The doctests of the packages that did build would pass.
        assert_eq!(json["cases"]["selected"], 0, "{args:?}: {json}");
        assert_eq!(json["cases"]["passed"], 0, "{args:?}: {json}");
        assert!(!log.contains("Doc-tests"), "{args:?}: {log}");
        assert!(log.contains(NOT_RUN), "{args:?}: {log}");
    }
}

#[test]
fn a_failed_build_leaves_the_doctests_of_another_check_alone() {
    let sample = broken();
    groups(
        &sample,
        "all: { packages: [a], case-limit: 20s }\ngood: { packages: [b], case-limit: 20s }",
    );
    let args = ["run", "--only", "tests", "--json", "--no-fail-fast"];
    let (exit, json, log) = run_with(&sample, &args, &[]);
    assert_ne!(exit, 0, "{json}");
    let [broken, good] = [&json["targets"][0], &json["targets"][1]];
    assert_eq!(broken["status"], "failed", "{json}");
    assert_eq!(broken["cases"]["passed"], 0, "{json}");
    assert!(!log.contains("Doc-tests"), "{log}");
    // A failed build stops what the run's other checks have not finished, so `good` may not have
    // run. When it did, its doctests did too.
    match good["status"].as_str() {
        Some("passed") => assert_eq!(good["cases"]["passed"], 3, "{json}"),
        status => assert_eq!(status, Some("not_run"), "{json}"),
    }
}

#[test]
fn a_package_gets_its_own_call_where_fastgate_cannot_stand_in_for_rustdoc() {
    let tools = tempfile::tempdir().unwrap();
    let drops = "unset RUSTDOC FASTGATE_DOCTEST_PACKAGES\n";
    let path = fixture::cargo_shim(tools.path(), drops);
    for (env, calls) in [
        // The project's own rustdoc keeps its place.
        (("RUSTDOC", "rustdoc"), 3),
        // A wrapper around Cargo drops the stand-in: the one call is made, and then three more.
        (("PATH", path.as_str()), 4),
    ] {
        let sample = workspace();
        let (exit, json, log) = run_all(&sample, &[env]);
        assert_eq!(exit, 0, "{env:?}: {json}");
        assert_eq!(json["cases"]["passed"], ALL, "{env:?}: {json}");
        let made = log.matches("\"reason\":\"build-finished\"").count();
        assert_eq!(made, calls, "{env:?}: {log}");
        assert!(!log.contains(OPENS), "{env:?}: {log}");
    }
}

#[test]
fn doctests_whose_output_is_cut_off_never_pass() {
    let tools = tempfile::tempdir().unwrap();
    for (cut, want) in [
        // The wrapper alone changes nothing.
        ("", 0),
        ("/^test result/d", 3),
        ("/package 2/,$d", 3),
    ] {
        let out = tools.path().join("out").display().to_string();
        let body = format!(
            "case \" $* \" in *' --doc '*) \"$real\" \"$@\" > '{out}'; sed '{cut}' '{out}'; exit 0;; esac"
        );
        let path = fixture::cargo_shim(tools.path(), &body);
        let (exit, json, log) = run_all(&workspace(), &[("PATH", &path)]);
        assert_eq!(exit, want, "{cut:?}: {json}\n{log}");
    }
}

const CDYLIB: &str = "\n[lib]\ncrate-type = ['cdylib']\n";

#[test]
fn doc_only_skips_foreign_libraries_and_keeps_mixed_ones() {
    let sample = workspace();
    add(&sample, "a/Cargo.toml", CDYLIB);
    add(
        &sample,
        "b/Cargo.toml",
        "\n[lib]\ncrate-type = ['cdylib', 'rlib']\n",
    );
    groups(&sample, "docs: { programs: [doc], packages: [a, b] }");
    let (exit, json, log) = run_all(&sample, &[]);
    assert_eq!(exit, 0, "{json}\n{log}");
    assert_eq!(json["cases"]["passed"], 2, "{json}");
    assert_eq!(log.matches(OPENS).count(), 1, "{log}");
}

#[test]
fn no_tests_fails_its_group_without_stopping_the_other_group() {
    let sample = workspace();
    add(&sample, "a/Cargo.toml", CDYLIB);
    groups(
        &sample,
        "empty: { programs: [doc], packages: [a] }\ngood: { programs: [doc], packages: [b] }",
    );
    let args = ["run", "--only", "tests", "--json", "--no-fail-fast"];
    let (exit, json, _) = run_with(&sample, &args, &[]);
    assert_eq!(exit, 1, "{json}");
    assert_eq!(json["targets"][0]["status"], "no_tests", "{json}");
    let diagnostics = json["diagnostics"].as_array().unwrap();
    let empty = diagnostics.iter().find(|d| d["code"] == "FG6013").unwrap();
    assert!(
        empty["cause"]
            .as_str()
            .unwrap()
            .contains("remove this doctest group"),
        "{empty}"
    );
    assert_eq!(json["targets"][1]["status"], "passed", "{json}");
    assert_eq!(json["targets"][1]["cases"]["passed"], 2, "{json}");
}
