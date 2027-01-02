//! Ruff, oxlint and oxfmt answered by their last pass. Nobody lists what each may read, so every
//! file of the checkout counts.

use super::{LINTED, RUFF, RUN, code, commit, fs, git, ruff_run_by, write};
use crate::common::Sample;
use crate::common::kinds::kind;
use serde_json::Value;

const OXLINT: &str = r#"
if [ "$1" = --version ]; then echo 'Version: 1.95.0'; exit 0; fi
if [ "$1" = --print-config ]; then echo '{"rules":{}}'; exit 0; fi
case "$*" in *--debug=files*) echo src/a.ts; exit 0 ;; esac
if grep -q bad src/a.ts; then
  echo '{"diagnostics":[{"message":"bad","code":"eslint(bad)","severity":"error","filename":"src/a.ts"}],"number_of_files":1}'
  exit 1
fi
echo '{"diagnostics":[],"number_of_files":1}'
"#;

const TYPESCRIPT: &str = "tools:\n  \
    lint: { name: oxlint, version: 1.95.0, run: [sh, ./oxlint] }\n  \
    format: { name: oxfmt, version: 0.80.0, run: [sh, ./oxfmt] }\n";
const WEB: &str = "language: typescript\nroot: web\npaths: [web/src/**]\ntypecheck: false\n";
const NOTES: &str = "paths: [notes.md]\ncustom:\n  \
                     tests: { type: test, run: ['true'], reads: [] }\n";

const GATE: [&str; 1] = ["run"];
const DELTA: [&str; 3] = ["run", "--delta", "HEAD"];

struct Project(Sample);

impl Project {
    fn new() -> Self {
        let sample = Sample::with_config(&[
            ("fastgate.yaml", "gate: { without: [typecheck] }\n"),
            ("languages/python.yaml", &ruff_run_by(RUN)),
            ("languages/typescript.yaml", TYPESCRIPT),
            ("boundaries/python.yaml", LINTED),
            ("boundaries/web.yaml", WEB),
            ("boundaries/notes.yaml", NOTES),
        ]);
        let root = sample.dir.path();
        let oxfmt = include_str!("../../../../../checks/lint/tests/fakes/oxfmt.sh");
        // The log of its calls would be one more file of the checkout that moves.
        let oxfmt = oxfmt.replace(">> calls.log", "> /dev/null");
        for (file, text) in [
            ("app/ruff", RUFF),
            ("app/ruff.toml", ""),
            ("app/a.py", "a = 1\n"),
            ("app/b.py", "b = 1\n"),
            ("web/oxlint", OXLINT),
            ("web/oxfmt", &oxfmt),
            ("web/src/a.ts", "export {}\n"),
            ("notes.md", "one\n"),
            (".gitignore", "node_modules/\ngen/\n"),
        ] {
            write(root, file, text);
        }
        commit(root, "three fast tools");
        Self(sample)
    }

    /// The lint rung's units in a full gate, which ends with `exit`, and whether it had a lease.
    #[track_caller]
    fn gate(&self, exit: i32) -> (Vec<Value>, bool) {
        self.lint(&GATE, exit)
    }

    #[track_caller]
    fn lint(&self, args: &[&str], exit: i32) -> (Vec<Value>, bool) {
        let (doc, out) = self.0.json(args);
        assert_eq!(code(&out), exit, "{doc:#}");
        let lint = kind(&doc, "lint");
        let units = lint["targets"].as_array();
        let units = units.unwrap_or_else(|| panic!("{doc:#}")).clone();
        (units, doc["lease"].is_string())
    }

    /// A gate that all three passes answer, or that runs all three.
    #[track_caller]
    fn answers(&self, reused: bool, why: &str) {
        self.answers_to(&GATE, reused, why);
    }

    #[track_caller]
    fn answers_to(&self, args: &[&str], reused: bool, why: &str) {
        let (units, leased) = self.lint(args, 0);
        assert_eq!(units.len(), 3, "{why}: {units:#?}");
        for unit in &units {
            assert_eq!(!unit["reused"].is_null(), reused, "{why}: {unit:#}");
        }
        assert_eq!(leased, !reused, "{why}");
    }

