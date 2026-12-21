//! `fastgate vulnerabilities` with a made-up list from a server on this machine. No test asks the
//! network.

use crate::common::{Sample, code, conforms, stderr, stdout};
use fastgate_vulnerabilities::Language;
use fastgate_vulnerabilities::testing::{Osv, record};
use serde_json::{Value, json};

const LOCK: &str = r#"
version = 4

[[package]]
name = "app"
version = "0.1.0"
dependencies = ["web"]

[[package]]
name = "web"
version = "1.2.0"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "old"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
"#;

const COMMAND: &[&str] = &["vulnerabilities"];

/// A project with a lockfile, and the address of a list about its packages.
fn project() -> (Sample, Osv, String) {
    let sample = Sample::without_repo("");
    sample.write("Cargo.lock", LOCK);
    let git = |args: &[&str]| {
        let done = std::process::Command::new("git")
            .args(args)
            .current_dir(sample.dir.path())
            .status();
        assert!(done.expect("git starts").success());
    };
    git(&["init", "-q"]);
    let osv = Osv::new();
    let mut web = record("GHSA-web1", Language::Rust, "web", "1.2.3", 1);
    web["aliases"] = json!(["CVE-2026-1"]);
    osv.put(Language::Rust, web);
    let mut old = record("RUSTSEC-2026-0002", Language::Rust, "old", "9.0.0", 2);
    old["affected"][0]["database_specific"] = json!({ "informational": "unmaintained" });
    osv.put(Language::Rust, old);
    let address = osv.serve();
    (sample, osv, address)
}

fn refresh(sample: &Sample, address: &str, more: &[&str]) -> std::process::Output {
    let args = [&["vulnerabilities", "refresh"], more].concat();
    sample.run_env(
        &args,
        &[("FASTGATE_ADVISORIES", address), ("no_proxy", "127.0.0.1")],
    )
}

#[test]
fn a_project_is_unknown_until_a_refresh_and_then_shows_its_findings() {
    let (sample, osv, address) = project();
    let before = sample.run(COMMAND);
    assert_eq!(code(&before), 3, "{}", stdout(&before));
    assert!(stderr(&before).contains("FG5021"), "{}", stderr(&before));
    assert!(stderr(&before).contains("fastgate vulnerabilities refresh"));
    assert!(osv.asked().is_empty(), "a check never asks");

    let read = refresh(&sample, &address, &["--json"]);
    let doc: Value = serde_json::from_slice(&read.stdout).expect("JSON");
    assert_eq!(code(&read), 0, "{doc:#}");
    conforms(&sample, &["vulnerabilities", "refresh"], &doc);
    let lists = json!([{ "language": "rust", "records": 2, "error": null }]);
    assert_eq!(doc["lists"], lists);
    let asked = osv.asked();
    assert!(asked.iter().all(|file| !file.contains("web")), "{asked:?}");

    let after = sample.run(&["vulns"]);
    let text = stdout(&after);
    assert_eq!(code(&after), 0, "no finding is red without a rule: {text}");
    for part in [
        "1 finding: 1 high",
        "web 1.2.0 → 1.2.3",
        "GHSA-web1",
        "1 record more",
    ] {
        assert!(text.contains(part), "no `{part}` in: {text}");
    }
    assert!(!text.contains("RUSTSEC-2026-0002"), "{text}");
    let all = stdout(&sample.run(&["vulnerabilities", "--all"]));
    assert!(all.contains("notice  old 1.0.0"), "{all}");

    let (doc, out) = sample.json(COMMAND);
    assert_eq!(code(&out), 0);
    conforms(&sample, COMMAND, &doc);
    let found = &doc["vulnerabilities"]["findings"][0];
    assert_eq!(found["ids"], json!(["GHSA-web1", "CVE-2026-1"]));
    assert!(osv.asked().is_empty(), "a check never asks");
}

#[test]
fn show_names_an_advisory_by_any_of_its_ids_or_says_what_was_looked_through() {
    let (sample, _osv, address) = project();
    assert_eq!(code(&refresh(&sample, &address, &[])), 0);
    let (doc, out) = sample.json(&["vulnerabilities", "show", "cve-2026-1"]);
    assert_eq!(code(&out), 0, "{doc:#}");
    conforms(&sample, &["vulnerabilities", "show"], &doc);
    let one = &doc["advisories"][0];
    assert_eq!(
        (&one["id"], &one["severity"]),
        (&json!("GHSA-web1"), &json!("high"))
    );
    let none = sample.run(&["vulnerabilities", "show", "CVE-1"]);
    assert_eq!(code(&none), 3);
    assert!(stderr(&none).contains("for Rust"), "{}", stderr(&none));
}

#[test]
fn a_refresh_that_fails_keeps_the_list_and_clear_removes_it() {
    let (sample, osv, address) = project();
    assert_eq!(code(&refresh(&sample, &address, &[])), 0);
    osv.once("crates.io/modified_id.csv", 500, Vec::new());
    osv.once("crates.io/all.zip", 500, Vec::new());
    let failed = refresh(&sample, &address, &[]);
    assert_eq!(code(&failed), 3, "{}", stdout(&failed));
    assert!(stdout(&failed).contains("stays"), "{}", stdout(&failed));
    let (doc, out) = sample.json(COMMAND);
    assert_eq!(code(&out), 0, "the list is still new enough: {doc:#}");
    assert!(doc["vulnerabilities"]["lists"][0]["error"].is_string());

    let cleared = refresh(&sample, &address, &["--clear"]);
    assert_eq!(code(&cleared), 0, "{}", stderr(&cleared));
    assert_eq!(code(&sample.run(COMMAND)), 3);
}

#[test]
fn a_development_build_without_an_address_reads_no_list() {
    let (sample, _osv, _) = project();
    let out = sample.run(&["vulnerabilities", "refresh"]);
    assert_eq!(code(&out), 3);
    assert!(
        stderr(&out).contains("development build"),
        "{}",
        stderr(&out)
    );
}
