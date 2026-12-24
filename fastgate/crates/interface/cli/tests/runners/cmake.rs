//! Real CMake projects, built with this machine's compilers and run by its CTest through the
//! guarded CLI. Without CMake or a compiler each test says so and checks nothing.

use crate::common::{assert_timeout, git_command, stdout, write_script};
use project::{CONFIG, CXX_LISTS, Project, passes};
use std::fs;

mod changes;
mod clashes;
mod commands;
mod configured;
mod passes;
mod programs;
mod project;
mod sharing;
mod skips;
mod turns;

const C_LISTS: &str = "
cmake_minimum_required(VERSION 3.15)
project(fixture C)
enable_testing()
add_executable(modes modes.c)
foreach(mode pass fail crash slow skip)
  add_test(NAME ${mode} COMMAND modes ${mode})
endforeach()
set_tests_properties(skip PROPERTIES SKIP_RETURN_CODE 77)
set_tests_properties(slow PROPERTIES TIMEOUT 0.3)
add_test(NAME expected COMMAND modes fail)
set_tests_properties(expected PROPERTIES WILL_FAIL ON)
add_test(NAME off COMMAND modes fail)
set_tests_properties(off PROPERTIES DISABLED ON)
add_test(NAME no-program COMMAND /nonexistent/program)
add_test(NAME no-file COMMAND modes pass)
set_tests_properties(no-file PROPERTIES REQUIRED_FILES /nonexistent/data)
";

const C_MAIN: &str = r#"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
int main(int count, char **words) {
    const char *mode = count > 1 ? words[1] : "pass";
    printf("mode is <%s> & done\n", mode);
    fflush(stdout);
    if (!strcmp(mode, "fail")) return 1;
    if (!strcmp(mode, "crash")) abort();
    if (!strcmp(mode, "slow")) sleep(20);
    if (!strcmp(mode, "skip")) return 77;
    return 0;
}
"#;

#[test]
fn each_ctest_result_gets_its_own_verdict() {
    let files = [("CMakeLists.txt", C_LISTS), ("modes.c", C_MAIN)];
    let Some(project) = Project::new(&files) else {
        return;
    };
    let (doc, exit) = project.run(&["c"]);
    let unjudged = assert_timeout(&doc, exit, "modes slow");
    let counts = ["selected", "passed", "failed", "not_run", "skipped"];
    let counts = counts.map(|name| doc["cases"][name].as_u64().unwrap_or(99));
    assert_eq!(counts, [7, 2, 5 - u64::from(unjudged), 0, 2], "{doc:#}");
    let details = doc["failure_output"]["cases"].as_array().expect("failures");
    let text = serde_json::to_string(details).expect("text");
    assert!(text.contains("mode is <fail> & done"), "{text}");
    let report = fs::read_to_string(doc["log"]["path"].as_str().expect("a log"));
    let report = report.expect("the log");
    for failed in [
        "modes fail",
        "modes crash",
        "modes slow",
        "ctest no-program",
        "modes no-file",
    ] {
        assert!(report.contains(failed), "{failed}: {report}");
    }
    // The build lies in fastgate's home alone.
    let mut status = git_command(project.sample.dir.path(), &["status", "--short"]);
    assert_eq!(stdout(&status.output().expect("git status")), "");
}

/// A skipped test is no failure, and a run whose every chosen test was skipped ran nothing.
#[test]
fn a_skipped_test_alone_is_not_a_pass() {
    let files = [("CMakeLists.txt", C_LISTS), ("modes.c", C_MAIN)];
    let Some(project) = Project::new(&files) else {
        return;
    };
    for case in ["modes skip", "modes off"] {
        let (doc, exit) = project.run(&["c", "--case", case]);
        assert_eq!((exit, &doc["cases"]["not_run"]), (3, &1.into()), "{doc:#}");
    }
    passes(&project.run(&["c", "--case", "modes pass"]));
}

#[test]
fn a_time_out_is_the_budgets_cap_for_a_test_without_its_own() {
    let lists = C_LISTS.replace("set_tests_properties(slow PROPERTIES TIMEOUT 0.3)", "");
    let Some(project) = Project::new(&[("CMakeLists.txt", &lists), ("modes.c", C_MAIN)]) else {
        return;
    };
    project.write(
        "fastgate.toml",
        &crate::common::bounded(CONFIG.replace("20s", "200ms")),
    );
    let (doc, exit) = project.run(&["c", "--case", "modes slow"]);
    assert_timeout(&doc, exit, "modes slow");
    assert!(doc.to_string().contains("Timeout"), "{doc:#}");
}

