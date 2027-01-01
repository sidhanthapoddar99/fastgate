//! What a tool left out of the files it was given, and what it found outside them.

use super::ruff_project;
use crate::common::{Project, codes};
use fastgate_diag::findings::Status;
use fastgate_workspace::check::Tool;

#[test]
fn a_whole_unit_the_formatter_ignores_has_not_run() {
    let p = Project::new(Tool::Oxfmt, &[("app/src/a.ts", "const a = 1;\n")]);
    p.set("state", "ignored");
    let r = p.run(&p.unit(Tool::Oxfmt, &["src"], &[]));
    assert_eq!(r.status(), Status::NotRun, "{:?}", r.findings());
    assert_eq!(codes(&r), ["FG9007"]);
}

#[test]
fn an_entry_the_formatter_skips_whole_is_not_run() {
    let p = Project::new(
        Tool::Oxfmt,
        &[("app/src/a.ts", "ugly\n"), ("app/image/a.png", "image\n")],
    );
    let unit = p.unit(Tool::Oxfmt, &["src", "image"], &[]);
    let result = p.run(&unit);
    assert_eq!(result.status(), Status::NotRun);
    assert_eq!(codes(&result), ["FG9007"]);
}

#[test]
fn a_finding_from_outside_a_formatter_chunk_is_not_evidence() {
    let p = Project::new(Tool::Oxfmt, &[("app/src/a.ts", "let x = 1;\n")]);
    p.set("fake.sh", r#"
if [ "$1" = --version ]; then echo 'Version: 0.80.0'; exit 0; fi
printf 'Checking formatting...\n\nother/a.ts (0ms)\nFormat issues found in above 1 files. Run without `--check` to fix.\nFinished in 0ms on 1 files using 1 threads.\n'
exit 1
"#);
    let result = p.run(&p.unit(Tool::Oxfmt, &["src"], &[]));
    assert_eq!(result.status(), Status::NotRun);
    assert_eq!(codes(&result), ["FG9004"]);
    assert!(result.problems()[0].cause.contains("app/other/a.ts"));
}

#[test]
fn a_project_finding_outside_the_batch_fails_without_claiming_coverage() {
    let p = Project::new(Tool::Oxfmt, &[("app/src/a.ts", "let x = 1;\n")]);
    // The formatter walked the folder, including a file outside the input list.
    p.set("other.yaml", "paths: []\n");
    p.set("fake.sh", r#"
if [ "$1" = --version ]; then echo 'Version: 0.80.0'; exit 0; fi
printf 'Checking formatting...\n\nother.yaml (0ms)\nFormat issues found in above 1 files. Run without `--check` to fix.\nFinished in 0ms on 2 files using 1 threads.\n'
exit 1
"#);
    let unit = p.unit(Tool::Oxfmt, &["src"], &[]);
    let result = p.run(&unit);
    assert_eq!(result.status(), Status::Failed, "{:?}", result.problems());
    assert_eq!(result.findings()[0].file.as_deref(), Some("app/other.yaml"));
    assert!(result.covered_paths().is_empty());

    let link = p.root().join("app/other.yaml");
    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink("src/a.ts", link).unwrap();
    assert_eq!(codes(&p.run(&unit)), ["FG9004"]);
}

#[test]
fn a_ruff_finding_outside_the_batch_must_name_a_project_file() {
    let p = ruff_project();
    p.set(
        "fake.sh",
        r#"
if [ "$1" = --version ]; then echo 'ruff 0.17.6'; exit 0; fi
case "$*" in *--show-files*) echo pkg/a.py; exit 0 ;; esac
echo '[2026-11-29][00:00:00][ruff::diagnostics][DEBUG] Checking: pkg/a.py' >&2
echo '[2026-11-29][00:00:00][ruff::commands::check][DEBUG] Checked 1 files in: 1ms' >&2
cat report
if grep -q warning report; then exit 0; fi
exit 1
"#,
    );
    let unit = p.unit(Tool::Ruff, &["pkg"], &[]);
    let item = r#"{"filename":"pkg/b.py","message":"bad"}"#;
    p.set("report", &format!("[{item}]"));
    let result = p.run(&unit);
    assert_eq!(result.status(), Status::Failed, "{:?}", result.problems());
    assert_eq!(result.findings()[0].file.as_deref(), Some("app/pkg/b.py"));

    p.set(
        "report",
        r#"[{"filename":"pkg/b.py","message":"bad","severity":"warning"}]"#,
    );
    let warning = p.run(&unit);
    assert_eq!(warning.status(), Status::Failed, "{:?}", warning.problems());
    assert_eq!(warning.errors(), 0, "keep the tool's severity");
    assert!(warning.covered_paths().is_empty());

    let other = r#"{"filename":"../../gone.py","message":"bad"}"#;
    p.set("report", &format!("[{item},{other}]"));
    let result = p.run(&unit);
    assert_eq!(codes(&result), ["FG9004"]);
    assert!(result.problems()[0].cause.contains("gone.py"));
}

#[test]
fn a_formatter_split_cannot_erase_the_parents_finding() {
    let p = Project::new(
        Tool::Oxfmt,
        &[
            ("app/src/a.ts", "const a = 1;\n"),
            ("app/src/b.py", "pass\n"),
        ],
    );
    p.set("fake.sh", r#"
if [ "$1" = --version ]; then echo 'Version: 0.80.0'; exit 0; fi
printf 'Checking formatting...\n\n'
case "$*" in
  *a.ts*b.py*)
    printf 'src/a.ts (0ms)\nFormat issues found in above 1 files. Run without `--check` to fix.\nFinished in 1ms on 1 files using 1 threads.\n'
    exit 1 ;;
  *a.ts*) printf 'All matched files use the correct format.\nFinished in 1ms on 1 files using 1 threads.\n' ;;
  *) echo 'Expected at least one target file. All matched files may have been excluded by ignore rules.' >&2; exit 2 ;;
esac
"#);
    let result = p.run(&p.unit(Tool::Oxfmt, &["src"], &[]));
    assert_eq!(result.status(), Status::NotRun);
    assert_eq!(codes(&result), ["FG9004"]);
}
