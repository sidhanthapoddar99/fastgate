//! A run over a project: test files found by name, unchanged ones answered from the cache, and a
//! file that cannot be read whole reported, never passed in silence.

use fast_gate_findings::{Cache, Status};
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

fn run(
    root: &Path,
    files: &[String],
    settings: &Settings,
    cache: &Cache,
) -> fast_gate_findings::UnitResult {
    check(&Ctx {
        root,
        files,
        settings,
        cache: Some(cache),
        threads: 2,
    })
}

#[test]
fn only_test_files_are_read_and_unchanged_ones_come_from_the_cache() {
    let (dir, files) = project();
    let cache_dir = tempfile::tempdir().expect("cache");
    let cache = Cache::new(cache_dir.path().to_path_buf());
    let s = settings(Enforce::Warn);
    let first = run(dir.path(), &files, &s, &cache);
    assert_eq!(
        (first.files, first.checked, first.cached),
        (3, 3, 0),
        "the Python test file, its helper in a tests folder, and the TypeScript test file"
    );
    assert_eq!(first.findings.len(), 1);
    assert_eq!(first.status, Status::Passed, "a warning passes");
    let second = run(dir.path(), &files, &s, &cache);
    assert_eq!((second.checked, second.cached), (0, 3));
    assert_eq!(second.findings, first.findings);
    fs::write(
        dir.path().join("src/a.test.ts"),
        "test('a', () => {\n  run();\n  again();\n});\n",
    )
    .expect("edit");
    let third = run(dir.path(), &files, &s, &cache);
    assert_eq!((third.checked, third.cached), (1, 2));
    assert_eq!(third.findings.len(), 2);
    let fail = run(dir.path(), &files, &settings(Enforce::Fail), &cache);
    assert_eq!(
        (fail.checked, fail.status),
        (3, Status::Failed),
        "a new policy is a new key"
    );
}

#[test]
fn a_broken_test_file_is_reported_and_not_cached() {
    let (dir, files) = project();
    fs::write(
        dir.path().join("app/tests/test_a.py"),
        "def test_a(:\n    pass\n",
    )
    .expect("break");
    let cache_dir = tempfile::tempdir().expect("cache");
    let cache = Cache::new(cache_dir.path().to_path_buf());
    let warn = run(dir.path(), &files, &settings(Enforce::Warn), &cache);
    assert_eq!(warn.problems.len(), 1);
    assert_eq!(warn.problems[0].code.id, "FG9010");
    assert_eq!(
        warn.status,
        Status::Passed,
        "a warning when every rule only warns"
    );
    let fail = run(dir.path(), &files, &settings(Enforce::Fail), &cache);
    assert_eq!(
        fail.status,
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
    let cache_dir = tempfile::tempdir().expect("cache");
    let cache = Cache::new(cache_dir.path().to_path_buf());
    let r = run(dir.path(), &files, &settings(Enforce::Warn), &cache);
    let gap_findings: Vec<_> = r
        .findings
        .iter()
        .filter(|f| f.file.as_deref() == Some("src/gap.test.ts"))
        .collect();
    assert_eq!(gap_findings.len(), 1, "the test after the gap is measured");
    assert_eq!(r.problems.len(), 1);
    assert!(
        r.problems[0].cause.starts_with("src/gap.test.ts:2:"),
        "{}",
        r.problems[0].cause
    );
    let again = run(dir.path(), &files, &settings(Enforce::Warn), &cache);
    assert_eq!(
        (again.cached, again.problems.len()),
        (3, 1),
        "a file read in part is never cached"
    );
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
        cache: None,
        threads: 1,
    });
    let rules: Vec<_> = result
        .findings
        .iter()
        .filter_map(|f| f.rule.as_deref())
        .collect();
    assert_eq!(rules, ["test-sleep"]);
    assert_eq!(result.status, Status::Passed, "a wait only warns");
}
