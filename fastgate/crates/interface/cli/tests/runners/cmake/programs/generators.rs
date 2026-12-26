//! Inputs of build commands that generate compiled sources count through what those commands make
//! (compiled binaries and any other existing build-folder outputs), in both Ninja and Make.

use super::super::project::ALONE;
use super::Programs;
use std::process::Command;

const GEN_SCRIPT: &str = "\
#!/bin/sh
set -eu
cp \"$1\" \"$3\"
cp \"$2\" \"$4\"
";

/// Two generated test programs running in separate working folders outside `${CMAKE_BINARY_DIR}/gen`,
/// so `gen/*.datax` is NOT in any test's working folder. `a` lists its compiled `.c` output first
/// and `b` lists its `.datax` output first to exercise both Make `touch_nocreate` orderings.
const GEN_LISTS: &str = r#"
cmake_minimum_required(VERSION 3.15)
project(fixture C)
enable_testing()
file(MAKE_DIRECTORY ${CMAKE_BINARY_DIR}/gen)
file(MAKE_DIRECTORY ${CMAKE_BINARY_DIR}/run_a)
file(MAKE_DIRECTORY ${CMAKE_BINARY_DIR}/run_b)
add_custom_command(
  OUTPUT ${CMAKE_BINARY_DIR}/gen/a.c ${CMAKE_BINARY_DIR}/gen/a.datax
  COMMAND sh ${CMAKE_SOURCE_DIR}/gen.sh ${CMAKE_SOURCE_DIR}/a.function ${CMAKE_SOURCE_DIR}/a.data ${CMAKE_BINARY_DIR}/gen/a.c ${CMAKE_BINARY_DIR}/gen/a.datax
  DEPENDS a.function a.data gen.sh
)
add_custom_command(
  OUTPUT ${CMAKE_BINARY_DIR}/gen/b.datax ${CMAKE_BINARY_DIR}/gen/b.c
  COMMAND sh ${CMAKE_SOURCE_DIR}/gen.sh ${CMAKE_SOURCE_DIR}/b.function ${CMAKE_SOURCE_DIR}/b.data ${CMAKE_BINARY_DIR}/gen/b.c ${CMAKE_BINARY_DIR}/gen/b.datax
  DEPENDS b.function b.data gen.sh
)
add_executable(test_a ${CMAKE_BINARY_DIR}/gen/a.c)
add_executable(test_b ${CMAKE_BINARY_DIR}/gen/b.c)
target_compile_definitions(test_a PRIVATE DATA_FILE="${CMAKE_BINARY_DIR}/gen/a.datax")
target_compile_definitions(test_b PRIVATE DATA_FILE="${CMAKE_BINARY_DIR}/gen/a.datax")
add_test(NAME a COMMAND test_a WORKING_DIRECTORY ${CMAKE_BINARY_DIR}/run_a)
add_test(NAME b COMMAND test_b WORKING_DIRECTORY ${CMAKE_BINARY_DIR}/run_b)
"#;

const STAMP_LISTS: &str = r#"
cmake_minimum_required(VERSION 3.15)
project(fixture C)
enable_testing()
file(MAKE_DIRECTORY ${CMAKE_BINARY_DIR}/copied)
file(MAKE_DIRECTORY ${CMAKE_BINARY_DIR}/run_a)
file(MAKE_DIRECTORY ${CMAKE_BINARY_DIR}/run_b)
add_custom_command(
  OUTPUT ${CMAKE_BINARY_DIR}/stamp.ok
  COMMAND ${CMAKE_COMMAND} -E copy ${CMAKE_SOURCE_DIR}/data/x.txt ${CMAKE_BINARY_DIR}/copied/x.txt
  COMMAND ${CMAKE_COMMAND} -E touch ${CMAKE_BINARY_DIR}/stamp.ok
  DEPENDS data/x.txt
)
add_custom_target(copy_data ALL DEPENDS ${CMAKE_BINARY_DIR}/stamp.ok)
add_executable(test_a test_a.c)
add_executable(test_b test_b.c)
add_dependencies(test_a copy_data)
add_dependencies(test_b copy_data)
target_compile_definitions(test_b PRIVATE COPIED_FILE="${CMAKE_BINARY_DIR}/copied/x.txt")
add_test(NAME a COMMAND test_a WORKING_DIRECTORY ${CMAKE_BINARY_DIR}/run_a)
add_test(NAME b COMMAND test_b WORKING_DIRECTORY ${CMAKE_BINARY_DIR}/run_b)
"#;

