//! Per-program reuse for a target whose boundary's lane leaves a file out. Nobody watches a file
//! that Git lists, so leaving one out costs no program its pass. An ignored file in the target's
//! reach is watched: an opened file is stamped onto each stored program row by content, while a
//! file created or changed during the run withholds program passes.

use super::super::project::ALONE;
use super::{CHANGED_A, Programs};
use crate::common::commit;

/// The target's lane: every file of the project but `other/`, which Git lists. Git ignores `build/`
/// and `*.swp` where a test asks for an ignored file.
const LANE_PATHS: &str = "['CMakeLists.txt', '*.c', 'data.txt', 'notes/**', \
                          '.fastgate/**', 'dist/**', '.gitignore', 'build/**', '*.swp']";

/// The two programs of [`Programs`] under [`LANE_PATHS`], with `ignored`, a file Git ignores in
/// the lane that the key leaves out, when given.
fn in_a_lane(ignored: Option<&str>) -> Option<Programs> {
    let programs = Programs::new()?;
    programs.edit("other/listed.txt", "outside the lane\n");
    if let Some(path) = ignored {
        let rules = std::fs::read_to_string(programs.project.sample.dir.path().join(".gitignore"))
            .unwrap_or_default();
        programs.edit(".gitignore", &format!("{rules}/{path}\n/build/\n*.swp\n"));
        programs.edit(path, "unnamed\n");
    }
    lane(&programs, "");
    Some(programs)
}

/// Commits the project's config: [`LANE_PATHS`], and optional indented lines under `test.unit`.
fn lane(programs: &Programs, unit_extra: &str) {
    let ran = programs.ran.display();
    let unit = if unit_extra.is_empty() {
        "  unit: {}\n".to_owned()
    } else {
        format!("  unit:\n{unit_extra}")
    };
    let boundary = format!(
        "language: c\npaths: {LANE_PATHS}\ncase-limit: 20s\n\
         env: {{ RAN: '{ran}' }}\ntest:\n{unit}"
    );
    programs.project.config(&boundary, ALONE);
    commit(
        programs.project.sample.dir.path(),
        "a lane that leaves a file out",
    );
}

/// A part of `a` that passes, with other code for each `turn`.
fn part_a(turn: u8) -> String {
    format!("int part_a(void) {{ volatile int one = {turn}; return one / {turn}; }}\n")
}