    /// Whether each of the named units took a pass.
    #[track_caller]
    fn reuses(&self, expected: &[(&str, bool)], why: &str) {
        let (units, _) = self.gate(0);
        for (name, reused) in expected {
            let unit = units.iter().find(|unit| unit["name"] == *name).unwrap();
            assert_eq!(!unit["reused"].is_null(), *reused, "{why}: {unit:#}");
        }
    }
}

/// Every kind of file counts, so one that nobody would list, one that Git ignores and the list of
/// what Git ignores stand for the rest.
#[test]
fn an_unchanged_gate_with_fast_linters_ends_before_the_queue_until_any_file_changes() {
    let project = Project::new();
    let root = project.0.dir.path();
    project.answers(false, "the first gate");
    project.answers(true, "the same files");
    for (file, text) in [
        ("app/a.py", "a = 2\n"),
        ("web/data.csv", "read by a plugin\n"),
        ("gen/list.json", "ignored, and read by a plugin\n"),
        // They leave out what Git ignores, a listed file too.
        (".git/info/exclude", "b.py\n"),
    ] {
        write(root, file, text);
        project.answers(false, file);
    }
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "the same files"]);
    project.answers(true, "a commit changes no file");
    // A plugin of oxlint is an installed package. Ruff has none.
    let package = "node_modules/plugin/package.json";
    write(root, package, "{\"version\":\"1.0.0\"}\n");
    let expected = [
        ("python.lint", true),
        ("web.lint", false),
        ("web.format", false),
    ];
    project.reuses(&expected, "a package");
}

/// Each of the three goes over its changed file alone, and still every file counts: a config and an
/// ignore file above the unit decide which files it leaves out.
#[test]
fn fast_linters_over_the_same_changes_end_before_the_queue_until_any_file_changes() {
    let project = Project::new();
    let root = project.0.dir.path();
    write(root, "app/a.py", "a = 2\n");
    write(root, "web/src/a.ts", "export { }\n");
    project.answers_to(&DELTA, false, "the first run over the changes");
    for (file, text) in [
        ("app/a.py", "a = 3\n"),
        ("app/b.py", "b = 3\n"),
        ("gen/list.json", "ignored, and read by a plugin\n"),
        (".ignore", "c.py\n"),
        (".prettierignore", "c.ts\n"),
        (".gitignore", "node_modules/\ngen/\nc.py\n"),
        ("pyproject.toml", "[tool.ruff]\n"),
        (".git/info/exclude", "d.py\n"),
    ] {
        project.answers_to(&DELTA, true, &format!("before {file}"));
        write(root, file, text);
        project.answers_to(&DELTA, false, file);
    }
    fs::remove_file(root.join(".ignore")).unwrap();
    project.answers_to(&DELTA, false, "an ignore file that is gone");
    project.answers_to(&DELTA, true, "the last files");
}

/// Ruff also takes a config of the person, which no file of the checkout names. And the person's
/// ignore files of Git can hide a listed file from each of the tools.
#[test]
fn an_edit_of_the_persons_own_files_ends_the_passes() {
    let project = Project::new();
    fs::remove_file(project.0.dir.path().join("app/ruff.toml")).unwrap();
    project.answers(false, "the first gate");
    project.answers(true, "the same files");
    let home = project.0.home.path();
    for text in ["", "line-length = 90\n"] {
        write(home, ".config/ruff/ruff.toml", text);
        project.reuses(&[("python.lint", false)], text);
    }
    for (file, text) in [
        (".config/git/ignore", "b.py\n"),
        (".gitconfig", "[core]\n\texcludesFile = ~/mine\n"),
        ("mine", "b.py\n"),
    ] {
        write(home, file, text);
        project.answers(false, file);
    }
    project.answers(true, "the last files");
}

