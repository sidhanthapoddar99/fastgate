//! Compiled files that worktrees share. A small stand-in takes ccache's place, so nothing is
//! fetched and each test sees what ccache was asked and with which settings.

use super::project::{CONFIG, Project, passes};
use crate::common::{assert_reused, git};
use serde_json::Value;
use std::fs;
use std::path::PathBuf;

mod configure;
mod own;

const LISTS: &str = "
cmake_minimum_required(VERSION 3.15)
project(fixture CXX)
enable_testing()
include_directories(${CMAKE_SOURCE_DIR}/include)
add_subdirectory(lib)
";

const LIB_LISTS: &str = "
add_library(limit limit.cpp)
add_executable(limit_test limit_test.cpp)
target_link_libraries(limit_test limit)
add_test(NAME limit COMMAND limit_test)
";

/// A project, a second worktree of it, and what the stand-in noted.
struct Shared {
    project: Project,
    other: PathBuf,
    asked: PathBuf,
    _folder: tempfile::TempDir,
}

/// One call of the stand-in.
#[derive(Debug)]
struct Asked {
    did: String,
    source: String,
    env: Value,
}

impl Shared {
    fn new() -> Option<Self> {
        Self::of(&[])
    }

    /// `None` when this machine cannot build, or has no Python for the stand-in.
    fn of(more: &[(&str, &str)]) -> Option<Self> {
        let python = std::process::Command::new("python3")
            .arg("--version")
            .output();
        if !python.is_ok_and(|out| out.status.success()) {
            eprintln!("ignored: `python3` is not installed here");
            return None;
        }
        let files = [
            ("CMakeLists.txt", LISTS),
            ("lib/CMakeLists.txt", LIB_LISTS),
            ("include/limit.h", "#define LIMIT 10\nint limit();\n"),
            (
                "lib/limit.cpp",
                "#include \"limit.h\"\nint limit() { return LIMIT; }\n",
            ),
            (
                "lib/limit_test.cpp",
                "#include \"limit.h\"\nint main() { return limit() == 10 ? 0 : 1; }\n",
            ),
        ];
        let project = Project::new(&[&files[..], more].concat())?;
        project.write_tool("4.14.4/ccache", include_str!("ccache.py"));
        let folder = tempfile::tempdir().expect("a folder");
        let other = folder.path().join("another name/tree");
        let root = project.sample.dir.path();
        let path = other.to_str().expect("UTF-8");
        git(root, &["worktree", "add", "-q", path, "-b", "other"]);
        Some(Self {
            asked: folder.path().join("asked"),
            project,
            other,
            _folder: folder,
        })
    }

    fn env(&self) -> (&'static str, &str) {
        ("CCACHE_STATSLOG", self.asked.to_str().expect("UTF-8"))
    }

    fn main(&self) -> (Value, i32) {
        let root = self.project.sample.dir.path();
        self.project
            .run_in(root, &["c", "--no-cache"], &[self.env()])
    }

    fn other(&self) -> (Value, i32) {
        let root = &self.other;
        self.project
            .run_in(root, &["c", "--no-cache"], &[self.env()])
    }

    /// What the stand-in was asked since the last look.
    fn asked(&self) -> Vec<Asked> {
        let text = fs::read_to_string(&self.asked).unwrap_or_default();
        let _ = fs::remove_file(&self.asked);
        let asked = text.lines().map(|line| {
            let call: Value = serde_json::from_str(line).expect("a call");
            let text = |name: &str| call[name].as_str().expect("text").to_owned();
            let source = text("source");
            Asked {
                did: text("did"),
                source: source.rsplit('/').next().expect("a name").to_owned(),
                env: call["env"].clone(),
            }
        });
        let mut asked: Vec<Asked> = asked.collect();
        asked.sort_by(|a, b| a.source.cmp(&b.source));
        asked
    }

    #[track_caller]
    fn did(&self, all: [&str; 2]) {
        let asked = self.asked();
        let did: Vec<&str> = asked.iter().map(|call| call.did.as_str()).collect();
        assert_eq!(did, all, "{asked:#?}");
    }
}

#[test]
fn a_second_worktree_compiles_nothing() {
    let Some(shared) = Shared::new() else { return };
    passes(&shared.main());
    shared.did(["miss", "miss"]);
    let second = shared.other();
    passes(&second);
    shared.did(["hit", "hit"]);
    assert!(!second.0.to_string().contains("FG6040"), "{:#}", second.0);
    // An unchanged build asks nothing, and a changed header reaches what includes it.
    passes(&shared.other());
    assert_eq!(shared.asked().len(), 0);
    let header = shared.other.join("include/limit.h");
    fs::write(header, "#define LIMIT 11\nint limit();\n").expect("a header");
    let (doc, exit) = shared.other();
    assert_eq!(exit, 1, "{doc:#}");
    // The test's own text never uses the changed number, so its object still fits.
    shared.did(["miss", "hit"]);
    passes(&shared.main());
    assert_eq!(shared.asked().len(), 0);
}

