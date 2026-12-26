//! The unified rule for C programs: build-read files count through what is built from them, every
//! other counted file counts for all tests until `data-readers` narrows it, `reads: []` written or
//! omitted produces the exact same key, and worktrees + subdirectory libraries work identically.

use super::super::project::{ALONE, SHARED, passes};
use super::{CHANGED_A, LISTS, Programs};
use crate::common::{commit, git};
use std::fs;

#[test]
fn a_data_file_runs_every_program_until_data_readers_narrows_it() {
    let Some(programs) = Programs::new() else {
        return;
    };
    programs.edit("extra/fixture.txt", "1\n");
    programs.edit("notes/shared.txt", "1\n");
    assert_eq!(programs.ran(&[]), ["a", "b"]);
    // Without `data-readers`, a non-built data file runs every program.
    programs.edit("notes/b.txt", "2\n");
    assert_eq!(programs.ran(&[]), ["a", "b"]);

    // With `data-readers`, each glob narrows only its matched files; overlapping globs union; `[]`
    // means no test reads matched files while running.
    programs.config(
        ALONE,
        "",
        "",
        "    data-readers:\n      'notes/**': [b]\n      'notes/shared.txt': [a]\n      'extra/**': []\n",
    );
    assert_eq!(programs.ran(&[]), ["a", "b"]);
    programs.edit("notes/b.txt", "3\n");
    assert_eq!(programs.ran(&[]), ["b"], "only named reader b runs");
    programs.edit("notes/shared.txt", "2\n");
    assert_eq!(programs.ran(&[]), ["a", "b"], "overlapping globs union");
    programs.edit("extra/fixture.txt", "2\n");
    assert_eq!(
        programs.ran(&[]),
        Vec::<String>::new(),
        "empty reader list runs no program"
    );
}

#[test]
fn data_readers_stops_with_fg4015_on_unknown_test_or_unmatched_glob() {
    let Some(programs) = Programs::new() else {
        return;
    };
    // Unknown CTest test name stops `run` with FG4015 and exit 2.
    programs.config(
        ALONE,
        "",
        "",
        "    data-readers:\n      'notes/**': [no_such_test]\n",
    );
    let (doc, exit) = programs.run(&[]);
    assert_eq!(exit, 2, "{doc:#}");
    assert!(
        doc["diagnostics"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|d| d["code"] == "FG4015"),
        "{doc:#}"
    );

    // Unmatched glob stops both `run` and `check` with FG4015 and exit 2.
    programs.config(
        ALONE,
        "",
        "",
        "    data-readers:\n      'missing/**': [b]\n",
    );
    let (doc, exit) = programs.run(&[]);
    assert_eq!(exit, 2, "{doc:#}");
    assert!(
        doc["diagnostics"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|d| d["code"] == "FG4015"),
        "{doc:#}"
    );
    let (check, check_out) = programs.project.sample.json(&["check"]);
    assert_eq!(crate::common::code(&check_out), 2, "{check:#}");
    assert!(
        check["diagnostics"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|d| d["code"] == "FG4015"),
        "{check:#}"
    );
}

#[test]
fn a_source_file_read_at_run_time_through_command_line_or_working_folder_runs_its_program() {
    let Some(programs) = Programs::new() else {
        return;
    };
    let lists = LISTS.replace(
        "COMMAND test_b WORKING_DIRECTORY ${CMAKE_BINARY_DIR}/b",
        "COMMAND test_b ${CMAKE_CURRENT_SOURCE_DIR}/part_b.c WORKING_DIRECTORY ${CMAKE_CURRENT_SOURCE_DIR}",
    );
    programs.edit("CMakeLists.txt", &lists);
    assert_eq!(programs.ran(&[]), ["a", "b"]);
    // A comment-only edit changes no compiled binary bytes, yet `b` names `part_b.c` on its
    // command line and runs in the checkout, so `b` must run while `a` keeps its pass.
    programs.edit(
        "part_b.c",
        "/* comment */\nint part_b(void) { return 1; }\n",
    );
    assert_eq!(programs.ran(&[]), ["b"]);
}