/// Nothing says that a file outside the checkout changed. What the config of the pass imports in the
/// checkout counts, and its comment and its pattern lead nowhere.
#[test]
fn a_config_that_leads_out_of_the_checkout_leaves_no_pass() {
    let project = Project::new();
    let root = project.0.dir.path();
    let outside = tempfile::tempdir().unwrap();
    write(outside.path(), "plugin.js", "");
    write(root, "web/rules.ts", "export default {}\n");
    let inside = "import rules from './rules.js'\n// it's fine: ['../*', '../../**']\n";
    let leading_out = format!(
        "import rules from \"{}/plugin.js\"\n",
        outside.path().display()
    );
    // The second gate says whether the first kept a pass.
    for (text, kept) in [(inside, true), (&leading_out, false), (inside, true)] {
        write(root, "web/oxlint.config.ts", text);
        project.gate(0);
        project.reuses(&[("web.lint", kept)], text);
    }
}

#[test]
fn a_finding_outside_the_batch_never_answers_the_next_gate() {
    let project = Project::new();
    let root = project.0.dir.path();
    let script = r#"
if [ "$1" = --version ]; then echo 'Version: 0.80.0'; exit 0; fi
echo checked >> ../.git/format.calls
echo 'Checking formatting...'
echo '../.fastgate/fastgate.yaml (0ms)'
echo 'Format issues found in above 1 files. Run without `--check` to fix.'
echo 'Finished in 0ms on 2 files using 1 threads.'
exit 1
"#;
    write(root, "web/oxfmt", script);
    for _ in 0..2 {
        let (units, _) = project.gate(1);
        let unit = units.iter().find(|unit| unit["tool"] == "oxfmt").unwrap();
        assert_eq!(unit["status"], "failed", "{unit}");
        assert_eq!(unit["findings"][0]["file"], ".fastgate/fastgate.yaml");
        assert!(unit["reused"].is_null(), "{unit}");
    }
    let calls = fs::read_to_string(root.join(".git/format.calls")).unwrap();
    assert_eq!(calls, "checked\nchecked\n");
}

#[test]
fn a_finding_leaves_no_pass_and_takes_the_one_of_the_whole_unit() {
    let project = Project::new();
    let root = project.0.dir.path();
    project.answers(false, "the first gate");
    write(root, "web/src/a.ts", "bad and ugly\n");
    write(root, "app/b.py", "bad\n");
    for _ in 0..2 {
        let (units, _) = project.gate(1);
        for unit in &units {
            assert_eq!(unit["status"], "failed", "{unit:#}");
        }
    }
    write(root, "web/src/a.ts", "export {}\n");
    write(root, "app/b.py", "b = 1\n");
    let (units, _) = project.gate(0);
    assert!(units.iter().all(|unit| unit["status"] == "passed"));
}

/// A `git` in front of the real one, which logs each call to `log`.
fn logged_git(log: &std::path::Path, bin: &std::path::Path) -> String {
    let path = std::env::var("PATH").unwrap();
    let real = std::env::split_paths(&path)
        .map(|folder| folder.join("git"))
        .find(|git| git.is_file())
        .expect("a real Git");
    let body = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexec '{}' \"$@\"\n",
        log.display(),
        real.display()
    );
    crate::common::write_script(&bin.join("git"), &body);
    format!("{}:{path}", bin.display())
}

/// The linters' look before the queue starts from the looks at the tests, so it lists nothing. An
/// edit that the linters must read ends it there, and their worker looks once before the tools run
/// and once after.
#[test]
fn a_gate_after_an_edit_shares_one_listing_between_the_looks_before_the_queue() {
    let project = Project::new();
    let outside = tempfile::tempdir().unwrap();
    let log = outside.path().join("calls");
    let path = logged_git(&log, outside.path());
    let calls = |text: &str| {
        write(project.0.dir.path(), "web/src/a.ts", text);
        fs::write(&log, "").unwrap();
        let (doc, out) = project.0.json_env(&["run"], &[("PATH", &path)]);
        assert_eq!(code(&out), 0, "{doc:#}");
        (doc, fs::read_to_string(&log).unwrap())
    };
    calls("export {}\n");
    calls("export {}\n");
    let (doc, calls) = calls("export const a = 1\n");
    let tests = &kind(&doc, "tests")["targets"][0];
    assert!(!tests["reused"].is_null(), "{doc:#}");
    let ignored = |call: &&str| call.contains("--directory --ignored");
    // The first look at the tests and the one that confirms it, then in the worker the linters'
    // look before and after they ran and the two at the tests.
    let listed = calls.lines().filter(ignored).count();
    assert!(listed <= 6, "{listed} times:\n{calls}");
}