/// `b` passes only while `file`, which Git ignores, begins as [`in_a_lane`] writes it.
fn b_reads(programs: &Programs, file: &str) {
    let path = programs.project.sample.dir.path().join(file);
    let read = format!(
        "part_b(void);\nstatic int same(void) {{ FILE *it = fopen(\"{}\", \"r\");\n  \
         return it && fgetc(it) == 'u'; }}\n",
        path.display()
    );
    let text = super::test("b").replacen("part_b(void);\n", &read, 1);
    let text = text.replace("return part_b() == 1", "return part_b() == 1 && same()");
    programs.edit("test_b.c", &text);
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

/// Ignored files in reach that no test opens cost no program its pass. A new ignored entry runs
/// each program once, because none ran beside it before.
#[test]
fn programs_keep_their_passes_beside_ignored_files_that_no_test_opens() {
    let Some(programs) = in_a_lane(Some("dist/fixture.json")) else {
        return;
    };
    assert_eq!(programs.ran(&[]), ["a", "b"]);
    programs.edit("part_a.c", CHANGED_A);
    let (report, exit) = programs.run(&[]);
    let watched = report["stages"].to_string().contains("cache_input_watch");
    assert!(watched && exit == 0, "{report}");
    assert_eq!(programs.said(), ["a"], "{report}");

    programs.edit(".part_a.c.swp", "an editor's own\n");
    programs.edit("part_a.c", part_a(2).as_str());
    assert_eq!(programs.ran(&[]), ["a"]);
    programs.edit("build/CMakeCache.txt", "a developer's own build\n");
    programs.edit("part_a.c", part_a(3).as_str());
    assert_eq!(programs.ran(&[]), ["a", "b"], "neither ran beside build/");
    programs.edit("build/later.txt", "in an entry that was there\n");
    programs.edit("part_a.c", part_a(4).as_str());
    assert_eq!(programs.ran(&[]), ["a"]);
}

/// An opened ignored file is stamped onto each program's stored row by content: while it stays
/// unchanged `b` keeps its pass, and once it changes `b` runs again and catches the break.
#[test]
fn a_program_that_reads_an_ignored_file_runs_again_after_an_edit_to_it() {
    let Some(programs) = in_a_lane(Some("dist/fixture.json")) else {
        return;
    };
    b_reads(&programs, "dist/fixture.json");
    let (report, exit) = programs.run(&[]);
    assert_eq!((exit, programs.said().len()), (0, 2), "{report}");
    programs.edit("part_a.c", CHANGED_A);
    assert_eq!(
        programs.ran(&[]),
        ["a"],
        "b keeps its pass while the opened ignored file is unchanged"
    );
    programs.edit("dist/fixture.json", "broken\n");
    let (report, exit) = programs.run(&[]);
    assert_eq!(exit, 1, "{report}");
    assert!(programs.said().contains(&"b".to_owned()), "{report}");
}

/// The watch does not see who reads a new file, which one program may make for another. So the run
/// in which it comes keeps no pass, and the next one watches it.
#[test]
fn the_run_in_which_a_program_makes_an_ignored_file_keeps_no_pass() {
    let Some(programs) = in_a_lane(Some("dist/fixture.json")) else {
        return;
    };
    let made = programs.project.sample.dir.path().join("dist/made.txt");
    let makes = |text: &str| {
        let made = made.display();
        let main = super::test("a").replace(
            "  FILE *ran",
            &format!(
                "  FILE *it = fopen(\"{made}\", \"w\"); fputs(\"{text}\", it); fclose(it);\n  FILE *ran"
            ),
        );
        programs.edit("test_a.c", &main);
    };
    makes("one");
    let (report, exit) = programs.run(&[]);
    assert_eq!((exit, programs.said().len()), (0, 2), "{report}");
    makes("two");
    assert_eq!(programs.ran(&[]), ["a", "b"], "b may have read it");
    makes("three");
    assert_eq!(
        programs.ran(&[]),
        ["a"],
        "it was there, and nothing read it"
    );
}

/// Naming an ignored file in `reads` and narrowing it with `data-readers` runs only the reader.
#[test]
fn a_named_ignored_file_runs_only_the_program_that_reads_it() {
    let Some(programs) = in_a_lane(Some("dist/fixture.json")) else {
        return;
    };
    b_reads(&programs, "dist/fixture.json");
    lane(
        &programs,
        "    reads: ['dist/fixture.json']\n    data-readers:\n      dist/fixture.json: [b]\n",
    );
    assert_eq!(programs.ran(&[]), ["a", "b"]);
    programs.edit("part_a.c", CHANGED_A);
    let (report, exit) = programs.run(&[]);
    assert_eq!((exit, programs.said().len()), (0, 1), "{report}");
    programs.edit("dist/fixture.json", "unlike\n");
    assert_eq!(programs.ran(&[]), ["b"]);
    programs.edit("dist/fixture.json", "broken\n");
    let (report, exit) = programs.run(&[]);
    assert_eq!(exit, 1, "{report}");
}

/// A project whose `.fastignore` leaves the folder out watches nothing.
#[test]
fn a_folder_that_fastignore_names_is_not_watched() {
    let Some(programs) = in_a_lane(Some("dist/fixture.json")) else {
        return;
    };
    programs.edit(".fastignore", "/dist/\n");
    commit(programs.project.sample.dir.path(), "no test reads it");
    assert_eq!(programs.ran(&[]), ["a", "b"]);
    programs.edit("part_a.c", CHANGED_A);
    let (report, exit) = programs.run(&[]);
    assert_eq!((exit, programs.said().len()), (0, 1), "{report}");
    let watched = report["stages"].to_string().contains("cache_input_watch");
    assert!(!watched, "{report}");
}

#[test]
fn a_replayed_program_must_pass_its_ignored_input_to_the_group() {
    let Some(p) = in_a_lane(Some("dist/fixture.json")) else {
        return;
    };
    b_reads(&p, "dist/fixture.json");
    lane(&p, "    parallel: false\n");
    p.edit("part_a.c", "int part_a(void) { return 2; }\n");
    assert_eq!(p.run(&[]).1, 1);
    assert_eq!(p.said(), ["a", "b"]);
    p.edit("part_a.c", CHANGED_A);
    assert_eq!(p.ran(&[]), ["a"]);
    p.edit("dist/fixture.json", "broken\n");
    super::expect_red(&p);
}