#[test]
fn an_unincluded_header_a_new_file_below_a_glob_and_a_moved_file_run_their_tests() {
    let Some(programs) = Programs::new() else {
        return;
    };
    programs.edit("unused.h", "#define UNUSED 1\n");
    programs.config(ALONE, "", "", "    data-readers:\n      'notes/**': [b]\n");
    assert_eq!(programs.ran(&[]), ["a", "b"]);
    // Nothing includes `unused.h`, so the build never read it: editing it runs every program.
    programs.edit("unused.h", "#define UNUSED 2\n");
    assert_eq!(programs.ran(&[]), ["a", "b"]);
    // A new file below `notes/**` runs its named reader `b`.
    programs.edit("notes/extra.txt", "1\n");
    assert_eq!(programs.ran(&[]), ["b"]);
    // Moving a file inside `notes/**` changes both the old and new paths, running `b`.
    let root = programs.project.sample.dir.path();
    fs::rename(root.join("notes/extra.txt"), root.join("notes/moved.txt")).expect("rename");
    assert_eq!(programs.ran(&[]), ["b"]);
}

#[test]
fn reads_empty_written_or_omitted_gives_the_same_program_key() {
    let Some(programs) = Programs::new() else {
        return;
    };
    assert_eq!(programs.ran(&[]), ["a", "b"]);
    // Add `reads: []` to the boundary config and edit `part_a.c`: `b` keeps its pass!
    programs.config(ALONE, "", "", "    reads: []\n");
    programs.edit("part_a.c", CHANGED_A);
    assert_eq!(
        programs.ran(&[]),
        ["a"],
        "writing `reads: []` must produce the exact same program key"
    );
    // Remove `reads: []` again and edit `part_a.c`: `b` still keeps its pass!
    programs.config(ALONE, "", "", "");
    programs.edit(
        "part_a.c",
        "int part_a(void) { volatile int one = 2; return one - 1; }\n",
    );
    assert_eq!(
        programs.ran(&[]),
        ["a"],
        "omitting `reads: []` must produce the exact same program key"
    );
}

#[test]
fn two_worktrees_share_program_passes_and_a_library_built_in_another_folder_counts() {
    let Some(programs) = Programs::new() else {
        return;
    };
    let sub_lists = "
cmake_minimum_required(VERSION 3.15)
project(fixture C)
set(CMAKE_BUILD_RPATH_USE_ORIGIN ON)
enable_testing()
add_subdirectory(sub)
add_library(parts part_a.c part_b.c)
add_executable(test_a test_a.c)
target_link_libraries(test_a parts)
add_executable(test_b test_b.c)
target_link_libraries(test_b parts helper)
file(MAKE_DIRECTORY ${CMAKE_BINARY_DIR}/a)
file(MAKE_DIRECTORY ${CMAKE_BINARY_DIR}/b)
add_test(NAME a COMMAND test_a WORKING_DIRECTORY ${CMAKE_BINARY_DIR}/a)
add_test(NAME b COMMAND test_b WORKING_DIRECTORY ${CMAKE_BINARY_DIR}/b)
";
    programs.edit("CMakeLists.txt", sub_lists);
    programs.edit(
        "sub/CMakeLists.txt",
        "add_library(helper SHARED helper.c)\n",
    );
    programs.edit("sub/helper.c", "int helper(void) { return 1; }\n");
    let test_b = super::test("b")
        .replace("int part_b(void);", "int part_b(void);\nint helper(void);")
        .replace("part_b() == 1", "part_b() == 1 && helper() == 1");
    programs.edit("test_b.c", &test_b);
    programs.config(SHARED, "", "", "");
    let root = programs.project.sample.dir.path();
    fs::remove_dir_all(root.join(".fastgate-settings")).expect("removed");
    commit(root, "Shared build with subdirectory library");

    // Prime on main worktree.
    assert_eq!(programs.ran(&[]), ["a", "b"]);

    // Second worktree: edit `part_a.c`, `b` reuses its pass across worktrees via the run graph.
    let beside = tempfile::tempdir().expect("a folder");
    let tree = beside.path().join("wt2");
    git(
        root,
        &["worktree", "add", "-q", "--detach", tree.to_str().unwrap()],
    );
    fs::write(tree.join("part_a.c"), CHANGED_A).expect("write");
    let _ = fs::remove_file(&programs.ran);
    passes(&programs.project.run_in(&tree, &["c.unit"], &[]));
    assert_eq!(
        programs.said(),
        ["a"],
        "worktree 2 reuses b's pass from worktree 1"
    );

    // Edit the shared library built in `sub/`: only `b` links it, so only `b` runs.
    fs::write(
        tree.join("sub/helper.c"),
        "int helper(void) { volatile int one = 1; return one; }\n",
    )
    .expect("write");
    let _ = fs::remove_file(&programs.ran);
    passes(&programs.project.run_in(&tree, &["c.unit"], &[]));
    assert_eq!(programs.said(), ["b"], "only b links sub/libhelper.so");
}
