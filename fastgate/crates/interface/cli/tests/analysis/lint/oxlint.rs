//! The ignore files and the suppressions of Oxlint, which hide a finding of a file that did not
//! change.

use crate::common::{Sample, code, commit, git, write};
use std::fs;

const OXLINT: &str = "tools: { lint: { name: oxlint, version: 1.95.0, run: [sh, ./oxlint] } }\n";
const LINTED: &str = "language: typescript\nroot: app\npaths: [app/src/**]\n\
                      format: false\ntypecheck: false\n";
const IGNORED: &str = "/app/.eslintignore\n/app/.gitignore\n/app/oxlint-suppressions.json\n\
                       /app/src/.customignore\n";

fn oxlint_fixture() -> Sample {
    let sample = Sample::with_config(&[
        ("languages/typescript.yaml", OXLINT),
        ("boundaries/web.yaml", LINTED),
        (".fastignore", IGNORED),
    ]);
    let root = sample.dir.path();
    write(root, "app/src/a.ts", "const good = 1;\n");
    write(root, "app/src/b.ts", "debugger;\n");
    fs::write(
        root.join("app/oxlint"),
        r#"
if [ "$1" = --version ]; then echo 'Version: 1.95.0'; exit 0; fi
if [ "$1" = --print-config ]; then echo '{"rules":{}}'; exit 0; fi
case "$*" in
  *--debug=files*)
    echo src/a.ts
    if ! grep -qs b.ts .eslintignore .gitignore src/.customignore; then echo src/b.ts; fi
    exit 0 ;;
esac
case "$*" in
  *src/b.ts*)
    if ! grep -qs b.ts oxlint-suppressions.json; then
      echo '{"diagnostics":[{"message":"unexpected debugger","code":"eslint(no-debugger)","severity":"error","filename":"src/b.ts"}],"number_of_files":2}'
      exit 1
    fi
    echo '{"diagnostics":[],"number_of_files":2}' ;;
  *) echo '{"diagnostics":[],"number_of_files":1}' ;;
esac
"#,
    )
    .unwrap();
    commit(root, "configure native Oxlint");
    sample
}

#[test]
fn removing_an_oxlint_ignore_or_suppression_checks_unchanged_sources() {
    for (name, entry) in [
        (".eslintignore", "src/b.ts\n"),
        (".gitignore", "src/b.ts\n"),
        (
            "oxlint-suppressions.json",
            r#"{"src/b.ts":{"eslint(no-debugger)":{"count":1}}}"#,
        ),
    ] {
        let sample = oxlint_fixture();
        let root = sample.dir.path();
        let input = format!("app/{name}");
        fs::write(root.join(&input), entry).unwrap();
        git(root, &["add", &input]);
        git(root, &["commit", "-qm", "hide the tracked finding"]);
        fs::remove_file(root.join(input)).unwrap();
        let (doc, out) = sample.json(&["run", "--only", "lint", "--delta", "HEAD"]);
        assert_eq!(code(&out), 1, "{name}: {doc}");
        assert_eq!(doc["targets"][0]["checked"], 2, "{doc}");
        assert_eq!(
            doc["targets"][0]["findings"][0]["file"], "app/src/b.ts",
            "{doc}"
        );
    }
}

#[test]
fn removing_an_oxlint_custom_ignore_in_a_child_directory_checks_unchanged_sources() {
    let sample = oxlint_fixture();
    let root = sample.dir.path();
    let flags = "lint: { flags: ['--ignore-path=.customignore'] }\n";
    sample.write(".fastgate/boundaries/web.yaml", &format!("{LINTED}{flags}"));
    let ignore = "app/src/.customignore";
    fs::write(root.join(ignore), "b.ts\n").unwrap();
    git(root, &["add", ".fastgate", ignore]);
    git(
        root,
        &["commit", "-qm", "ignore a source from its own directory"],
    );

    let (before, out) = sample.json(&["run", "--only", "lint", "--delta", "HEAD~1"]);
    assert_eq!(code(&out), 0, "{before}");
    assert_eq!(before["targets"][0]["checked"], 1, "{before}");
    fs::remove_file(root.join(ignore)).unwrap();
    let (after, out) = sample.json(&["run", "--only", "lint", "--delta", "HEAD"]);
    assert_eq!(code(&out), 1, "{after}");
    assert_eq!(after["targets"][0]["checked"], 2, "{after}");
    assert_eq!(
        after["targets"][0]["findings"][0]["file"], "app/src/b.ts",
        "{after}"
    );
}
