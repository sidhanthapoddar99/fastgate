//! What a test finds through its variables, and what a kept pass rests on.

use super::project::{ALONE, C, Project, passes};
use crate::common::{assert_reused, commit, fixture, git};
use std::fs;

#[test]
fn a_test_finds_its_data_through_the_checkouts_path() {
    let Some(project) = Project::cxx() else {
        return;
    };
    let test = r#"#include <cstdio>
#include <cstdlib>
int main() {
    const char *zones = std::getenv("ZONES");
    return zones && zones[0] == '/' && std::fopen(zones, "r") ? 0 : 1;
}
"#;
    project.write("limit_test.cpp", test);
    project.write("zones/utc", "0");
    let env = |value: &str| format!("{C}env: {{ ZONES: '{value}/zones/utc' }}\n");
    project.config(&env("{project}"), ALONE);
    passes(&project.run(&["c.unit"]));
    // Doubled braces are the letters themselves.
    project.config(&env("{{other}}"), ALONE);
    assert_eq!(project.run(&["c.unit"]).1, 1);
}

/// The header stands outside the checkout, as a system's does, so no look at the checkout sees it
/// change.
#[test]
fn a_pass_rests_on_each_header_that_a_compiler_read() {
    let Some(project) = Project::cxx() else {
        return;
    };
    let system = tempfile::tempdir().expect("a folder of headers");
    let header = system.path().join("system.h");
    fs::write(&header, "#define SYSTEM 10\n").expect("a header");
    let test = "#include <system.h>\nint main() { return SYSTEM == 10 ? 0 : 1; }\n";
    project.write("limit_test.cpp", test);
    commit(project.sample.dir.path(), "a test that reads the header");
    let flags = format!("-isystem {}", system.path().display());
    let run = || project.run_env(&["--cache", "c.unit"], &[("CXXFLAGS", &flags)]);
    let first = run();
    passes(&first);
    let why = &first.0["targets"][0]["cache"]["why"];
    let stored = why.as_str().is_some_and(|why| why.contains("was stored"));
    assert!(stored, "{:#}", first.0);
    assert_reused(&run().0, &["c.unit"]);
    fs::write(&header, "#define SYSTEM 11\n").expect("another header");
    let (doc, exit) = run();
    assert_eq!(exit, 1, "{doc:#}");
    fs::write(&header, "#define SYSTEM 10\n").expect("the first header");
    // The red run could have read this one, so it ended the pass over it.
    let again = run();
    passes(&again);
    assert!(again.0["targets"][0]["reused"].is_null(), "{:#}", again.0);
    assert_reused(&run().0, &["c.unit"]);
}

/// A system's header lies in one place for every worktree. One that lies elsewhere may have been
/// found by the way from this checkout.
#[cfg(unix)]
#[test]
fn another_worktree_uses_a_pass_that_rests_on_the_systems_headers() {
    let Some(project) = Project::cxx() else {
        return;
    };
    let test =
        "#include <cstdio>\n#include \"limit.h\"\nint main() { return limit() == 10 ? 0 : 1; }\n";
    project.write("limit_test.cpp", test);
    let root = project.sample.dir.path();
    // The sample's own folder, which no other worktree has.
    fs::remove_dir_all(root.join(".fastgate-settings")).expect("removed");
    commit(root, "A system header");
    let beside = tempfile::tempdir().expect("a folder");
    let tree = beside.path().join("linked");
    let path = tree.to_str().expect("a plain path");
    git(root, &["worktree", "add", "-q", "--detach", path]);
    passes(&project.run(&["c.unit"]));
    assert_reused(&project.run_in(&tree, &["c.unit"], &[]).0, &["c.unit"]);

    let system = tempfile::tempdir().expect("a folder of headers");
    fs::write(system.path().join("system.h"), "").expect("a header");
    let flags = format!("-isystem {} -include system.h", system.path().display());
    let env = [("CXXFLAGS", flags.as_str())];
    passes(&project.run_env(&["c.unit"], &env));
    assert_reused(&project.run_env(&["c.unit"], &env).0, &["c.unit"]);
    let there = project.run_in(&tree, &["c.unit"], &env);
    passes(&there);
    assert!(there.0["targets"][0]["reused"].is_null(), "{:#}", there.0);
}

