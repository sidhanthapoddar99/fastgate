//! What a test program's pass must rest on beyond its own bytes: the paths a shared build names,
//! the libraries each set of variables loads, the files a flag names, the files outside the
//! checkout, the files it requires, and a first attempt in a call with no second one.

use super::super::project::{ALONE, SHARED};
use super::{CHANGED_A, LISTS, Programs};

/// `b` with a word before its own command's end.
fn b_with(word: &str) -> String {
    LISTS.replace("COMMAND test_b ", &format!("COMMAND test_b {word} "))
}

#[test]
fn a_source_file_that_a_shared_build_names_runs_the_program_after_an_edit() {
    let Some(programs) = Programs::new() else {
        return;
    };
    programs.config(SHARED, "", "", "    data-readers:\n      fixture.txt: []\n");
    programs.edit("fixture.txt", "1\n");
    programs.edit(
        "CMakeLists.txt",
        &b_with("${CMAKE_CURRENT_SOURCE_DIR}/fixture.txt"),
    );
    assert_eq!(programs.ran(&[]), ["a", "b"]);
    programs.edit("fixture.txt", "2\n");
    assert_eq!(
        programs.ran(&[]),
        ["b"],
        "CTest names the file through the build's link"
    );
}

#[test]
fn a_file_that_a_flag_names_runs_the_program_after_an_edit() {
    let Some(programs) = Programs::new() else {
        return;
    };
    programs.config(ALONE, "", "", "    data-readers:\n      gen.txt: []\n");
    let lists = b_with("--input=${CMAKE_BINARY_DIR}/gen/data.txt");
    let lists =
        format!("{lists}configure_file(gen.txt ${{CMAKE_BINARY_DIR}}/gen/data.txt COPYONLY)\n");
    programs.edit("gen.txt", "1\n");
    programs.edit("CMakeLists.txt", &lists);
    assert_eq!(programs.ran(&[]), ["a", "b"]);
    programs.edit("gen.txt", "2\n");
    assert_eq!(programs.ran(&[]), ["b"]);
}

#[test]
fn a_file_outside_the_checkout_that_a_test_names_runs_it_after_an_edit() {
    let Some(programs) = Programs::new() else {
        return;
    };
    programs.config(ALONE, "", "", "    data-readers:\n      'notes/**': []\n");
    let outside = programs.project.tools.path().join("outside.txt");
    std::fs::write(&outside, "1\n").expect("write");
    programs.edit("CMakeLists.txt", &b_with(&outside.display().to_string()));
    assert_eq!(programs.ran(&[]), ["a", "b"]);
    std::fs::write(&outside, "2\n").expect("write");
    programs.edit("notes/b.txt", "2\n");
    assert_eq!(programs.ran(&[]), ["b"]);
}

/// The file lies outside the checkout, whose own files every key names. Each test that changes a
/// file outside the checkout also edits one inside that no test reads, so the target's own pass,
/// whose key holds no file outside the checkout, cannot answer and the programs' passes must.
#[test]
fn a_required_file_that_is_gone_runs_the_test() {
    let Some(programs) = Programs::new() else {
        return;
    };
    programs.config(ALONE, "", "", "    data-readers:\n      'notes/**': []\n");
    let stamp = programs.project.tools.path().join("stamp.txt");
    std::fs::write(&stamp, "1\n").expect("write");
    let lists = format!(
        "{LISTS}set_tests_properties(b PROPERTIES REQUIRED_FILES {})\n",
        stamp.display()
    );
    programs.edit("CMakeLists.txt", &lists);
    assert_eq!(programs.ran(&[]), ["a", "b"]);
    std::fs::remove_file(&stamp).expect("remove");
    programs.edit("notes/b.txt", "2\n");
    let (doc, exit) = programs.run(&[]);
    assert_ne!(
        exit, 0,
        "CTest runs no test whose required file is gone: {doc:#}"
    );
}

/// `b` fails on its first attempt, beside `a`, and passes when it runs again alone: `a` keeps its
/// pass while only `b` (which ran twice) keeps none.
#[test]
fn a_call_with_a_second_attempt_keeps_no_pass() {
    let Some(programs) = Programs::new() else {
        return;
    };
    let flaky = programs.project.tools.path().join("flaky");
    programs.config(ALONE, &format!(", FLAKY: '{}'", flaky.display()), "", "");
    let once = super::test("b").replace(
        "  return part_b()",
        "  const char *flaky = getenv(\"FLAKY\");\n  FILE *seen = fopen(flaky, \"r\");\n  \
         if (!seen) {\n    fclose(fopen(flaky, \"w\"));\n    return 1;\n  }\n  fclose(seen);\n  \
         return part_b()",
    );
    programs.edit("test_b.c", &once);
    let (doc, _) = programs.run(&[]);
    assert_eq!(programs.said(), ["a", "b", "b"], "{doc:#}");
    assert_eq!(
        programs.ran(&[]),
        ["b"],
        "only b ran twice and kept no pass; a kept its pass"
    );
}

