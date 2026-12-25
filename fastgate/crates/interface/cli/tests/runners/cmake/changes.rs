//! What a second run builds again, and what it must not miss.

use super::project::{ALONE, C, CXX_LISTS, Project, SHARED, passes};
use serde_json::Value;
use std::fs::{self, File};
use std::time::{Duration, SystemTime};

#[test]
fn an_unchanged_project_compiles_nothing_and_a_changed_file_only_itself() {
    let Some(project) = Project::cxx() else {
        return;
    };
    passes(&project.run(&["c.unit"]));
    assert_eq!(project.compiled(), ["limit.cpp", "limit_test.cpp"]);
    passes(&project.run(&["c.unit"]));
    assert_eq!(project.compiled(), [""; 0]);
    project.write(
        "limit.cpp",
        "#include \"limit.h\"\nint limit() { return LIMIT + 1; }\n",
    );
    let (doc, exit) = project.run(&["c.unit"]);
    assert_eq!(
        (exit, project.compiled()),
        (1, vec!["limit.cpp".to_owned()]),
        "{doc:#}"
    );
}

/// The language's file with these words of the configure call.
fn configured(flags: &str) -> String {
    format!("{ALONE}configure: {{ flags: [{flags}] }}\n")
}

#[test]
fn a_changed_compiler_flag_compiles_again_in_a_folder_of_its_own() {
    let Some(project) = Project::cxx() else {
        return;
    };
    passes(&project.run(&["c.unit"]));
    let flagged = project.run_env(&["c.unit"], &[("CXXFLAGS", "-DEXTRA")]);
    passes(&flagged);
    assert_eq!(project.compiled(), ["limit.cpp", "limit_test.cpp"]);
    project.config(C, &configured("'-DCMAKE_CXX_FLAGS=-DLIMIT=9'"));
    project.write(
        "limit.h",
        "#ifndef LIMIT\n#define LIMIT 10\n#endif\nint limit();\n",
    );
    let (doc, exit) = project.run(&["c.unit"]);
    assert_eq!(exit, 1, "{doc:#}");
    assert_eq!(project.folders().len(), 3);
}

#[test]
fn two_configurations_share_no_folder() {
    let Some(project) = Project::cxx() else {
        return;
    };
    // `NDEBUG` is set in a release build alone, so each build shows which one it is.
    let test = "int main() {
#ifdef NDEBUG
return 1;
#endif
return 0; }\n";
    project.write("limit_test.cpp", test);
    let both = "test: { debug: { build-type: Debug }, release: { build-type: Release } }\n";
    project.config(&C.replace("test: { unit: {} }\n", both), SHARED);
    for _ in 0..2 {
        passes(&project.run(&["c.debug"]));
        assert_eq!(project.run(&["c.release"]).1, 1);
    }
    assert_eq!(project.compiled(), [""; 0]);
    assert_eq!(project.folders().len(), 2);
}

/// `mv`, `cp -p` and a system update leave new contents with an old time, which Make and Ninja
/// take for an unchanged file.
#[test]
fn new_contents_with_an_old_time_are_built() {
    let Some(project) = Project::cxx() else {
        return;
    };
    passes(&project.run(&["c.unit"]));
    old_header(&project, 11);
    let (doc, exit) = project.run(&["c.unit"]);
    assert_eq!(exit, 1, "{doc:#}");
}

/// Writes `limit.h` with the limit `value` and a time long before the last build.
fn old_header(project: &Project, value: u32) {
    project.write("limit.h", &format!("#define LIMIT {value}\nint limit();\n"));
    let old = SystemTime::now() - Duration::from_secs(1000);
    File::options()
        .append(true)
        .open(project.sample.dir.path().join("limit.h"))
        .and_then(|file| file.set_modified(old))
        .expect("an old time");
}

/// No build tool sees that a new file now comes before the one a compiler read.
#[test]
fn a_new_header_that_hides_another_is_built() {
    let Some(project) = Project::cxx() else {
        return;
    };
    project.write(
        "limit.cpp",
        "#include <size.h>\nint limit() { return SIZE; }\n",
    );
    project.write("second/size.h", "#define SIZE 10\n");
    project.write("first/other.h", "");
    let folders = "include_directories(first second)\nadd_library(limit";
    project.write(
        "CMakeLists.txt",
        &CXX_LISTS.replace("add_library(limit", folders),
    );
    passes(&project.run(&["c.unit"]));
    project.write("first/size.h", "#define SIZE 11\n");
    let (doc, exit) = project.run(&["c.unit"]);
    assert_eq!(exit, 1, "{doc:#}");
}

