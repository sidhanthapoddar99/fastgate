//! Regular files left behind by tests in a working folder inside the build folder do not count
//! while their stamp holds, and a second attempt only withholds the pass of the test that ran
//! twice.

use super::super::project::ALONE;
use super::{CHANGED_A, Programs, test};
use crate::common::commit;

const SHARED_DIR_LISTS: &str = r#"
cmake_minimum_required(VERSION 3.15)
project(fixture C)
enable_testing()
add_library(parts part_a.c part_b.c)
add_executable(test_a test_a.c)
target_link_libraries(test_a parts)
add_executable(test_b test_b.c)
target_link_libraries(test_b parts)
file(MAKE_DIRECTORY ${CMAKE_BINARY_DIR}/shared)
add_test(NAME a COMMAND test_a WORKING_DIRECTORY ${CMAKE_BINARY_DIR}/shared)
add_test(NAME b COMMAND test_b WORKING_DIRECTORY ${CMAKE_BINARY_DIR}/shared)
"#;

#[test]
fn a_test_leftover_in_a_build_folder_does_not_block_reuse() {
    let Some(programs) = Programs::new() else {
        return;
    };
    programs.config(ALONE, "", "", "    data-readers:\n      'notes/**': []\n");
    programs.edit("CMakeLists.txt", SHARED_DIR_LISTS);
    let leaves = test("a").replace(
        "  fclose(ran);\n",
        "  fclose(ran);\n  FILE *f = fopen(\"leftover.psa_its\", \"w\");\n  \
         if (f) { fputs(\"test-state\\n\", f); fclose(f); }\n",
    );
    programs.edit("test_a.c", &leaves);
    commit(
        programs.project.sample.dir.path(),
        "shared dir with leftover",
    );

    assert_eq!(programs.ran(&[]), ["a", "b"]);
    // The leftover must remain on disk (never deleted after a run).
    let leftover_exists = programs
        .project
        .folders()
        .iter()
        .any(|folder| folder.join("build/shared/leftover.psa_its").is_file());
    assert!(leftover_exists, "leftover file must not be deleted");

    // An unchanged run reuses everything even though the leftover is present.
    assert_eq!(programs.ran(&[]), [""; 0], "unchanged run reuses all");

    // Even when the whole-target pass misses, per-program passes reuse both a and b.
    programs.edit("notes/b.txt", "2\n");
    assert_eq!(
        programs.ran(&[]),
        [""; 0],
        "per-program passes reuse both a and b despite leftover"
    );

    // An edit to part_a runs only a; b keeps its pass despite the leftover in shared/.
    programs.edit("part_a.c", CHANGED_A);
    assert_eq!(
        programs.ran(&[]),
        ["a"],
        "only a runs when leftover stays unchanged"
    );
}

#[test]
fn a_build_file_replacing_a_leftover_counts_again() {
    let Some(programs) = Programs::new() else {
        return;
    };
    let lists = format!(
        "{SHARED_DIR_LISTS}\n\
         add_custom_target(maybe_write ALL\n  \
           COMMAND sh ${{CMAKE_SOURCE_DIR}}/maybe_write.sh ${{CMAKE_SOURCE_DIR}}/emit.txt ${{CMAKE_BINARY_DIR}}/shared/state.dat)\n\
         add_dependencies(test_a maybe_write)\n\
         add_dependencies(test_b maybe_write)\n"
    );
    programs.config(
        ALONE,
        "",
        "",
        "    data-readers:\n      emit.txt: []\n      maybe_write.sh: []\n",
    );
    programs.edit("CMakeLists.txt", &lists);
    programs.edit(
        "maybe_write.sh",
        "#!/bin/sh\nset -eu\nif grep -qx on \"$1\"; then\n  cp \"$1\" \"$2\"\nfi\n",
    );
    programs.edit("emit.txt", "off\n");
    // `a` writes `state.dat` on its first run when missing.
    let leaves = test("a").replace(
        "  fclose(ran);\n",
        "  fclose(ran);\n  FILE *chk = fopen(\"state.dat\", \"r\");\n  \
         if (!chk) { FILE *f = fopen(\"state.dat\", \"w\"); if (f) { fputs(\"from-test\\n\", f); fclose(f); } }\n  \
         else { fclose(chk); }\n",
    );
    programs.edit("test_a.c", &leaves);

    assert_eq!(programs.ran(&[]), ["a", "b"]);
    // Confirm `state.dat` is currently skipped as a leftover: editing part_a runs only a.
    programs.edit("part_a.c", CHANGED_A);
    assert_eq!(programs.ran(&[]), ["a"]);

    // Now the build overwrites `shared/state.dat` with new content and a new stamp; it must count
    // again, running every test in `shared/`.
    programs.edit("emit.txt", "on\n");
    assert_eq!(
        programs.ran(&[]),
        ["a", "b"],
        "build-written file replacing a leftover must count for all tests in that folder"
    );
}

#[test]
fn when_one_of_three_tests_runs_twice_the_other_two_keep_their_pass() {
    let Some(programs) = Programs::new() else {
        return;
    };
    let flaky = programs.project.tools.path().join("flaky");
    programs.config(
        ALONE,
        &format!(", FLAKY: '{}'", flaky.display()),
        "",
        "    data-readers:\n      'notes/**': []\n",
    );
    let lists = r#"
cmake_minimum_required(VERSION 3.15)
project(fixture C)
enable_testing()
add_library(parts part_a.c part_b.c part_c.c)
add_executable(test_a test_a.c)
target_link_libraries(test_a parts)
add_executable(test_b test_b.c)
target_link_libraries(test_b parts)
add_executable(test_c test_c.c)
target_link_libraries(test_c parts)
file(MAKE_DIRECTORY ${CMAKE_BINARY_DIR}/shared)
add_test(NAME a COMMAND test_a WORKING_DIRECTORY ${CMAKE_BINARY_DIR}/shared)
add_test(NAME b COMMAND test_b WORKING_DIRECTORY ${CMAKE_BINARY_DIR}/shared)
add_test(NAME c COMMAND test_c WORKING_DIRECTORY ${CMAKE_BINARY_DIR}/shared)
"#;
    let once_c = test("c").replace(
        "  return part_c()",
        "  const char *flaky = getenv(\"FLAKY\");\n  FILE *seen = fopen(flaky, \"r\");\n  \
         if (!seen) {\n    fclose(fopen(flaky, \"w\"));\n    return 1;\n  }\n  fclose(seen);\n  \
         return part_c()",
    );
    programs.edit("CMakeLists.txt", lists);
    programs.edit("part_c.c", "int part_c(void) { return 1; }\n");
    programs.edit("test_c.c", &once_c);

    let (doc, exit) = programs.run(&[]);
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(programs.said(), ["a", "b", "c", "c"], "{doc:#}");

    // Force a group miss without changing a/b/c's keys: a and b kept their passes; only c runs.
    programs.edit("notes/b.txt", "2\n");
    assert_eq!(
        programs.ran(&[]),
        ["c"],
        "only the test that ran twice keeps no pass; a and b keep theirs"
    );
}
