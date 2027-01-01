//! What is refused before the tool checks anything: another version, and arguments or settings that
//! fix files or write the report elsewhere.

use super::ruff_project;
use crate::common::{Project, codes};
use fastgate_diag::findings::Status;
use fastgate_workspace::check::Tool;

#[test]
fn a_projects_argument_that_controls_fixing_or_the_report_is_refused() {
    for args in [
        &["--fix"][..],
        &["--output-format", "text"],
        &["--exit-zero"],
    ] {
        let p = ruff_project();
        let r = p.run(&p.unit(Tool::Ruff, &["pkg"], args));
        assert_eq!(r.status(), Status::NotRun, "{args:?}");
        assert_eq!(codes(&r), ["FG9008"], "{args:?}");
        assert_eq!(p.calls(), "", "{args:?}: the tool never ran");
    }
}

#[test]
fn a_version_banner_before_the_tools_own_is_refused() {
    let p = ruff_project();
    p.set("version.txt", "0.17.6 wrapper\nruff 0.11.0\n");
    let r = p.run(&p.unit(Tool::Ruff, &["pkg"], &[]));
    assert_eq!(r.status(), Status::NotRun);
    assert_eq!(codes(&r), ["FG9003"]);
}

#[test]
fn a_version_change_is_refused_on_a_repeat_run() {
    let p = ruff_project();
    let unit = p.unit(Tool::Ruff, &["pkg"], &[]);
    assert_eq!(p.run(&unit).status(), Status::Passed);
    p.set("version.txt", "ruff 0.18.0\n");
    let r = p.run(&unit);
    assert_eq!(r.status(), Status::NotRun);
    assert_eq!(codes(&r), ["FG9003"]);
}

#[test]
fn a_mypy_version_suffix_must_be_its_compiled_status() {
    let p = Project::new(Tool::Mypy, &[("app/pkg/a.py", "x = 1\n")]);
    p.set(
        "fake.sh",
        "printf 'mypy 2.4.1 (wrapper, actual 2.5.0)\\n'\n",
    );
    let r = p.run(&p.unit(Tool::Mypy, &["pkg"], &[]));
    assert_eq!(r.status(), Status::NotRun);
    assert_eq!(codes(&r), ["FG9003"]);
}

#[test]
fn report_writing_arguments_are_refused_before_any_tool_phase() {
    let p = Project::new(Tool::Mypy, &[("app/pkg/a.py", "x = 1\n")]);
    for args in [
        &["--junit-xml", "pkg/a.py"][..],
        &["--html-report=pkg"],
        &["--output=pkg/a.py"],
        &["--junit-xm=pkg/a.py"],
    ] {
        let mut unit = p.unit(Tool::Mypy, &["pkg"], &[]);
        unit.launcher.extend(args.iter().map(|arg| (*arg).into()));
        let r = p.run(&unit);
        assert_eq!(r.status(), Status::NotRun, "{args:?}");
        assert_eq!(codes(&r), ["FG9008"], "{args:?}");
        assert!(r.problems()[0].cause.contains("controls edits"), "{args:?}");
        assert_eq!(p.calls(), "");
    }
}

#[test]
fn a_mypy_report_in_the_project_config_is_refused() {
    let p = Project::new(
        Tool::Mypy,
        &[
            ("app/pkg/a.py", "x = 1\n"),
            ("app/pyproject.toml", "[tool.mypy]\nhtml_report = 'pkg'\n"),
        ],
    );
    let r = p.run(&p.unit(Tool::Mypy, &["pkg"], &[]));
    assert_eq!(r.status(), Status::NotRun);
    assert_eq!(codes(&r), ["FG9008"]);
    assert!(p.calls().is_empty());
}