/// CMake reads the file while it configures, and no compiler does.
#[cfg(unix)]
#[test]
fn a_pass_rests_on_the_files_outside_the_checkout_that_cmake_read() {
    let Some(project) = Project::cxx() else {
        return;
    };
    let root = project.sample.dir.path();
    fs::remove_dir_all(root.join(".fastgate-settings")).expect("removed");
    let shared = tempfile::tempdir().expect("a folder");
    let options = shared.path().join("options.cmake");
    fs::write(&options, "add_compile_definitions(WANTED=10)\n").expect("written");
    let lists = super::project::CXX_LISTS;
    let include = format!("include({})\nadd_library", options.display());
    project.write("CMakeLists.txt", &lists.replace("add_library", &include));
    let test = "#include \"limit.h\"\nint main() { return limit() == WANTED ? 0 : 1; }\n";
    project.write("limit_test.cpp", test);
    commit(root, "Shared options");
    passes(&project.run(&["c.unit"]));
    assert_reused(&project.run(&["c.unit"]).0, &["c.unit"]);
    // A build without a configure call names the file too.
    project.write(
        "limit.cpp",
        "#include \"limit.h\"\nint limit() { return 10; }\n",
    );
    passes(&project.run(&["c.unit"]));
    fs::write(&options, "add_compile_definitions(WANTED=11)\n").expect("written");
    // The build tool goes by times, and this one is old.
    let old = fs::metadata(root.join("limit.h"))
        .expect("a file")
        .modified();
    let file = fs::File::options().write(true).open(&options);
    let file = file.expect("the options");
    file.set_modified(old.expect("a time"))
        .expect("an old time");
    let (doc, exit) = project.run(&["c.unit"]);
    assert_eq!(exit, 1, "{doc:#}");
    fs::write(&options, "add_compile_definitions(WANTED=10)\n").expect("written");
    let again = project.run(&["c.unit"]);
    passes(&again);
    assert!(again.0["targets"][0]["reused"].is_null(), "{:#}", again.0);
    assert_reused(&project.run(&["c.unit"]).0, &["c.unit"]);

    // Once the project no longer takes it in, the pass is the same in every worktree.
    project.write("CMakeLists.txt", lists);
    project.write("limit_test.cpp", "int main() { return 0; }\n");
    commit(root, "No shared options");
    passes(&project.run(&["c.unit"]));
    let beside = tempfile::tempdir().expect("a folder");
    let tree = beside.path().join("linked");
    let path = tree.to_str().expect("a plain path");
    git(root, &["worktree", "add", "-q", "--detach", path]);
    assert_reused(&project.run_in(&tree, &["c.unit"], &[]).0, &["c.unit"]);
}

/// CMake finds a compiler through a relative entry of `PATH` from the folder it starts in, so the
/// key looks from there too, wherever fastgate itself was started. Each compiler lies outside the
/// checkout, behind an ignored link, so no look at the checkout sees one change.
#[cfg(unix)]
#[test]
fn a_relative_search_path_keys_the_compiler_cmake_finds() {
    let Some(project) = Project::cxx() else {
        return;
    };
    let root = project.sample.dir.path();
    let (runs, other) = (tempfile::tempdir(), tempfile::tempdir());
    let (runs, other) = (runs.expect("a folder"), other.expect("a folder"));
    fixture::shim(runs.path(), "c++", "");
    fixture::shim(other.path(), "c++", "");
    fs::create_dir(root.join("sub")).expect("a folder");
    std::os::unix::fs::symlink(runs.path().join("bin"), root.join("relbin")).expect("a link");
    let beside = root.join("sub/relbin");
    std::os::unix::fs::symlink(other.path().join("bin"), beside).expect("a link");
    let ignored = fs::read_to_string(root.join(".gitignore")).unwrap_or_default();
    project.write(".gitignore", &format!("{ignored}relbin\n"));
    commit(root, "a compiler on a relative path");
    let search = format!("relbin:{}", std::env::var("PATH").expect("a PATH"));
    let env = [("CXX", "c++"), ("PATH", search.as_str())];
    let run = || project.run_in(&root.join("sub"), &["--cache", "c.unit"], &env);
    passes(&run());
    assert_reused(&run().0, &["c.unit"]);
    let program = runs.path().join("bin/c++");
    let text = fs::read_to_string(&program).expect("the compiler");
    fs::write(&program, format!("{text}# edited\n")).expect("written");
    let (doc, _) = run();
    assert_ne!(doc["targets"][0]["cache"]["state"], "reused", "{doc:#}");
}