#[test]
fn a_formatter_pass_follows_a_link_and_an_external_directory_keeps_no_pass() {
    let project = Project::new();
    let root = project.0.dir.path();
    let outside = tempfile::tempdir().unwrap();
    let file = outside.path().join("other.ts");
    fs::write(&file, "export {}\n").unwrap();
    std::os::unix::fs::symlink(&file, root.join("web/src/link.ts")).unwrap();
    project.answers(false, "a file link");
    project.answers(true, "unchanged");
    fs::write(&file, "ugly\n").unwrap();
    let (units, _) = project.gate(1);
    assert!(units.iter().any(|unit| unit["status"] == "failed"));
    fs::write(&file, "export {}\n").unwrap();
    std::os::unix::fs::symlink(outside.path(), root.join("web/src/external")).unwrap();
    for _ in 0..2 {
        let (units, _) = project.gate(0);
        let format = units.iter().find(|unit| unit["tool"] == "oxfmt").unwrap();
        assert!(format["reused"].is_null());
        let reason = format["cache"]["why"].as_str().unwrap();
        assert!(reason.contains("web/src/external"), "{reason}");
    }
}

/// Ruff lists a.py and b.py. The boundary also gives it left.py but takes back own.py.
fn skipping() -> Sample {
    let sample = Project::new().0;
    let boundary = LINTED.replace("app/a.py, app/b.py", "app/**");
    sample.write(
        super::PYTHON,
        &format!("{boundary}lint: {{ except: [app/own.py] }}\n"),
    );
    sample.write("app/left.py", "left = 1\n");
    sample.write("app/own.py", "own = 2\n");
    commit(sample.dir.path(), "give Ruff a third file");
    sample
}

#[test]
fn a_listing_and_a_count_both_name_omissions_only_once() {
    let sample = skipping();
    sample.write("web/src/ok.json", "{}\n");
    sample.write("web/src/left.json", "{}\n");
    sample.write("web/src/image.png", "image\n");
    sample.write("web/src/other.py", "pass\n");
    // Oxlint read a.ts. No tool read image.png or any other picture.
    sample.write("web/skips", r"\.ts$|\.py$|\.png$|left\.json$");
    let expected = serde_json::json!([
        {"path": "app/left.py", "rule": "ruff"},
        {"path": "web/src/left.json", "rule": "oxfmt"},
        {"path": "web/src/other.py", "rule": "oxfmt"}
    ]);
    for reused in [false, true] {
        let (doc, out) = sample.json(&["run"]);
        assert_eq!(code(&out), 0, "{doc:#}");
        let lint = &kind(&doc, "lint");
        assert_eq!(lint["waived"], expected, "{lint:#}");
        assert_eq!(lint["waived_count"], 3);
        let units = lint["targets"].as_array().unwrap();
        for (tool, files, checked) in [("oxfmt", 5, 1), ("ruff", 3, 2)] {
            let unit = units.iter().find(|u| u["tool"] == tool).unwrap();
            assert_eq!(unit["files"], files, "{unit:#}");
            assert_eq!(unit["checked"], checked, "{unit:#}");
            assert_eq!(!unit["reused"].is_null(), reused, "{unit:#}");
        }
    }
}

#[test]
fn a_changed_file_ruff_left_out_needs_proof_instead_of_a_waiver() {
    let sample = skipping();
    sample.write("app/left.py", "left = 3\n");
    let (doc, out) = sample.json(&["run", "--delta", "HEAD"]);
    assert_eq!(code(&out), 3, "{doc:#}");
    let lint = &kind(&doc, "lint");
    let errors = lint["diagnostics"].as_array().unwrap();
    let missing = errors.iter().find(|d| d["code"] == "FG9016").unwrap();
    assert_eq!(missing["notes"], serde_json::json!(["app/left.py"]));
    assert!(lint["waived"].is_null(), "{lint:#}");
}
