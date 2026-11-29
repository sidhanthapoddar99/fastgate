//! Run boundaries for unit operands and pre-launch input evidence.

mod common;

use common::{Project, codes};
use fast_gate_lint::{Status, Tool};

#[test]
fn an_extra_operand_in_unit_args_is_refused_before_launch() {
    let p = Project::new(Tool::Mypy, &[("app/pkg/a.py", ""), ("app/extra.py", "")]);
    let result = p.run(&p.unit(Tool::Mypy, &["pkg/a.py"], &["--strict", "extra.py"]));
    assert_eq!(codes(&result), ["FG9008"]);
    assert!(result.problems()[0].cause.contains("app-mypy: args[2]"));
    assert!(p.calls().is_empty());
}

#[test]
fn one_mypy_root_record_cannot_name_two_supplied_paths() {
    let p = Project::new(Tool::Mypy, &[("app/pkg/a.py", ""), ("app/pkg/b.py", "")]);
    let fake = common::fake(Tool::Mypy).replace("path='pkg/a.py'", r"path='pkg/a.py\x0apkg/b.py'");
    p.set("fake.sh", &fake);
    let result = p.run(&p.unit(Tool::Mypy, &["pkg/*.py"], &[]));
    assert_eq!(codes(&result), ["FG9004"]);
}