/// The boundary holds the sources alone, so only CMake says that it read these.
#[test]
fn a_pass_rests_on_what_cmake_read_above_the_boundary() {
    let Some(project) = Project::cxx() else {
        return;
    };
    let root = project.sample.dir.path();
    project.config(&C.replace("['**']", "['*.cpp', '*.h']"), ALONE);
    let include = "include(more.cmake)\nadd_library";
    let lists = super::project::CXX_LISTS.replace("add_library", include);
    project.write("CMakeLists.txt", &lists);
    project.write("more.cmake", "add_compile_definitions(WANTED=10)\n");
    let test = "#include \"limit.h\"\nint main() { return limit() == WANTED ? 0 : 1; }\n";
    project.write("limit_test.cpp", test);
    commit(root, "The sources alone");
    passes(&project.run(&["c.unit"]));
    assert_reused(&project.run(&["c.unit"]).0, &["c.unit"]);
    let bad = "add_compile_definitions(WANTED=11)\n";
    for (name, text) in [
        ("more.cmake", bad.to_owned()),
        (
            "CMakeLists.txt",
            lists.replace(include, &format!("{bad}add_library")),
        ),
    ] {
        let before = fs::read_to_string(root.join(name)).expect("a file");
        project.write(name, &text);
        let (doc, exit) = project.run(&["c.unit"]);
        assert_eq!(exit, 1, "{name}: {doc:#}");
        project.write(name, &before);
        passes(&project.run(&["c.unit"]));
    }
}

/// Two worktrees have different Git pointers. Only a reader can tell them apart.
#[cfg(target_os = "linux")]
#[test]
fn cmake_exists_distinguishes_a_probe_from_a_read_in_another_worktree() {
    let Some(project) = Project::cxx() else {
        return;
    };
    let root = project.sample.dir.path();
    fs::remove_dir_all(root.join(".fastgate-settings")).expect("removed");
    let beside = tempfile::tempdir().expect("a folder");
    let lists = super::project::CXX_LISTS;
    let probe = r#"if(EXISTS "${CMAKE_CURRENT_SOURCE_DIR}/.git")"#;
    for (name, body) in [
        (
            "read",
            r#"file(READ "${CMAKE_CURRENT_SOURCE_DIR}/.git" contents)"#,
        ),
        ("probe", "set(found TRUE)"),
    ] {
        project.write(
            "CMakeLists.txt",
            &format!("{lists}\n{probe}\n{body}\nendif()\n"),
        );
        commit(root, name);
        let trees = ["one", "two"].map(|side| {
            let tree = beside.path().join(format!("{name}-{side}"));
            git(
                root,
                &["worktree", "add", "-q", "--detach", tree.to_str().unwrap()],
            );
            tree
        });
        let run = |index: usize| project.run_in(&trees[index], &["c.unit"], &[]);
        passes(&run(0));
        assert_reused(&run(0).0, &["c.unit"]);
        let there = run(1);
        passes(&there);
        if name == "probe" {
            assert_reused(&there.0, &["c.unit"]);
        } else {
            assert!(there.0["targets"][0]["reused"].is_null(), "{:#}", there.0);
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn cmake_exists_accepts_a_git_folder_and_a_worktree_pointer_in_either_order() {
    let Some(project) = Project::cxx() else {
        return;
    };
    let root = project.sample.dir.path();
    fs::remove_dir_all(root.join(".fastgate-settings")).unwrap();
    let beside = tempfile::tempdir().unwrap();
    for first in [true, false] {
        let probe = r#"if(EXISTS "${CMAKE_CURRENT_SOURCE_DIR}/.git")
  set(found TRUE)
endif()"#;
        let lists = super::project::CXX_LISTS;
        project.write("CMakeLists.txt", &format!("{lists}\n{probe}\n# {first}\n"));
        commit(root, "A Git folder or pointer");
        let tree = beside.path().join(first.to_string());
        let path = tree.to_str().unwrap();
        git(root, &["worktree", "add", "-q", "--detach", path]);
        let (from, to) = if first {
            (root, &*tree)
        } else {
            (&*tree, root)
        };
        let run = |dir| project.run_in(dir, &["c.unit"], &[]);
        passes(&run(from));
        assert_reused(&run(to).0, &["c.unit"]);
    }
}

/// The program takes the bytes, even though the configure step only checked readability.
#[cfg(target_os = "linux")]
#[test]
fn cmake_exists_does_not_hide_a_tracked_runtime_input() {
    let Some(project) = Project::cxx() else {
        return;
    };
    let lists = super::project::CXX_LISTS;
    let probe = r#"if(EXISTS "${CMAKE_CURRENT_SOURCE_DIR}/input")
  target_compile_definitions(limit_test PRIVATE DATA="${CMAKE_CURRENT_SOURCE_DIR}/input")
endif()"#;
    project.write("CMakeLists.txt", &format!("{lists}\n{probe}\n"));
    project.write("input", "1");
    project.write(
        "limit_test.cpp",
        "#include <cstdio>\nint main() { auto f = fopen(DATA, \"r\"); return !f || fgetc(f) != '1'; }\n",
    );
    commit(project.sample.dir.path(), "A runtime input");
    let run = || project.run(&["c.unit"]);
    passes(&run());
    assert_reused(&run().0, &["c.unit"]);
    project.write("input", "2");
    let (doc, exit) = run();
    assert_eq!(exit, 1, "{doc:#}");
}
