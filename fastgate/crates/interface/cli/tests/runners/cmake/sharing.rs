//! Compiled files that worktrees share through fastgate's own store. Each compile call notes how
//! it went in its build folder, so each test sees which calls the store answered.

use super::project::{ALONE, C, Project, SHARED, passes};
use crate::common::git;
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

/// A project that shares its compiles, and a second worktree of it.
struct Shared {
    project: Project,
    other: PathBuf,
    _folder: tempfile::TempDir,
}

impl Shared {
    fn new() -> Option<Self> {
        Self::of(&[])
    }

    /// `None` when this machine cannot build.
    fn of(more: &[(&str, &str)]) -> Option<Self> {
        Self::with_language(SHARED, more)
    }

    /// The same project with `language` as the language's file.
    fn with_language(language: &str, more: &[(&str, &str)]) -> Option<Self> {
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
        let project = Project::with_language(language, &[&files[..], more].concat())?;
        let folder = tempfile::tempdir().expect("a folder");
        let other = folder.path().join("another name/tree");
        let root = project.sample.dir.path();
        let path = other.to_str().expect("UTF-8");
        git(root, &["worktree", "add", "-q", path, "-b", "other"]);
        Some(Self {
            project,
            other,
            _folder: folder,
        })
    }

    fn main(&self) -> (Value, i32) {
        let root = self.project.sample.dir.path();
        self.project.run_in(root, &["c.unit", "--no-cache"], &[])
    }

    fn other(&self) -> (Value, i32) {
        self.project
            .run_in(&self.other, &["c.unit", "--no-cache"], &[])
    }

    /// How each compile call went since the last look, in order: `hit`, `kept`, `compiled`,
    /// `alone` or `failed`, each with its reason.
    fn asked(&self) -> Vec<String> {
        let logs = self
            .project
            .folders()
            .into_iter()
            .map(|folder| folder.join("compiles.log"));
        let mut asked = Vec::new();
        for log in logs {
            asked.extend(
                fs::read_to_string(&log)
                    .unwrap_or_default()
                    .lines()
                    .map(str::to_owned),
            );
            let _ = fs::remove_file(&log);
        }
        asked.sort();
        asked
    }

    /// How the calls went since the last look, by their first word.
    #[track_caller]
    fn did(&self, all: &[&str]) {
        let asked = self.asked();
        let did: Vec<&str> = asked
            .iter()
            .map(|how| how.split(':').next().unwrap_or(how))
            .collect();
        assert_eq!(did, all, "{asked:#?}");
    }

    /// The project's store of compiled files.
    fn store(&self) -> PathBuf {
        let folder = self.project.folders().pop().expect("a build folder");
        folder
            .parent()
            .expect("the project's folder")
            .join("compiled")
    }
}

#[test]
fn a_second_worktree_compiles_nothing() {
    let Some(shared) = Shared::new() else { return };
    passes(&shared.main());
    shared.did(&["kept", "kept", "link kept"]);
    passes(&shared.other());
    shared.did(&["hit", "hit", "link hit"]);
    // An unchanged build asks nothing, and a changed header reaches what includes it.
    passes(&shared.other());
    shared.did(&[]);
    let header = shared.other.join("include/limit.h");
    fs::write(header, "#define LIMIT 11\nint limit();\n").expect("a header");
    let (doc, exit) = shared.other();
    assert_eq!(exit, 1, "{doc:#}");
    shared.did(&["kept", "kept", "link kept"]);
    passes(&shared.main());
    shared.did(&[]);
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
    // The compiler itself changes the header, before it reads it.
    let next = shared.other.with_file_name("next.h");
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
    let asked = shared.asked();
    assert!(
        asked.iter().any(|how| how.starts_with("compiled: ")),
        "{asked:#?}"
    );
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
fn a_project_that_turns_sharing_off_or_has_a_launcher_uses_no_store() {
    let Some(shared) = Shared::new() else { return };
    shared.project.config(C, ALONE);
    passes(&shared.main());
    shared.project.config(C, SHARED);
    let root = shared.project.sample.dir.path();
    let own = ("CMAKE_CXX_COMPILER_LAUNCHER", "/usr/bin/env");
    passes(
        &shared
            .project
            .run_in(root, &["c.unit", "--no-cache"], &[own]),
    );
    shared.did(&[]);
}

/// The build reads the check's own environment, so an empty entry of the shell's `PATH`, which the
/// run leaves out, turns no shared compile off.
#[test]
fn an_empty_entry_of_the_shells_path_still_shares() {
    let Some(shared) = Shared::new() else { return };
    let search = format!("{}:", std::env::var("PATH").expect("PATH"));
    let root = shared.project.sample.dir.path();
    passes(
        &shared
            .project
            .run_in(root, &["c.unit", "--no-cache"], &[("PATH", &search)]),
    );
    shared.did(&["kept", "kept", "link kept"]);
}

/// The store keeps an object by a hard link where it can, so a tool that writes a build's object
/// in place also writes the kept one. The next take checks its hash, and compiles instead.
#[test]
fn a_changed_or_unusable_store_changes_no_result() {
    let Some(shared) = Shared::new() else { return };
    passes(&shared.main());
    shared.did(&["kept", "kept", "link kept"]);
    let folder = shared.project.folders().pop().expect("the build folder");
    let object = folder.join("build/lib/CMakeFiles/limit.dir/limit.cpp.o");
    fs::write(&object, "not an object").expect("an object changed in place");
    passes(&shared.other());
    shared.did(&["hit", "kept", "link hit"]);
    // A store fastgate cannot write leaves every compile to the compiler alone.
    let store = shared.store();
    fs::remove_dir_all(&store).expect("the store goes");
    fs::write(&store, "").expect("a file where the store was");
    let text = "#include \"limit.h\"\nint limit() { return LIMIT + 1; }\n";
    shared.project.write("lib/limit.cpp", text);
    let (doc, exit) = shared.main();
    assert_eq!((exit, &doc["cases"]["failed"]), (1, &1.into()), "{doc:#}");
    shared.did(&[]);
    let log = PathBuf::from(doc["run_dir"].as_str().expect("the run's folder")).join("c.unit.log");
    let log = fs::read_to_string(log).expect("the check's log");
    assert!(
        log.contains("compiles without the store of shared files: "),
        "{log}"
    );
}

/// abseil's log macros name `__FILE__` in a header. Through the link both worktrees give the
/// compiler the same words, so the second takes the first one's objects.
#[test]
fn two_worktrees_share_an_object_that_names_its_header() {
    let header = "inline const char *where() { return __FILE__; }\n";
    let test = "#include \"limit.h\"\n#include \"where.h\"\n#include <cstring>
int main() { return limit() == 10 && std::strstr(where(), \"fastgate-checkout/include/where.h\") ? 0 : 1; }\n";
    let files = [("include/where.h", header), ("lib/limit_test.cpp", test)];
    let Some(shared) = Shared::of(&files) else {
        return;
    };
    passes(&shared.main());
    shared.did(&["kept", "kept", "link kept"]);
    passes(&shared.other());
    shared.did(&["hit", "hit", "link hit"]);
}

/// CMake takes the `..` after the link away by its letters, so only the plain folder finds these.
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
            assert_eq!(shared.asked(), [""; 0], "{line}");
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
        shared.did(&["kept", "kept", "link kept"]);
    }
}
