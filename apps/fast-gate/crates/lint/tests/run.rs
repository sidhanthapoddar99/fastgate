//! A unit's run end to end, against a stand-in for Ruff: a shell script that prints Ruff's version
//! and a Ruff JSON report with one finding per file that holds the word `bad`, and records each
//! call's files, so a test sees which files the tool was given.

use fast_gate_lint::{Cache, Ctx, Mode, Status, Tool, Unit, run_all};
use std::fs;
use std::path::Path;
use std::time::Duration;

const FAKE_RUFF: &str = r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "ruff ${FAKE_VERSION:-0.17.6}"; exit 0; fi
shift 4
echo "$@" >> calls.log
out="" code=0
for f in "$@"; do
  if grep -q bad "$f"; then
    item="{\"code\":\"F401\",\"filename\":\"$f\",\"location\":{\"row\":1,\"column\":1},\"message\":\"bad\",\"fix\":null}"
    if [ -z "$out" ]; then out="$item"; else out="$out,$item"; fi
    code=1
  fi
done
echo "[$out]"
exit $code
"#;

struct Project {
    dir: tempfile::TempDir,
    cache: tempfile::TempDir,
}

impl Project {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp");
        let api = dir.path().join("api");
        fs::create_dir_all(api.join("pkg")).expect("mkdir");
        fs::write(api.join("fake-ruff.sh"), FAKE_RUFF).expect("script");
        fs::write(api.join("pyproject.toml"), "[tool.ruff]\n").expect("config");
        fs::write(api.join("pkg/a.py"), "x = 1\n").expect("a");
        fs::write(api.join("pkg/b.py"), "bad = 1\n").expect("b");
        Self {
            dir,
            cache: tempfile::tempdir().expect("cache"),
        }
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn files(&self) -> Vec<String> {
        [
            "api/fake-ruff.sh",
            "api/pyproject.toml",
            "api/pkg/a.py",
            "api/pkg/b.py",
        ]
        .map(str::to_owned)
        .to_vec()
    }

    fn calls(&self) -> String {
        fs::read_to_string(self.root().join("api/calls.log")).unwrap_or_default()
    }

    fn run(&self, version: &str) -> fast_gate_lint::UnitResult {
        let unit = Unit {
            name: "ruff-api".into(),
            tool: Tool::Ruff,
            root: "api".into(),
            paths: vec!["pkg".into()],
            launcher: vec!["sh".into(), "fake-ruff.sh".into()],
            version: version.into(),
            args: vec![],
        };
        let files = self.files();
        let cache = Cache::new(self.cache.path().to_path_buf());
        let ctx = Ctx {
            root: self.root(),
            project_files: &files,
            cache: Some(&cache),
            mode: Mode::Check,
            threads: 2,
            limit: Duration::from_secs(30),
        };
        run_all(std::slice::from_ref(&unit), ctx, 4).remove(0)
    }
}

#[test]
fn a_second_run_answers_unchanged_files_from_the_cache() {
    let p = Project::new();
    let first = p.run("0.17.6");
    assert_eq!(first.status, Status::Failed);
    assert_eq!((first.files, first.checked, first.cached), (2, 2, 0));
    assert_eq!(first.findings[0].file.as_deref(), Some("api/pkg/b.py"));
    assert_eq!(p.calls(), "pkg/a.py pkg/b.py\n");

    let second = p.run("0.17.6");
    assert_eq!((second.checked, second.cached), (0, 2));
    assert_eq!(second.findings, first.findings);
    assert_eq!(second.status, Status::Failed);
    assert_eq!(p.calls(), "pkg/a.py pkg/b.py\n", "no new call");
}

#[test]
fn a_changed_file_alone_is_checked_again_and_a_config_change_checks_all() {
    let p = Project::new();
    p.run("0.17.6");
    fs::write(p.root().join("api/pkg/b.py"), "fixed = 1\n").expect("edit");
    let after_edit = p.run("0.17.6");
    assert_eq!((after_edit.checked, after_edit.cached), (1, 1));
    assert_eq!(after_edit.status, Status::Passed);
    fs::write(
        p.root().join("api/pyproject.toml"),
        "[tool.ruff]\nline-length = 90\n",
    )
    .expect("config");
    let after_config = p.run("0.17.6");
    assert_eq!((after_config.checked, after_config.cached), (2, 0));
}

#[test]
fn a_version_other_than_the_pin_is_not_run() {
    let p = Project::new();
    let r = p.run("0.11.0");
    assert_eq!(r.status, Status::NotRun);
    assert_eq!(r.problems[0].code.id, "FG9003");
    assert_eq!(p.calls(), "", "the tool never ran");
}

#[test]
fn a_missing_tool_is_not_run() {
    let p = Project::new();
    fs::remove_file(p.root().join("api/fake-ruff.sh")).expect("remove");
    let r = p.run("0.17.6");
    assert_eq!(r.status, Status::NotRun);
    assert_eq!(
        r.problems[0].code.id, "FG9003",
        "sh runs, but prints no version"
    );
}
