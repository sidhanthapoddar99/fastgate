//! Whole-unit typechecks through Git selection, the queue worker and native evidence.

mod installed;
mod moved;
mod room;
mod ty;
mod width;

use crate::common::kinds::since;
use crate::common::{Sample, code, commit, git, stdout, write};
use serde_json::Value;
use std::{fs, path::Path};

const MYPY: &str = r#"
test "$PYTHONDONTWRITEBYTECODE" = 1 || exit 9
printf '%s %s\n' "$FASTGATE_LEASE" "$*" >> ../.git/python.calls
if [ "$1" = "--version" ]; then echo 'mypy 2.4.1 (compiled: yes)'; exit 0; fi
case "$*" in *--no-incremental*--cache-dir=/dev/null*) ;; *) exit 9 ;; esac
if grep -q unverified pkg/a.py; then exit 0; fi
source() {
  printf "LOG:  Found source: BuildSource(path='pkg/%s.py', module='%s', has_text=False, base_dir='pkg', followed=False)\n" "$1" "$1" >&2
}
source a
case "$*" in *' pkg/a.py')
  echo 'LOG:  Build finished in 0.001 seconds with 1 modules, and 0 errors' >&2
  exit 0 ;;
esac
source b
if grep -q broken pkg/a.py; then
  echo '{"file":"pkg/b.py","line":1,"column":0,"message":"imported value has the wrong type","code":"assignment","severity":"error"}'
  echo 'LOG:  Build finished in 0.001 seconds with 2 modules, and 1 errors' >&2
  exit 1
fi
echo 'LOG:  Build finished in 0.001 seconds with 2 modules, and 0 errors' >&2
"#;

const TSC: &str = r#"
printf '%s %s\n' "$FASTGATE_LEASE" "$*" >> ../.git/web.calls
if [ "$1" = "--version" ]; then echo 'Version 7.0.2'; exit 0; fi
case "$*" in *--showConfig*) echo '{"compilerOptions":{}}'; exit 0 ;; esac
case "$*" in *--noEmit*--incremental\ false*--checkers*) ;; *) exit 9 ;; esac
case "$*" in *--listFilesOnly*) printf '%s\n' "$PWD/a.ts" "$PWD/b.ts"; exit 0 ;; esac
if grep -q drift a.ts; then printf '// changed during check\n' >> b.ts; fi
if grep -q broken a.ts; then
  echo 'b.ts(1,1): error TS2322: imported value has the wrong type'
  printf '%s\n' "$PWD/a.ts" "$PWD/b.ts"
  exit 1
fi
printf '%s\n' "$PWD/a.ts" "$PWD/b.ts"
"#;

/// The type checks of the two boundaries. `python` also has the lint `python.lint`.
const PYTHON: &str = "python.typecheck";
const WEB: &str = "web.typecheck";

const PYTHON_FILE: &str = "language: python\nroot: app\npaths: [app/pkg/**]\n\
                           reads: [shared/*.py]\n";
const WEB_FILE: &str = "language: typescript\nroot: web\npaths: [web/*.ts]\nlint: false\n\
                        format: false\n";
const WEB_TOOL: &str = "tools: { typecheck: { name: tsc, version: 7.0.2, run: [sh, ./tsc] } }\n";

/// The file of the language, whose mypy starts with the words `run`.
fn mypy_run_by(run: &str) -> String {
    format!(
        "tools:\n  lint: {{ name: ruff, version: 0.17.6, run: [./ruff] }}\n  \
         typecheck: {{ name: mypy, version: 2.4.1, run: [{run}] }}\n"
    )
}