#[test]
fn a_new_header_that_hides_another_one_gives_its_own_object() {
    let Some(shared) = Shared::new() else { return };
    passes(&shared.main());
    passes(&shared.other());
    let hides = shared.other.join("lib/limit.h");
    fs::write(hides, "#define LIMIT 12\nint limit();\n").expect("a header");
    let (doc, exit) = shared.other();
    assert_eq!(exit, 1, "{doc:#}");
}

#[test]
fn a_header_that_changes_during_a_compile_leaves_no_wrong_object() {
    let Some(shared) = Shared::new() else { return };
    let header = shared.project.sample.dir.path().join("include/limit.h");
    // The compiler itself changes the header, after ccache read it and before the compile.
    let next = shared.asked.with_file_name("next.h");
    fs::write(&next, "#define LIMIT 99\nint limit();\n").expect("the next text");
    let race = format!(
        "case \"$*\" in *-E*) ;; *-c*limit.cpp*) [ -e '{0}' ] && mv '{0}' '{1}';; esac",
        next.display(),
        header.display()
    );
    crate::common::fixture::shim(shared.project.tools.path(), "c++", &race);
    let (doc, exit) = shared.main();
    assert_eq!(exit, 1, "{doc:#}");
    assert!(!next.exists());
    passes(&shared.other());
}

#[test]
fn a_failed_compile_names_the_checkouts_own_file() {
    let Some(shared) = Shared::new() else { return };
    passes(&shared.main());
    let source = shared.other.join("lib/limit.cpp");
    fs::write(&source, "int limit() { return LIMITS; }\n").expect("a source");
    let (doc, exit) = shared.other();
    assert_eq!(exit, 1, "{doc:#}");
    let text = doc["diagnostics"].to_string();
    assert!(text.contains("LIMITS"), "{doc:#}");
    assert!(text.contains("lib/limit.cpp"), "{doc:#}");
    assert!(!text.contains("fastgate-checkout"), "{doc:#}");
}

#[test]
fn only_harmless_settings_of_the_user_reach_ccache() {
    let Some(shared) = Shared::new() else { return };
    let own = shared.asked.with_file_name("own");
    let env = [
        shared.env(),
        ("CCACHE_DIR", own.to_str().expect("UTF-8")),
        ("CCACHE_SLOPPINESS", "time_macros,include_file_mtime"),
        ("CCACHE_DEPEND", "1"),
        ("CCACHE_DIRECT", "1"),
        ("CCACHE_REMOTE_STORAGE", "file:/nonexistent"),
    ];
    passes(&shared.project.run_env(&["c", "--no-cache"], &env));
    let asked = shared.asked();
    assert!(own.is_dir());
    assert_eq!(asked.len(), 2);
    for call in asked {
        let given = call.env.as_object().expect("settings");
        assert_eq!(given["CCACHE_DIR"], own.to_str().expect("UTF-8"));
        assert_eq!(given["CCACHE_NODIRECT"], "1");
        for gone in [
            "SLOPPINESS",
            "DEPEND",
            "DIRECT",
            "REMOTE_STORAGE",
            "MAXSIZE",
        ] {
            assert!(!given.contains_key(&format!("CCACHE_{gone}")), "{gone}");
        }
    }
    passes(&shared.other());
    let asked = shared.asked();
    assert!(asked.iter().all(|call| call.did == "miss"), "{asked:#?}");
    assert_eq!(asked[0].env["CCACHE_MAXSIZE"], "5G");
}

#[test]
fn a_target_that_turns_sharing_off_or_has_a_launcher_asks_no_ccache() {
    let Some(shared) = Shared::new() else { return };
    let off = format!("{CONFIG}share-compiles = false\n");
    shared.project.write("fastgate.toml", &off);
    passes(&shared.main());
    shared.project.write("fastgate.toml", CONFIG);
    let root = shared.project.sample.dir.path();
    let own = ("CMAKE_CXX_COMPILER_LAUNCHER", "/usr/bin/env");
    let env = [shared.env(), own];
    passes(&shared.project.run_in(root, &["c", "--no-cache"], &env));
    assert_eq!(shared.asked().len(), 0);
}

