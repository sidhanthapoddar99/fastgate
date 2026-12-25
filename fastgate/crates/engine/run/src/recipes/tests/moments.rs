//! A file that is written while a block runs, and one that was written just before.

use super::{NONE, Project, copies};

#[test]
fn an_input_that_was_written_while_the_block_ran_has_it_run_again() {
    if crate::test_process::reran() {
        return;
    }
    let recipe = "run: [[sh, -c, 'echo a >> RAN; cp in a.out; echo b > in']]\n\
                  reads: [in]\nwrites: [a.out]\n";
    let recipes = [("a", recipe.to_owned())];
    let project = Project::new(&recipes, "a", &[("in", "one\n")]);
    assert_eq!(project.make(), ["a"]);
    // The old content is back, but the block may have read the other one.
    project.write("in", "one\n");
    let why = "a file that it depends on was written while it last ran";
    assert_eq!(project.due(), [("a".into(), why.into())]);
}

#[test]
fn an_edit_right_before_a_long_run_does_not_have_it_run_twice() {
    if crate::test_process::reran() {
        return;
    }
    let (name, recipe) = copies("a", "in", "a.out", "reads: [in]");
    // When it ends, the edit is no longer too new for its times to vouch for it.
    let recipe = recipe.replace("; head", "; sleep 2.2; head");
    let project = Project::new(&[(name, recipe)], "a", &[("in", "one\n")]);
    assert_eq!(project.make(), ["a"]);
    assert_eq!(project.make(), NONE);
}
