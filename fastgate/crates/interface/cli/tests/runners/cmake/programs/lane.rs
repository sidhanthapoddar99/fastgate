//! Per-program reuse for a target whose boundary's lane leaves a file out. Nobody watches a file
//! that Git lists, so leaving one out costs no program its pass. An ignored file in the target's
//! reach is watched, and a program keeps its pass beside it only from a run that opened none.

use super::super::project::CONFIG;
use super::{CHANGED_A, EVERY, Programs};
use crate::common::commit;

/// The target's lane: every file of the project but `other/`, which Git lists. Git ignores `build/`
/// and `*.swp` where a test asks for an ignored file.
const LANE: &str = "[boundary.fixture]\npaths = ['CMakeLists.txt', '*.c', 'data.txt', 'notes/**', \
                    '.fastgate/**', 'dist/**', '.gitignore', \
                    'build/**', '*.swp']\n";

/// The two programs of [`Programs`] under [`LANE`], with `ignored`, a file Git ignores in the
/// lane that the key leaves out, when given.
fn in_a_lane(ignored: Option<&str>) -> Option<Programs> {
    let programs = Programs::new(Some(EVERY))?;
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

/// Commits the project's config: [`LANE`], and the target with the line `more`.
fn lane(programs: &Programs, more: &str) {
    let head = format!("[target.c]\nboundary = 'fixture'\n{more}");
    let target = CONFIG.replace("[target.c]\n", &head);
    programs.config(&format!("{LANE}{target}"), "");
    let root = programs.project.sample.dir.path();
    commit(root, "a lane that leaves a file out");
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

/// The causes of the warning that the tests keep no passes of their own.
#[cfg(target_os = "linux")]
fn told(report: &serde_json::Value) -> Vec<&str> {
    let all = report["diagnostics"].as_array().into_iter().flatten();
    let ours = all.filter(|item| item["code"] == "FG2065");
    ours.filter_map(|item| item["cause"].as_str()).collect()
}

/// A part of `a` that passes, with other code for each `turn`.
#[cfg(target_os = "linux")]
fn part_a(turn: u8) -> String {
    format!("int part_a(void) {{ volatile int one = {turn}; return one / {turn}; }}\n")
}

/// `b` passes only while `file`, which Git ignores, begins as [`in_a_lane`] writes it.
#[cfg(target_os = "linux")]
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

/// Ignored files in reach that no test opens cost no program its pass. A new ignored entry runs each
/// program once, because none ran beside it before.
#[cfg(target_os = "linux")]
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
    assert!(told(&report).is_empty(), "{report}");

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

/// A program that opens an ignored file which nothing names keeps no pass, and the run names the
/// file. An edit that breaks the file ends red.
#[cfg(target_os = "linux")]
#[test]
fn a_program_that_reads_an_ignored_file_runs_again_after_an_edit_to_it() {
    let Some(programs) = in_a_lane(Some("dist/fixture.json")) else {
        return;
    };
    b_reads(&programs, "dist/fixture.json");
    let (report, exit) = programs.run(&[]);
    assert_eq!((exit, programs.said().len()), (0, 2), "{report}");
    let [cause] = told(&report)[..] else {
        panic!("one warning: {report}");
    };
    assert!(
        cause.contains("the ignored `dist/fixture.json` was opened"),
        "{cause}"
    );
    programs.edit("part_a.c", CHANGED_A);
    assert_eq!(programs.ran(&[]), ["a", "b"], "b kept no pass");
    programs.edit("dist/fixture.json", "broken\n");
    let (report, exit) = programs.run(&[]);
    assert_eq!(exit, 1, "{report}");
}

/// The watch does not see who reads a new file, which one program may make for another. So the run
/// in which it comes keeps no pass, and the next one watches it.
#[cfg(target_os = "linux")]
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
            &format!("  FILE *it = fopen(\"{made}\", \"w\"); fputs(\"{text}\", it); fclose(it);\n  FILE *ran"),
        );
        programs.edit("test_a.c", &main);
    };
    makes("one");
    let (report, exit) = programs.run(&[]);
    assert_eq!((exit, programs.said().len()), (0, 2), "{report}");
    let [cause] = told(&report)[..] else {
        panic!("one warning: {report}");
    };
    assert!(
        cause.contains("the ignored `dist/made.txt` came"),
        "{cause}"
    );
    let said = report["targets"][0]["cache"]["programs"].as_array();
    let last = said.and_then(|lines| lines.last());
    assert_eq!(last, Some(&cause.into()), "`why` says it too: {report}");
    makes("two");
    assert_eq!(programs.ran(&[]), ["a", "b"], "b may have read it");
    makes("three");
    assert_eq!(
        programs.ran(&[]),
        ["a"],
        "it was there, and nothing read it"
    );
}

/// What the warning asks for: the file is named for the program and for the target.
#[cfg(target_os = "linux")]
#[test]
fn a_named_ignored_file_runs_only_the_program_that_reads_it() {
    let Some(programs) = in_a_lane(Some("dist/fixture.json")) else {
        return;
    };
    b_reads(&programs, "dist/fixture.json");
    let table = "[cmake]\n\"*\" = []\ntest_b = [\"dist/fixture.json\"]\n";
    programs.edit(".fastgate/reads.toml", table);
    lane(&programs, "reads = ['dist/fixture.json']\n");
    assert_eq!(programs.ran(&[]), ["a", "b"]);
    programs.edit("part_a.c", CHANGED_A);
    let (report, exit) = programs.run(&[]);
    assert_eq!((exit, programs.said().len()), (0, 1), "{report}");
    assert!(told(&report).is_empty(), "{report}");
    programs.edit("dist/fixture.json", "unlike\n");
    assert_eq!(programs.ran(&[]), ["b"]);
    programs.edit("dist/fixture.json", "broken\n");
    let (report, exit) = programs.run(&[]);
    assert_eq!(exit, 1, "{report}");
}

/// Where the watch has a gap, nobody can say what a program opened, so none keeps its pass.
#[cfg(target_os = "linux")]
#[test]
fn more_ignored_folders_than_a_watch_takes_keep_every_program_running() {
    let Some(programs) = in_a_lane(Some("dist/fixture.json")) else {
        return;
    };
    programs.edit("build/CMakeCache.txt", "a large build\n");
    let build = programs.project.sample.dir.path().join("build");
    for folder in 0..4_100 {
        std::fs::create_dir(build.join(folder.to_string())).unwrap();
    }
    assert_eq!(programs.ran(&[]), ["a", "b"]);
    programs.edit("part_a.c", CHANGED_A);
    let (report, exit) = programs.run(&[]);
    assert_eq!((exit, programs.said().len()), (0, 2), "{report}");
    let [cause] = told(&report)[..] else {
        panic!("one warning: {report}");
    };
    assert!(cause.contains("the watch limit is 4096"), "{cause}");
}

/// The way out of the warning: a project whose `.fastignore` leaves the folder out watches nothing.
#[cfg(target_os = "linux")]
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
