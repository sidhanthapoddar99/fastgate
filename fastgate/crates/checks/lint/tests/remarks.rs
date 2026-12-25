//! A tool that writes a remark to stderr in each of its calls: its version, its list of files, its
//! settings and its check. Node does so when a variable asks for a feature that will go.

use crate::common::{Project, fake};
use fastgate_diag::findings::Status;
use fastgate_workspace::check::Tool;

const REMARK: &str = "echo '(node:7) ExperimentalWarning: a feature may go' >&2\n";

#[test]
fn a_remark_in_each_call_of_a_tool_ends_no_check() {
    let python: &[_] = &[("app/pkg/a.py", "x = 1\n")];
    let web: &[_] = &[("app/src/a.ts", "const a = 1;\n")];
    let types: &[_] = &[("app/tsconfig.json", "{}\n"), ("app/a.ts", "")];
    for (tool, files, paths, args) in [
        (Tool::Ruff, python, &["pkg"][..], &[][..]),
        (Tool::Mypy, python, &["pkg"], &[]),
        (Tool::Ty, python, &["pkg"], &[]),
        (Tool::Oxlint, web, &["src"], &[]),
        (
            Tool::Oxlint,
            &[("app/src/a.ts", "warn\n")],
            &["src"],
            &["--max-warnings=1"],
        ),
        (Tool::Oxfmt, web, &["src"], &[]),
        (Tool::Tsc, types, &[], &[]),
        (Tool::BunCheck, types, &[], &[]),
    ] {
        let project = Project::new(tool, files);
        let unit = project.unit(tool, paths, args);
        let quiet = project.run(&unit);
        assert_eq!(quiet.status(), Status::Passed, "{:?}", quiet.problems());
        project.set("fake.sh", &format!("{REMARK}{}", fake(tool)));
        let told = project.run(&unit);
        assert_eq!(told.status(), Status::Passed, "{:?}", told.problems());
        assert_eq!(told.checked(), quiet.checked(), "{}", tool.name());
    }
}

/// A list of files is the same whatever stands beside it, and one that failed is still none.
#[test]
fn a_list_that_failed_is_refused_with_the_words_of_the_tool() {
    let project = Project::new(Tool::Ruff, &[("app/pkg/a.py", "x = 1\n")]);
    let broken =
        "case \"$*\" in *--show-files*) echo 'Cause: Unknown rule selector' >&2; exit 2 ;; esac\n";
    project.set("fake.sh", &format!("{broken}{}", fake(Tool::Ruff)));
    let told = project.run(&project.unit(Tool::Ruff, &["pkg"], &[]));
    assert_eq!(told.status(), Status::NotRun);
    let cause = &told.problems()[0].cause;
    assert!(cause.contains("Unknown rule selector"), "{cause}");
}
