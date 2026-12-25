//! A file that a recipe makes and no `writes` names. What a test opened of them counts for its
//! pass, and behind a recipe that names no file at all nothing is kept.

use super::{asked, project};
use std::fs;

/// A recipe that says nothing of its files, and one that names a part of them.
const NAMES: [&str; 2] = ["", "writes = ['made/types']\n"];
/// Outside the test's boundary, and inside it.
const FOLDERS: [&str; 2] = ["made", "data/made"];

fn script(folder: &str, extra: &str, note: &str) -> String {
    format!(
        "# {note}\nmkdir -p made {folder}\necho made >> .git/made\necho good > made/types\n\
         echo {extra} > {folder}/extra\n"
    )
}

#[test]
fn a_test_runs_again_when_a_file_that_its_recipe_does_not_name_changed() {
    for writes in NAMES {
        for folder in FOLDERS {
            let project = project();
            let config = fs::read_to_string(project.root().join("fastgate.toml"));
            let config = config
                .expect("read")
                .replace("writes = ['made/types']\n", writes);
            project.write("fastgate.toml", &config);
            project.write(".gitignore", "/target\n/made\n/data/made\n");
            // The test's own words hide which file it opens.
            let (above, last) = folder.split_at(folder.len() - 2);
            let reads = format!("d={above}\ncat \"${{d}}{last}/extra\"\n");
            project.write("note", &reads);
            project.write("seed/types", &script(folder, "one", ""));
            let what = format!("{folder} with {writes:?}");
            let run = || {
                let (got, report) = asked(&project, &["run"], &["t"]);
                (got, format!("{what}: {report:#}"))
            };
            let (got, report) = run();
            assert_eq!(got, (1, 0, 0), "{report}");
            project.write("seed/types", &script(folder, "one", "the same files"));
            let (got, report) = run();
            assert_eq!(got, (1, usize::from(!writes.is_empty()), 0), "{report}");
            project.write("seed/types", &script(folder, "two", ""));
            let (got, report) = run();
            assert_eq!(got, (1, 0, 0), "{report}");
        }
    }
}