fn program_source(name: &str, turn: u8, path_macro: Option<&str>) -> String {
    let check = match path_macro {
        Some(macro_name) => format!(
            "  char text[128] = {{0}};\n  FILE *f = fopen({macro_name}, \"r\");\n  \
             if (!f) return 2;\n  fread(text, 1, sizeof text - 1, f);\n  fclose(f);\n  \
             return strstr(text, \"bro\" \"ken\") ? 1 : 0;\n"
        ),
        None => "  return 0;\n".to_owned(),
    };
    format!(
        "#include <stdio.h>\n#include <stdlib.h>\n#include <string.h>\n\
         static const char turn[] __attribute__((used)) = \"turn {turn}\";\n\
         int main(void) {{\n  FILE *ran = fopen(getenv(\"RAN\"), \"a\");\n  \
         fputs(\"{name}\\n\", ran);\n  fclose(ran);\n{check}}}\n"
    )
}

fn generators() -> Vec<&'static str> {
    let mut list = vec!["Unix Makefiles"];
    if Command::new("ninja")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
    {
        list.push("Ninja");
    }
    list
}

fn language_for(generator: &str) -> String {
    format!("{ALONE}configure: {{ flags: ['-G', '{generator}'] }}\n")
}

fn generated_project(generator: &str) -> Option<Programs> {
    let programs = Programs::new()?;
    programs.config(&language_for(generator), "", "", "");
    let files = [
        ("CMakeLists.txt", GEN_LISTS),
        ("gen.sh", GEN_SCRIPT),
        ("a.function", &program_source("a", 1, Some("DATA_FILE"))),
        ("b.function", &program_source("b", 1, Some("DATA_FILE"))),
        ("a.data", "ok\n"),
        ("b.data", "ok\n"),
    ];
    for (name, text) in files {
        programs.edit(name, text);
    }
    Some(programs)
}

#[test]
fn a_source_generator_edit_runs_only_the_program_built_from_it_with_ninja_and_make() {
    for generator in generators() {
        let Some(programs) = generated_project(generator) else {
            return;
        };
        assert_eq!(programs.ran(&[]), ["a", "b"], "{generator}");
        programs.edit("a.function", &program_source("a", 2, Some("DATA_FILE")));
        assert_eq!(
            programs.ran(&[]),
            ["a"],
            "{generator}: editing a.function must run only program a"
        );
        programs.edit("b.function", &program_source("b", 2, Some("DATA_FILE")));
        assert_eq!(
            programs.ran(&[]),
            ["b"],
            "{generator}: editing b.function (secondary compiled output) must run only program b"
        );
    }
}

#[test]
fn a_source_generator_s_uncompiled_data_output_change_runs_every_program() {
    for generator in generators() {
        let Some(programs) = generated_project(generator) else {
            return;
        };
        assert_eq!(programs.ran(&[]), ["a", "b"], "{generator}");
        programs.edit("a.data", "still ok\n");
        assert_eq!(
            programs.ran(&[]),
            ["a", "b"],
            "{generator}: changing uncompiled output gen/a.datax must run every program"
        );
        programs.edit("a.data", "broken\n");
        let (doc, exit) = programs.run(&[]);
        assert_eq!(
            exit, 1,
            "{generator}: broken gen/a.datax must fail: {doc:#}"
        );
        assert!(
            programs.said().contains(&"b".to_owned()),
            "{generator}: b must run and see broken gen/a.datax"
        );
    }
}

