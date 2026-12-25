//! A CMake project in a fresh repository, and the ways a test runs it.

use crate::common::{Sample, code, commit, fixture, stdout, write};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The boundary `c`, whose tests are the check `c.unit`.
pub(super) const C: &str = "\
language: c
paths: ['**']
case-limit: 20s
test: { unit: {} }
";

/// The language's file of a project that shares no compiles, so the compiler is asked for every
/// file a build compiles.
pub(super) const ALONE: &str = "share-compiles: false\n";

/// The one of a project that says nothing of it: worktrees share compiled files.
pub(super) const SHARED: &str = "";

/// [`C`] and [`ALONE`] in the form of `fastgate.toml`, for what only that form has.
pub(super) const OLD: &str = "
[target.c]
runner = 'cmake'
budget = '20s'
share-compiles = false
";

pub(super) const CXX_LISTS: &str = "
cmake_minimum_required(VERSION 3.15)
project(fixture CXX)
enable_testing()
add_library(limit limit.cpp)
add_executable(limit_test limit_test.cpp)
target_link_libraries(limit_test limit)
add_test(NAME limit COMMAND limit_test)
";

const CXX: [(&str, &str); 4] = [
    ("CMakeLists.txt", CXX_LISTS),
    ("limit.h", "#define LIMIT 10\nint limit();\n"),
    (
        "limit.cpp",
        "#include \"limit.h\"\nint limit() { return LIMIT; }\n",
    ),
    (
        "limit_test.cpp",
        "#include \"limit.h\"\nint main() { return limit() == 10 ? 0 : 1; }\n",
    ),
];

/// A project in a fresh repository, with a compiler that notes each of its calls.
pub(super) struct Project {
    pub sample: Sample,
    pub tools: tempfile::TempDir,
}

impl Project {
    /// `None` when this machine cannot build C and C++ with CMake.
    pub(super) fn new(files: &[(&str, &str)]) -> Option<Self> {
        Self::made(&std::env::temp_dir(), ALONE, files)
    }

    /// One whose language's file is `language`.
    pub(super) fn with_language(language: &str, files: &[(&str, &str)]) -> Option<Self> {
        Self::made(&std::env::temp_dir(), language, files)
    }

    /// One whose checkout lies in `parent`. With a `fastgate.toml` among the files it has that
    /// config alone.
    fn made(parent: &Path, language: &str, files: &[(&str, &str)]) -> Option<Self> {
        for tool in ["cmake", "ctest", "cc", "c++"] {
            let works = Command::new(tool).arg("--version").output();
            if !works.is_ok_and(|out| out.status.success()) {
                eprintln!("ignored: `{tool}` is not installed here");
                return None;
            }
        }
        let home = tempfile::tempdir().expect("a home on disk");
        let sample = Sample::with_home_and_checkout_in(home, parent);
        let tools = tempfile::tempdir().expect("a folder for the compilers");
        for tool in ["cc", "c++"] {
            let note = format!("echo \"$*\" >> '{}'", tools.path().join("calls").display());
            fixture::shim(tools.path(), tool, &note);
        }
        let project = Self { sample, tools };
        let made = project
            .sample
            .kept_command()
            .args(["home", "init"])
            .output();
        assert!(made.expect("run fastgate").status.success());
        if files.iter().all(|(name, _)| *name != "fastgate.toml") {
            project.config(C, language);
        }
        for (name, text) in files {
            if *name == "fastgate.toml" {
                crate::common::write_project(project.sample.dir.path().join(name), text)
                    .expect("config");
            } else {
                project.write(name, text);
            }
        }
        commit(project.sample.dir.path(), "A CMake project");
        Some(project)
    }

    pub(super) fn cxx() -> Option<Self> {
        Self::cxx_in(&std::env::temp_dir())
    }

    pub(super) fn cxx_in(parent: &Path) -> Option<Self> {
        Self::made(parent, ALONE, &CXX)
    }

    /// [`Project::cxx`] with the config [`OLD`].
    pub(super) fn old_cxx() -> Option<Self> {
        Self::new(&[&CXX[..], &[("fastgate.toml", OLD)]].concat())
    }

    /// Writes the boundary `c` and the language's file as the whole config.
    pub(super) fn config(&self, boundary: &str, language: &str) {
        self.sample.config(&[
            ("boundaries/c.yaml", boundary),
            ("languages/c.yaml", language),
        ]);
    }

    pub(super) fn write(&self, name: &str, text: &str) {
        write(self.sample.dir.path(), name, text);
    }

    pub(super) fn run(&self, args: &[&str]) -> (Value, i32) {
        self.run_env(args, &[])
    }

    /// Runs the target, and forgets the compiler calls noted before.
    pub(super) fn run_env(&self, args: &[&str], env: &[(&str, &str)]) -> (Value, i32) {
        self.run_in(self.sample.dir.path(), args, env)
    }

    /// A run in another worktree, with the same home.
    pub(super) fn run_in(&self, root: &Path, args: &[&str], env: &[(&str, &str)]) -> (Value, i32) {
        let _ = fs::remove_file(self.tools.path().join("calls"));
        let mut command = self.sample.kept_command();
        for read in ["CFLAGS", "CXXFLAGS", "LDFLAGS", "CMAKE_GENERATOR"] {
            command.env_remove(read);
        }
        let out = command
            .current_dir(root)
            .args(["run", "--json", "--no-fail-fast"])
            .args(args)
            .env("CC", self.tools.path().join("bin/cc"))
            .env("CXX", self.tools.path().join("bin/c++"))
            .envs(env.iter().copied())
            .output()
            .expect("run fastgate");
        let doc = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|error| panic!("{error}: {}", stdout(&out)));
        (doc, code(&out))
    }

    /// The project's files that the last run compiled.
    pub(super) fn compiled(&self) -> Vec<String> {
        let calls = fs::read_to_string(self.tools.path().join("calls")).unwrap_or_default();
        let root = self
            .sample
            .dir
            .path()
            .to_str()
            .expect("a UTF-8 path")
            .to_owned();
        let sources = calls
            .lines()
            .filter(|call| call.split(' ').any(|word| word == "-c"))
            .filter_map(|call| call.rsplit(' ').next()?.strip_prefix(&root));
        let mut sources: Vec<String> = sources.map(|file| file[1..].to_owned()).collect();
        sources.sort();
        sources
    }

    /// The build folders in fastgate's home.
    pub(super) fn folders(&self) -> Vec<PathBuf> {
        let cache = self.sample.home.path().join("fastgate/cache");
        let projects = fs::read_dir(cache).expect("the cache").flatten();
        projects
            .filter_map(|project| fs::read_dir(project.path().join("cmake")).ok())
            .flat_map(|folders| folders.flatten().map(|folder| folder.path()))
            .filter(|path| path.join("lock").is_file())
            .collect()
    }
}

#[track_caller]
pub(super) fn passes((doc, exit): &(Value, i32)) {
    assert_eq!((*exit, &doc["cases"]["failed"]), (0, &0.into()), "{doc:#}");
    assert_ne!(doc["cases"]["passed"], 0, "{doc:#}");
}