/// One program that two tests start, one with a variable that makes the loader take another
/// library of the same name.
const ONE_PROGRAM: &str = "
cmake_minimum_required(VERSION 3.15)
project(fixture C)
enable_testing()
add_library(foo_a SHARED foo_a.c)
set_target_properties(foo_a PROPERTIES OUTPUT_NAME foo LIBRARY_OUTPUT_DIRECTORY ${CMAKE_BINARY_DIR}/lib_a)
add_library(foo_b SHARED foo_b.c)
set_target_properties(foo_b PROPERTIES OUTPUT_NAME foo LIBRARY_OUTPUT_DIRECTORY ${CMAKE_BINARY_DIR}/lib_b)
add_executable(test_one test_one.c)
target_link_libraries(test_one foo_a)
add_dependencies(test_one foo_b)
file(MAKE_DIRECTORY ${CMAKE_BINARY_DIR}/w)
add_test(NAME x COMMAND test_one x WORKING_DIRECTORY ${CMAKE_BINARY_DIR}/w)
add_test(NAME y COMMAND test_one y WORKING_DIRECTORY ${CMAKE_BINARY_DIR}/w)
set_tests_properties(y PROPERTIES ENVIRONMENT LD_LIBRARY_PATH=${CMAKE_BINARY_DIR}/lib_b)
";

const TEST_ONE: &str = "#include <stdio.h>\n#include <stdlib.h>\nint foo(void);\n\
    int main(int argc, char **argv) {\n  FILE *ran = fopen(getenv(\"RAN\"), \"a\");\n  \
    fputs(argv[1], ran);\n  fputs(\"\\n\", ran);\n  fclose(ran);\n  return foo() == 1 ? 0 : 1;\n}\n";

#[test]
fn each_set_of_variables_keys_the_libraries_it_loads() {
    let Some(programs) = Programs::new() else {
        return;
    };
    programs.edit("foo_a.c", "int foo(void) { return 1; }\n");
    programs.edit("foo_b.c", "int foo(void) { return 1; }\n");
    programs.edit("test_one.c", TEST_ONE);
    programs.edit("CMakeLists.txt", ONE_PROGRAM);
    assert_eq!(programs.ran(&[]), ["x", "y"]);
    programs.edit("foo_a.c", &CHANGED_A.replace("part_a", "foo"));
    assert_eq!(
        programs.ran(&[]),
        ["x"],
        "x loads lib_a's library, y lib_b's"
    );
}

/// `a` runs in `b`'s folder and fails each time; on its first attempt it leaves a file there,
/// which the cleanup before its second attempt removes. Because test leftovers in build working
/// folders never count, `b` (which passed on attempt 1) keeps its pass while `a` keeps none.
#[test]
fn a_call_whose_retried_test_fails_again_keeps_no_pass() {
    let Some(programs) = Programs::new() else {
        return;
    };
    let first = programs.project.tools.path().join("first");
    programs.config(
        ALONE,
        &format!(", FIRST: '{}'", first.display()),
        "",
        "    data-readers:\n      'notes/**': []\n",
    );
    let shared = LISTS.replace(
        "WORKING_DIRECTORY ${CMAKE_BINARY_DIR}/a",
        "WORKING_DIRECTORY ${CMAKE_BINARY_DIR}/b",
    );
    programs.edit("CMakeLists.txt", &shared);
    let fails = super::test("a").replace(
        "  return part_a()",
        "  const char *first = getenv(\"FIRST\");\n  FILE *seen = fopen(first, \"r\");\n  \
         if (!seen) {\n    fclose(fopen(first, \"w\"));\n    fclose(fopen(\"state.tmp\", \"w\"));\n  \
         } else {\n    fclose(seen);\n  }\n  return 2 + part_a()",
    );
    programs.edit("test_a.c", &fails);
    let (doc, _) = programs.run(&[]);
    assert_eq!(programs.said(), ["a", "a", "b"], "{doc:#}");
    programs.edit("notes/b.txt", "2\n");
    programs.run(&[]);
    assert!(
        programs.said().contains(&"a".to_owned()),
        "failed retried test a kept no pass"
    );
    assert!(
        !programs.said().contains(&"b".to_owned()),
        "b passed on attempt 1 and kept its pass"
    );
}

#[test]
fn tests_that_start_one_program_alike_each_keep_their_pass() {
    let Some(programs) = Programs::new() else {
        return;
    };
    programs.config(ALONE, "", "", "    data-readers:\n      'notes/**': []\n");
    programs.edit("foo_a.c", "int foo(void) { return 1; }\n");
    programs.edit("foo_b.c", "int foo(void) { return 1; }\n");
    programs.edit("test_one.c", TEST_ONE);
    let alike = ONE_PROGRAM.replace(
        "set_tests_properties(y PROPERTIES ENVIRONMENT LD_LIBRARY_PATH=${CMAKE_BINARY_DIR}/lib_b)\n",
        "",
    );
    programs.edit("CMakeLists.txt", &alike);
    assert_eq!(programs.ran(&[]), ["x", "y"]);
    programs.edit("notes/b.txt", "2\n");
    assert_eq!(
        programs.ran(&[]),
        Vec::<String>::new(),
        "the loader's one answer serves both"
    );
}
