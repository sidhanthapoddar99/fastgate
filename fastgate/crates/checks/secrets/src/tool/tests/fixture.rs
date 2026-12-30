use super::super::LIMIT;
use crate::{Base, Report, Secrets, run};
use fastgate_base::{executable::write_for_test, test_git::git};
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

pub(super) struct Project {
    _keep: tempfile::TempDir,
    pub(super) top: PathBuf,
    pub(super) root: PathBuf,
    pub(super) bin: PathBuf,
}

impl Project {
    pub(super) fn new() -> Self {
        let project = Self::unborn();
        fs::write(project.root.join("file"), "original\n").unwrap();
        fs::write(project.top.join(".gitignore"), "ignored\n").unwrap();
        git(&project.top, &["add", "-A"]);
        git(&project.top, &["commit", "-qm", "base"]);
        git(&project.top, &["checkout", "-qb", "topic"]);
        project
    }

    pub(super) fn unborn() -> Self {
        let keep = tempfile::tempdir().unwrap();
        let top = keep.path().join("repo");
        let root = top.join("sub[1]");
        let bin = keep.path().join("bin");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir(&bin).unwrap();
        git(&top, &["init", "-q", "-b", "main"]);
        Self {
            _keep: keep,
            top,
            root,
            bin,
        }
    }

    pub(super) fn tool(&self, end: &str) {
        let script = format!(
            r#"#!/bin/sh
set -eu
dir=${{0%/*}}
printf '%s\n' "$@" > "$dir/args"
/usr/bin/env | /usr/bin/sed -n 's/^\([A-Za-z_][A-Za-z0-9_]*\)=.*/\1/p' > "$dir/names"
LC_ALL=C /usr/bin/sed '/^+ghp_[a-zA-Z0-9]*$/d' > "$dir/input"
{end}
"#
        );
        write_for_test(&self.bin.join("betterleaks"), &script, 0o700);
    }

    pub(super) fn answer(&self, document: Value) {
        fs::write(self.bin.join("scan.awk"), include_str!("scan.awk")).unwrap();
        self.tool(
            r#"bytes=$(LC_ALL=C /usr/bin/awk -v fixed=1 -f "$dir/scan.awk" "$dir/input")
/usr/bin/sed "s/\"scan\":{/\"scan\":{\"bytes_scanned\":$bytes,/" "$dir/answer""#,
        );
        fs::write(self.bin.join("answer"), document.to_string()).unwrap();
    }

    pub(super) fn scanner(&self, mode: &str) {
        fs::write(self.bin.join("scan.awk"), include_str!("scan.awk")).unwrap();
        let script = format!(
            r#"#!/bin/sh
set -eu
dir=${{0%/*}}
printf x >> "$dir/calls"
calls=$(/bin/cat "$dir/calls")
case {mode}:"$calls" in
    fail-probe:xx|fail-retry:xxx) /bin/cat >/dev/null; exit 1 ;;
esac
export LC_ALL=C
exec /usr/bin/awk -v mode={mode} -v pass=${{#calls}} -f "$dir/scan.awk"
"#
        );
        write_for_test(&self.bin.join("betterleaks"), &script, 0o700);
    }

    pub(super) fn check(&self, rules: &Secrets) -> Report {
        self.scan(rules, Base::Landing(Some("main")), LIMIT)
    }

    pub(super) fn scan(&self, rules: &Secrets, base: Base<'_>, limit: Duration) -> Report {
        run(&self.root, rules, base, self.bin.as_os_str(), limit)
    }

    pub(super) fn read(&self, file: &str) -> String {
        fs::read_to_string(self.bin.join(file)).unwrap()
    }

    pub(super) fn commit(&self, text: &str) -> String {
        fs::write(self.root.join("file"), text).unwrap();
        git(&self.top, &["commit", "-qam", "change"]);
        git(&self.top, &["rev-parse", "HEAD"]).trim().to_owned()
    }

    pub(super) fn remote(&self, name: &str, commit: &str) {
        let target = format!("refs/remotes/origin/{name}");
        git(&self.top, &["update-ref", &target, commit]);
    }

    pub(super) fn origin_head(&self) {
        self.remote("main", "main");
        let target = "refs/remotes/origin/main";
        let args = ["symbolic-ref", "refs/remotes/origin/HEAD", target];
        git(&self.top, &args);
    }
}

pub(super) fn answer(findings: Vec<Value>) -> Value {
    json!({
        "schema_version": "1",
        "scan": {
            "betterleaks_version": "2.0.3",
            "state": "complete",
            "num_findings": findings.len(),
        },
        "findings": findings,
    })
}

pub(super) fn hit(path: &str, line: u32, sure: &str, digit: &str) -> Value {
    json!({
        "rule_id": "test-rule",
        "description": "A test key",
        "confidence": sure,
        "location": { "path": format!("sub[1]/{path}"), "start_line": line },
        "match": { "fingerprint": digit.repeat(64) }
    })
}
