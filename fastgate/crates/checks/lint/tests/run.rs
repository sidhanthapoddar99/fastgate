//! Unit runs against stand-in tools, including repeat runs and launch failures.

use crate::common::{Project, codes};
use fastgate_diag::findings::Status;
use fastgate_workspace::check::Tool;

fn formatter() -> Project {
    Project::new(
        Tool::Oxfmt,
        &[
            ("app/.oxfmtrc.json", "{}"),
            ("app/src/a.ts", "const a = 1;\n"),
            ("app/src/b.ts", "ugly\n"),
        ],
    )
}

#[test]
fn a_formatter_checks_all_inputs_each_time() {
    let p = formatter();
    let unit = p.unit(Tool::Oxfmt, &["src"], &[]);
    let first = p.run(&unit);
    assert_eq!(first.status(), Status::Failed, "{:?}", first.problems());
    assert_eq!((first.files(), first.checked()), (2, 2));
    assert_eq!(first.findings()[0].file.as_deref(), Some("app/src/b.ts"));
    p.clear_calls();
    let second = p.run(&unit);
    assert_eq!((second.checked(), second.status()), (2, Status::Failed));
    assert_eq!(second.findings(), first.findings());
    assert!(p.calls().contains("src/a.ts") && p.calls().contains("src/b.ts"));
    std::fs::write(p.root().join("app/src/b.ts"), "const b = 2;\n").expect("edit");
    let edited = p.run(&unit);
    assert_eq!((edited.checked(), edited.status()), (2, Status::Passed));
    assert!(
        p.calls().contains("src/b.ts") && p.calls().contains("src/a.ts"),
        "{}",
        p.calls()
    );
}

#[test]
fn a_linter_runs_the_whole_unit_again_after_any_change() {
    let p = Project::new(
        Tool::Ruff,
        &[("app/pkg/a.py", "x = 1\n"), ("app/pkg/b.py", "bad = 1\n")],
    );
    let unit = p.unit(Tool::Ruff, &["pkg"], &[]);
    assert_eq!(p.run(&unit).status(), Status::Failed);
    let warm = p.run(&unit);
    assert_eq!((warm.checked(), warm.status()), (2, Status::Failed));
    std::fs::write(p.root().join("app/pkg/b.py"), "fixed = 1\n").expect("edit");
    let r = p.run(&unit);
    assert_eq!((r.checked(), r.status()), (2, Status::Passed));
}

#[test]
fn a_version_other_than_the_pin_is_not_run() {
    let p = Project::new(Tool::Ruff, &[("app/pkg/a.py", "x = 1\n")]);
    let mut unit = p.unit(Tool::Ruff, &["pkg"], &[]);
    unit.version = "0.11.0".into();
    let r = p.run(&unit);
    assert_eq!((r.status(), codes(&r)), (Status::NotRun, vec!["FG9003"]));
    assert_eq!(p.calls(), "argv: --version\n", "only the version probe ran");
}

#[test]
fn a_missing_tool_is_not_run() {
    let p = Project::new(Tool::Ruff, &[("app/pkg/a.py", "x = 1\n")]);
    std::fs::remove_file(p.root().join("app/fake.sh")).expect("remove");
    let r = p.run(&p.unit(Tool::Ruff, &["pkg"], &[]));
    assert_eq!(r.status(), Status::NotRun);
    assert_eq!(codes(&r), ["FG9002"], "the launch input is missing");
    assert!(p.calls().is_empty());
}

#[test]
fn version_pin_errors_never_retain_the_value_in_diagnostics_or_sarif() {
    let p = Project::new(Tool::Ruff, &[("app/pkg/a.py", "x = 1\n")]);
    let mut unit = p.unit(Tool::Ruff, &["pkg"], &[]);
    for pin in [
        "secret value from config\nand another line",
        "1.1-secretPin",
    ] {
        unit.version = pin.into();
        let r = p.run(&unit);
        assert_eq!((r.status(), codes(&r)), (Status::NotRun, vec!["FG9003"]));
        assert!(!r.problems()[0].cause.contains(pin));
        assert!(
            !fastgate_diag::findings::sarif::log(&[r])
                .to_string()
                .contains("secret")
        );
    }
}