#[test]
fn an_older_build_folder_is_left_alone() {
    let Some(shared) = Shared::new() else { return };
    let program = shared.project.tool().join("4.14.4/ccache");
    let away = program.with_file_name("away");
    fs::rename(&program, &away).expect("ccache goes");
    passes(&shared.main());
    let old = shared.project.folders();
    assert_eq!((old.len(), shared.asked().len()), (1, 0));
    fs::rename(&away, &program).expect("ccache is there");
    passes(&shared.main());
    shared.did(["miss", "miss"]);
    assert_eq!(shared.project.folders().len(), 2);
    let rules = fs::read_to_string(old[0].join("build/CMakeCache.txt")).expect("a cache");
    assert!(!rules.contains("COMPILER_LAUNCHER"), "{rules}");
}

#[test]
fn a_broken_ccache_changes_no_result() {
    let Some(shared) = Shared::new() else { return };
    let project = &shared.project;
    project.write_tool(
        "4.14.4/ccache",
        "#!/bin/sh\necho 'no space left' >&2\nexit 1\n",
    );
    passes(&shared.main());
    project.write(
        "lib/limit.cpp",
        "#include \"limit.h\"\nint limit() { return LIMIT + 1; }\n",
    );
    let (doc, exit) = shared.main();
    assert_eq!((exit, &doc["cases"]["failed"]), (1, &1.into()), "{doc:#}");
}

#[test]
fn a_run_without_network_says_so_once_and_passes() {
    let Some(shared) = Shared::new() else { return };
    fs::remove_dir_all(shared.project.tool()).expect("ccache goes");
    let first = shared.main();
    passes(&first);
    let told = first.0["diagnostics"].to_string();
    assert!(told.contains("FG6040"), "{:#}", first.0);
    assert!(told.contains("curl failed"), "{:#}", first.0);
    let second = shared.main();
    passes(&second);
    assert!(!second.0.to_string().contains("FG6040"), "{:#}", second.0);
    // The pass counts for later runs, as any other does.
    let root = shared.project.sample.dir.path();
    passes(&shared.project.run_in(root, &["c"], &[]));
    // A pass that answers needs no ccache, so nothing tries to fetch one.
    fs::remove_dir_all(shared.project.tool()).expect("the note goes");
    assert_reused(&shared.project.run_in(root, &["c"], &[]).0, &["c"]);
    assert!(!shared.project.tool().exists());
}

/// CMake or ccache takes the `..` after the link away by its letters, so only the plain folder
/// finds these.
#[test]
fn a_project_that_uses_a_folder_beside_it_builds_apart() {
    let uses = [
        "include_directories(${CMAKE_SOURCE_DIR}/../NAME)",
        "get_filename_component(beside ${CMAKE_SOURCE_DIR}/../NAME ABSOLUTE)
include_directories(${beside})",
        "add_library(more ${CMAKE_SOURCE_DIR}/../NAME/more.cpp)",
    ];
    for line in uses {
        let Some(shared) = Shared::new() else { return };
        let root = shared.project.sample.dir.path();
        let parent = root.parent().expect("a folder above");
        let beside = tempfile::tempdir_in(parent).expect("a folder beside");
        fs::write(beside.path().join("more.h"), "#define MORE 1\n").expect("a header");
        fs::write(beside.path().join("more.cpp"), "int more;\n").expect("a source");
        let name = beside.path().file_name().expect("a name").to_string_lossy();
        let lists = LISTS.replace(
            "add_sub",
            &format!("{}\nadd_sub", line.replace("NAME", &name)),
        );
        shared.project.write("CMakeLists.txt", &lists);
        if line.contains("include") {
            let text =
                "#include \"limit.h\"\n#include \"more.h\"\nint limit() { return LIMIT * MORE; }\n";
            shared.project.write("lib/limit.cpp", text);
        }
        let mut configured = Vec::new();
        for _ in 0..2 {
            passes(&shared.main());
            assert_eq!(shared.asked().len(), 0, "{line}");
            let folders = shared.project.folders().into_iter();
            let made = folders.filter(|folder| folder.join("fastgate-checkout").exists());
            let lists = made.map(|folder| folder.join("build/CMakeCache.txt"));
            configured.extend(lists.filter_map(|list| fs::metadata(list).ok()?.modified().ok()));
        }
        assert_eq!(shared.project.folders().len(), 2, "{line}");
        // The second run knows that, and the next change of the project asks again.
        if !line.contains("more.cpp") {
            assert_eq!(configured.len(), 2, "{line}");
            assert_eq!(configured[0], configured[1], "{line}");
        }
        shared.project.write("CMakeLists.txt", LISTS);
        let text = "#include \"limit.h\"\nint limit() { return LIMIT; }\n";
        shared.project.write("lib/limit.cpp", text);
        passes(&shared.main());
        shared.did(["miss", "miss"]);
    }
}
