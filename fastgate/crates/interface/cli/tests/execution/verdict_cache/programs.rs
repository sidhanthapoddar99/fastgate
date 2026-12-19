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

#[test]
fn why_lists_each_command_that_keeps_a_pass_from_being_stored() {
    let project = Project::command(COMMAND);
    project.write(
        "note",
        &format!("{NOTE}if false; then sh one.sh; sh two.sh; pytest --lf; fi\n"),
    );
    project.write("one.sh", "sh shared.sh\n");
    project.write("two.sh", "sh shared.sh\nssh host true\n");
    project.write("shared.sh", "docker info\ndocker info\n");
    let report = project.fresh("three independent reasons");
    let id = report["run_id"].as_str().unwrap();
    for args in [vec!["why", "t"], vec!["why", "t", "--run", id, "--json"]] {
        let output = project.sample.kept_command().args(&args).output().unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(output.status.success(), "{text}");
        for part in [
            "one.sh",
            "two.sh",
            "shared.sh",
            "`ssh`",
            "`docker`",
            "`--lf`",
        ] {
            assert!(text.contains(part), "{args:?} missing {part}: {text}");
        }
    }
}
