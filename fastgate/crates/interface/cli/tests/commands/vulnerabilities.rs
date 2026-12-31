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

fn source(address: &str) -> [(&str, &str); 2] {
    [("FASTGATE_ADVISORIES", address), ("no_proxy", "127.0.0.1")]
}

fn refresh(sample: &Sample, address: &str, more: &[&str]) -> std::process::Output {
    let args = [&["vulnerabilities", "refresh"], more].concat();
    sample.run_env(&args, &source(address))
}

#[track_caller]
fn sections(text: &str) -> (&str, &str) {
    let (steps, findings) = text
        .split_once("\nFindings:\n")
        .unwrap_or_else(|| panic!("expected steps before findings in: {text}"));
    assert!(steps.starts_with("Checked "), "{steps}");
    let heading = "What to do, the most urgent first:";
    assert!(steps.contains(heading), "{steps}");
    (steps, findings)
}

#[track_caller]
fn includes(text: &str, parts: &[&str]) {
    for &part in parts {
        assert!(text.contains(part), "no `{part}` in: {text}");
    }
}

#[test]
fn a_project_is_unknown_until_a_refresh_which_names_no_package() {
    let (sample, osv, address) = project();
    let before = sample.run(COMMAND);
    assert_eq!(code(&before), 3, "{}", stdout(&before));
    assert!(!stdout(&before).contains("What to do"));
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
fn steps_come_before_the_findings_and_all_changes_only_the_findings() {
    let (sample, osv, address) = project();
    assert_eq!(code(&refresh(&sample, &address, &[])), 0);
    osv.asked();
    let after = sample.run(&["vulns"]);
    let text = stdout(&after);
    assert_eq!(code(&after), 0, "no finding is red without a rule: {text}");
    let (steps, findings) = sections(&text);
    let expected = [
        "1 finding: 1 high",
        "1. Update 1 package in Cargo.lock: ends 1 finding, high\n     cargo update web@1.2.0",
        "Another package's range can hold one back",
    ];
    includes(steps, &expected);
    let listed = ["web 1.2.0 → 1.2.3", "GHSA-web1", "1 record more"];
    includes(findings, &listed);
    assert!(!text.contains("RUSTSEC-2026-0002"), "{text}");
    let all = stdout(&sample.run(&["vulnerabilities", "--all"]));
    assert_eq!(sections(&all).0, steps);
    assert!(all.contains("notice  old 1.0.0"), "{all}");

    let (doc, out) = sample.json(COMMAND);
    assert_eq!(code(&out), 0);
    conforms(&sample, COMMAND, &doc);
    let found = &doc["vulnerabilities"]["findings"][0];
    assert_eq!(found["ids"], json!(["GHSA-web1", "CVE-2026-1"]));
    let steps = doc["vulnerabilities"]["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 1, "the notice needs no step");
    assert_eq!(steps[0]["act"], "update");
    assert_eq!(steps[0]["command"], "cargo update web@1.2.0");
    assert_eq!(steps[0]["packages"][0]["to"], "1.2.3");
    assert!(osv.asked().is_empty(), "a check never asks");
}

#[test]
fn steps_name_the_folder_for_a_command_or_the_versions_to_write() {
    let (sample, osv, address) = project();
    sample.write("web/Cargo.lock", LOCK);
    sample.write("requirements.txt", "one==1.0.0\ntwo==1.0.0\nbig==1.0.0\n");
    let python = Language::Python;
    for (name, to) in [("one", "1.0.1"), ("two", "1.1.0"), ("big", "2.0.0")] {
        let item = record(&format!("GHSA-{name}"), python, name, to, 1);
        osv.put(python, item);
    }
    assert_eq!(code(&refresh(&sample, &address, &[])), 0);
    let out = sample.run(COMMAND);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = stdout(&out);
    let (steps, _) = sections(&text);
    let expected = [
        "in web: cargo update web@1.2.0",
        "Update 2 packages in requirements.txt: ends 2 findings, the worst high",
        "one 1.0.0 → 1.0.1\n     two 1.0.0 → 1.1.0",
        "Raise the package that asks for big in requirements.txt",
        "big 1.0.0 has to become 2.0.0 or later",
    ];
    includes(steps, &expected);
    assert_eq!(steps.matches("Another package's range").count(), 1);
}

#[test]
fn without_an_update_the_steps_say_what_to_remove_raise_or_wait_for() {
    let (sample, osv, address) = project();
    let rule = "id: fixture\nvulnerabilities: { fail-on: high }\n";
    sample.write(".fastgate/fastgate.yaml", rule);
    let rust = Language::Rust;
    osv.put(rust, record("GHSA-web1", rust, "web", "2.0.0", 1));
    osv.put(rust, record("MAL-1", rust, "old", "1.1.0", 2));
    let mut wait = record("GHSA-web2", rust, "web", "2.0.0", 3);
    wait["database_specific"] = json!({});
    wait["affected"][0]["ranges"][0]["events"] = json!([{ "introduced": "0" }]);
    osv.put(rust, wait);
    assert_eq!(code(&refresh(&sample, &address, &[])), 0);
    let out = sample.run(COMMAND);
    let text = stdout(&out);
    assert_eq!(code(&out), 1, "{text}");
    let (steps, _) = sections(&text);
    let expected = [
        "Remove old 1.0.0 in Cargo.lock: ends 1 finding, critical, red",
        "it was published to do harm",
        "Raise web in Cargo.lock: ends 1 finding, high, red",
        "web 1.2.0 has to become 2.0.0 or later",
        "No fix yet for web 1.2.0 in Cargo.lock: 1 finding of unknown severity",
        "accept it with a reason and a day, or use another package",
    ];
    includes(steps, &expected);
    assert!(!steps.contains("after the update"), "{steps}");
}

const WORKFLOW: &str = "\
on: push
jobs:
  test:
    container: alpine:3
    steps:
      - uses: taken/over@v45
      - uses: taken/over@v46
      - uses: own/safe@v1.0.0
      - run: npm install -g some-tool
";

/// The list of CI steps, with a step that somebody took over until 46.0.1.
fn put_ci(osv: &Osv) {
    let ci = Language::GithubActions;
    osv.put(ci, record("GHSA-step", ci, "Taken/over", "46.0.1", 1));
}

#[test]
fn a_ci_step_is_a_finding_with_its_line_and_a_loose_tag_is_only_named() {
    let (sample, osv, address) = project();
    sample.write(".github/workflows/ci.yml", WORKFLOW);
    put_ci(&osv);
    assert_eq!(code(&refresh(&sample, &address, &[])), 0);
    let out = sample.run(COMMAND);
    let text = stdout(&out);
    assert_eq!(code(&out), 0, "{text}");
    let (steps, findings) = sections(&text);
    let expected = [
        "2 packages in 1 lockfile and 3 steps in 1 CI file: 2 findings: 2 high; \
         not known for 1 loose version.",
        "Not looked at: 1 image, 1 install in scripts.",
        "Raise taken/over in .github/workflows/ci.yml: ends 1 finding, high",
        "taken/over v45 (every 45.x) has to become v46.0.1 or later, line 6",
    ];
    includes(steps, &expected);
    let listed = [
        "high  taken/over v45 (every 45.x) → v46.0.1",
        ".github/workflows/ci.yml, line 6",
        "not known  taken/over v46 (every 46.x): only some of those are affected",
        ".github/workflows/ci.yml, line 7",
    ];
    includes(findings, &listed);

    let (doc, out) = sample.json(COMMAND);
    assert_eq!(code(&out), 0);
    conforms(&sample, COMMAND, &doc);
    let said = &doc["vulnerabilities"];
    assert_eq!(said["unknown"], json!([]));
    assert_eq!(said["unread"]["images"], 1);
    let of = |version: &str| {
        let mut all = said["findings"].as_array().unwrap().iter();
        all.find(|found| found["version"] == version).unwrap()
    };
    assert_eq!(of("v45")["certain"], true);
    assert_eq!(of("v45")["lines"], json!([6]));
    assert_eq!((&of("v46")["certain"], &of("v46")["given"]), (&json!(false), &json!("start")));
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

fn run_during_refresh(sample: &Sample, osv: &Osv, address: &str) {
    let slow = osv.hold();
    // The run is over while the server still answers nothing.
    let (doc, out) = sample.json_env(&["run"], &source(address));
    assert_eq!(code(&out), 0, "a run keeps its own exit: {doc:#}");
    conforms(sample, &["run"], &doc);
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
    run_during_refresh(&sample, &osv, &address);
    let run = || sample.json_env(&["run"], &source(&address));
    let (doc, out) = run();
    assert_eq!(code(&out), 0);
    let line = "vulnerabilities: 1 finding: 1 high; 1 ends with an update. \
                `fastgate vulnerabilities` lists them";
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
    let (doc, out) = sample.json(COMMAND);
    assert_eq!(code(&out), 3, "{doc:#}");
    conforms(&sample, COMMAND, &doc);
    assert_eq!(doc["vulnerabilities"]["unknown"][0]["about"], "off");
    assert_eq!(doc["vulnerabilities"]["steps"], json!([]));
    let quiet = refresh(&sample, &address, &["--if-due"]);
    assert_eq!(code(&quiet), 0, "{}", stderr(&quiet));
    assert!(osv.asked().is_empty());
}

#[test]
fn a_refresh_in_a_folder_of_the_project_reads_the_lists_of_the_whole_checkout() {
    let (sample, _osv, address) = project();
    sample.write("src/lib.rs", "");
    let env = source(&address);
    let folder = sample.dir.path().join("src");
    let read = sample.run_in(&folder, &["vulnerabilities", "refresh"], &env);
    assert_eq!(code(&read), 0, "{}", stderr(&read));
    assert!(
        stdout(&read).contains("Rust: read 2 records"),
        "{}",
        stdout(&read)
    );
}
