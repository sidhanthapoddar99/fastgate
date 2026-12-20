//! `fastgate check` warns when the config checks a language on one gate rung and not on the other,
//! because `fastgate gate` then cannot pass after an edit to a file of that language: the rung
//! without a unit for it covers no such file.

use crate::common::{Sample, code, commit, stderr, stdout};
use serde_json::Value;

/// Python linted by Ruff and TypeScript checked on both rungs, so only the typecheck rung lacks
/// Python.
const CONFIG: &str = r#"
[boundary.service]
paths = ["api/**"]

[boundary.frontend]
paths = ["web/**"]

[target.api]
boundary = "service"
runner = "command"
command = ["true"]

[target.api-ruff]
boundary = "service"
runner = "ruff"
rung = "lint"
root = "api"
version = "0.17.7"
follows = ["api"]

[target.web]
boundary = "frontend"
runner = "command"
command = ["true"]

[target.web-oxlint]
boundary = "frontend"
runner = "oxlint"
rung = "lint"
root = "web"
version = "1.98.0"
follows = ["web"]

[target.web-tsc]
boundary = "frontend"
runner = "tsc"
rung = "typecheck"
root = "web"
version = "7.0.2"
follows = ["web"]
"#;

const MYPY: &str = r#"
[target.api-mypy]
boundary = "service"
runner = "mypy"
rung = "typecheck"
root = "api"
version = "2.4.1"
follows = ["api"]
"#;

