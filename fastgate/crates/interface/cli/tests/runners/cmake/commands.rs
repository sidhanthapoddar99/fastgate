//! Commands that call CTest themselves, behind a step that builds the project.

use super::project::{CXX_LISTS, Project};
use crate::common;
use std::process::Command;

const CONFIG: &str = "
[boundary.all]
paths = ['**']
[step.build]
command = ['cmake', '--build', 'out']
[target.c]
boundary = 'all'
runner = 'command'
command = ['ctest', '--test-dir', 'out']
needs = ['build']
";

/// The step names no `inputs`, so each ignored file counts for the command behind it. Each call of
/// CTest writes how long its tests took, which says nothing of the next answer.
#[test]
fn what_ctest_notes_of_its_own_call_keeps_the_pass_and_a_file_beside_it_does_not() {
    let files = [
        ("fastgate.toml", CONFIG),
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
        common::target(&doc, "c")["cache"].clone()
    };
    state(&[]);
    let costs = root.join("out/Testing/Temporary/CTestCostData.txt");
    let was = std::fs::read(&costs).expect("CTest's note");
    state(&["--no-cache"]);
    assert_ne!(std::fs::read(&costs).expect("CTest's note"), was);
    let cache = state(&[]);
    assert_eq!(cache["state"], "reused", "{cache}");
    #[cfg(target_os = "linux")]
    {
        let (doc, _) = project.sample.json(&["check", "--reads", "c"]);
        let files = doc["reads"]["files"].as_array().expect("files").iter();
        let read: Vec<_> = files.filter_map(|file| file["path"].as_str()).collect();
        assert!(read.contains(&"out/limit_test"), "{doc}");
        assert!(!read.iter().any(|path| path.contains("Testing/")), "{doc}");
    }
    project.write("out/Testing/Temporary/result.txt", "a test may read this");
    let cache = state(&[]);
    assert_eq!(cache["state"], "fresh", "{cache}");
    let why = cache["why"].as_str().unwrap_or_default();
    assert!(why.contains("ignored files that a step may read"), "{why}");
}
