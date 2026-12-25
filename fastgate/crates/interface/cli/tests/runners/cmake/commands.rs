//! Commands that call CTest themselves, behind a recipe that builds the project.

use super::project::{CXX_LISTS, Project};
use crate::common;
use std::process::Command;

const BUILD: &str = "\
run: ['cmake', '--build', 'out']
reads: ['CMakeLists.txt', 'limit.cpp', 'limit_test.cpp']
writes: ['out/**']
";

const ALL: &str = "\
paths: ['**']
custom:
  c:
    type: test
    run: ['ctest', '--test-dir', 'out']
    reads: []
    recipes: [build]
";

/// Each call of CTest writes how long its tests took, which says nothing of the next answer, while
/// another ignored file beside it still counts.
#[test]
fn what_ctest_notes_of_its_own_call_keeps_the_pass_and_a_file_beside_it_does_not() {
    let files = [
        ("CMakeLists.txt", CXX_LISTS),
        ("limit.cpp", "int limit() { return 10; }\n"),
        (
            "limit_test.cpp",
            "int limit();\nint main() { return limit() == 10 ? 0 : 1; }\n",
        ),
        (".gitignore", "/out/\n"),
    ];
    let Some(project) = Project::new(&files) else {
        return;
    };
    project.sample.config(&[
        ("recipes/build.yaml", BUILD),
        ("boundaries/all.yaml", ALL),
    ]);
    common::commit(project.sample.dir.path(), "custom ctest config");
    let root = project.sample.dir.path();
    // Make writes some of its own files once more in the second build.
    for args in [
        &["-S", ".", "-B", "out"][..],
        &["--build", "out"],
        &["--build", "out"],
    ] {
        let made = Command::new("cmake").args(args).current_dir(root).output();
        assert!(made.expect("run CMake").status.success());
    }
    let state = |args: &[&str]| {
        let (doc, exit) = project.run(args);
        assert_eq!(exit, 0, "{doc}");
        common::target(&doc, "all.c")["cache"].clone()
    };
    state(&["all.c"]);
    let costs = root.join("out/Testing/Temporary/CTestCostData.txt");
    let was = std::fs::read(&costs).expect("CTest's note");
    state(&["--no-cache", "all.c"]);
    assert_ne!(std::fs::read(&costs).expect("CTest's note"), was);
    let cache = state(&["all.c"]);
    assert_eq!(cache["state"], "reused", "{cache}");
    #[cfg(target_os = "linux")]
    {
        let (doc, _) = project.sample.json(&["check", "--reads", "all.c"]);
        assert_eq!(doc["reads"]["complete"], true, "{doc}");
        let files = doc["reads"]["files"].as_array().expect("files").iter();
        let read: Vec<_> = files.filter_map(|file| file["path"].as_str()).collect();
        assert!(!read.iter().any(|path| path.contains("Testing/")), "{doc}");
    }
    project.write("out/Testing/Temporary/result.txt", "a test may read this");
    let cache = state(&["all.c"]);
    assert_eq!(cache["state"], "fresh", "{cache}");
    let why = cache["why"].as_str().unwrap_or_default();
    assert!(
        why.contains("out/Testing/Temporary/result.txt")
            || why.contains("build")
            || why.contains("ignored")
            || why.contains("changed"),
        "{why}"
    );
}
