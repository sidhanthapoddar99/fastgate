//! A scratch project for a unit's run: files on disk, the list git would give, a stand-in tool
//! from `tests/fakes/`, so each test states only its case.
#![allow(dead_code)]

use fastgate_diag::findings::UnitResult;
use fastgate_lint::{Ctx, Job, Scope, run_jobs};
use fastgate_workspace::check::{Tool, Unit};
use std::fs;
use std::path::Path;
use std::time::Duration;

pub(crate) struct Project {
    pub dir: tempfile::TempDir,
    /// The folder resolved, as fastgate resolves a project's root: on macOS the temp folder lies
    /// behind the link `/var`, and a tool prints the real path.
    root: std::path::PathBuf,
    /// Every file git would list, relative to the root.
    pub files: Vec<String>,
}

pub(crate) fn fake(tool: Tool) -> &'static str {
    match tool {
        Tool::Ruff => include_str!("../fakes/ruff.sh"),
        Tool::Oxlint => include_str!("../fakes/oxlint.sh"),
        Tool::Oxfmt => include_str!("../fakes/oxfmt.sh"),
        Tool::Ty => include_str!("../fakes/ty.sh"),
        Tool::Mypy => include_str!("../fakes/mypy.sh"),
        Tool::Tsc => include_str!("../fakes/tsc.sh"),
        Tool::BunCheck => include_str!("../fakes/bun-check.sh"),
        Tool::Clippy | Tool::Rustfmt => panic!("Rust tools use a pinned toolchain fixture"),
    }
}

impl Project {
    /// A project whose unit folder is `app`, holding the stand-in for `tool` and `files`.
    pub(crate) fn new(tool: Tool, files: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().expect("temp");
        let root = fs::canonicalize(dir.path()).expect("resolved temp");
        let p = Self {
            dir,
            root,
            files: Vec::new(),
        };
        fs::create_dir_all(p.root().join("app")).expect("app");
        let app = p.root().join("app");
        fs::write(app.join("fake.sh"), fake(tool)).expect("fake");
        std::os::unix::fs::symlink("fake.sh", app.join(tool.executable())).expect("fake tool");
        for log in ["calls.log", "cores.log", "helper.pid"] {
            p.set(log, "");
        }
        let mut p = p;
        for (path, text) in files {
            p.put(path, text);
        }
        p
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    /// Writes `path` and lists it as git would.
    pub(crate) fn put(&mut self, path: &str, text: &str) {
        let file = self.root().join(path);
        fs::create_dir_all(file.parent().expect("parent")).expect("mkdir");
        fs::write(file, text).expect("write");
        if !self.files.iter().any(|f| f == path) {
            self.files.push(path.to_owned());
            self.files.sort();
        }
    }

    /// Writes a file in the unit's folder that only the stand-in reads, such as its `state`.
    pub(crate) fn set(&self, name: &str, text: &str) {
        fs::write(self.root().join("app").join(name), text).expect("write");
    }

    pub(crate) fn calls(&self) -> String {
        fs::read_to_string(self.root().join("app/calls.log")).unwrap_or_default()
    }

    pub(crate) fn clear_calls(&self) {
        self.set("calls.log", "");
    }

    pub(crate) fn unit(&self, tool: Tool, paths: &[&str], args: &[&str]) -> Unit {
        let version = match tool {
            Tool::Ruff => "0.17.6",
            Tool::Mypy => "2.4.1",
            Tool::Ty => "1.0.0",
            Tool::Oxlint => "1.95.0",
            Tool::Oxfmt => "0.80.0",
            Tool::Tsc => "7.0.2",
            Tool::BunCheck => "1.5.0",
            Tool::Clippy | Tool::Rustfmt => panic!("Rust tools use a pinned toolchain fixture"),
        };
        Unit {
            name: format!("app-{}", tool.name()),
            tool,
            root: "app".into(),
            paths: paths.iter().map(|p| (*p).to_owned()).collect(),
            launcher: vec!["sh".into()],
            executable: Some(format!("./{}", tool.executable())),
            version: version.into(),
            project_file: None,
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            clippy: Default::default(),
            incremental: false,
        }
    }

    pub(crate) fn run(&self, unit: &Unit) -> UnitResult {
        self.run_with(unit, 4)
    }

    pub(crate) fn run_limit(&self, unit: &Unit, limit: Duration) -> UnitResult {
        run_one(
            unit,
            Ctx {
                root: self.root(),
                project_files: &self.files,
                threads: 1,
                limit,
                control: Default::default(),
            },
            1,
        )
    }

    pub(crate) fn run_with(&self, unit: &Unit, cores: usize) -> UnitResult {
        let ctx = Ctx {
            root: self.root(),
            project_files: &self.files,
            threads: cores,
            limit: Duration::from_secs(30),
            control: Default::default(),
        };
        run_one(unit, ctx, cores)
    }
}

/// `unit` checked in full through the engine the commands use, on at most `cores` cores.
pub(crate) fn run_one(unit: &Unit, ctx: Ctx<'_>, cores: usize) -> UnitResult {
    let job = Job {
        unit,
        scope: Scope::Full,
        limit: ctx.limit,
    };
    run_jobs(std::slice::from_ref(&job), ctx, cores)
        .remove(0)
        .expect("a full unit ends with a result")
}

/// The ids of a result's problems, in order.
pub(crate) fn codes(r: &UnitResult) -> Vec<&str> {
    r.problems().iter().map(|d| d.code.id).collect()
}

/// A home and a project for the runs that keep state between them.
pub(crate) struct Kept {
    pub dir: tempfile::TempDir,
    pub home: fastgate_store::Home,
    pub project: fastgate_store::ProjectId,
}

impl Kept {
    pub(crate) fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp");
        let home = fastgate_store::Home::fixture(dir.path().join("home"));
        Self {
            dir,
            home,
            project: fastgate_store::ProjectId::explicit("fixture").expect("a project"),
        }
    }
}

impl Project {
    /// `unit` checked in full with `kept`'s home, where a tool keeps its state.
    pub(crate) fn run_kept(&self, unit: &Unit, kept: &Kept) -> UnitResult {
        let ctx = Ctx {
            root: self.root(),
            project_files: &self.files,
            threads: 2,
            limit: Duration::from_secs(30),
            control: fastgate_lint::Control {
                home: Some(&kept.home),
                project: Some(&kept.project),
                ..Default::default()
            },
        };
        run_one(unit, ctx, 2)
    }
}
