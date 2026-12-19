//! Which programs a command can reach, and what counts when the name is computed.
use super::whole::{COMMAND, NOTE, Project};
use crate::common::commit;

#[test]
fn a_computed_program_counts_edits_beyond_the_target_boundary() {
    let project = Project::command(&format!(
        "[boundary.script]\npaths = ['note', 'launch.ts']\n{COMMAND}boundary = 'script'\n"
    ));
    project.write("note", &format!("{NOTE}if false; then bun launch.ts; fi\n"));
    project.write(
        "launch.ts",
        "const name = process.argv[2];\nBun.spawn([name]);\n",
    );
    commit(
        project.root(),
        "a computed launch and a tracked file outside the boundary",
    );
    let first = project.fresh_once("a computed command can still reuse a pass");
    project.write("data/input.txt", "an unstaged edit");
    project.fresh_once("a tracked file outside the boundary changed");
    assert!(first.to_string().contains("launch.ts:2"), "{first}");
}
