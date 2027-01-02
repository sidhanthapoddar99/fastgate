//! A private search path keeps these checks independent of tools installed on the computer.

use crate::common::{Sample, code, commit, conforms, git, stderr, stdout, write_script};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::Output;

const MAIN: &str = ".fastgate/fastgate.yaml";
const CHECK: &[&str] = &["secrets"];

fn settings(sample: &Sample, level: &str, more: &str) {
    let gate = "gate: { without: [lint, typecheck] }\nmerge: { into: main }\n";
    let main = format!("{gate}secrets:\n  level: {level}\n{more}");
    sample.write(MAIN, &main);
}

fn tools() -> tempfile::TempDir {
    let bin = tempfile::tempdir().unwrap();
    let cwd = std::env::current_dir().unwrap();
    let path = std::env::var_os("PATH").unwrap();
    // A gate without `busctl` takes the computer for one without systemd and refuses.
    let needed = [
        "git",
        "true",
        "sh",
        "cat",
        "busctl",
        "systemctl",
        "systemd-run",
    ];
    for name in needed {
        if let Some(file) = fastgate_base::executable::which(&cwd, &path, name) {
            std::os::unix::fs::symlink(file, bin.path().join(name)).unwrap();
        }
    }
    bin
}

fn env(bin: &tempfile::TempDir) -> [(&str, &str); 1] {
    [("PATH", bin.path().to_str().unwrap())]
}

fn hit(sure: &str, line: u32, digit: &str) -> Value {
    json!({
        "rule_id": "github-pat",
        "description": "A sample key",
        "confidence": sure,
        "location": { "path": "src/lib.rs", "start_line": line },
        "match": { "fingerprint": digit.repeat(64), "value": "$key", "context": "$key" },
        "captures": ["$key"]
    })
}

fn stand_in(bin: &tempfile::TempDir, body: &str) {
    let counter = include_str!("../../../../checks/secrets/src/tool/tests/scan.awk");
    fs::write(bin.path().join("betterleaks.awk"), counter).unwrap();
    let script = format!("#!/bin/sh\nset -eu\nexport LC_ALL=C\nprintf x >> \"$0.ran\"\n{body}\n");
    write_script(&bin.path().join("betterleaks"), &script);
}

fn answer(bin: &tempfile::TempDir, findings: &[Value]) {
    let output = json!({
        "schema_version": "1",
        "scan": {
            "state": "complete", "num_findings": findings.len(), "betterleaks_version": "2.0.3",
            "bytes_scanned": "$bytes"
        },
        "findings": findings
    });
    let output = output.to_string().replace("\"$bytes\"", "$bytes");
    let output = output.replace('"', "\\\"");
    let tail = "aB3d".repeat(9);
    let body = format!(
        r#"bytes=$(/usr/bin/awk -v fixed=1 -f "$0.awk")
key=ghp_'{tail}'
echo "$key" >&2
printf '%s\n' "{output}""#
    );
    stand_in(bin, &body);
}

