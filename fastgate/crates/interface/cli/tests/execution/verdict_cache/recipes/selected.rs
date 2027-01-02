//! A changed file that a block counts selects every check behind the block, and the scripts behind
//! its script are such files.

use super::super::whole::Project;
use super::{BOTH, asked, project};
use crate::common::commit;

/// `seed/types` in two files. The first one names the second.
const SOURCES: &str = "echo made >> 'GIT/made'\nmkdir -p made\n. seed/part.sh\n";

fn gated(project: &Project, what: &str, want: (usize, usize, i32)) {
    let (got, report) = asked(project, &["run", "--delta", "HEAD"], &[]);
    assert_eq!(got, want, "{what}: {report:#}");
}

#[test]
fn a_gate_of_the_changes_asks_for_what_waits_for_a_changed_input_of_a_recipe() {
    for made_before in [false, true] {
        let project = project();
        project.write("seed/part.sh", "echo good > made/types\n");
        project.write("seed/types", SOURCES);
        commit(project.root(), "a script behind the script");
        gated(&project, "nothing changed", (0, 0, 0));
        if made_before {
            let (got, report) = asked(&project, &["run", "--only", "tests"], &BOTH);
            assert_eq!(got, (1, 0, 0), "{report:#}");
            gated(&project, "nothing changed since", (0, 0, 0));
        }
        for (path, text) in [
            ("seed/input.txt", "another\n"),
            ("seed/types", &format!("{SOURCES}# the end\n")),
            ("seed/part.sh", "echo 'good, and new' > made/types\n"),
        ] {
            project.write(path, text);
            gated(&project, path, (1, 0, 0));
            commit(project.root(), path);
        }
        project.write("README.md", "no input of anything\n");
        gated(&project, "a file that nobody reads", (0, 0, 0));
    }
}
