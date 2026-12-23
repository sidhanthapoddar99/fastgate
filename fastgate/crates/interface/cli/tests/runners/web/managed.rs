//! A version manager starts Bun. A pass names the Bun that its tests ran with, so the key asks it as
//! the runner starts it, and a Bun that is not installed yet is installed before the key is made.

use super::{Project, TOOL};
use crate::common::{code, commit, write, write_script};
use serde_json::Value;
use std::path::Path;

const REPORT: &str = r#"<testsuites tests="1"><testsuite name="a.test.ts" file="a.test.ts" tests="1"><testcase name="adds" classname="" time="0.1" file="a.test.ts"/></testsuite></testsuites>"#;

/// A committed project whose `bun` runs `before` first, with its own folder in `$dir`.
fn managed(before: &str) -> Project {
    let project = Project::new("runner = 'bun'");
    write(project.bin.path(), "report", REPORT);
    project.ends(0, "a.test.ts:\n(pass) adds\n");
    let head = "dir=$(dirname \"$0\")\n";
    let script = TOOL.replacen(head, &format!("{head}{before}\n"), 1);
    write_script(&project.bin.path().join("bun"), &script);
    commit(project.sample.dir.path(), "web");
    project
}

fn runs(project: &Project, state: &str) -> Value {
    let (doc, exit) = project.run(&[]);
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(doc["targets"][0]["cache"]["state"], state, "{doc:#}");
    doc
}

fn installs(bin: &Path) -> usize {
    let log = std::fs::read_to_string(bin.join("installs"));
    log.unwrap_or_default().lines().count()
}

/// Mise starts nothing from a config file that nobody trusted, but for `CI=true`, which the runner
/// sets for every Bun.
#[test]
fn a_bun_that_starts_only_as_the_runner_starts_it_keeps_its_pass() {
    let project = managed("test \"$CI\" = true || { echo 'not trusted' >&2; exit 1; }");
    let doc = runs(&project, "fresh");
    assert!(!doc.to_string().contains("FG4026"), "{doc:#}");
    runs(&project, "reused");
}

const MISSING: &str = r#"if test ! -e "$dir/there"; then
  if test "$MISE_AUTO_INSTALL" = 0; then echo 'bun is not installed' >&2; exit 1; fi
  echo bun >> "$dir/installs"; touch "$dir/there"
fi"#;

#[test]
fn a_bun_that_is_not_installed_yet_is_installed_once_and_its_first_pass_is_stored() {
    let project = managed(MISSING);
    // These only look.
    for words in [&["plan", "web"][..], &["why", "web"], &["check"]] {
        let out = project.sample.kept_command().args(words).output();
        code(&out.expect("fastgate"));
        assert_eq!(installs(project.bin.path()), 0, "{words:?}");
    }
    let doc = runs(&project, "fresh");
    assert!(!doc.to_string().contains("FG4026"), "{doc:#}");
    assert_eq!(installs(project.bin.path()), 1);
    runs(&project, "reused");
    assert_eq!(installs(project.bin.path()), 1);
}

/// The run says once, for both targets, which tool gave no answer and what it said instead.
#[test]
fn a_bun_that_never_says_its_version_is_named_once() {
    let never = "test \"$*\" != --version || { echo \"${MISE_AUTO_INSTALL:-1}\" >> \"$dir/asked\"; echo 'no such tool' >&2; exit 1; }";
    let project = managed(never);
    let path = format!("{}:/usr/bin:/bin", project.bin.path().display());
    let target = |name| format!("[target.{name}]\nenv = {{ PATH = '{path}' }}\nrunner = 'bun'\n");
    let config = ["web", "other"].map(target).concat();
    project
        .sample
        .write("fastgate.toml", &crate::common::bounded(&config));
    commit(project.sample.dir.path(), "two targets");
    for (words, targets) in [(&[][..], 1), (&["other"], 2)] {
        let _ = std::fs::remove_file(project.bin.path().join("asked"));
        let (doc, exit) = project.run(words);
        assert_eq!(exit, 0, "{doc:#}");
        assert_eq!(doc["targets"].as_array().map(Vec::len), Some(targets));
        for target in doc["targets"].as_array().expect("targets") {
            let why = target["cache"]["why"].as_str().unwrap_or_default();
            assert!(why.contains("`bun --version` did not succeed"), "{doc:#}");
        }
        let all = doc["diagnostics"].as_array().expect("diagnostics");
        let told: Vec<_> = all.iter().filter(|d| d["code"] == "FG4026").collect();
        assert_eq!(told.len(), 1, "{doc:#}");
        let cause = told[0]["cause"].as_str().expect("a cause");
        assert!(cause.contains("`bun --version`"), "{cause}");
        assert!(cause.contains("no such tool"), "{cause}");
        let asked = project.told("asked");
        let starts = asked.lines().filter(|line| *line == "1").count();
        assert_eq!(starts, 1, "{targets} targets: {asked}");
    }
}