/// The test has a later limit of its own. With none, it gets the target's, and on a slow machine
/// CTest ends it before fastgate ends the target.
#[test]
fn a_target_at_its_time_limit_names_the_test_that_ran() {
    let lists = "
cmake_minimum_required(VERSION 3.15)
project(fixture NONE)
enable_testing()
add_test(NAME quick COMMAND ${CMAKE_COMMAND} -E true)
add_test(NAME hangs COMMAND ${CMAKE_COMMAND} -E sleep 300)
set_tests_properties(hangs PROPERTIES TIMEOUT 300)
";
    let Some(project) = Project::new(&[("CMakeLists.txt", lists)]) else {
        return;
    };
    let config = CONFIG.replace("budget = '20s'", "timeout = '5s'");
    project.write("fastgate.toml", &crate::common::bounded(config));
    let (doc, exit) = project.run(&["c"]);
    assert_eq!(exit, 3, "{doc:#}");
    let errors = doc["diagnostics"].as_array().expect("diagnostics");
    let notes = errors.iter().filter(|d| d["code"] == "FG6027");
    let notes: Vec<_> = notes.map(|d| d["notes"].to_string()).collect();
    let ran = "[\"ran until the stop: ctest hangs, for ";
    assert!(notes.len() == 1 && notes[0].starts_with(ran), "{doc:#}");
}

#[test]
fn a_compile_error_is_a_failed_build_and_never_a_failed_test() {
    let Some(project) = Project::cxx() else {
        return;
    };
    project.write(
        "limit.cpp",
        "#include \"limit.h\"\nint limit() { return LIMITS; }\n",
    );
    let (doc, exit) = project.run(&["c"]);
    assert_eq!(exit, 1, "{doc:#}");
    assert_eq!(doc["cases"]["selected"], 0, "{doc:#}");
    let text = doc.to_string();
    assert!(
        text.contains("limit.cpp") && text.contains("LIMITS"),
        "{doc:#}"
    );
    // The test program of an earlier build must not speak for the broken one.
    project.write(
        "limit.cpp",
        "#include \"limit.h\"\nint limit() { return LIMIT; }\n",
    );
    passes(&project.run(&["c"]));
    project.write(
        "limit.cpp",
        "#include \"limit.h\"\nint limit() { return LIMITS; }\n",
    );
    assert_eq!(project.run(&["c"]).1, 1);
}

#[test]
fn a_configure_error_is_a_failed_build_too() {
    let Some(project) = Project::cxx() else {
        return;
    };
    let lists = format!("{CXX_LISTS}message(FATAL_ERROR \"needs a moon\")\n");
    project.write("CMakeLists.txt", &lists);
    let (doc, exit) = project.run(&["c"]);
    assert_eq!((exit, &doc["cases"]["selected"]), (1, &0.into()), "{doc:#}");
    assert!(doc.to_string().contains("needs a moon"), "{doc:#}");
    project.write("CMakeLists.txt", CXX_LISTS);
    passes(&project.run(&["c"]));
}

#[test]
fn a_missing_function_and_a_cmake_that_does_not_start_are_named() {
    let Some(project) = Project::cxx() else {
        return;
    };
    project.write("limit.cpp", "#include \"limit.h\"\n");
    let (doc, exit) = project.run(&["c"]);
    assert_eq!(exit, 1, "{doc:#}");
    let cause = doc["diagnostics"][0]["cause"].as_str().expect("a cause");
    assert!(cause.contains("limit()"), "{doc:#}");

    // Such as a version manager's stand-in with no version set.
    let shim = tempfile::tempdir().expect("a folder");
    let text = "#!/bin/sh\necho 'mise ERROR No version is set for shim: cmake' >&2\nexit 1\n";
    write_script(&shim.path().join("cmake"), text);
    let path = std::env::var("PATH").expect("PATH");
    let path = format!("{}:{path}", shim.path().display());
    let (doc, exit) = project.run_env(&["c"], &[("PATH", &path)]);
    assert_eq!(exit, 3, "{doc:#}");
    // A warning that no pass is stored can stand before it.
    let want = "`cmake --version` failed: mise ERROR No version is set for shim: cmake";
    let mut said = doc["diagnostics"].as_array().expect("a list").iter();
    let named = |d: &serde_json::Value| d["cause"].as_str().is_some_and(|c| c.ends_with(want));
    assert!(said.any(named), "{doc:#}");
}

