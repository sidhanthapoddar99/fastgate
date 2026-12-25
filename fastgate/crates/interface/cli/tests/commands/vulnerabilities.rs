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

/// Every command needs a boundary, also one that only reads the lockfiles.
const BOUNDARY: &[(&str, &str)] = &[("boundaries/all.yaml", "paths: ['**']\n")];

const COMMAND: &[&str] = &["vulnerabilities"];

/// A project with a lockfile, and the address of a list about its packages.
fn project() -> (Sample, Osv, String) {
    let sample = Sample::without_repo(BOUNDARY);
    sample.write("Cargo.lock", LOCK);
    fastgate_base::test_git::git(sample.dir.path(), &["init", "-q"]);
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
fn a_project_is_unknown_until_a_refresh_which_names_no_package() {
    let (sample, osv, address) = project();
    let before = sample.run(COMMAND);
    assert_eq!(code(&before), 3, "{}", stdout(&before));
    assert!(stderr(&before).contains("FG5021"), "{}", stderr(&before));
    assert!(stderr(&before).contains("fastgate vulnerabilities refresh"));
    assert!(osv.asked().is_empty(), "a check never asks");

    let shown = sample.run(&["vulnerabilities", "show", "GHSA-web1"]);
    assert_eq!(code(&shown), 3, "{}", stdout(&shown));
    let read = refresh(&sample, &address, &["--json"]);
    let doc: Value = serde_json::from_slice(&read.stdout).expect("JSON");
    assert_eq!(code(&read), 0, "{doc:#}");
    conforms(&sample, &["vulnerabilities", "refresh"], &doc);
    let lists = json!([{ "language": "rust", "records": 2, "error": null }]);
    assert_eq!(doc["lists"], lists);
    let asked = osv.asked();
    assert!(asked.iter().all(|file| !file.contains("web")), "{asked:?}");
}

#[test]
fn the_findings_are_by_package_and_all_lists_every_record() {
    let (sample, osv, address) = project();
    assert_eq!(code(&refresh(&sample, &address, &[])), 0);
    osv.asked();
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
    for pattern in ["%", "CVE-2026-_", " "] {
        let out = sample.run(&["vulnerabilities", "show", pattern]);
        assert_eq!(code(&out), 3, "{pattern}: {}", stdout(&out));
    }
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
fn the_live_views_refresh_reads_a_list_that_is_not_due() {
    let (sample, osv, address) = project();
    sample.run(COMMAND);
    let read = |flag: &str| {
        let out = refresh(&sample, &address, &[flag]);
        assert_eq!(code(&out), 0, "{}", stderr(&out));
        osv.asked().len()
    };
    assert!(read("--if-due") > 0);
    assert_eq!(read("--if-due"), 0, "read a moment ago");
    assert!(read("--beside") > 0);
}

#[test]
fn a_project_outside_git_is_unknown_in_plain_words() {
    let sample = Sample::without_repo(BOUNDARY);
    sample.write("Cargo.lock", LOCK);
    let (doc, out) = sample.json(COMMAND);
    assert_eq!(code(&out), 3, "{doc:#}");
    let why = doc["vulnerabilities"]["unknown"][0]["why"].as_str();
    assert_eq!(
        why,
        Some("the project is not in a git checkout, which says what its lockfiles are"),
        "{doc:#}"
    );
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

#[test]
fn a_run_ends_with_one_line_while_a_slow_refresh_goes_on() {
    let sample = Sample::command_without_repo();
    sample.write("Cargo.lock", LOCK);
    fastgate_base::test_git::git(sample.dir.path(), &["init", "-q"]);
    let osv = Osv::new();
    let web = record("GHSA-web1", Language::Rust, "web", "1.2.3", 1);
    osv.put(Language::Rust, web);
    let address = osv.serve();
    let run = || {
        sample.json_env(
            &["run"],
            &[("FASTGATE_ADVISORIES", &address), ("no_proxy", "127.0.0.1")],
        )
    };
    let slow = osv.hold();
    // The run is over while the server still answers nothing.
    let (doc, out) = run();
    assert_eq!(code(&out), 0, "a run keeps its own exit: {doc:#}");
    conforms(&sample, &["run"], &doc);
    let said = &doc["vulnerabilities"];
    assert_eq!(said["verdict"], "unknown", "{said}");
    let line = said["line"].as_str().expect("a line");
    assert!(
        line.contains("`fastgate vulnerabilities refresh`"),
        "{line}"
    );
    osv.wait_until_asked();
    drop(slow);

    // The refresh outlived the run: its turn ends once the list is here.
    let turn = sample
        .home
        .path()
        .join("fastgate/vulnerabilities/refresh.lock");
    let turn = std::fs::File::options()
        .write(true)
        .open(turn)
        .expect("its lock");
    turn.lock().expect("its end");
    drop(turn);
    osv.asked();
    let (doc, out) = run();
    assert_eq!(code(&out), 0);
    let line = "vulnerabilities: 1 finding: 1 high. `fastgate vulnerabilities` lists them";
    assert_eq!(doc["vulnerabilities"]["line"], line);
    assert_eq!(doc["vulnerabilities"]["findings"], json!({ "high": 1 }));
    let text = stdout(&sample.run(&["run"]));
    assert_eq!(text.matches(line).count(), 1, "{text}");
    let last = stdout(&sample.run(&["last"]));
    assert!(last.contains(line), "{last}");

    // A table that cannot be read is said, also where no finding would make a gate red.
    let folder = sample.home.path().join("fastgate/vulnerabilities");
    for file in std::fs::read_dir(&folder).expect("its folder").flatten() {
        if file.file_name().to_string_lossy().contains(".sqlite") {
            std::fs::write(file.path(), "no table").expect("broken");
        }
    }
    let (doc, out) = run();
    assert_eq!(code(&out), 0);
    assert_eq!(doc["vulnerabilities"]["verdict"], "unknown", "{doc:#}");
    assert!(doc["vulnerabilities"]["line"].is_string(), "{doc:#}");
}

#[test]
fn a_machine_that_checks_nothing_says_so_and_never_says_safe() {
    let (sample, osv, address) = project();
    let home = sample.home.path().join("fastgate");
    let off = "reserve: { disk-floor: 0KiB }\nvulnerabilities: { enabled: false }\n";
    std::fs::write(home.join("fastgate.yaml"), off).expect("the settings");
    // Settings of an older fastgate beside them only cost a warning.
    let _ = std::fs::remove_file(home.join("fastgate.toml"));
    let (doc, out) = sample.json(COMMAND);
    assert_eq!(code(&out), 3, "{doc:#}");
    conforms(&sample, COMMAND, &doc);
    assert_eq!(doc["vulnerabilities"]["unknown"][0]["about"], "off");
    let quiet = refresh(&sample, &address, &["--if-due"]);
    assert_eq!(code(&quiet), 0, "{}", stderr(&quiet));
    assert!(osv.asked().is_empty());
}

#[test]
fn a_refresh_in_a_folder_of_the_project_reads_the_lists_of_the_whole_checkout() {
    let (sample, _osv, address) = project();
    sample.write("src/lib.rs", "");
    let env = [
        ("FASTGATE_ADVISORIES", address.as_str()),
        ("no_proxy", "127.0.0.1"),
    ];
    let folder = sample.dir.path().join("src");
    let read = sample.run_in(&folder, &["vulnerabilities", "refresh"], &env);
    assert_eq!(code(&read), 0, "{}", stderr(&read));
    assert!(
        stdout(&read).contains("Rust: read 2 records"),
        "{}",
        stdout(&read)
    );
}
