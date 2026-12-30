//! A private search path keeps these checks independent of tools installed on the computer.

use crate::common::{Sample, code, commit, conforms, stderr, stdout, write_script};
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

fn key() -> String {
    format!("ghp_{}", "aB3d".repeat(9))
}

fn hit(sure: &str, line: u32, digit: &str) -> Value {
    json!({
        "rule_id": "github-pat",
        "description": "A sample key",
        "confidence": sure,
        "location": { "path": "src/lib.rs", "start_line": line },
        "match": { "fingerprint": digit.repeat(64), "value": key(), "full": key() },
        "context": key(), "captures": [key()]
    })
}

fn answer(bin: &tempfile::TempDir, findings: &[Value]) {
    let output = json!({
        "schema_version": "1",
        "scan": {
            "state": "complete", "num_findings": findings.len(), "betterleaks_version": "2.0.3"
        },
        "findings": findings
    });
    let script = format!(
        "#!/bin/sh\ncat >/dev/null\n: > \"$0.ran\"\necho '{}' >&2\necho '{output}'\n",
        key()
    );
    write_script(&bin.path().join("betterleaks"), &script);
}

fn no_key(bytes: &[u8]) {
    let key = key();
    assert!(!bytes.windows(key.len()).any(|word| word == key.as_bytes()));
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
            let (doc, out) = sample.json_env(&["gate"], &env(bin));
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
                conforms(&sample, &["gate"], &doc);
            }
        }
    }
}
