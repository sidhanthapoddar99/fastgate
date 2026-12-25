//! A passing lint Clippy unit also proves that the modules it checked type-check, so the gate's
//! typecheck rung credits those exact paths without a second Clippy unit.

use super::{CONFIG, LIB, fs, git, project, report, report_with_env};
use crate::common::Sample;
use serde_json::Value;

/// The fixture with Clippy on the lint rung only, and `typecheck` as the typecheck rung's units.
fn lint_clippy_with(typecheck: &str) -> Sample {
    let sample = project();
    let root = sample.dir.path();
    let (lint, _) = CONFIG.split_once("[target.rust-types]").unwrap();
    crate::common::write_project(root.join("fastgate.toml"), format!("{lint}{typecheck}")).unwrap();
    git(root, &["commit", "-qam", "Clippy on the lint rung only"]);
    sample
}

/// The report of `args` and how many times Clippy ran for it.
fn counted(sample: &Sample, args: &[&str], expected: i32) -> (Value, usize) {
    let path = sample.home.path().join("clippy-invocations");
    fs::write(&path, "").unwrap();
    let doc = report_with_env(
        sample,
        args,
        expected,
        &[("FG_FIXTURE_CLIPPY_INVOCATIONS", path.to_str().unwrap())],
    );
    (doc, fs::read_to_string(path).unwrap().lines().count())
}

fn typecheck(doc: &Value) -> &Value {
    &doc["rungs"][1]
}

/// Asserts that lint Clippy ran `runs` times for `args` and covers the typecheck rung, which has no
/// unit of its own, and returns the modules that it credits.
fn credited(sample: &Sample, args: &[&str], runs: usize) -> Value {
    let (doc, invocations) = counted(sample, args, 0);
    assert_eq!(invocations, runs, "{doc:#}");
    let rung = typecheck(&doc);
    assert_eq!(rung["status"], "passed", "{doc:#}");
    let credit = &rung["details"]["lint_credit"]["clippy"];
    assert!(credit.is_array(), "{doc:#}");
    credit.clone()
}

/// fastgate never opens such a program, so no later command may rest on its pass. The gate that
/// ran it still needs it once.
#[test]
fn a_clippy_from_a_private_folder_covers_the_typecheck_rung_of_its_own_gate_alone() {
    let sample = lint_clippy_with("");
    let bin = ".rustup/toolchains/1.100.1-test-fixture/bin";
    for tool in ["cargo", "cargo-clippy"] {
        let tool = sample.home.path().join(bin).join(tool);
        let text = fs::read_to_string(&tool).unwrap();
        let text = text.replacen("#!/bin/sh", "#!/usr/bin/env sh", 1);
        crate::common::write_script(&tool, &text);
    }
    let private = sample.home.path().join(".env/bin");
    fs::create_dir_all(&private).unwrap();
    crate::common::write_script(&private.join("sh"), "#!/bin/sh\nexec /bin/sh \"$@\"\n");
    let search = format!("{}:{}", private.display(), std::env::var("PATH").unwrap());
    let calls = sample.home.path().join("clippy-invocations");
    for _ in 0..2 {
        fs::write(&calls, "").unwrap();
        let env = [
            ("FG_FIXTURE_CLIPPY_INVOCATIONS", calls.to_str().unwrap()),
            ("PATH", &search),
        ];
        let doc = report_with_env(&sample, &["gate", "--all"], 0, &env);
        let runs = fs::read_to_string(&calls).unwrap().lines().count();
        assert_eq!(runs, 1, "{doc:#}");
        assert_eq!(typecheck(&doc)["status"], "passed", "{doc:#}");
        assert!(doc.to_string().contains("FG9002"), "{doc:#}");
    }
}

#[test]
fn a_second_gate_credits_from_its_own_lint_pass_and_never_from_the_first() {
    let sample = lint_clippy_with("");
    sample.write("src/child.rs", "pub fn child() { /* changed */ }\n");
    let first = credited(&sample, &["gate", "--changed"], 1);
    assert_eq!(first[0], "src/child.rs");
    // A new file ends the lint unit's pass, so the next gate checks again and credits only what
    // that check proved.
    sample.write("notes.txt", "not a Rust input\n");
    let second = credited(&sample, &["gate", "--changed"], 1);
    assert_eq!(second[0], "src/child.rs");
}

#[test]
fn a_full_gate_credits_from_the_lint_pass_and_an_unchanged_one_from_the_kept_pass() {
    let sample = lint_clippy_with("");
    for runs in [1, 0] {
        credited(&sample, &["gate", "--all"], runs);
    }
}

