//! What a unit checks and what its cache may answer: the tool's own discovery decides the files,
//! every named path must hold one, and a cached answer stands only while every file and config the
//! tool reads is unchanged.

mod common;

use common::{Project, codes};
use fast_gate_lint::{Status, Tool};

#[test]
fn the_formatter_checks_every_kind_it_formats_not_a_fixed_list() {
    let p = Project::new(
        Tool::Oxfmt,
        &[
            ("app/src/a.ts", "const a = 1;\n"),
            ("app/src/c.json", "ugly\n"),
            ("app/src/d.py", "ugly\n"),
        ],
    );
    let r = p.run(&p.unit(Tool::Oxfmt, &["src"], &[]));
    assert_eq!(r.status, Status::Failed, "{:?}", r.problems);
    let files: Vec<_> = r
        .findings
        .iter()
        .filter_map(|f| f.file.as_deref())
        .collect();
    assert_eq!(
        files,
        ["app/src/c.json"],
        "the tool skips kinds it cannot format"
    );
}

#[test]
fn a_path_that_holds_no_file_is_an_error_naming_it() {
    let p = Project::new(Tool::Ruff, &[("app/pkg/a.py", "x = 1\n")]);
    let r = p.run(&p.unit(Tool::Ruff, &["pkg", "gone"], &[]));
    assert_eq!(r.status, Status::NotRun);
    assert_eq!(codes(&r), ["FG9007"]);
    assert!(
        r.problems[0].cause.contains("`gone`"),
        "{}",
        r.problems[0].cause
    );
}

#[test]
fn mypy_gets_its_globs_expanded_and_the_root_when_no_path_is_named() {
    let p = Project::new(
        Tool::Mypy,
        &[("app/pkg/a.py", "x = 1\n"), ("app/pkg/b.py", "y = 1\n")],
    );
    p.run(&p.unit(Tool::Mypy, &["pkg/*.py"], &[]));
    let call = p.calls();
    assert!(
        call.contains("pkg/a.py pkg/b.py") && !call.contains('*'),
        "{call}"
    );
    p.clear_calls();
    p.run(&p.unit(Tool::Mypy, &[], &[]));
    assert!(p.calls().trim_end().ends_with(" ."), "{}", p.calls());
}

#[test]
fn a_path_that_starts_with_a_dash_is_never_read_as_an_option() {
    let p = Project::new(Tool::Mypy, &[("app/-x.py", "x = 1\n")]);
    p.run(&p.unit(Tool::Mypy, &["-x.py"], &[]));
    assert!(p.calls().contains(" ./-x.py"), "{}", p.calls());
}

#[test]
fn a_config_named_in_the_arguments_is_keyed_by_its_content() {
    let p = Project::new(
        Tool::Ruff,
        &[
            ("app/policy.txt", "bad"),
            ("app/pkg/a.py", "x = 1\n"),
            ("app/pkg/b.py", "bad\n"),
        ],
    );
    let unit = p.unit(Tool::Ruff, &["pkg"], &["--config", "policy.txt"]);
    assert_eq!(p.run(&unit).findings.len(), 1);
    std::fs::write(p.root().join("app/policy.txt"), "x").expect("policy");
    let r = p.run(&unit);
    assert_eq!(r.cached, 0, "a changed config is a miss");
    let files: Vec<_> = r
        .findings
        .iter()
        .filter_map(|f| f.file.as_deref())
        .collect();
    assert_eq!(files, ["app/pkg/a.py"]);
}

#[test]
fn a_new_module_beside_an_unchanged_file_is_a_miss() {
    let mut p = Project::new(Tool::Ruff, &[("app/pkg/a.py", "import foo\n")]);
    let unit = p.unit(Tool::Ruff, &["pkg"], &[]);
    assert_eq!(p.run(&unit).status, Status::Passed);
    p.put("app/pkg/foo/__init__.py", "");
    let r = p.run(&unit);
    assert_eq!(
        r.status,
        Status::Failed,
        "the import's kind changed with the tree"
    );
}

#[test]
fn the_thread_count_is_not_part_of_the_key() {
    let p = Project::new(Tool::Oxlint, &[("app/src/a.ts", "const a = 1;\n")]);
    let unit = p.unit(Tool::Oxlint, &["src"], &[]);
    assert_eq!(
        p.run_with(&unit, fast_gate_lint::Mode::Check, 4).status,
        Status::Passed
    );
    let r = p.run_with(&unit, fast_gate_lint::Mode::Check, 2);
    assert_eq!((r.status, r.cached, r.checked), (Status::Passed, 1, 0));
}

#[test]
fn each_tool_is_held_to_the_cores_it_was_given() {
    let p = Project::new(Tool::Ruff, &[("app/pkg/a.py", "x = 1\n")]);
    p.run_with(
        &p.unit(Tool::Ruff, &["pkg"], &[]),
        fast_gate_lint::Mode::Check,
        3,
    );
    assert!(p.calls().contains("rayon: 3"), "{}", p.calls());
    let t = Project::new(Tool::Tsc, &[("app/tsconfig.json", "{}"), ("app/a.ts", "")]);
    t.run_with(&t.unit(Tool::Tsc, &[], &[]), fast_gate_lint::Mode::Check, 3);
    assert!(t.calls().contains("--checkers 3"), "{}", t.calls());
}

#[test]
fn a_file_git_lists_but_that_is_gone_is_never_handed_to_the_tool() {
    let mut p = Project::new(
        Tool::Oxfmt,
        &[
            ("app/src/a.ts", "const a = 1;\n"),
            ("app/src/gone.ts", "ugly\n"),
        ],
    );
    std::fs::remove_file(p.root().join("app/src/gone.ts")).expect("delete");
    p.files.sort();
    let r = p.run(&p.unit(Tool::Oxfmt, &["src"], &[]));
    assert!(!p.calls().contains("gone.ts"), "{}", p.calls());
    assert_eq!(r.status, Status::Passed, "{:?}", r.problems);
}