#[test]
fn a_stamp_command_that_copies_data_without_compiling_still_counts_its_input() {
    for generator in generators() {
        let Some(programs) = Programs::new() else {
            return;
        };
        programs.config(&language_for(generator), "", "", "");
        let files = [
            ("CMakeLists.txt", STAMP_LISTS),
            ("test_a.c", &program_source("a", 1, None)),
            ("test_b.c", &program_source("b", 1, Some("COPIED_FILE"))),
            ("data/x.txt", "ok\n"),
        ];
        for (name, text) in files {
            programs.edit(name, text);
        }
        assert_eq!(programs.ran(&[]), ["a", "b"], "{generator}");
        programs.edit("data/x.txt", "broken\n");
        let (doc, exit) = programs.run(&[]);
        assert_eq!(
            exit, 1,
            "{generator}: broken copied/x.txt must fail: {doc:#}"
        );
        assert!(
            programs.said().contains(&"b".to_owned()),
            "{generator}: stamp command input data/x.txt must still run b"
        );
    }
}

#[test]
fn editing_a_generator_script_without_changing_its_outputs_runs_no_program() {
    for generator in generators() {
        let Some(programs) = generated_project(generator) else {
            return;
        };
        assert_eq!(programs.ran(&[]), ["a", "b"], "{generator}");
        programs.edit("gen.sh", &format!("{GEN_SCRIPT}# harmless comment\n"));
        assert_eq!(
            programs.ran(&[]),
            [""; 0],
            "{generator}: editing gen.sh without changing its outputs must run no program"
        );
    }
}

/// A generator input whose name appears in a program's bytes (e.g. a compiled-in path) counts by
/// content for THAT program alone, even when the edit changes no generated source.
#[test]
fn a_generator_input_named_in_program_bytes_counts_for_that_program_alone() {
    let Some(programs) = Programs::new() else {
        return;
    };
    let lists = r#"
cmake_minimum_required(VERSION 3.15)
project(fixture C)
enable_testing()
file(MAKE_DIRECTORY ${CMAKE_BINARY_DIR}/gen)
file(MAKE_DIRECTORY ${CMAKE_BINARY_DIR}/run_a)
file(MAKE_DIRECTORY ${CMAKE_BINARY_DIR}/run_b)
add_custom_command(
  OUTPUT ${CMAKE_BINARY_DIR}/gen/a.c
  COMMAND sh ${CMAKE_SOURCE_DIR}/filter.sh ${CMAKE_SOURCE_DIR}/a.schema ${CMAKE_BINARY_DIR}/gen/a.c
  DEPENDS a.schema filter.sh
)
add_custom_command(
  OUTPUT ${CMAKE_BINARY_DIR}/gen/b.c
  COMMAND sh ${CMAKE_SOURCE_DIR}/filter.sh ${CMAKE_SOURCE_DIR}/b.schema ${CMAKE_BINARY_DIR}/gen/b.c
  DEPENDS b.schema filter.sh
)
add_executable(test_a ${CMAKE_BINARY_DIR}/gen/a.c)
add_executable(test_b ${CMAKE_BINARY_DIR}/gen/b.c)
target_compile_definitions(test_a PRIVATE SCHEMA_FILE="${CMAKE_SOURCE_DIR}/a.schema")
add_test(NAME a COMMAND test_a WORKING_DIRECTORY ${CMAKE_BINARY_DIR}/run_a)
add_test(NAME b COMMAND test_b WORKING_DIRECTORY ${CMAKE_BINARY_DIR}/run_b)
"#;
    // Strip comment lines starting with `#@` so editing a `#@` line leaves the generated C identical.
    let filter_script = "#!/bin/sh\nset -eu\ngrep -v '^#@' \"$1\" > \"$2\"\n";
    programs.config(ALONE, "", "", "");
    programs.edit("CMakeLists.txt", lists);
    programs.edit("filter.sh", filter_script);
    let a_src = program_source("a", 1, Some("SCHEMA_FILE"));
    let b_src = program_source("b", 1, None);
    programs.edit("a.schema", &format!("#@ ok1\n{a_src}"));
    programs.edit("b.schema", &format!("#@ ok1\n{b_src}"));
    assert_eq!(programs.ran(&[]), ["a", "b"]);

    // Changing only a `#@` line leaves `gen/a.c` and `test_a`'s binary identical, yet `a` embeds
    // `a.schema` and must run while `b` keeps its pass.
    programs.edit("a.schema", &format!("#@ ok2\n{a_src}"));
    assert_eq!(
        programs.ran(&[]),
        ["a"],
        "a.schema is in a's bytes only: only a runs"
    );
    programs.edit("a.schema", &format!("#@ broken\n{a_src}"));
    super::expect_red(&programs);
}