/// Its lint twin may be answered by a pass, and such a unit takes no stored answer.
#[test]
fn a_typecheck_unit_that_never_reuses_runs_beside_a_kept_lint_pass() {
    let (_, types) = CONFIG.split_once("[target.rust-types]").unwrap();
    let (types, _) = types.split_once("[target.format]").unwrap();
    let types = types.replace("\"declared\"", "\"never\"");
    let sample = lint_clippy_with(&format!("[target.rust-types]{types}"));
    let (first, invocations) = counted(&sample, &["gate", "--all"], 0);
    assert_eq!(invocations, 1, "one fresh run answers both: {first:#}");
    let (doc, invocations) = counted(&sample, &["gate", "--all"], 0);
    assert_eq!(invocations, 1, "{doc:#}");
    let unit = &typecheck(&doc)["details"]["units"][0];
    assert_eq!(unit["name"], "rust-types", "{doc:#}");
    assert!(unit["reused"].is_null(), "{doc:#}");
}

#[test]
fn a_typecheck_rung_of_command_units_takes_rust_coverage_from_lint_clippy() {
    let sample = lint_clippy_with(
        "[target.types-command]\nrunner = \"command\"\nrung = \"typecheck\"\ncommand = [\"true\"]\nboundary = 'lane-test'\n",
    );
    sample.write("src/child.rs", "pub fn child() { /* changed */ }\n");
    let (doc, invocations) = counted(&sample, &["gate", "--changed"], 0);
    assert_eq!(invocations, 1, "{doc:#}");
    assert_eq!(typecheck(&doc)["status"], "passed", "{doc:#}");
    assert!(!doc.to_string().contains("FG9016"), "{doc:#}");
}

#[test]
fn an_orphan_module_stays_uncovered_on_both_rungs() {
    let sample = lint_clippy_with("");
    let root = sample.dir.path();
    fs::write(root.join("src/orphan.rs"), "pub fn orphan() {}\n").unwrap();
    let (doc, _) = counted(&sample, &["gate", "--changed"], 3);
    for rung in &doc["rungs"].as_array().unwrap()[..2] {
        assert_eq!(rung["status"], "could-not-run", "{doc:#}");
        let diagnostics = rung["details"]["diagnostics"].to_string();
        assert!(diagnostics.contains("FG9016"), "{rung}");
        assert!(diagnostics.contains("src/orphan.rs"), "{rung}");
    }
}

#[test]
fn a_distinct_typecheck_request_still_runs_beside_the_credit() {
    let (_, types) = CONFIG.split_once("[target.rust-types]").unwrap();
    let (types, _) = types.split_once("[target.format]").unwrap();
    let types = format!("[target.rust-types]{}", types.replacen("15s", "16s", 1));
    let sample = lint_clippy_with(&types);
    sample.write("src/child.rs", "pub fn child() { /* changed */ }\n");
    let (doc, invocations) = counted(&sample, &["gate", "--changed"], 0);
    assert_eq!(invocations, 2, "{doc:#}");
    let rung = typecheck(&doc);
    assert_eq!(rung["status"], "passed", "{doc:#}");
    assert!(rung["details"]["lint_credit"].is_null(), "{doc:#}");
}

#[test]
fn a_lone_typecheck_never_borrows_the_lint_rung() {
    let sample = lint_clippy_with("");
    sample.write("src/child.rs", "pub fn child() { /* changed */ }\n");
    let (doc, invocations) = counted(&sample, &["typecheck"], 3);
    assert_eq!(invocations, 0, "{doc:#}");
    assert!(doc["diagnostics"].to_string().contains("FG9014"), "{doc:#}");
}

/// A typecheck command unit that moves a Rust module after the typecheck rung's Clippy work.
const MOVES_CHILD: &str = "[target.types-command]\nrunner = \"command\"\nrung = \"typecheck\"\ncommand = [\"sh\", \"-c\", \"printf '// moved\\\\n' >> src/child.rs\"]\nboundary = 'lane-test'\n";

#[test]
fn a_carried_module_edited_during_typecheck_commands_withdraws_the_credit() {
    let sample = lint_clippy_with(MOVES_CHILD);
    withdrawn(&sample);
}

/// An exact typecheck twin of the lint Clippy shares its run, so it borrows the same evidence,
/// and the rung's own row says the move before the gate keeps it, not only a later plan check.
#[test]
fn a_shared_twin_edited_during_typecheck_commands_withdraws_the_shared_pass() {
    let twin = &CONFIG[CONFIG.find("[target.rust-types]").unwrap()..];
    let sample = lint_clippy_with(&format!("{twin}{MOVES_CHILD}"));
    withdrawn(&sample);
}

/// Ignore rules that nobody committed keep a stored pass from answering a later command. The pass
/// that the lint rung of this gate has just stored still stands for the typecheck rung, which looks
/// again because it ran a unit of its own: no file moved.
#[test]
fn a_gate_with_uncommitted_ignore_rules_lends_the_lint_pass() {
    let (_, types) = CONFIG.split_once("[target.rust-types]").unwrap();
    let (types, _) = types.split_once("[target.format]").unwrap();
    let other = types.replacen("15s", "16s", 1);
    let sample = lint_clippy_with(&format!(
        "[target.rust-types]{types}[target.other-types]{other}"
    ));
    fs::write(sample.dir.path().join(".fastignore"), "notes/\n").unwrap();
    let (doc, _) = counted(&sample, &["gate", "--all"], 0);
    assert_eq!(typecheck(&doc)["status"], "passed", "{doc:#}");
}