#[test]
fn a_new_file_that_a_glob_takes_is_built_and_run() {
    let lists = "cmake_minimum_required(VERSION 3.15)
project(fixture CXX)
enable_testing()
file(GLOB tests *_test.cpp)
foreach(test ${tests})
  get_filename_component(name ${test} NAME_WE)
  add_executable(${name} ${test})
  add_test(NAME ${name} COMMAND ${name})
endforeach()\n";
    let files = [("CMakeLists.txt", lists), ("a_test.cpp", "int main() {}\n")];
    let Some(project) = Project::new(&files) else {
        return;
    };
    passes(&project.run(&["c.unit"]));
    project.write("b_test.cpp", "int main() { return 1; }\n");
    let (doc, exit) = project.run(&["c.unit"]);
    assert_eq!((exit, &doc["cases"]["selected"]), (1, &2.into()), "{doc:#}");
    assert_eq!(project.compiled(), ["b_test.cpp"]);
}

/// CMake leaves the list of tests it wrote before where testing is off now, so old programs would
/// go on passing for a project that has no test any more.
#[test]
fn a_project_whose_tests_are_gone_runs_none_of_the_old_ones() {
    let Some(project) = Project::cxx() else {
        return;
    };
    passes(&project.run(&["c.unit"]));
    let lists = "cmake_minimum_required(VERSION 3.15)\nproject(fixture CXX)\nadd_library(limit limit.cpp)\n";
    project.write("CMakeLists.txt", lists);
    has_no_test(&project.run(&["c.unit"]));
    has_no_test(&project.run(&["c.unit", "--no-cache"]));
    // The tests stay, but the line that turns testing on comes after their folder.
    project.write("CMakeLists.txt", CXX_LISTS);
    passes(&project.run(&["c.unit"]));
    let late =
        "cmake_minimum_required(VERSION 3.15)\nproject(fixture CXX)\nadd_subdirectory(tests)\n";
    let tests = "add_executable(limit_test ../limit_test.cpp ../limit.cpp)
add_test(NAME limit COMMAND limit_test)\n";
    project.write("tests/CMakeLists.txt", tests);
    let early = late.replace("add_sub", "enable_testing()\nadd_sub");
    project.write("CMakeLists.txt", &early);
    passes(&project.run(&["c.unit"]));
    project.write("CMakeLists.txt", &format!("{late}enable_testing()\n"));
    has_no_test(&project.run(&["c.unit"]));
}

#[test]
fn tests_that_an_option_turns_off_are_not_run() {
    let Some(project) = Project::cxx() else {
        return;
    };
    let lists = CXX_LISTS.replace(
        "enable_testing()",
        "option(TESTS \"tests\" OFF)\nif(TESTS)\n  enable_testing()\nendif()",
    );
    project.write("CMakeLists.txt", &lists);
    let on = configured("'-DTESTS=ON'");
    project.config(C, &on);
    passes(&project.run(&["c.unit"]));
    project.config(C, ALONE);
    let off = project.run(&["c.unit"]);
    has_no_test(&off);
    let cause = off.0["diagnostics"][0]["cause"].as_str().expect("a cause");
    assert!(cause.contains("`TESTS` is off"), "{cause}");
    assert!(
        cause.contains("`configure: { flags: [-DTESTS=ON] }`"),
        "{cause}"
    );
    project.config(C, &on);
    passes(&project.run(&["c.unit"]));
}

/// The build tool runs CMake by itself when a file that the project's text reads has changed.
#[test]
fn tests_that_the_build_tool_turns_off_are_not_run() {
    let Some(project) = Project::cxx() else {
        return;
    };
    let lists = CXX_LISTS.replace("enable_testing()", "include(settings.txt)");
    project.write("CMakeLists.txt", &lists);
    let settings = |default: &str| {
        format!("option(TESTS \"tests\" {default})\nif(TESTS)\n  enable_testing()\nendif()\n")
    };
    project.write("settings.txt", &settings("ON"));
    passes(&project.run(&["c.unit"]));
    project.write("settings.txt", &settings("OFF"));
    has_no_test(&project.run(&["c.unit"]));
    has_no_test(&project.run(&["c.unit", "--no-cache"]));
}

