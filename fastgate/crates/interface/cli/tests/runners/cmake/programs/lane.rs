//! Per-program reuse for a target whose boundary's lane leaves a file Git lists out. Nobody
//! watches a listed file, so leaving one out costs no program its pass; only a watch on ignored
//! files in the target's reach does, because a program that does not run is not watched.

use super::super::project::CONFIG;
use super::{CHANGED_A, EVERY, Programs};
use crate::common::commit;

/// The target's lane: every file of the project but `other/`, which Git lists.
const LANE: &str = "[boundary.fixture]\npaths = ['CMakeLists.txt', '*.c', 'data.txt', 'notes/**', \
                    '.fastgate/**', 'dist/**', '.gitignore']\n";

/// The two programs of [`Programs`] under [`LANE`], with `ignored`, a file Git ignores in the
/// lane that the key leaves out, when given.
fn in_a_lane(ignored: Option<&str>) -> Option<Programs> {
    let programs = Programs::new(Some(EVERY))?;
    programs.edit("other/listed.txt", "outside the lane\n");
    if let Some(path) = ignored {
        let rules = std::fs::read_to_string(programs.project.sample.dir.path().join(".gitignore"))
            .unwrap_or_default();
        programs.edit(".gitignore", &format!("{rules}/{path}\n"));
        programs.edit(path, "unnamed\n");
    }
    let target = CONFIG.replace("[target.c]\n", "[target.c]\nboundary = 'fixture'\n");
    programs.config(&format!("{LANE}{target}"), "");
    commit(
        programs.project.sample.dir.path(),
        "a lane that leaves a listed file out",
    );
    Some(programs)
}

#[test]
fn a_program_the_edit_does_not_reach_keeps_its_pass_beside_a_listed_file_outside_the_lane() {
    let Some(programs) = in_a_lane(None) else {
        return;
    };
    assert_eq!(programs.ran(&[]), ["a", "b"]);
    programs.edit("part_a.c", CHANGED_A);
    let (report, exit) = programs.run(&[]);
    assert_eq!(exit, 0, "{report}");
    let watched = report["stages"].to_string().contains("cache_input_watch");
    assert!(!watched, "nothing in reach to watch: {report}");
    assert_eq!(
        programs.said(),
        ["a"],
        "only the program the edit changed runs: {report}"
    );
}

/// While ignored files in the target's reach are watched, every program runs: one that did not
/// run would not be watched, and what it reads would be missing from the new pass.
#[cfg(target_os = "linux")]
#[test]
fn every_program_runs_while_an_ignored_file_in_reach_is_watched() {
    let Some(programs) = in_a_lane(Some("dist/fixture.json")) else {
        return;
    };
    assert_eq!(programs.ran(&[]), ["a", "b"]);
    programs.edit("part_a.c", CHANGED_A);
    assert_eq!(programs.ran(&[]), ["a", "b"]);
}
