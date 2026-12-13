//! What a second run builds again, and what it must not miss.

use super::project::{CONFIG, CXX_LISTS, Project, passes};
use serde_json::Value;
use std::fs::{self, File};
use std::time::{Duration, SystemTime};

#[test]
fn an_unchanged_project_compiles_nothing_and_a_changed_file_only_itself() {
    let Some(project) = Project::cxx() else {
        return;
    };
    passes(&project.run(&["c"]));
    assert_eq!(project.compiled(), ["limit.cpp", "limit_test.cpp"]);
    passes(&project.run(&["c"]));
    assert_eq!(project.compiled(), [""; 0]);
    project.write(
        "limit.cpp",
        "#include \"limit.h\"\nint limit() { return LIMIT + 1; }\n",
    );
    let (doc, exit) = project.run(&["c"]);
    assert_eq!(
        (exit, project.compiled()),
        (1, vec!["limit.cpp".to_owned()]),
        "{doc:#}"
    );
}

#[test]
fn a_changed_compiler_flag_compiles_again_in_a_folder_of_its_own() {
    let Some(project) = Project::cxx() else {
        return;
    };
    passes(&project.run(&["c"]));
    let flagged = project.run_env(&["c"], &[("CXXFLAGS", "-DEXTRA")]);
    passes(&flagged);
    assert_eq!(project.compiled(), ["limit.cpp", "limit_test.cpp"]);
    let words = format!("{CONFIG}configure = ['-DCMAKE_CXX_FLAGS=-DLIMIT=9']\n");
    project.write("fastgate.toml", &words);
    project.write(
        "limit.h",
        "#ifndef LIMIT\n#define LIMIT 10\n#endif\nint limit();\n",
    );
    let (doc, exit) = project.run(&["c"]);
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
    let one = |name: &str| format!("[target.{name}]\nrunner = 'cmake'\nprofile = '{name}'\n");
    project.write("fastgate.toml", &[one("Debug"), one("Release")].concat());
    for _ in 0..2 {
        passes(&project.run(&["Debug"]));
        assert_eq!(project.run(&["Release"]).1, 1);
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
    passes(&project.run(&["c"]));
    old_header(&project, 11);
    let (doc, exit) = project.run(&["c"]);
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
    passes(&project.run(&["c"]));
    project.write("first/size.h", "#define SIZE 11\n");
    let (doc, exit) = project.run(&["c"]);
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
    passes(&project.run(&["c"]));
    project.write("b_test.cpp", "int main() { return 1; }\n");
    let (doc, exit) = project.run(&["c"]);
    assert_eq!((exit, &doc["cases"]["selected"]), (1, &2.into()), "{doc:#}");
    assert_eq!(project.compiled(), ["b_test.cpp"]);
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
    passes(&project.run(&["c"]));
    project.write("CMakeLists.txt", &lists("ON"));
    let (doc, exit) = project.run(&["c"]);
    assert_eq!(exit, 1, "{doc:#}");
}

/// No build rule names the compiler's own file.
#[test]
fn another_compiler_at_the_same_place_builds_everything_again() {
    let Some(project) = Project::cxx() else {
        return;
    };
    passes(&project.run(&["c"]));
    let compiler = project.tools.path().join("bin/c++");
    let text = fs::read_to_string(&compiler).expect("the compiler");
    let other = text.replace("exec \"$real\"", "exec \"$real\" -DNEW");
    fs::write(&compiler, other).expect("another compiler");
    passes(&project.run(&["c"]));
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
    let make = format!("{CONFIG}configure = ['-G', 'Unix Makefiles']\n");
    project.write("fastgate.toml", &make);
    passes(&project.run(&["c"]));
    let folder = project.folders().remove(0);
    let ended = |project: &Project| record(project)["build"]["Ended"].clone();
    // As if the run had been killed while it wrote the test program.
    let (first, mut json) = (ended(&project), record(&project));
    std::thread::sleep(Duration::from_millis(1100));
    let since = [first[0].as_i64().expect("seconds") + 1, 0];
    json["build"] = serde_json::json!({ "Running": since });
    fs::write(folder.join("record.json"), json.to_string()).expect("the record");
    fs::write(folder.join("build/limit_test"), "half").expect("half a program");
    passes(&project.run(&["c"]));
    assert_eq!(project.compiled(), [""; 0]);
    // What the older objects were made from is still known, and so is a change since then.
    json["build"] = serde_json::json!({ "Running": ended(&project) });
    fs::write(folder.join("record.json"), json.to_string()).expect("the record");
    old_header(&project, 11);
    assert_eq!(project.run(&["c"]).1, 1);
}

fn record(project: &Project) -> Value {
    let text = fs::read(project.folders()[0].join("record.json")).expect("the record");
    serde_json::from_slice(&text).expect("JSON")
}
