//! What a person is told about a unit that ran although a pass could have answered it.

use super::{ALL, Project};
use crate::common::{conforms, document, stdout};

#[test]
fn why_explains_a_unit_of_the_lint_and_typecheck_rungs() {
    let project = Project::new();
    for unit in ALL {
        let text = stdout(&project.run(&["why", unit]));
        assert!(text.contains("no run of it is recorded"), "{unit}: {text}");
        project.settled(unit, "the first check");
        let text = stdout(&project.run(&["why", unit]));
        assert!(text.contains("cache: the action, tools"), "{unit}: {text}");
        assert!(text.contains("origin run "), "{unit}: {text}");
        let (doc, exit) = document(&project.run(&["why", unit, "--json"]));
        assert_eq!(exit, 0, "{unit}: {doc:#}");
        conforms(&project.sample, &["why"], &doc);
        assert_eq!(doc["cache"]["state"], "reused", "{unit}: {doc:#}");
    }
}

/// One line for each reason, with the names of the units that share it.
#[test]
fn a_gate_says_why_a_unit_ran() {
    let project = Project::new();
    project.run(&["gate", "--all"]);
    project.write("app/a.py", "a = 3\n");
    project.write("app/b.py", "b = 3\n");
    let text = stdout(&project.run(&["gate", "--all"]));
    let line = "  py, ty ran: there is no matching verified pass";
    assert!(text.contains(line), "{text}");
    assert!(text.contains("  ts reused from "), "{text}");
}
