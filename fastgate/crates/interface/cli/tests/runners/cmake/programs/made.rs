//! Tests whose sources the build makes into the one folder that all of them run in.

use super::super::project::ALONE;
use super::Programs;
use crate::common::{commit, conforms, git, stdout};
use std::path::Path;

/// Each test is made from a `.function` file beside a list of data that it reads when it runs, and
/// `made.h`, which the sources of `a` and `c` include, from a template.
const LISTS: &str = "
cmake_minimum_required(VERSION 3.15)
project(fixture C)
enable_testing()
file(MAKE_DIRECTORY ${CMAKE_BINARY_DIR}/gen)
set(copy ${CMAKE_COMMAND} -E copy)
add_custom_command(OUTPUT gen/made.h
  COMMAND ${copy} ${CMAKE_SOURCE_DIR}/made.h.in gen/made.h
  DEPENDS made.h.in)
foreach(name a b c)
  add_custom_command(OUTPUT gen/${name}.c gen/${name}.datax
    COMMAND ${copy} ${CMAKE_SOURCE_DIR}/${name}.function gen/${name}.c
    COMMAND ${copy} ${CMAKE_SOURCE_DIR}/${name}.data gen/${name}.datax
    DEPENDS ${name}.function ${name}.data)
  add_executable(test_${name} gen/${name}.c gen/made.h)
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
    let programs = Programs::new()?;
    // `notes/b.txt` is edited by `a_made_source_that_a_test_opens_counts_by_its_content` only to
    // force a target-level rerun without changing `a`/`b`/`c`'s reads.
    programs.config(ALONE, "", "", "    data-readers:\n      'notes/**': []\n");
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

/// What `fastgate why` says of the target in the checkout `root`, from its `cache:` line on.
fn why(programs: &Programs, root: &Path) -> String {
    let mut command = programs.project.sample.kept_command();
    let out = command.current_dir(root).args(["why", "c.unit"]).output();
    let said = stdout(&out.expect("run fastgate"));
    let from = said.find("cache:").unwrap_or_else(|| panic!("{said}"));
    said[from..].to_owned()
}

#[test]
fn why_names_the_part_of_the_key_and_the_file_that_make_a_test_run() {
    let Some(programs) = project("b.datax") else {
        return;
    };
    let root = programs.project.sample.dir.path();
    commit(root, "The tests");
    let beside = tempfile::tempdir().expect("a folder");
    let tree = beside.path().join("linked");
    git(
        root,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            tree.to_str().expect("a plain path"),
        ],
    );
    assert_eq!(programs.ran(&[]), ["a", "b", "c"]);
    let first = why(&programs, root);
    assert!(first.contains("\n  no test kept its pass\n"), "{first}");
    assert!(!first.contains("their key"), "no run came before: {first}");

    programs.edit("a.data", "2\n");
    assert_eq!(programs.ran(&[]), ["a", "b", "c"]);
    let data = why(&programs, root);
    let changed = "3 test(s) run again, because their key changed since the last run: \
                   its working folder (3), the data files it counts (3)\n  \
                   <build>/gen changed since the last run: a.datax\n";
    assert!(data.contains(changed), "{data}");

    programs.edit("a.function", &a(2));
    assert_eq!(programs.ran(&[]), ["a"]);
    let source = why(&programs, root);
    let changed = "2 test(s) kept their pass: their programs and reads did not change\n  \
                   1 test(s) run again, because their key changed since the last run: \
                   its program (1)\n";
    assert!(source.contains(changed), "{source}");
    let (doc, _) = programs.project.sample.json(&["why", "c.unit"]);
    conforms(&programs.project.sample, &["why"], &doc);
    let told = &doc["explanation"]["cache"]["programs"];
    assert_eq!(told.as_array().map(Vec::len), Some(3), "{doc:#}");

    std::fs::write(tree.join("b.data"), "3\n").expect("an edit");
    super::super::project::passes(&programs.project.run_in(&tree, &["c.unit"], &[]));
    let other = why(&programs, &tree);
    let differs = "differs from the last run in another build folder: a.datax, b.datax\n";
    assert!(other.contains(differs), "{other}");
}