#[test]
fn an_unchanged_project_is_not_configured_again() {
    let Some(project) = Project::cxx() else {
        return;
    };
    passes(&project.run(&["c.unit"]));
    let build = project.folders().remove(0).join("build");
    let written = || {
        ["CTestTestfile.cmake", "CMakeFiles/cmake.check_cache"].map(|name| {
            let file = fs::metadata(build.join(name)).expect("CMake's file");
            file.modified().expect("its time")
        })
    };
    let first = written();
    passes(&project.run(&["c.unit", "--no-cache"]));
    project.write(
        "limit.cpp",
        "#include \"limit.h\"\nint limit() { return LIMIT + 0; }\n",
    );
    passes(&project.run(&["c.unit"]));
    assert_eq!(written(), first);
}

#[track_caller]
fn has_no_test((doc, exit): &(Value, i32)) {
    assert_eq!(
        (*exit, &doc["cases"]["selected"]),
        (1, &0.into()),
        "{doc:#}"
    );
    assert_eq!(doc["diagnostics"][0]["code"], "FG6013", "{doc:#}");
}

/// CMake keeps the value of an `option` from the first configure, so an edited default would
/// otherwise change nothing here and fail in a fresh checkout.
#[test]
fn an_edited_default_in_the_project_counts() {
    let Some(project) = Project::cxx() else {
        return;
    };
    let lists = |default: &str| {
        format!(
            "{CXX_LISTS}option(WIDE \"wide\" {default})
if(WIDE)
  target_compile_definitions(limit_test PRIVATE WIDE)
endif()\n"
        )
    };
    project.write(
        "limit_test.cpp",
        "#ifdef WIDE\nint main() { return 1; }\n#else\nint main() { return 0; }\n#endif\n",
    );
    project.write("CMakeLists.txt", &lists("OFF"));
    passes(&project.run(&["c.unit"]));
    project.write("CMakeLists.txt", &lists("ON"));
    let (doc, exit) = project.run(&["c.unit"]);
    assert_eq!(exit, 1, "{doc:#}");
}

/// No build rule names the compiler's own file.
#[test]
fn another_compiler_at_the_same_place_builds_everything_again() {
    let Some(project) = Project::cxx() else {
        return;
    };
    passes(&project.run(&["c.unit"]));
    let compiler = project.tools.path().join("bin/c++");
    let text = fs::read_to_string(&compiler).expect("the compiler");
    let other = text.replace("exec \"$real\"", "exec \"$real\" -DNEW");
    fs::write(&compiler, other).expect("another compiler");
    passes(&project.run(&["c.unit"]));
    assert_eq!(project.compiled(), ["limit.cpp", "limit_test.cpp"]);
}

/// A run that was stopped in its build leaves files that were written in part. They are newer than
/// what they are made from, so Make takes them for finished ones.
#[test]
fn a_build_that_was_cut_off_leaves_nothing_half_written() {
    let Some(project) = Project::cxx() else {
        return;
    };
    // Ninja keeps a log of what it finished, so there the next build finds such a file itself.
    project.config(C, &configured("'-G', 'Unix Makefiles'"));
    passes(&project.run(&["c.unit"]));
    let folder = project.folders().remove(0);
    let ended = |project: &Project| record(project)["build"]["Ended"].clone();
    // As if the run had been killed while it wrote the test program.
    let (first, mut json) = (ended(&project), record(&project));
    std::thread::sleep(Duration::from_millis(1100));
    let since = [first[0].as_i64().expect("seconds") + 1, 0];
    json["build"] = serde_json::json!({ "Running": since });
    fs::write(folder.join("record.json"), json.to_string()).expect("the record");
    fs::write(folder.join("build/limit_test"), "half").expect("half a program");
    passes(&project.run(&["c.unit"]));
    assert_eq!(project.compiled(), [""; 0]);
    // What the older objects were made from is still known, and so is a change since then.
    json["build"] = serde_json::json!({ "Running": ended(&project) });
    fs::write(folder.join("record.json"), json.to_string()).expect("the record");
    old_header(&project, 11);
    assert_eq!(project.run(&["c.unit"]).1, 1);
}

fn record(project: &Project) -> Value {
    let text = fs::read(project.folders()[0].join("record.json")).expect("the record");
    serde_json::from_slice(&text).expect("JSON")
}
