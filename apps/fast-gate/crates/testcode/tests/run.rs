//! Select and read test files on every run, reporting any incomplete reads.

use fast_gate_findings::Status;
use fast_gate_testcode::{Ctx, Enforce, Policy, Settings, check};
use std::fs;
use std::path::Path;

const LONG_PY: &str = "def test_long():\n    a = 1\n    b = 2\n    c = 3\n";

fn project() -> (tempfile::TempDir, Vec<String>) {
    let dir = tempfile::tempdir().expect("temp");
    let files = [
        ("app/tests/test_a.py", LONG_PY),
        ("app/tests/helpers.py", LONG_PY),
        ("src/a.test.ts", "test('a', () => {\n  run();\n});\n"),
        ("src/lib.rs", "pub fn f() {}\n"),
        ("README.md", "# x\n"),
    ];
    for (path, text) in files {
        let to = dir.path().join(path);
        fs::create_dir_all(to.parent().expect("parent")).expect("mkdir");
        fs::write(to, text).expect("write");
    }
    (dir, files.iter().map(|(p, _)| (*p).to_owned()).collect())
}

fn settings(level: Enforce) -> Settings {
    Settings::new(Policy {
        test_length: 3,
        test_length_level: level,
        ..Policy::default()
    })
    .expect("settings")
}

fn run(root: &Path, files: &[String], settings: &Settings) -> fast_gate_findings::UnitResult {
    check(&Ctx {
        root,
        files,
        settings,
        threads: 2,
    })
}

#[test]
fn only_test_files_are_read_on_every_run() {
    let (dir, files) = project();
    let s = settings(Enforce::Warn);
    let first = run(dir.path(), &files, &s);
    assert_eq!(
        (first.files(), first.checked()),
        (3, 3),
        "the Python test file, its helper in a tests folder, and the TypeScript test file"
    );
    assert_eq!(first.findings().len(), 1);
    assert_eq!(first.status(), Status::Passed, "a warning passes");
    let second = run(dir.path(), &files, &s);
    assert_eq!(second.checked(), 3);
    assert_eq!(second.findings(), first.findings());
    fs::write(
        dir.path().join("src/a.test.ts"),
        "test('a', () => {\n  run();\n  again();\n});\n",
    )
    .expect("edit");
    let third = run(dir.path(), &files, &s);
    assert_eq!(third.checked(), 3);
    assert_eq!(third.findings().len(), 2);
    let fail = run(dir.path(), &files, &settings(Enforce::Fail));
    assert_eq!(
        (fail.checked(), fail.status()),
        (3, Status::Failed),
        "the new policy applies to the next run"
    );
}

#[test]
fn a_broken_test_file_is_reported() {
    let (dir, files) = project();
    fs::write(
        dir.path().join("app/tests/test_a.py"),
        "def test_a(:\n    pass\n",
    )
    .expect("break");
    let warn = run(dir.path(), &files, &settings(Enforce::Warn));
    assert_eq!(warn.problems().len(), 1);
    assert_eq!(warn.problems()[0].code.id, "FG9010");
    assert_eq!(
        warn.status(),
        Status::Passed,
        "a warning when every rule only warns"
    );
    let fail = run(dir.path(), &files, &settings(Enforce::Fail));
    assert_eq!(
        fail.status(),
        Status::NotRun,
        "an error when a rule would fail"
    );
}

#[test]
fn a_test_beside_a_grammar_gap_is_still_measured_and_the_gap_is_named() {
    let (dir, mut files) = project();
    // tree-sitter-typescript 0.23.2 cannot read `typeof import(..)` as a type argument.
    let gap = "vi.mock('./x', async (original) => ({\n  ...(await original<typeof import('./x')>()),\n}));\n\
               test('long', () => {\n  a();\n  b();\n  c();\n});\n";
    fs::write(dir.path().join("src/gap.test.ts"), gap).expect("write");
    files.push("src/gap.test.ts".to_owned());
    let r = run(dir.path(), &files, &settings(Enforce::Warn));
    let gap_findings: Vec<_> = r
        .findings()
        .iter()
        .filter(|f| f.file.as_deref() == Some("src/gap.test.ts"))
        .collect();
    assert_eq!(gap_findings.len(), 1, "the test after the gap is measured");
    assert_eq!(r.problems().len(), 1);
    assert!(
        r.problems()[0].cause.starts_with("src/gap.test.ts:2:"),
        "{}",
        r.problems()[0].cause
    );
    let again = run(dir.path(), &files, &settings(Enforce::Warn));
    assert_eq!((again.checked(), again.problems().len()), (4, 1));
}

#[test]
fn a_rust_helper_in_a_test_folder_is_read_without_the_word_test() {
    let dir = tempfile::tempdir().expect("temp");
    let helper =
        "pub async fn settle() {\n    tokio::time::sleep(Duration::from_secs(5)).await;\n}\n";
    let to = dir.path().join("tests/support/server.rs");
    fs::create_dir_all(to.parent().expect("parent")).expect("mkdir");
    fs::write(&to, helper).expect("write");
    let files = ["tests/support/server.rs".to_owned()];
    let result = check(&Ctx {
        root: dir.path(),
        files: &files,
        settings: &Settings::default(),
        threads: 1,
    });
    let rules: Vec<_> = result
        .findings()
        .iter()
        .filter_map(|f| f.rule.as_deref())
        .collect();
    assert_eq!(rules, ["test-sleep"]);
    assert_eq!(result.status(), Status::Passed, "a wait only warns");
}

#[test]
fn an_ancestor_link_cannot_move_a_selected_test_outside_the_project() {
    let (dir, _) = project();
    let outside = tempfile::tempdir().expect("outside");
    fs::write(outside.path().join("test_outside.py"), LONG_PY).expect("write");
    std::os::unix::fs::symlink(outside.path(), dir.path().join("linked")).expect("link");
    let r = run(
        dir.path(),
        &["linked/test_outside.py".into()],
        &settings(Enforce::Warn),
    );
    assert_eq!(r.status(), Status::NotRun);
    assert_eq!(r.problems()[0].code.id, "FG9010");
}