/// A non-test executable built by CMake counts only for programs whose bytes name it, not for all.
#[test]
fn a_helper_executable_named_in_program_bytes_counts_for_that_program_alone() {
    let Some(programs) = Programs::new() else {
        return;
    };
    let lists = r#"
cmake_minimum_required(VERSION 3.15)
project(fixture C)
enable_testing()
file(MAKE_DIRECTORY ${CMAKE_BINARY_DIR}/run_a)
file(MAKE_DIRECTORY ${CMAKE_BINARY_DIR}/run_b)
add_executable(helper_tool helper.c)
add_executable(other_example example.c)
add_executable(test_a test_a.c)
add_executable(test_b test_b.c)
target_compile_definitions(test_b PRIVATE HELPER_BIN="${CMAKE_BINARY_DIR}/helper_tool")
add_test(NAME a COMMAND test_a WORKING_DIRECTORY ${CMAKE_BINARY_DIR}/run_a)
add_test(NAME b COMMAND test_b WORKING_DIRECTORY ${CMAKE_BINARY_DIR}/run_b)
"#;
    let test_b = "\
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
int main(void) {
  FILE *ran = fopen(getenv(\"RAN\"), \"a\");
  fputs(\"b\\n\", ran);
  fclose(ran);
  FILE *p = popen(HELPER_BIN, \"r\");
  if (!p) return 2;
  char buf[64] = {0};
  fread(buf, 1, sizeof buf - 1, p);
  pclose(p);
  return strstr(buf, \"ok\") ? 0 : 1;
}
";
    programs.config(ALONE, "", "", "");
    programs.edit("CMakeLists.txt", lists);
    programs.edit(
        "helper.c",
        "#include <stdio.h>\nint main(void) { puts(\"ok\"); return 0; }\n",
    );
    programs.edit("example.c", "int main(void) { return 0; }\n");
    programs.edit("test_a.c", &program_source("a", 1, None));
    programs.edit("test_b.c", test_b);
    assert_eq!(programs.ran(&[]), ["a", "b"]);

    // Rebuilding an unrelated non-test executable must run neither test program.
    programs.edit(
        "example.c",
        "int main(void) { volatile int x = 1; return x - 1; }\n",
    );
    assert_eq!(
        programs.ran(&[]),
        [""; 0],
        "unrelated helper executable must not trigger any test"
    );

    // Changing helper_tool must run ONLY b and catch its failure.
    programs.edit(
        "helper.c",
        "#include <stdio.h>\nint main(void) { puts(\"bad\"); return 0; }\n",
    );
    let (report, exit) = programs.run(&[]);
    assert_eq!(exit, 1, "broken helper_tool must fail b: {report:#}");
    assert!(
        !programs.said().contains(&"a".to_owned()),
        "a does not name helper_tool and must keep its pass"
    );
}