#[test]
fn a_project_without_a_test_is_a_fault() {
    let lists = CXX_LISTS.replace("add_test(NAME limit COMMAND limit_test)", "");
    let Some(project) = Project::cxx() else {
        return;
    };
    project.write("CMakeLists.txt", &lists);
    let (doc, exit) = project.run(&["c"]);
    assert_eq!(exit, 1, "{doc:#}");
    assert_eq!(doc["targets"][0]["status"], "no_tests", "{doc:#}");
    let cause = doc["diagnostics"][0]["cause"].as_str().expect("a cause");
    assert!(cause.contains("-D<option>=ON"), "{cause}");
}

/// The project's own test file names a test once and then no more, so CTest lists it and leaves it
/// out of the run.
#[test]
fn a_listed_test_without_a_result_is_never_a_pass() {
    let Some(project) = Project::cxx() else {
        return;
    };
    let once = "file(WRITE \"${CMAKE_BINARY_DIR}/more.cmake\"
\"if(NOT EXISTS \\\"${CMAKE_BINARY_DIR}/once\\\")
file(WRITE \\\"${CMAKE_BINARY_DIR}/once\\\" 1)
add_test(vanishes \\\"${CMAKE_BINARY_DIR}/limit_test\\\")
endif()\")
set_property(DIRECTORY PROPERTY TEST_INCLUDE_FILES \"${CMAKE_BINARY_DIR}/more.cmake\")\n";
    project.write("CMakeLists.txt", &format!("{CXX_LISTS}{once}"));
    let (doc, exit) = project.run(&["c"]);
    let cases = &doc["cases"];
    assert_eq!(
        (exit, &cases["passed"], &cases["not_run"]),
        (3, &1.into(), &1.into()),
        "{doc:#}"
    );
}

/// CTest brings in the test that sets up what a chosen one needs, and only the chosen one counts.
#[test]
fn one_case_runs_with_what_it_needs() {
    let lists = format!(
        "{C_LISTS}
add_test(NAME prepare COMMAND ${{CMAKE_COMMAND}} -E touch prepared)
set_tests_properties(prepare PROPERTIES FIXTURES_SETUP data)
add_test(NAME reads COMMAND modes pass)
set_tests_properties(reads PROPERTIES FIXTURES_REQUIRED data REQUIRED_FILES prepared)
"
    );
    let Some(project) = Project::new(&[("CMakeLists.txt", &lists), ("modes.c", C_MAIN)]) else {
        return;
    };
    let ran = project.run(&["c", "--case", "modes reads"]);
    passes(&ran);
    assert_eq!(
        (&ran.0["cases"]["selected"], &ran.0["cases"]["passed"]),
        (&1.into(), &1.into())
    );
    let (doc, exit) = project.run(&["c", "--case", "modes absent"]);
    assert_eq!(exit, 2, "{doc:#}");
}

/// A preset often names a build folder in the source tree.
#[test]
fn a_preset_gives_its_settings_and_no_folder() {
    let Some(project) = Project::cxx() else {
        return;
    };
    let preset = r#"{"version": 3, "configurePresets": [{"name": "ci", "generator": "Unix Makefiles",
        "binaryDir": "${sourceDir}/out", "cacheVariables": {"CMAKE_CXX_FLAGS": "-DPRESET"}}]}"#;
    project.write("CMakePresets.json", preset);
    let test = "#ifndef PRESET\n#error no preset\n#endif\nint main() { return 0; }\n";
    project.write("limit_test.cpp", test);
    assert_eq!(project.run(&["c"]).1, 1);
    project.write(
        "fastgate.toml",
        &crate::common::bounded(format!("{CONFIG}preset = 'ci'\n")),
    );
    passes(&project.run(&["c"]));
    assert!(!project.sample.dir.path().join("out").exists());
}