fn fixture() -> Sample {
    let sample = Sample::with_config(&[
        ("languages/python.yaml", &mypy_run_by("sh, ./mypy")),
        ("languages/typescript.yaml", WEB_TOOL),
        ("boundaries/python.yaml", PYTHON_FILE),
        ("boundaries/web.yaml", WEB_FILE),
    ]);
    let root = sample.dir.path();
    for (file, content) in [
        ("app/mypy", MYPY),
        ("app/pkg/a.py", "value = 1\n"),
        ("app/pkg/b.py", "from a import value\n"),
        ("web/tsc", TSC),
        ("web/a.ts", "export const value = 1;\n"),
        ("web/b.ts", "import { value } from './a';\n"),
        ("web/tsconfig.json", r#"{"extends":"./tsconfig.base.json"}"#),
        ("web/tsconfig.base.json", "{}"),
        ("shared/shapes.py", "value = 1\n"),
        (".git/info/exclude", ".fastgate-settings/\n*.calls\n"),
    ] {
        write(root, file, content);
    }
    commit(root, "configure native typechecks");
    sample
}

fn units(doc: &Value) -> Vec<&str> {
    doc["targets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|unit| unit["name"].as_str().unwrap())
        .collect()
}

#[test]
fn agent_output_keeps_the_typecheck_verdict_and_json_wins() {
    let sample = fixture();
    sample.write("app/pkg/a.py", "value = 'broken'\n");
    let args = ["run", "--only", "types", "--delta", "HEAD", "--agent"];
    let out = sample.run(&args);
    let text = stdout(&out);
    assert_eq!(code(&out), 1, "{out:?}");
    assert!(
        text.contains("fastgate run: red · 1 of 1 check failed"),
        "{text}"
    );
    assert!(text.contains("imported value has the wrong type"), "{text}");
    assert!(
        text.contains("rerun: fastgate run python.typecheck"),
        "{text}"
    );
    let (doc, out) = sample.json(&args);
    assert_eq!(code(&out), 1, "{doc}");
    assert_eq!(doc["verdict"]["targets"]["failed"], 1, "{doc}");
}

#[test]
fn a_committed_python_change_checks_the_unchanged_consumer_under_one_lease() {
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(root.join("app/pkg/a.py"), "value = 'broken'\n").unwrap();
    git(
        root,
        &["commit", "-qam", "change the type of an imported value"],
    );

    let (clean, out) = sample.json(&["run", "--only", "types", "--delta", "HEAD"]);
    assert_eq!(code(&out), 0, "{clean}");
    assert!(since(&clean, "HEAD"), "{clean}");
    assert_eq!(clean["verdict"]["state"], "no_work");
    assert!(!root.join(".git/python.calls").exists());

    let (doc, out) = sample.json(&["run", "--only", "types", "--delta", "HEAD~1"]);
    assert_eq!(code(&out), 1, "{doc}");
    assert_eq!(doc["command"], "run");
    assert!(since(&doc, "HEAD~1"), "{doc}");
    assert_ne!(doc["base"], clean["base"]);
    assert_eq!(units(&doc), [PYTHON], "{doc}");
    assert_eq!(doc["targets"][0]["checked"], 2);
    assert_eq!(doc["targets"][0]["findings"][0]["file"], "app/pkg/b.py");
    assert_python_lease(root, &doc);
    assert!(!root.join(".git/web.calls").exists());

    let out = sample.run(&["run", "--only", "types", "--delta", "HEAD~1"]);
    let text = stdout(&out);
    assert!(text.starts_with("fastgate run: types · "), "{text}");
    let last = text.lines().last().expect("a last line");
    assert!(
        last.ends_with("which the changes since HEAD~1 do not reach"),
        "{text}"
    );
}

fn assert_python_lease(root: &Path, doc: &Value) {
    let calls = fs::read_to_string(root.join(".git/python.calls")).unwrap();
    let prefix = format!("{} ", doc["lease"].as_str().unwrap());
    assert_eq!(calls.lines().count(), 2, "{calls}");
    assert!(
        calls.lines().all(|line| line.starts_with(&prefix)),
        "{calls}"
    );
}

#[test]
fn tsc_checks_the_full_project_that_the_boundary_names_with_the_lease_share() {
    let sample = fixture();
    let root = sample.dir.path();
    let project = "typecheck: { project: web/tsconfig.check.json }\n";
    sample.write(
        ".fastgate/boundaries/web.yaml",
        &format!("{WEB_FILE}{project}"),
    );
    sample.write("web/tsconfig.check.json", "{}");
    commit(root, "a project file of its own");
    fs::write(root.join("web/a.ts"), "export const value = 'broken';\n").unwrap();
    let (doc, out) = sample.json(&["run", "--only", "types", "--delta", "HEAD"]);
    assert_eq!(code(&out), 1, "{doc}");
    assert_eq!(units(&doc), [WEB], "{doc}");
    assert_eq!(doc["targets"][0]["checked"], 2);
    assert_eq!(doc["targets"][0]["findings"][0]["file"], "web/b.ts");
    let calls = fs::read_to_string(root.join(".git/web.calls")).unwrap();
    let checkers = format!(
        "--checkers {}",
        doc["admission"]["threads"].as_u64().unwrap()
    );
    assert_eq!(calls.lines().count(), 4, "{calls}");
    assert!(calls.contains("--showConfig"), "{calls}");
    assert!(calls.contains(&checkers), "{calls}");
    assert!(calls.contains("--listFilesOnly"), "{calls}");
    assert!(calls.contains("tsconfig.check.json"), "{calls}");
    assert!(!root.join(".git/python.calls").exists());
}

#[test]
fn a_name_selects_its_check_alone_and_never_a_different_rung() {
    let sample = fixture();
    let since_head = ["run", WEB, "--delta", "HEAD"];
    let (clean, out) = sample.json(&since_head);
    assert_eq!(code(&out), 0, "{clean}");
    assert_eq!(clean["verdict"]["state"], "no_work", "{clean}");
    assert!(!sample.dir.path().join(".git/web.calls").exists());

    sample.write("web/a.ts", "// changed\n");
    sample.write("app/pkg/a.py", "value = 2\n");
    let (named, out) = sample.json(&since_head);
    assert_eq!(code(&out), 0, "{named}");
    assert_eq!(units(&named), [WEB], "{named}");
    for other in ["lint", "tests", "checks"] {
        let (wrong, out) = sample.json(&["run", WEB, "--only", other]);
        assert_eq!(code(&out), 2, "{wrong}");
    }
}

#[test]
fn shared_sources_and_inherited_config_select_their_consumers() {
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(root.join("shared/shapes.py"), "value = 2\n").unwrap();
    let (doc, out) = sample.json(&["run", "--only", "types", "--delta", "HEAD"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(units(&doc), [PYTHON], "{doc}");

    fs::write(root.join("web/tsconfig.base.json"), "{ \"strict\": true }").unwrap();
    let (doc, out) = sample.json(&["run", "--only", "types", "--delta", "HEAD"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(units(&doc), [PYTHON, WEB], "{doc}");
}

#[test]
fn changing_the_literal_extends_file_selects_the_project() {
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(
        root.join("web/tsconfig.json"),
        r#"{"extends":"./tsconfig.base"}"#,
    )
    .unwrap();
    let literal = root.join("web/tsconfig.base");
    fs::write(&literal, "{}").unwrap();
    commit(root, "use the extensionless base");

    fs::write(literal, r#"{"compilerOptions":{"strict":true}}"#).unwrap();
    let (doc, out) = sample.json(&["run", "--only", "types", "--delta", "HEAD"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(units(&doc), [WEB], "{doc}");
}

/// The check itself sees `web/b.ts` change under it and refuses with that name. The parent's later
/// look sees the same drift, and keeps the child's cause rather than a general one.
#[test]
fn missing_receipts_and_input_drift_fail_closed_with_the_base() {
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(root.join("app/pkg/a.py"), "# unverified\n").unwrap();
    let (doc, out) = sample.json(&["run", "--only", "types", "--delta", "HEAD"]);
    assert_eq!(code(&out), 3, "{doc}");
    assert_eq!(doc["command"], "run");
    assert!(since(&doc, "HEAD"), "{doc}");
    assert!(doc["base"].is_string());

    fs::write(root.join("web/a.ts"), "// drift\n").unwrap();
    let (doc, out) = sample.json(&["run", WEB, "--delta", "HEAD"]);
    assert_eq!(code(&out), 3, "{doc}");
    assert!(since(&doc, "HEAD"), "{doc}");
    assert!(doc["base"].is_string());
    assert!(
        doc["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "FG9013" && d["cause"].as_str().unwrap().contains("web/b.ts")),
        "{doc}"
    );
    assert!(
        !doc["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["cause"].as_str().unwrap().contains("baseline")),
        "{doc}"
    );
}

#[test]
fn an_ignored_source_in_the_given_mypy_directory_can_fail_the_check() {
    let sample = fixture();
    let root = sample.dir.path();
    git(root, &["rm", "--cached", "app/pkg/b.py"]);
    git(root, &["commit", "-qm", "untrack the Python consumer"]);
    fs::write(
        root.join(".git/info/exclude"),
        ".fastgate-settings/\n*.calls\napp/pkg/b.py\n",
    )
    .unwrap();
    fs::write(root.join("app/pkg/a.py"), "value = 'broken'\n").unwrap();
    let (doc, out) = sample.json(&["run", "--only", "types", "--delta", "HEAD"]);
    assert_eq!(code(&out), 1, "{doc}");
    assert_eq!(doc["targets"][0]["checked"], 2, "{doc}");
    assert_eq!(doc["targets"][0]["findings"][0]["file"], "app/pkg/b.py");
}

#[test]
fn typecheck_uses_its_whole_unit_memory_estimate_up_to_the_project_cap() {
    let sample = fixture();
    sample.machine("memory=2GiB");
    sample.write("web/a.ts", "// changed\n");
    let out = sample
        .command()
        .args(["run", WEB, "--delta", "HEAD", "--json"])
        .env_remove(crate::common::LIGHT_JOBS.0)
        .output()
        .unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(doc["admission"]["memory_bytes"], 2_u64 << 30, "{doc}");
}

#[test]
fn lint_and_typecheck_run_custom_commands_of_their_kind() {
    let sample = Sample::with_config(&[(
        "boundaries/app.yaml",
        "paths: [app/**]\n\
         custom:\n  \
           my-types: { type: typecheck, run: [sh, -c, 'grep -qv broken app/code.txt'], reads: [] }\n  \
           my-lint: { type: lint, run: [sh, -c, 'grep -qv badlint app/code.txt'], reads: [] }\n  \
           my-fmt: { type: format, run: [sh, -c, 'grep -qv badfmt app/code.txt'], reads: [] }\n",
    )]);
    write(sample.dir.path(), "app/code.txt", "ok\n");
    commit(sample.dir.path(), "custom checks");

    write(sample.dir.path(), "app/code.txt", "ok2\n");
    let (doc, out) = sample.json(&["run", "--only", "types", "--delta", "HEAD"]);
    assert_eq!(code(&out), 0, "{doc:#}");
    assert_eq!(doc["targets"][0]["name"], "app.my-types");
    crate::common::conforms(&sample, &["run"], &doc);

    let (doc, out) = sample.json(&["run", "--only", "lint", "--delta", "HEAD"]);
    assert_eq!(code(&out), 0, "{doc:#}");
    let mut lint_names: Vec<_> = doc["targets"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    lint_names.sort();
    assert_eq!(lint_names, ["app.my-fmt", "app.my-lint"], "{doc:#}");
    crate::common::conforms(&sample, &["run"], &doc);

    write(sample.dir.path(), "app/code.txt", "broken\n");
    let (doc, out) = sample.json(&["run", "--only", "types", "--delta", "HEAD"]);
    assert_eq!(code(&out), 1, "{doc:#}");
    crate::common::conforms(&sample, &["run"], &doc);

    let text_out = sample.run(&["run", "--only", "types", "--delta", "HEAD"]);
    assert_eq!(code(&text_out), 1);
    let stdout = String::from_utf8_lossy(&text_out.stdout);
    assert!(stdout.contains("app.my-types"), "{stdout}");

    write(sample.dir.path(), "app/code.txt", "badlint\n");
    let (doc, out) = sample.json(&["run", "app.my-lint"]);
    assert_eq!(code(&out), 1, "{doc:#}");
    crate::common::conforms(&sample, &["run"], &doc);
}