fn scanner(mode: &str) -> tempfile::TempDir {
    let bin = tools();
    let body = format!(
        r#"calls=$(cat "$0.ran")
exec /usr/bin/awk -v mode={mode} -v pass=${{#calls}} -f "$0.awk""#
    );
    stand_in(&bin, &body);
    bin
}

fn no_key(bytes: &[u8]) {
    // Neither the fixture key nor a key used to check a name may reach the output.
    assert!(!bytes.windows(4).any(|word| word == b"ghp_"));
}

fn private(folder: &Path) {
    for file in fs::read_dir(folder).unwrap() {
        let file = file.unwrap();
        let kind = file.file_type().unwrap();
        if kind.is_dir() {
            private(&file.path());
        } else if kind.is_file() {
            no_key(&fs::read(file.path()).unwrap());
        }
    }
}

fn checked(out: &Output, exit: i32) -> String {
    no_key(&out.stdout);
    no_key(&out.stderr);
    assert_eq!(code(out), exit, "{}{}", stdout(out), stderr(out));
    stdout(out)
}

#[test]
fn a_check_by_hand_needs_no_project_but_respects_a_broken_one() {
    let sample = Sample::new();
    let bin = tools();
    let args = &["secrets", "--base", "main"];
    fs::remove_dir_all(sample.dir.path().join(".fastgate")).unwrap();
    let missing = checked(&sample.run_env(args, &env(&bin)), 3);
    assert!(missing.starts_with("Not checked."), "{missing}");
    assert!(!missing.contains("No leaked key"));
    for part in [
        "Betterleaks is not installed, so nobody looked for keys.",
        "mise use betterleaks@2",
        "brew install --cask betterleaks/tap/betterleaks",
        "pip install betterleaks-cli",
    ] {
        assert!(missing.contains(part), "{missing}");
    }
    answer(&bin, &[]);
    let text = checked(&sample.run_env(args, &env(&bin)), 0);
    assert!(text.contains("No leaked key in your change."), "{text}");
    sample.write(".env.local", "");
    let closed = checked(&sample.run_env(args, &env(&bin)), 3);
    assert!(closed.starts_with("Checked only in part."), "{closed}");
    assert!(closed.contains(".env.local") && !closed.contains("No leaked key"));
    let (doc, out) = sample.json_env(args, &env(&bin));
    checked(&out, 3);
    conforms(&sample, CHECK, &doc);
    assert_eq!(doc["secrets"]["closed"], json!([".env.local"]));
    assert_eq!(doc["secrets"]["verdict"], "unknown");
    let way = doc["secrets"]["unknown"]["way_out"].as_str().unwrap();
    assert!(closed.contains(way));
    sample.write(MAIN, "secrets: { level: sometimes }\n");
    checked(&sample.run_env(args, &env(&bin)), 2);
}

fn one_block_after_the_findings(text: &str) {
    let header = "secrets:\n  accept:\n";
    assert_eq!(text.matches(header).count(), 1);
    let (findings, block) = text.split_once(header).unwrap();
    assert!(findings.contains("src/lib.rs:9") && findings.contains("Binary: image.bin"));
    assert!(!findings.contains("fingerprint:"));
    assert_eq!(block.matches("fingerprint:").count(), 2);
    assert_eq!(block.matches("reason:\n").count(), 2);
    for line in [8, 9] {
        assert!(block.contains(&format!("# src/lib.rs:{line}, not committed")));
    }
}

fn only_the_open_finding(text: &str) {
    let where_seen = "src/lib.rs:8  github-pat, high confidence, not committed";
    assert!(text.contains(where_seen));
    assert!(text.contains("environment or a secret store"));
    assert!(text.contains("fingerprint: ") && text.contains("reason:\n"));
    assert!(!text.contains("src/lib.rs:9"));
    assert!(text.contains("1 binary file") && !text.contains("image.bin"));
}

#[test]
fn a_finding_shows_its_fingerprint_and_never_the_key() {
    let sample = Sample::new();
    let bin = tools();
    answer(&bin, &[hit("high", 8, "a"), hit("medium", 9, "b")]);
    sample.write("src/lib.rs", "a sample\n");
    sample.write("image.bin", "a\0b");
    settings(&sample, "hint", "");
    only_the_open_finding(&checked(&sample.run_env(CHECK, &env(&bin)), 0));
    settings(&sample, "fail", "");
    let all = sample.run_env(&["secrets", "--all"], &env(&bin));
    one_block_after_the_findings(&checked(&all, 1));
    let (doc, out) = sample.json_env(CHECK, &env(&bin));
    checked(&out, 1);
    conforms(&sample, CHECK, &doc);
    let report = &doc["secrets"];
    assert_eq!(report["verdict"], "red");
    assert_eq!(report["less_sure_count"], 1);
    assert_eq!(report["less_sure"], json!([]));
    assert_eq!(report["binary_count"], 1);
    assert_eq!(report["binary"], json!([]));
    let id = "a".repeat(64);
    assert_eq!(report["findings"][0]["fingerprint"], id);
    assert_eq!(report["findings"][0]["place"], json!({ "in": "files" }));
    let accept = format!("  accept: [{{ fingerprint: {id}, reason: made up }}]\n");
    settings(&sample, "fail", &accept);
    let text = checked(&sample.run_env(CHECK, &env(&bin)), 0);
    assert!(text.contains("Accepted because made up"), "{text}");
    assert!(!text.contains("fingerprint:"));
    let (all, out) = sample.json_env(&["secrets", "--all"], &env(&bin));
    checked(&out, 0);
    conforms(&sample, CHECK, &all);
    assert_eq!(all["secrets"]["accepted"][0]["reason"], "made up");
    assert_eq!(all["secrets"]["less_sure"][0]["line"], 9);
    assert_eq!(all["secrets"]["binary"], json!(["image.bin"]));
    private(&sample.home.path().join("fastgate"));
}

#[test]
fn the_machine_status_names_the_place_and_never_the_key() {
    let sample = Sample::new();
    let bin = tools();
    answer(&bin, &[hit("high", 8, "a")]);
    sample.write("src/lib.rs", "a sample\n");
    settings(&sample, "hint", "");
    checked(&sample.run_env(CHECK, &env(&bin)), 0);
    let (doc, out) = sample.json(&["status", "--machine"]);
    checked(&out, 0);
    conforms(&sample, &["status"], &doc);
    let found = &doc["status"]["secrets"]["checkouts"][0]["findings"][0];
    assert_eq!(found["location"], "src/lib.rs:8");
    assert_eq!(found["place"], "not committed");
}

#[test]
fn a_file_left_out_under_both_names_is_listed_and_counted_in_the_gate() {
    let sample = Sample::new();
    settings(&sample, "hint", "");
    commit(sample.dir.path(), "the shared gate settings");
    sample.write("example.omit", "a sample\n");
    let summary = "1 file that Betterleaks left out was not looked at.";
    let text = checked(&sample.run_env(CHECK, &env(&scanner("plain"))), 0);
    assert!(text.contains(summary), "{text}");
    assert!(!text.contains("No leaked key"));
    assert!(text.contains("    Left out by Betterleaks: example.omit"));
    let (doc, out) = sample.json_env(CHECK, &env(&scanner("plain")));
    checked(&out, 0);
    conforms(&sample, CHECK, &doc);
    assert_eq!(doc["secrets"]["verdict"], "passed");
    assert_eq!(doc["secrets"]["left_out"], json!(["example.omit"]));
    // Without a file on disk to test, the gate's exit depends on this check alone.
    git(sample.dir.path(), &["checkout", "-qb", "topic"]);
    commit(sample.dir.path(), "add the file");
    git(sample.dir.path(), &["rm", "-q", "example.omit"]);
    git(sample.dir.path(), &["commit", "-qm", "remove the file"]);
    let (gate, out) = sample.json_env(&["run", "--delta", "HEAD"], &env(&scanner("plain")));
    checked(&out, 0);
    conforms(&sample, &["run"], &gate);
    let report = &gate["secrets"];
    assert_eq!(report["verdict"], "passed");
    assert_eq!(report["left_out"], 1);
    let line = report["line"].as_str().unwrap();
    assert!(line.contains(summary) && line.contains("fastgate secrets --all"));
    assert!(!line.contains("No leaked key"));
}

#[test]
fn missing_bytes_that_no_name_explains_make_the_check_incomplete() {
    let sample = Sample::new();
    settings(&sample, "hint", "");
    sample.write("example.txt", "first\ndetect this line\n");
    let out = sample.run_env(CHECK, &env(&scanner("content")));
    let text = checked(&out, 3);
    assert!(text.contains("Checked only in part."), "{text}");
    assert!(!text.contains("No leaked key") && !stderr(&out).contains("No leaked key"));
}

#[test]
fn a_placeholder_is_counted_and_explained_without_failing_the_gate() {
    let sample = Sample::new();
    let bin = tools();
    settings(&sample, "fail", "");
    commit(sample.dir.path(), "check for keys");
    let value = ["YOUR", "ACCESS", "TOKEN"].join("_");
    let mut found = hit("high", 1, "a");
    found["match"]["value"] = json!(value);
    found["match"]["context"] = json!(format!("$key {value}"));
    answer(&bin, &[found]);
    let (doc, out) = sample.json_env(CHECK, &env(&bin));
    assert_eq!(code(&out), 0);
    no_key(&out.stdout);
    assert_eq!(doc["secrets"]["less_sure_count"], 1);
    assert_eq!(doc["secrets"]["less_sure"][0]["path"], "src/lib.rs");
    let usual = sample.run_env(&["secrets"], &env(&bin));
    no_key(&usual.stdout);
    assert!(stdout(&usual).contains("No whole key: src/lib.rs:1"));
    let all = sample.run_env(&["secrets", "--all"], &env(&bin));
    assert_eq!(code(&all), 0);
    no_key(&all.stdout);
    no_key(&all.stderr);
    let text = stdout(&all);
    assert!(text.contains("src/lib.rs:1  ") && text.contains("No whole key: src/lib.rs:1"));
    assert!(!text.contains(&value) && !stderr(&all).contains(&value));
    let (gate, out) = sample.json_env(&["run", "--delta", "HEAD"], &env(&bin));
    assert_eq!(code(&out), 0);
    assert_eq!(gate["secrets"]["less_sure"], 1);
    assert_eq!(gate["secrets"]["verdict"], "passed");
}

#[test]
fn a_gate_checks_only_when_enabled_and_only_fail_changes_its_exit() {
    let missing = tools();
    let found = tools();
    answer(&found, &[hit("high", 1, "c")]);
    let exits = [("off", 0, 0), ("hint", 0, 0), ("fail", 1, 3)];
    for (level, hit_exit, missing_exit) in exits {
        let sample = Sample::new();
        settings(&sample, level, "");
        commit(sample.dir.path(), "the shared gate settings");
        for (bin, exit, count) in [(&found, hit_exit, 1), (&missing, missing_exit, 0)] {
            let (doc, out) = sample.json_env(&["run", "--delta", "HEAD"], &env(bin));
            checked(&out, exit);
            let report = &doc["secrets"];
            if level == "off" {
                assert!(report.is_null(), "{doc}");
                assert!(!found.path().join("betterleaks.ran").exists());
                continue;
            }
            assert_eq!(report["findings"], count, "{doc}");
            let verdict = match (count, level) {
                (0, _) => "unknown",
                (_, "fail") => "red",
                _ => "passed",
            };
            assert_eq!(report["verdict"], verdict, "{doc}");
            let line = report["line"].as_str().unwrap();
            assert_eq!(line.lines().count(), 1);
            assert!(line.starts_with("secrets: "));
            assert_eq!(line.contains("not installed"), count == 0);
            assert!(!doc.to_string().contains(&"c".repeat(64)));
            if level == "fail" {
                conforms(&sample, &["run"], &doc);
            }
        }
    }
}
