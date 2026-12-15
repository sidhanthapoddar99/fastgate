//! What a shared build's configure call reads through the link to the checkout. That call names
//! the checkout's files by the link's path, so they must count as the checkout's own.

use super::Shared;
use crate::runners::cmake::project::passes;
use std::fs;
use std::path::PathBuf;
use std::time::SystemTime;

/// How the configure call finds `*.local`: by CMake's own glob, or by a program it starts, whose
/// reads CMake's trace never names.
const FINDS: [&str; 2] = [
    "set(VALUE 10)\nfile(GLOB found *.local)\nif(found)\n  set(VALUE 11)\nendif()",
    "execute_process(COMMAND sh \"${CMAKE_SOURCE_DIR}/value.sh\" OUTPUT_VARIABLE VALUE)",
];

const VALUE_SH: &str =
    "if ls \"$(dirname \"$0\")\"/*.local >/dev/null 2>&1; then printf 11; else printf 10; fi\n";

const LISTS: &str = "
cmake_minimum_required(VERSION 3.15)
project(fixture CXX)
enable_testing()
FINDS
file(WRITE \"${CMAKE_BINARY_DIR}/value.h\" \"#define VALUE ${VALUE}\\n\")
include_directories(${CMAKE_BINARY_DIR} ${CMAKE_SOURCE_DIR}/include)
add_subdirectory(lib)
";

const TEST: &str = "#include \"value.h\"\nint main() { return VALUE == 10 ? 0 : 1; }\n";

/// When each build folder's CMake last configured.
fn configured(shared: &Shared) -> Vec<(PathBuf, Option<SystemTime>)> {
    let check = |folder: PathBuf| folder.join("build/CMakeFiles/cmake.check_cache");
    let at = |file: PathBuf| {
        (
            fs::metadata(&file).and_then(|meta| meta.modified()).ok(),
            file,
        )
    };
    let mut all: Vec<_> = shared
        .project
        .folders()
        .into_iter()
        .map(check)
        .map(at)
        .collect();
    all.sort_by(|a, b| a.1.cmp(&b.1));
    all.into_iter().map(|(at, file)| (file, at)).collect()
}

#[test]
fn a_new_file_that_the_configure_call_finds_configures_a_shared_build_again() {
    for finds in FINDS {
        sees_new_file(&LISTS.replace("FINDS", finds), finds);
    }
}

#[track_caller]
fn sees_new_file(lists: &str, finds: &str) {
    let more = [
        ("CMakeLists.txt", lists),
        ("lib/limit_test.cpp", TEST),
        ("value.sh", VALUE_SH),
        (".gitignore", "*.local\n"),
    ];
    let Some(shared) = Shared::of(&more) else {
        return;
    };
    passes(&shared.main());
    // Nothing new: the next run keeps the configure call.
    let before = configured(&shared);
    assert!(
        before.iter().all(|(_, at)| at.is_some()),
        "{finds}: {before:?}"
    );
    passes(&shared.main());
    assert_eq!(
        configured(&shared),
        before,
        "{finds}: configured again with nothing new"
    );
    // An ignored file that the call finds changes the value the test is built with.
    shared.project.write("more.local", "");
    let (doc, exit) = shared.main();
    assert_eq!(exit, 1, "{finds}: {doc:#}");
    fs::remove_file(shared.project.sample.dir.path().join("more.local")).expect("removed");
    passes(&shared.main());
}
