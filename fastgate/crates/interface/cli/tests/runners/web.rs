//! The Vitest, Jest and Bun runners through the CLI. A stand-in program writes the report that the
//! test gives it, so these tests need no JavaScript tool. `real` runs the tools themselves.

use crate::common::{LIGHT_JOBS, Sample, code, git_command, write, write_script};
use serde_json::Value;
use std::path::PathBuf;

mod bun;
mod crashed;
mod keyed;
mod lease;
mod managed;
mod near;
mod real;
mod said;
mod width;

/// Says its version, or writes what it was called with, and the report and the exit that the test prepared.
const TOOL: &str = r#"#!/bin/sh
dir=$(dirname "$0")
test "$*" != --version || { echo v24.0.0; exit; }
printf '%s\n' "$@" > "$dir/args"
env > "$dir/env"
for word; do
  case $word in --reporter-outfile=*) FASTGATE_EVENTS=${word#*=} ;; esac
done
cat "$dir/stderr" >&2
cat "$dir/header"
test ! -s "$dir/report" || cat "$dir/report" > "$FASTGATE_EVENTS"
test ! -e "$dir/hangs" || exec sleep 60
exit "$(cat "$dir/exit")"
"#;

/// A project whose `node` and `bun` are the stand-in.
struct Project {
    sample: Sample,
    bin: tempfile::TempDir,
}

/// The file of the boundary `app` with these `paths`. It ends with `groups`, a line for each group of
/// tests, and what else the boundary has.
fn boundary(paths: &str, groups: &str) -> String {
    format!(
        "language: typescript\npaths: [{paths}]\nlint: false\nformat: false\ntypecheck: false\n\
         test:\n{groups}"
    )
}

/// Every file of the checkout.
const ALL: &str = "'**'";

impl Project {
    /// One whose only check, `app.web`, has these keys. Its boundary holds the whole checkout.
    fn new(keys: &str) -> Self {
        Self::of(ALL, keys)
    }

    /// The same with other `paths` of the boundary.
    fn of(paths: &str, keys: &str) -> Self {
        let sample = Sample::new();
        let bin = tempfile::tempdir().expect("a folder for the stand-in");
        for name in ["node", "bun"] {
            write_script(&bin.path().join(name), TOOL);
        }
        sample.write(".gitignore", "node_modules\n.git-fixture-home/\n/logs/\n");
        sample.write("a.test.ts", "");
        for (name, version) in [("vitest", "5.1.2"), ("jest", "30.5.2")] {
            let package = format!(r#"{{"version":"{version}","bin":"./{name}.mjs"}}"#);
            sample.write(&format!("node_modules/{name}/package.json"), &package);
        }
        let project = Self { sample, bin };
        project.config(paths, &project.group("web", keys));
        project.ends(0, "");
        write(
            project.bin.path(),
            "header",
            "bun test v1.4.5 (abc) 2x PARALLEL\n",
        );
        project
    }

    /// The line of the group `name` with these keys, whose tools are the stand-in.
    fn group(&self, name: &str, keys: &str) -> String {
        let bin = self.bin.path().display();
        format!("  {name}: {{ env: {{ PATH: '{bin}:/usr/bin:/bin' }}, {keys} }}\n")
    }

    /// Writes the config anew, with one boundary.
    fn config(&self, paths: &str, groups: &str) {
        let app = boundary(paths, groups);
        self.sample.config(&[("boundaries/app.yaml", &app)]);
    }

    /// What the stand-in prints to its error stream, and its exit.
    fn ends(&self, exit: i32, stderr: &str) {
        write(self.bin.path(), "exit", &exit.to_string());
        write(self.bin.path(), "stderr", stderr);
    }

    /// The events of a whole run: these lines between a start and an end.
    fn reports(&self, lines: &[&str]) {
        let start = r#"{"t":"start","v":1,"tool":"vitest","version":"5.1.2","root":"/r"}"#;
        let end = format!(r#"{{"t":"end","lines":{},"left":0}}"#, lines.len() + 1);
        let text = [&[start], lines, &[&end], &[""]].concat().join("\n");
        write(self.bin.path(), "report", &text);
    }

    /// The tool ends after it wrote so many lines of its report.
    fn cut_after(&self, lines: usize) {
        let report = self.told("report");
        let begun: String = report.split_inclusive('\n').take(lines).collect();
        write(self.bin.path(), "report", &begun);
    }

    fn run(&self, args: &[&str]) -> (Value, i32) {
        let args = [&["run", "app.web"], args].concat();
        let (doc, out) = self.sample.json_env(&args, &[LIGHT_JOBS]);
        (doc, code(&out))
    }

    fn told(&self, name: &str) -> String {
        std::fs::read_to_string(self.bin.path().join(name)).expect("the stand-in ran")
    }
}

fn case(name: &str, outcome: &str, attempts: u32) -> String {
    format!(
        r#"{{"t":"case","file":"a.test.ts","name":"{name}","outcome":"{outcome}","ms":1.5,"attempts":{attempts}}}"#
    )
}

#[track_caller]
fn says(doc: &Value, code: &str, text: &str) {
    let all = doc["diagnostics"].as_array().expect("diagnostics");
    let found = all
        .iter()
        .any(|d| d["code"] == code && d.to_string().contains(text));
    assert!(found, "no {code} with `{text}`: {doc:#}");
}

#[test]
fn vitest_runs_once_on_the_granted_width_and_leaves_the_checkout_alone() {
    let project = Project::new("tool: vitest, files: [a.test.ts], flags: ['--config=c.ts']");
    project.sample.machine("cpu=2");
    git_command(project.sample.dir.path(), &["add", "-A"])
        .status()
        .expect("git add");
    git_command(project.sample.dir.path(), &["commit", "-qm", "web"])
        .status()
        .expect("git commit");
    let (adds, skips) = (
        case("math > adds", "passed", 1),
        case("later", "skipped", 1),
    );
    project.reports(&[&adds, &skips]);
    let before = crate::common::build_notes::own_names(project.sample.dir.path(), &[]);
    let (doc, exit) = project.run(&[]);
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(
        (&doc["cases"]["passed"], &doc["cases"]["skipped"]),
        (&1.into(), &1.into()),
        "{doc:#}"
    );
    assert_eq!(doc["targets"][0]["tool"], "vitest 5.1.2", "{doc:#}");
    // Recording is a trial that a project turns on, so the tool starts without the recorder.
    let args: Vec<_> = project.told("args").lines().map(str::to_owned).collect();
    assert!(!args.iter().any(|arg| arg == "--require"), "{args:?}");
    assert!(
        args[0].ends_with("node_modules/vitest/./vitest.mjs"),
        "{args:?}"
    );
    assert_eq!(args[1..3], ["run", "a.test.ts"]);
    assert!(
        args[3].starts_with("--reporter=/") && args[3].ends_with("vitest.mjs"),
        "{args:?}"
    );
    assert_eq!(
        args[4..],
        [
            "--reporter=default",
            "--maxWorkers=2",
            "--allowOnly=false",
            "--config=c.ts"
        ]
    );
    let own = crate::common::build_notes::own_names(project.sample.dir.path(), &[]);
    assert_eq!(own, before, "no file of fastgate's own in the project");
    let status = git_command(project.sample.dir.path(), &["status", "--porcelain"]).output();
    assert_eq!(
        String::from_utf8(status.expect("git status").stdout).unwrap(),
        ""
    );
}

#[test]
fn jest_keeps_its_cache_in_the_home_and_writes_no_snapshot() {
    let project = Project::new("tool: jest, parallel: false");
    project.reports(&[&case("a", "passed", 1)]);
    let (doc, exit) = project.run(&[]);
    assert_eq!(exit, 0, "{doc:#}");
    let args = project.told("args");
    for word in [
        "--maxWorkers=1",
        "--ci",
        "--watchman=false",
        "--reporters=default",
    ] {
        assert!(args.lines().any(|arg| arg == word), "{word}: {args}");
    }
    let home = project.sample.home.path().join("fastgate/cache");
    let cache = args
        .lines()
        .find_map(|arg| arg.strip_prefix("--cacheDirectory="));
    let cache = PathBuf::from(cache.expect("a cache folder"));
    assert!(
        cache.starts_with(home) && cache.ends_with("jest"),
        "{cache:?}"
    );
    assert!(!args.contains("--no-cache"));
    project.run(&["--no-cache"]);
    assert!(project.told("args").contains("--no-cache"));
}

#[test]
fn a_report_that_is_cut_off_or_disagrees_is_no_pass() {
    let project = Project::new("tool: vitest");
    project.reports(&[
        &case("a", "passed", 1),
        r#"{"t":"begin","file":"a.test.ts","name":"b"}"#,
    ]);
    let whole = project.told("report");
    let cut: String = whole
        .lines()
        .take(3)
        .map(|line| format!("{line}\n"))
        .collect();
    let other = whole.replace(r#""lines":3"#, r#""lines":4"#);
    for (report, why) in [
        (cut.as_str(), "a.test.ts b"),
        (&other, "it has 3 lines and says 4"),
        ("", "stopped before it reported its end"),
    ] {
        write(project.bin.path(), "report", report);
        let (doc, exit) = project.run(&[]);
        assert_eq!(exit, 3, "{doc:#}");
        says(&doc, "FG6021", why);
        let kept = doc["cases"]["passed"].as_u64().unwrap();
        assert_eq!(
            kept,
            u64::from(!report.is_empty()),
            "the case that ended: {doc:#}"
        );
    }
    project.reports(&[&case("a", "passed", 1)]);
    project.ends(1, "");
    assert_eq!(
        project.run(&[]).1,
        3,
        "a failing exit that no case explains"
    );
}

#[test]
fn a_run_killed_at_its_cap_keeps_the_case_that_ended() {
    let project = Project::new("tool: vitest, limit: 5s");
    let begun = r#"{"t":"begin","file":"a.test.ts","name":"slow"}"#;
    project.reports(&[&case("a", "failed", 1), begun]);
    project.cut_after(3);
    write(project.bin.path(), "hangs", "");
    let (doc, exit) = project.run(&[]);
    assert_ne!(exit, 0, "{doc:#}");
    assert_eq!(doc["failures"][0]["case"], "a.test.ts a", "{doc:#}");
    says(&doc, "FG6027", "ran until the stop: a.test.ts slow, for ");
}

/// Jest says what runs in its workers too, and their crash never ends Jest itself. So only what ran
/// in Jest's own process fails when that ends.
#[test]
fn an_end_of_jest_itself_fails_only_what_ran_in_its_own_process() {
    let project = Project::new("tool: jest");
    for (own, expected) in [(true, 1), (false, 3)] {
        let now = format!(r#"{{"t":"now","file":"a.test.ts","name":"dies","own":{own}}}"#);
        project.reports(&[&now]);
        project.cut_after(2);
        project.ends(1, "");
        let (doc, exit) = project.run(&[]);
        assert_eq!(exit, expected, "{doc:#}");
        let failed = &doc["failures"][0]["case"];
        assert_eq!(failed == "a.test.ts dies", own, "{doc:#}");
    }
}

#[test]
fn an_error_outside_the_cases_and_a_second_try_are_red() {
    let project = Project::new("tool: vitest");
    let fault = r#"{"t":"fault","message":"Unhandled Rejection: nobody waits"}"#;
    project.reports(&[&case("a", "passed", 1), fault]);
    project.ends(1, "");
    let (doc, exit) = project.run(&[]);
    assert_eq!(exit, 1, "{doc:#}");
    says(&doc, "FG6012", "nobody waits");

    project.reports(&[&case("a", "passed", 3)]);
    project.ends(0, "");
    let (doc, exit) = project.run(&[]);
    assert_eq!(exit, 1, "{doc:#}");
    assert_eq!(doc["failures"][0]["why"], "flaky", "{doc:#}");
    assert_eq!(doc["failures"][0]["retries"], 2, "{doc:#}");
}

#[test]
fn a_filter_asks_the_tool_and_leaves_the_other_results_out() {
    let project = Project::new("tool: vitest, files: ['**']");
    let (a, b) = (
        case("math > adds", "passed", 1),
        case("math > adds more", "skipped", 1),
    );
    project.reports(&[&a, &b]);
    let (doc, exit) = project.run(&["--case", "a.test.ts math > adds"]);
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(
        (&doc["cases"]["passed"], &doc["cases"]["skipped"]),
        (&1.into(), &0.into()),
        "{doc:#}"
    );
    let args: Vec<_> = project.told("args").lines().map(str::to_owned).collect();
    assert!(args[2].ends_with("/a.test.ts"), "{args:?}");
    assert_eq!(args.last().unwrap(), "--testNamePattern=^math(?: >)? adds$");

    // A case that skips itself proves nothing of what was asked.
    let (doc, exit) = project.run(&["--case", "a.test.ts math > adds more"]);
    assert_eq!(exit, 3, "{doc:#}");
    // The pattern took a case that the text does not name.
    let (doc, exit) = project.run(&["--filter", "adds more"]);
    assert_ne!(exit, 0, "{doc:#}");
    assert_eq!(doc["cases"]["passed"], 0, "{doc:#}");
    project.reports(&[]);
    project.ends(1, "");
    let (doc, exit) = project.run(&["--filter", "nothing"]);
    assert_eq!(exit, 2, "{doc:#}");
    says(&doc, "FG6030", "nothing");
}

#[test]
fn an_empty_report_requires_success_and_no_skipped_cases() {
    let project = Project::new("tool: vitest");
    project.reports(&[&case("a", "skipped", 1)]);
    let (doc, exit) = project.run(&[]);
    assert_eq!(exit, 1, "{doc:#}");
    says(&doc, "FG6013", "no test case");
    project.reports(&[]);
    let (doc, exit) = project.run(&[]);
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(doc["targets"][0]["untested"], serde_json::json!([]));
    project.ends(1, "");
    let (doc, exit) = project.run(&[]);
    assert_eq!(exit, 1, "{doc:#}");
    says(&doc, "FG6013", "no test case");
}

#[test]
fn a_tool_that_is_not_installed_is_named_with_its_install_command() {
    let project = Project::new("tool: vitest");
    project.sample.write("pnpm-lock.yaml", "");
    std::fs::remove_dir_all(project.sample.dir.path().join("node_modules")).unwrap();
    let (doc, exit) = project.run(&[]);
    assert_eq!(exit, 3, "{doc:#}");
    says(&doc, "FG6024", "Run `pnpm install`");
    assert_eq!(doc["next_action"]["command"], "pnpm install", "{doc:#}");
}

/// The tool matches a pattern against no project, so a filter that only the project's name holds
/// starts it, although the ID in the pass of the whole check holds the text.
#[test]
fn a_text_that_only_the_projects_name_holds_is_not_answered_from_the_whole_pass() {
    let project = Project::of("a.test.ts", "tool: jest, parallel: false");
    let root = project.sample.dir.path();
    for args in [&["add", "-A"][..], &["commit", "-qm", "web"]] {
        git_command(root, args).status().expect("git");
    }
    let adds = case("adds", "passed", 1);
    let adds = adds.replace(r#""name""#, r#""project":"orchid","name""#);
    project.reports(&[&adds]);
    let (doc, exit) = project.run(&[]);
    assert_eq!(exit, 0, "{doc:#}");
    let (doc, exit) = project.run(&["--filter", "add"]);
    assert_eq!(exit, 0, "{doc:#}");
    assert!(!doc["targets"][0]["reused"].is_null(), "{doc:#}");
    // Jest leaves out what its pattern does not take, and says so.
    project.reports(&[&adds.replace("passed", "skipped")]);
    let (doc, _) = project.run(&["--filter", "orchid"]);
    assert!(doc["targets"][0]["reused"].is_null(), "{doc:#}");
    assert!(project.told("args").contains("--testNamePattern=orchid"));
}
