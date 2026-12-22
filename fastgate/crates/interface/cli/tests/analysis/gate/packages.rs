//! What the project's packages add to a gate, with a made-up list from a server on this machine.

use super::{code, commit, conforms, fixture, gate, guard_off, statuses};
use crate::common::{Sample, project_text, stdout, write_project};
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

fn with(sample: &Sample, more: &str) {
    let file = sample.dir.path().join("fastgate.toml");
    let text = project_text(&file).unwrap();
    write_project(file, format!("{text}\n{more}")).unwrap();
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

#[test]
fn a_red_finding_ends_a_green_gate_whose_checks_are_all_reused() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    sample.write("Cargo.lock", LOCK);
    commit(sample.dir.path(), "a lockfile");
    let warned = gate(&sample, &["--all"], 0);
    conforms(&sample, &["gate"], &warned);
    assert!(line(&warned).contains("fastgate vulnerabilities refresh"));

    with(&sample, "[vulnerabilities]\nfail-on = \"high\"\n");
    let unknown = gate(&sample, &["--all"], 3);
    assert_eq!(
        statuses(&unknown),
        ["passed"; 4],
        "only the list is missing"
    );
    gate(&sample, &["--test-all"], 0);

    read_list(&sample);
    let red = gate(&sample, &["--all"], 1);
    assert_eq!(statuses(&red), ["passed"; 4]);
    assert!(red.to_string().contains("\"reused\""), "{red:#}");
    let said = "red from high on: web 1.2.0 (GHSA-web1) → 1.2.3";
    assert!(line(&red).contains(said), "{red:#}");
    let text = stdout(&sample.run(&["gate", "--all"]));
    assert!(text.contains(said) && text.contains("(exit 1)"), "{text}");

    let (doc, command) = sample.json(&["vulnerabilities"]);
    assert_eq!(code(&command), 1, "{doc:#}");
    conforms(&sample, &["vulnerabilities"], &doc);
    assert_eq!(doc["diagnostics"][0]["code"], "FG5022", "{doc:#}");

    let accept = "id = \"GHSA-web1\"\nreason = \"never reached\"\nuntil = 2099-01-01\n";
    with(&sample, &format!("[[vulnerabilities.accept]]\n{accept}"));
    let green = gate(&sample, &["--all"], 0);
    assert_eq!(green["vulnerabilities"]["verdict"], "passed");
    assert!(green["vulnerabilities"]["line"].is_null(), "{green:#}");
}