/// A lint command unit that adds a Rust file after the gate chose the typecheck rung's work.
const ADDS_EXTRA: &str = "[target.lint-command]\nrunner = \"command\"\nrung = \"lint\"\ncommand = [\"sh\", \"-c\", \"printf 'pub fn extra() {}\\\\n' > src/extra.rs\"]\nboundary = 'lane-test'\n";

/// The typecheck rung's work was chosen before the lint rung ran, so the gate stops on a file that
/// a lint process added rather than pass without it.
#[test]
fn a_file_that_a_lint_command_unit_adds_stops_the_typecheck_rung() {
    let sample = lint_clippy_with(ADDS_EXTRA);
    sample.write("src/child.rs", "pub fn child() { /* changed */ }\n");
    let (doc, _) = counted(&sample, &["gate", "--changed"], 3);
    assert_eq!(typecheck(&doc)["status"], "not-run", "{doc:#}");
    let said = doc["diagnostics"].to_string();
    assert!(
        said.contains("FG9013") && said.contains("src/extra.rs"),
        "{doc:#}"
    );
}

/// The gate whose typecheck command unit moved `src/child.rs` stops that rung with FG9013, which
/// names the file.
fn withdrawn(sample: &Sample) {
    sample.write("src/child.rs", "pub fn child() { /* changed */ }\n");
    let (doc, _) = counted(sample, &["gate", "--changed"], 3);
    let rung = typecheck(&doc);
    assert_eq!(rung["status"], "could-not-run", "{doc:#}");
    let diagnostics = rung["details"]["diagnostics"].to_string();
    assert!(diagnostics.contains("FG9013"), "{rung}");
    assert!(
        diagnostics.contains("changed before typecheck ended: ")
            && diagnostics.contains("src/child.rs"),
        "{rung}"
    );
}

/// Clippy's lint checks the types, so a project of `.fastgate/` has no type check beside it. The
/// command and the boundary's own words find the lint.
#[test]
fn typecheck_is_answered_by_the_lint_that_does_it() {
    let sample = project();
    let root = sample.dir.path();
    fs::remove_file(root.join("fastgate.toml")).unwrap();
    fs::remove_dir_all(root.join(".fastgate")).unwrap();
    fs::create_dir_all(root.join(".fastgate/boundaries")).unwrap();
    sample.write(".fastgate/fastgate.yaml", "checks: { limit: 15s }\n");
    let boundary = "language: rust\npaths: [src/**, 'Cargo*', rust-toolchain.toml]\n";
    sample.write(".fastgate/boundaries/api.yaml", boundary);
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "the new form"]);
    let lint = |args: &[&str], exit| {
        let doc = report(&sample, args, exit);
        let units = doc["units"].as_array().unwrap();
        assert_eq!(units.len(), 1, "{doc:#}");
        assert_eq!(units[0]["name"], "api.lint", "{doc:#}");
    };
    sample.write("src/lib.rs", &format!("{LIB}// edit\n"));
    lint(&["typecheck"], 0);
    lint(&["typecheck", "api"], 0);
    let out = sample.run_env(&["typecheck"], &[crate::common::LIGHT_JOBS]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("`api.lint` does the typecheck too"), "{text}");
    let doc = report(&sample, &["lint", "api"], 0);
    assert_eq!(doc["units"].as_array().unwrap().len(), 2, "{doc:#}");
    sample.write("src/lib.rs", &format!("{LIB}// bad-type\n"));
    lint(&["typecheck", "api"], 1);
    report(&sample, &["typecheck", "web"], 2);
}

#[test]
fn when_clippy_is_missing_typecheck_does_not_claim_the_config_has_no_typecheck_check() {
    let sample = lint_clippy_with("");
    let bin = sample
        .home
        .path()
        .join(".rustup/toolchains/1.100.1-test-fixture/bin");
    fs::remove_file(bin.join("cargo-clippy")).unwrap();
    fs::remove_file(bin.join("clippy-driver")).unwrap();
    let doc = report(&sample, &["gate", "--all"], 3);
    let rung = typecheck(&doc);
    assert_eq!(rung["status"], "could-not-run", "{doc:#}");
    let diagnostics = rung["details"]["diagnostics"].to_string();
    assert!(!diagnostics.contains("FG9014"), "{rung:#}");
    assert!(!diagnostics.contains("the config has no"), "{rung:#}");
    assert!(
        diagnostics.contains("clippy") && diagnostics.contains("did not pass"),
        "{rung:#}"
    );
}
