//! What the project's packages add to a gate, with a made-up list from a server on this machine.

use super::{code, commit, conforms, fixture, gate, guard_off, statuses};
use crate::common::{Sample, stdout};
use fastgate_vulnerabilities::Language;
use fastgate_vulnerabilities::testing::{Osv, record};
use serde_json::Value;

pub(crate) const LOCK: &str = r#"
version = 4

[[package]]
name = "web"
version = "1.2.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
"#;

/// Commits `rules` as what the project says about its packages.
fn with(sample: &Sample, rules: &str) {
    let text = format!("vulnerabilities:\n  fail-on: high\n{rules}");
    sample.write(".fastgate/fastgate.yaml", &text);
    commit(sample.dir.path(), "a rule for the packages");
}

fn line(doc: &Value) -> &str {
    doc["vulnerabilities"]["line"].as_str().expect("a line")
}

/// A server with the list of Rust, which has one finding about [`LOCK`], and its address.
pub(crate) fn served_list() -> (Osv, String) {
    let osv = Osv::new();
    osv.put(
        Language::Rust,
        record("GHSA-web1", Language::Rust, "web", "1.2.3", 1),
    );
    let address = osv.serve();
    (osv, address)
}

/// The list of Rust, read once.
fn read_list(sample: &Sample) {
    let (_osv, address) = served_list();
    let read = sample.run_env(
        &["vulnerabilities", "refresh"],
        &[("FASTGATE_ADVISORIES", &address), ("no_proxy", "127.0.0.1")],
    );
    assert_eq!(code(&read), 0, "{}", stdout(&read));
}

const WORKFLOW: &str = ".github/workflows/ci.yml";

fn workflow(step: &str) -> String {
    format!("jobs:\n  a:\n    steps:\n      - uses: {step}\n")
}

#[test]
fn the_same_refresh_brings_the_list_of_ci_steps_and_only_a_known_bad_step_ends_a_gate() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    sample.write("Cargo.lock", LOCK);
    sample.write(WORKFLOW, &workflow("taken/over@v46"));
    with(&sample, "");
    let osv = Osv::new();
    let ci = Language::GithubActions;
    osv.put(ci, record("GHSA-step", ci, "taken/over", "46.0.1", 1));
    osv.put(
        Language::Rust,
        record("GHSA-1", Language::Rust, "other", "1.0.0", 1),
    );
    let address = osv.serve();
    let source = [
        ("FASTGATE_ADVISORIES", &*address),
        ("no_proxy", "127.0.0.1"),
    ];

    // No list was ever read here, so nobody knows, and the line names the one way out.
    let unknown = gate(&sample, &[], 3);
    assert!(line(&unknown).contains("fastgate vulnerabilities refresh"));
    let read = sample.run_env(&["vulnerabilities", "refresh"], &source);
    assert_eq!(code(&read), 0, "{}", stdout(&read));
    let asked = osv.asked();
    let both = ["GitHub Actions/all.zip", "crates.io/all.zip"];
    assert!(
        both.iter().all(|list| asked.iter().any(|a| a == list)),
        "{asked:?}"
    );

    // Some 46.x are bad: it is said, and the gate passes.
    let loose = gate(&sample, &[], 0);
    conforms(&sample, &["run"], &loose);
    let said = "not known for taken/over v46 (every 46.x)";
    assert!(line(&loose).contains(said), "{loose:#}");

    // Every 45.x is.
    sample.write(WORKFLOW, &workflow("taken/over@v45"));
    commit(sample.dir.path(), "an older step");
    let red = gate(&sample, &[], 1);
    let said = "taken/over v45 (every 45.x) (GHSA-step) → 46.0.1";
    assert!(line(&red).contains(said), "{red:#}");
}

#[test]
fn a_red_finding_ends_a_green_gate_whose_checks_are_all_reused() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    sample.write("Cargo.lock", LOCK);
    commit(sample.dir.path(), "a lockfile");
    let warned = gate(&sample, &[], 0);
    conforms(&sample, &["run"], &warned);
    assert!(line(&warned).contains("fastgate vulnerabilities refresh"));

    with(&sample, "");
    let unknown = gate(&sample, &[], 3);
    assert_eq!(
        statuses(&unknown),
        ["passed"; 4],
        "only the list is missing"
    );
    gate(&sample, &["--only", "tests"], 0);

    read_list(&sample);
    let red = gate(&sample, &[], 1);
    assert_eq!(statuses(&red), ["passed"; 4]);
    assert!(red.to_string().contains("\"reused\""), "{red:#}");
    let said = "red from high on: web 1.2.0 (GHSA-web1) → 1.2.3";
    assert!(line(&red).contains(said), "{red:#}");
    let text = stdout(&sample.run(&["run"]));
    assert!(
        text.contains(said) && text.contains("fastgate run: red · "),
        "{text}"
    );

    let (doc, command) = sample.json(&["vulnerabilities"]);
    assert_eq!(code(&command), 1, "{doc:#}");
    conforms(&sample, &["vulnerabilities"], &doc);
    assert_eq!(doc["diagnostics"][0]["code"], "FG5022", "{doc:#}");

    let accept = "{ id: GHSA-web1, reason: never reached, until: 2099-01-01 }";
    with(&sample, &format!("  accept: [{accept}]\n"));
    let green = gate(&sample, &[], 0);
    assert_eq!(green["vulnerabilities"]["verdict"], "passed");
    assert!(green["vulnerabilities"]["line"].is_null(), "{green:#}");
}

#[test]
fn only_a_fresh_ci_run_without_package_settings_omits_the_unread_list_line() {
    let sample = Sample::new();
    sample.write("Cargo.lock", LOCK);
    commit(sample.dir.path(), "a lockfile");
    let shows_line = |ci: &str| {
        let out = sample.run_env(&["run"], &[super::LIGHT_JOBS, ("CI", ci)]);
        let text = format!("{}{}", stdout(&out), crate::common::stderr(&out));
        assert_eq!(code(&out), 0, "{text}");
        text.contains("vulnerabilities: unknown, the list for Rust was never read here")
    };
    assert!(shows_line("false"), "a personal computer still shows it");
    assert!(!shows_line("true"), "a fresh CI run has no list by default");
    let doc = super::gate_with_env(&sample, &[], 0, &[("CI", "true")]);
    assert_eq!(doc["vulnerabilities"]["verdict"], "unknown");
    assert_eq!(doc["vulnerabilities"]["unknown"], 1);
    assert!(doc["vulnerabilities"]["line"].is_null());
    for section in ["{}", "{ development: true }"] {
        sample.write(
            ".fastgate/fastgate.yaml",
            &format!("vulnerabilities: {section}\n"),
        );
        commit(sample.dir.path(), "explicit package settings");
        assert!(shows_line("true"), "{section}");
    }
    with(&sample, "");
    let doc = super::gate_with_env(&sample, &[], 3, &[("CI", "true")]);
    assert!(line(&doc).contains("was never read here"));
}
