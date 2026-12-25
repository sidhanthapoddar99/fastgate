//! What a project's configure call reads and CMake names to nobody. No build tool calls CMake for
//! a change there, so each of these could be judged on values that are gone.

use super::project::{CXX_LISTS, Project, passes};
use crate::common::commit;
use std::fs;
use std::path::Path;

/// A project whose test program holds the value that `read` gives `VALUE`.
fn project(read: &str) -> Option<Project> {
    project_in(&std::env::temp_dir(), read)
}

fn project_in(parent: &Path, read: &str) -> Option<Project> {
    let project = Project::cxx_in(parent)?;
    reads(&project, read);
    Some(project)
}

/// Gives `project` a test program that holds the value which `read` gives `VALUE`.
fn reads(project: &Project, read: &str) {
    let lists =
        format!(
        "{}{read}\nfile(WRITE \"${{CMAKE_BINARY_DIR}}/value.h\" \"#define VALUE ${{VALUE}}\\n\")
include_directories(\"${{CMAKE_BINARY_DIR}}\")\n{}",
        "cmake_minimum_required(VERSION 3.15)\nproject(fixture CXX)\n",
        CXX_LISTS.replace("cmake_minimum_required(VERSION 3.15)\nproject(fixture CXX)\n", "")
    );
    project.write("CMakeLists.txt", &lists);
    project.write(".gitignore", "*.local\nlocal/\n");
    let test = "#include \"value.h\"\nint main() { return VALUE == 10 ? 0 : 1; }\n";
    project.write("limit_test.cpp", test);
}

/// Runs with the file `name` as `good` and then as `bad`, which must be seen, and back.
#[track_caller]
fn sees(project: &Project, name: &str, good: &str, bad: &str) {
    project.write(name, good);
    commit(project.sample.dir.path(), "The values");
    passes(&project.run(&["c.unit"]));
    project.write(name, bad);
    let (doc, exit) = project.run(&["c.unit"]);
    assert_eq!(exit, 1, "{name}: {doc:#}");
    project.write(name, good);
    passes(&project.run(&["c.unit", "--no-cache"]));
    // Reading it makes no later run configure again.
    let check = project.folders()[0].join("build/CMakeFiles/cmake.check_cache");
    let written = || fs::metadata(&check).and_then(|file| file.modified()).ok();
    let before = written();
    passes(&project.run(&["c.unit", "--no-cache"]));
    assert_eq!(written(), before, "{name}: configured again");
}

#[test]
fn a_file_whose_lines_the_project_reads_counts() {
    for (read, name) in [
        ("file(STRINGS value.local VALUE)", "value.local"),
        ("file(STRINGS value.txt VALUE)", "value.txt"),
        (
            "file(READ \"${CMAKE_SOURCE_DIR}/local/value\" VALUE)",
            "local/value",
        ),
    ] {
        let Some(project) = project(read) else {
            return;
        };
        sees(&project, name, "10", "11");
    }
}

/// The RAM disk lies in the folder of the devices, and its files are ordinary ones.
#[cfg(target_os = "linux")]
#[test]
fn a_file_of_a_checkout_on_the_ram_disk_counts() {
    let read = "file(STRINGS value.local VALUE)";
    let Some(project) = project_in(Path::new("/dev/shm"), read) else {
        return;
    };
    sees(&project, "value.local", "10", "11");
}

/// The text that reads the file stands in one folder, and the file beside the project that uses it.
#[test]
fn a_file_that_a_function_reads_for_another_folder_counts() {
    let Some(project) = project("include(cmake/read.cmake)\nadd_subdirectory(part)") else {
        return;
    };
    project.write(
        "cmake/read.cmake",
        "function(read_value name)\n  file(STRINGS ${name} found)\n  set(VALUE ${found} PARENT_SCOPE)\nendfunction()\n",
    );
    project.write(
        "part/CMakeLists.txt",
        "read_value(value.local)\nset(VALUE ${VALUE} PARENT_SCOPE)\n",
    );
    sees(&project, "part/value.local", "10", "11");
}

#[test]
fn a_file_that_a_started_program_reads_counts() {
    let started =
        "execute_process(COMMAND sh \"${CMAKE_SOURCE_DIR}/value.sh\" OUTPUT_VARIABLE VALUE)";
    let Some(project) = project(started) else {
        return;
    };
    project.write("value.sh", "cat \"$(dirname \"$0\")/value.local\"\n");
    sees(&project, "value.local", "10", "11");
}

/// A program that the configure starts in the checkout may read any file there, so every edit
/// configures again, unless the project promises what such programs read.
#[test]
fn a_promise_of_what_a_started_program_reads_spares_the_configure_after_other_edits() {
    let started =
        "execute_process(COMMAND sh \"${CMAKE_SOURCE_DIR}/value.sh\" OUTPUT_VARIABLE VALUE)";
    let Some(project) = Project::old_cxx() else {
        return;
    };
    reads(&project, started);
    let table =
        "[cmake]\n\"(configure)\" = { reads = [\"value.local\"], looks = [\"more.local\"] }\n";
    spares(&project, "c", (".fastgate/reads.toml", table));
    let root = project.sample.dir.path();
    fs::remove_dir_all(root.join(".fastgate")).expect("removed");
    fs::remove_file(root.join("fastgate.toml")).expect("removed");
    let quiet = "lint: false\nformat: false\ntypecheck: false\ncase-limit: 2m\n";
    let own = format!("{quiet}language: c\npaths: [\"**\"]\n");
    project.write(".fastgate/boundaries/c.yaml", &own);
    project.write(".fastgate/fastgate.yaml", "");
    let list = "configure: { reads: [value.local], looks: [more.local] }\n";
    spares(&project, "c.unit", (".fastgate/languages/c.yaml", list));
}

/// `promise`, a file and its text, names `value.local`, and `more.local` as a file to look for.
#[track_caller]
fn spares(project: &Project, target: &str, promise: (&str, &str)) {
    project.write("value.sh", "cat \"$(dirname \"$0\")/value.local\"\n");
    project.write("value.local", "10");
    passes(&project.run(&[target]));
    let configures = |file: &str, edit: &str| {
        project.write(file, edit);
        let written = || {
            let folders = project.folders().into_iter();
            let checks = folders.map(|at| at.join("build/CMakeFiles/cmake.check_cache"));
            let times = checks.map(|file| fs::metadata(file).and_then(|file| file.modified()).ok());
            times.collect::<Vec<_>>()
        };
        let before = written();
        passes(&project.run(&[target, "--no-cache"]));
        written() != before
    };
    assert!(
        configures("notes.txt", "1"),
        "with no promise, any edit may matter"
    );
    project.write(promise.0, promise.1);
    assert!(
        configures("notes.txt", "22"),
        "a new promise is a new answer"
    );
    assert!(
        !configures("notes.txt", "333"),
        "configured again for a file nothing promised reads"
    );
    assert!(configures("more.local", "came"), "a path it looks for");
    assert!(!configures("more.local", "edited"), "it looks for no text");
    project.write("value.local", "11");
    let (doc, exit) = project.run(&[target]);
    assert_eq!(exit, 1, "{doc:#}");
    fs::remove_file(project.sample.dir.path().join("more.local")).expect("removed");
}

#[test]
fn an_ignored_file_that_comes_or_goes_counts() {
    for read in [
        "set(VALUE 10)\nif(EXISTS \"${CMAKE_SOURCE_DIR}/more.local\")\n  set(VALUE 11)\nendif()",
        "set(VALUE 10)\nfile(GLOB found *.local)\nif(found)\n  set(VALUE 11)\nendif()",
        "set(VALUE 10)\nfile(GLOB_RECURSE found LIST_DIRECTORIES false \"${CMAKE_SOURCE_DIR}/*.local\")\nif(found)\n  set(VALUE 11)\nendif()",
    ] {
        let Some(project) = project(read) else {
            return;
        };
        passes(&project.run(&["c.unit"]));
        project.write("more.local", "");
        let (doc, exit) = project.run(&["c.unit"]);
        assert_eq!(exit, 1, "{read}: {doc:#}");
        fs::remove_file(project.sample.dir.path().join("more.local")).expect("removed");
        passes(&project.run(&["c.unit", "--no-cache"]));
    }
}

/// The file stands outside the checkout, so the checkout's own files do not show its change.
#[test]
fn a_pass_rests_on_a_file_outside_the_checkout_that_the_project_reads() {
    let beside = tempfile::tempdir().expect("a folder");
    let file = beside.path().join("value.txt");
    let read = format!("file(STRINGS \"{}\" VALUE)", file.display());
    let Some(project) = project(&read) else {
        return;
    };
    fs::write(&file, "10").expect("a value");
    passes(&project.run(&["--cache", "c.unit"]));
    fs::write(&file, "11").expect("another value");
    let (doc, exit) = project.run(&["--cache", "c.unit"]);
    assert_eq!(exit, 1, "{doc:#}");
}
