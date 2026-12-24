//! Tests whose sources the build makes into the one folder that all of them run in.

use super::Programs;

/// Each test is made from a `.function` file beside a list of data that it reads when it runs, and
/// `made.h`, which the sources of `a` and `c` include, from a template.
const LISTS: &str = "
cmake_minimum_required(VERSION 3.15)
project(fixture C)
enable_testing()
file(MAKE_DIRECTORY ${CMAKE_BINARY_DIR}/gen)
set(copy ${CMAKE_COMMAND} -E copy)
configure_file(made.h.in ${CMAKE_BINARY_DIR}/gen/made.h COPYONLY)
foreach(name a b c)
  add_custom_command(OUTPUT gen/${name}.c gen/${name}.datax
    COMMAND ${copy} ${CMAKE_SOURCE_DIR}/${name}.function gen/${name}.c
    COMMAND ${copy} ${CMAKE_SOURCE_DIR}/${name}.data gen/${name}.datax
    DEPENDS ${name}.function ${name}.data)
  add_executable(test_${name} gen/${name}.c)
  add_test(NAME ${name} COMMAND test_${name} WORKING_DIRECTORY ${CMAKE_BINARY_DIR}/gen)
endforeach()
";

/// The test `name`, which includes `header` and is red when the file `reads` holds `broken`. `turn`
/// changes its program. Its own text does not hold that word whole, because `b` may read `a`.
fn function(name: &str, header: &str, reads: &str, turn: u8) -> String {
    format!(
        "#include <stdio.h>\n#include <stdlib.h>\n#include <string.h>\n{header}\n\
         static const char turn[] __attribute__((used)) = \"turn {turn}\";\n\
         int main(void) {{\n  FILE *ran = fopen(getenv(\"RAN\"), \"a\");\n  \
         fputs(\"{name}\\n\", ran);\n  fclose(ran);\n  char text[4096] = {{0}};\n  \
         FILE *it = fopen(\"{reads}\", \"r\");\n  fread(text, 1, sizeof text - 1, it);\n  \
         fclose(it);\n  return strstr(text, \"bro\" \"ken\") ? 1 : 0;\n}}\n"
    )
}

const MADE: &str = "#include \"made.h\"";

fn a(turn: u8) -> String {
    function("a", MADE, "a.datax", turn)
}

fn header(value: u8) -> String {
    format!("static const char made[] __attribute__((used)) = \"made {value}\";\n")
}

/// The project, whose test `b` reads the file `reads`.
fn project(reads: &str) -> Option<Programs> {
    let programs = Programs::new(Some(super::EVERY))?;
    let files = [
        ("CMakeLists.txt", LISTS),
        ("a.function", &a(1)),
        ("b.function", &function("b", "", reads, 1)),
        ("c.function", &function("c", MADE, "c.datax", 1)),
        ("a.data", "1\n"),
        ("b.data", "1\n"),
        ("c.data", "1\n"),
        ("made.h.in", &header(1)),
    ];
    for (name, text) in files {
        programs.edit(name, text);
    }
    Some(programs)
}

#[test]
fn a_source_that_the_build_makes_runs_only_the_programs_compiled_from_it() {
    let Some(programs) = project("b.datax") else {
        return;
    };
    let every = ["a", "b", "c"];
    assert_eq!(programs.ran(&[]), every);
    programs.edit("a.function", &a(2));
    assert_eq!(
        programs.ran(&[]),
        ["a"],
        "its source is in the folder of all"
    );
    programs.edit("made.h.in", &header(2));
    assert_eq!(programs.ran(&[]), ["a", "c"], "they include the header");
    programs.edit("a.data", "2\n");
    assert_eq!(programs.ran(&[]), every, "no compiler read the data");
}

/// The test `b` opens the source of `a`, so `b` runs after an edit that changes no program.
#[test]
fn a_made_source_that_a_test_opens_counts_by_its_content() {
    let Some(programs) = project("a.c") else {
        return;
    };
    let every = ["a", "b", "c"];
    assert_eq!(programs.ran(&[]), every);
    programs.edit("notes/b.txt", "2\n");
    assert_eq!(programs.ran(&[]), every, "the first run kept no pass");
    programs.edit("notes/b.txt", "3\n");
    assert_eq!(programs.ran(&[]), [""; 0], "now its content is in each key");
    programs.edit("a.function", &format!("{}// broken\n", a(1)));
    let (report, exit) = programs.run(&[]);
    assert_eq!(exit, 1, "{report}");
    assert!(programs.said().contains(&"b".to_owned()), "{report}");
}