/// The FG9017 warnings `fastgate check` gives for `config`, which must pass.
fn one_rung(config: &str) -> Vec<Value> {
    let sample = Sample::new();
    sample.write("fastgate.toml", config);
    sample.write("api/app.py", "\n");
    sample.write("web/index.ts", "export {};\n");
    sample.write(
        "core/Cargo.toml",
        "[package]\nname = \"core\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    sample.write("core/Cargo.lock", "version = 4\n");
    sample.write("core/src/lib.rs", "\n");
    commit(sample.dir.path(), "a config with gate units");
    let (doc, out) = sample.json(&["check"]);
    assert_eq!(code(&out), 0, "a warning never fails the check: {doc}");
    let diagnostics = doc["diagnostics"].as_array().expect("diagnostics");
    diagnostics
        .iter()
        .filter(|d| d["code"] == "FG9017")
        .cloned()
        .collect()
}

#[test]
fn check_names_a_language_that_only_one_gate_rung_checks() {
    let found = one_rung(CONFIG);
    assert_eq!(found.len(), 1, "{found:?}");
    let warning = &found[0];
    assert_eq!(warning["severity"], "warning", "{warning}");
    let text = warning.to_string();
    for said in [
        "Python",
        "`api-ruff`",
        "the typecheck rung",
        "rung = \\\"typecheck\\\"",
    ] {
        assert!(text.contains(said), "{said}: {warning}");
    }
    assert!(
        text.contains("runner = \\\"mypy\\\""),
        "the unit to add: {warning}"
    );
    assert!(text.contains("root = \\\"api\\\""), "its folder: {warning}");
}

/// A boundary's own file refuses a `boundary` key on its targets, so the unit to add names none.
#[test]
fn the_unit_to_add_in_a_boundary_file_names_no_boundary() {
    let found = one_rung(CONFIG);
    let text = found.first().expect("a warning").to_string();
    assert!(!text.contains("boundary ="), "{text}");
}

#[test]
fn the_unit_to_add_keeps_the_folder_of_the_units_executable() {
    let config = CONFIG.replace(
        "root = \"api\"\n",
        "root = \"api\"\nexecutable = \".venv/bin/ruff\"\n",
    );
    let found = one_rung(&config);
    let text = found.first().expect("a warning").to_string();
    assert!(
        text.contains("executable = \\\".venv/bin/mypy\\\""),
        "{text}"
    );
}

#[test]
fn no_warning_when_both_rungs_check_the_language() {
    assert_eq!(one_rung(&format!("{CONFIG}{MYPY}")), Vec::<Value>::new());
}

#[test]
fn no_warning_for_a_rung_the_gate_leaves_out() {
    let (lint_only, tsc) = CONFIG.split_at(CONFIG.find("[target.web-tsc]").expect("the tsc unit"));
    assert!(
        tsc.contains("rung = \"typecheck\""),
        "the config's only typecheck unit"
    );
    let config = format!("[gate]\nwithout = [\"typecheck\"]\n{lint_only}");
    assert_eq!(one_rung(&config), Vec::<Value>::new());
}

/// Oxlint also lints JavaScript, and the gate asks no type check of a JavaScript file that no
/// `tsconfig.json` checks, so a tree with no TypeScript needs no typecheck unit.
#[test]
fn no_warning_for_a_typescript_tool_in_a_folder_with_no_typescript() {
    let sample = Sample::new();
    let config = CONFIG.replace("[target.web-tsc]", "[target.web-tsc-unused]");
    let (lint_only, _) = config.split_at(config.find("[target.web-tsc-unused]").expect("tsc"));
    sample.write("fastgate.toml", &format!("{lint_only}{MYPY}"));
    sample.write("api/app.py", "\n");
    sample.write("web/index.js", "export {};\n");
    commit(sample.dir.path(), "JavaScript only");
    let (doc, out) = sample.json(&["check"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert!(!doc.to_string().contains("FG9017"), "{doc}");
}

/// A passing lint Clippy has type-checked every module it checked, so the gate's typecheck rung
/// takes its coverage, and no second Clippy unit is needed for it.
#[test]
fn a_lint_clippy_unit_answers_the_typecheck_rung_itself() {
    let config = format!(
        "{CONFIG}{MYPY}\n[boundary.crates]\npaths = [\"core/**\"]\n\n\
         [target.core-clippy]\nboundary = \"crates\"\nrunner = \"clippy\"\nrung = \"lint\"\n\
         root = \"core\"\nversion = \"0.1.100\"\n"
    );
    assert_eq!(one_rung(&config), Vec::<Value>::new());
}

/// A type check proves no lint, so a Clippy unit on the typecheck rung alone still leaves Rust
/// unlinted.
#[test]
fn a_typecheck_clippy_unit_still_needs_a_lint_unit() {
    let config = format!(
        "{CONFIG}{MYPY}\n[boundary.crates]\npaths = [\"core/**\"]\n\n\
         [target.core-clippy]\nboundary = \"crates\"\nrunner = \"clippy\"\nrung = \"typecheck\"\n\
         root = \"core\"\nversion = \"0.1.100\"\n"
    );
    let found = one_rung(&config);
    assert_eq!(found.len(), 1, "{found:?}");
    let text = found[0].to_string();
    for said in [
        "Rust",
        "`core-clippy`",
        "the lint rung",
        "runner = \\\"clippy\\\"",
        "version = \\\"0.1.100\\\"",
    ] {
        assert!(text.contains(said), "{said}: {text}");
    }
}

/// The FG9017 and FG9020 warnings `fastgate check` gives for `CONFIG` with `waivers` added as its
/// `[gate.without-paths]` table.
fn waived(waivers: &str) -> (Vec<Value>, Vec<Value>) {
    let sample = Sample::new();
    sample.write(
        "fastgate.toml",
        &format!("[gate.without-paths]\n{waivers}\n{CONFIG}"),
    );
    sample.write("api/app.py", "\n");
    sample.write("web/index.ts", "export {};\n");
    commit(sample.dir.path(), "a config with waivers");
    let (doc, out) = sample.json(&["check"]);
    assert_eq!(code(&out), 0, "a warning never fails the check: {doc}");
    let diagnostics = doc["diagnostics"].as_array().expect("diagnostics");
    let of = |id: &str| (diagnostics.iter().filter(|d| d["code"] == id).cloned()).collect();
    (of("FG9017"), of("FG9020"))
}

/// A path the typecheck rung leaves unchecked on purpose needs no typecheck unit, but a file of
/// the language that no waiver names still does.
#[test]
fn a_waiver_answers_only_the_files_it_names() {
    let (one_rung, stale) = waived("typecheck = [\"api/app.py\"]");
    assert_eq!(one_rung, Vec::<Value>::new());
    assert_eq!(stale, Vec::<Value>::new());
    let (one_rung, _) = waived("typecheck = [\"api/app.py.d/**\", \"web/index.ts\"]");
    assert_eq!(one_rung.len(), 1, "a path component is whole: {one_rung:?}");
    // A lint waiver does not excuse the typecheck rung.
    let (one_rung, _) = waived("lint = [\"api/app.py\"]");
    assert_eq!(one_rung.len(), 1, "{one_rung:?}");
}

#[test]
fn check_warns_about_a_waiver_that_matches_no_tracked_file() {
    let (_, stale) = waived("typecheck = [\"api/app.py\", \"api/gone/**\"]\nlint = [\"web/*.ts\"]");
    assert_eq!(stale.len(), 1, "{stale:?}");
    let text = stale[0].to_string();
    assert_eq!(stale[0]["severity"], "warning", "{text}");
    assert!(text.contains("`api/gone/**`"), "{text}");
    assert!(text.contains("gate.without-paths.typecheck"), "{text}");
}

/// A waiver under one named folder loads, braces and wildcards after that folder included.
#[test]
fn a_waiver_under_a_named_folder_loads() {
    for waiver in [
        "typecheck = ['apps/x/tests/**']",
        "typecheck = ['{api,web}/scripts/**', 'api/app.py']",
        "lint = ['api/generated/**/*.py']",
    ] {
        let (out, exit) = refused(&format!("[gate.without-paths]\n{waiver}"), None);
        assert_eq!(exit, 0, "{waiver}: {out}");
    }
}

/// What `fastgate check` says of a project whose waiver cannot stand, and its exit code.
fn refused(config: &str, local: Option<&str>) -> (String, i32) {
    let sample = Sample::new();
    sample.write("fastgate.toml", &format!("{config}\n{CONFIG}"));
    sample.write("api/app.py", "\n");
    if let Some(local) = local {
        sample.write("fastgate.local.toml", local);
    }
    commit(sample.dir.path(), "a config with a bad waiver");
    let out = sample.run(&["check"]);
    let said = format!("{}{}", stdout(&out), stderr(&out));
    (said, code(&out))
}

#[test]
fn a_waiver_names_paths_and_comes_only_from_a_committed_file() {
    let anywhere = "does not start with a folder name";
    let mut wrong = Vec::new();
    for (waiver, said) in [
        ("lint = ['**']", anywhere),
        ("lint = ['*/**']", anywhere),
        ("lint = ['**/*.*']", anywhere),
        ("lint = ['**/{*,foo}']", anywhere),
        ("lint = ['**/[^/]*']", "a character class"),
        ("lint = ['**/*.rs']", anywhere),
        ("lint = ['*.py']", anywhere),
        ("lint = ['{api,*}/x/**']", anywhere),
        ("lint = ['[a]pi/**']", "a character class"),
        ("lint = ['{api/[}],*}/**']", "a character class"),
        ("lint = ['api/[ab]/**']", "a character class"),
        (
            "lint = ['{api,web}{1,2,3,4,5,6,7,8,9}{1,2,3,4,5,6,7,8,9}{1,2}/**']",
            "brace alternatives",
        ),
        ("lint = ['*\\*']", "separates folders with `\\`"),
        ("lint = ['api\\scripts\\**']", "separates folders with `\\`"),
        ("lint = ['C:/api/**']", "names a drive"),
        ("lint = ['C:api/**']", "names a drive"),
        ("lint = ['{api,c:x}/**']", "names a drive"),
        ("lint = ['//server/share/**']", "is absolute"),
        ("lint = ['/api/**']", "is absolute"),
        ("lint = ['../api/**']", "a `..` component"),
        ("lint = ['api/{..,web}/x']", "a `..` component"),
        ("lint = ['!api/**']", "reads as a negation"),
        ("lint = ['']", "is empty"),
    ] {
        let (out, exit) = refused(&format!("[gate.without-paths]\n{waiver}"), None);
        if exit == 0 || !out.contains(said) {
            wrong.push(format!("{waiver}: wanted `{said}`, exit {exit}: {out}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    let (out, _) = refused("[gate.without-paths]\nlint = ['**/*.rs']", None);
    assert!(
        out.contains("`gate.without`"),
        "the message names the whole-rung key: {out}"
    );
    let both = "[gate]\nwithout = [\"typecheck\"]\n[gate.without-paths]\ntypecheck = [\"api/**\"]";
    let (out, exit) = refused(both, None);
    assert_ne!(exit, 0, "{out}");
    assert!(
        out.contains("which `gate.without` already leaves out"),
        "{out}"
    );
    let local = "[gate.without-paths]\nlint = [\"api/**\"]\n";
    let (out, exit) = refused("", Some(local));
    assert_ne!(exit, 0, "{out}");
    assert!(out.contains("`gate.without-paths` is set in"), "{out}");
}

/// The working tree is the truth: a tracked file deleted from disk, its deletion not yet staged,
/// counts as gone for every check of the config against the files.
#[test]
fn a_waiver_whose_only_file_was_deleted_from_disk_is_stale() {
    let sample = Sample::new();
    let waiver = "[gate.without-paths]\nlint = [\"api/old.py\"]\n";
    sample.write("fastgate.toml", &format!("{waiver}{CONFIG}"));
    sample.write("api/app.py", "\n");
    sample.write("api/old.py", "\n");
    commit(sample.dir.path(), "a waiver for one file");
    std::fs::remove_file(sample.dir.path().join("api/old.py")).unwrap();
    let (doc, out) = sample.json(&["check"]);
    assert_eq!(code(&out), 0, "{doc}");
    let stale = doc["diagnostics"].as_array().expect("diagnostics");
    let stale: Vec<_> = stale.iter().filter(|d| d["code"] == "FG9020").collect();
    assert_eq!(stale.len(), 1, "{doc}");
    assert!(stale[0].to_string().contains("`api/old.py`"), "{doc}");
}
