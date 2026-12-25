//! What a target's key holds beside its declaration: the programs its runner starts, and the files
//! that a per-file target runs.

use fastgate_cache::Unkeyable;
use fastgate_diag::Location;
use fastgate_workspace::{
    boundary::{beside, includes},
    config::{Loaded, Run, RunKind, SuiteTool},
    select::Pattern,
};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

/// Programs a command is likely to start without naming them. A system upgrade can replace one in
/// its place, and then no other part of a command's key changes.
#[rustfmt::skip]
const COMMAND_PROGRAMS: [&str; 34] = [
    "bash", "bun", "c++", "cargo", "cc", "clang", "cmake", "deno", "dotnet", "g++", "gcc", "git",
    "go", "java", "just", "ld", "make", "mise", "mvn", "ninja", "node", "npm", "perl", "php",
    "pnpm", "python", "python3", "ruby", "rustc", "sh", "swift", "tsc", "uv", "yarn",
];

/// The programs the Rust runner starts: Cargo, its compiler and the linker.
const RUST_PROGRAMS: [&str; 3] = ["cargo", "cc", "rustc"];

/// The folders that a .NET build writes in each project, or in one place for all of them, and the
/// one where `dotnet test` writes its results unless told elsewhere: `TestResults` beside the
/// project file. Git names the ignored files in one of them when it tracks another file there.
const DOTNET_MADE: [&str; 4] = ["**/[Bb]in", "**/[Oo]bj", "**/artifacts", "**/TestResults"];

/// The folders that the target's own tool writes in every project, wherever it lies, as globs from
/// the project's folder.
pub(super) fn tool_writes(kind: &RunKind) -> &'static [&'static str] {
    match kind {
        RunKind::Suite(suite) if matches!(suite.tool, SuiteTool::Dotnet { .. }) => &DOTNET_MADE,
        _ => &[],
    }
}

/// What the units of the boundaries [`beside`] those of `target` make in their builds.
pub(super) fn made_beside(loaded: &Loaded, target: &str) -> Vec<Pattern> {
    let others = beside(&loaded.project, &loaded.compiled, target);
    let there = |name: &String| {
        let target = loaded.project.target.get(name);
        let boundary = target.and_then(|target| target.value.boundary.as_ref());
        boundary.is_some_and(|boundary| others.contains_key(boundary.value.as_str()))
    };
    let runs = loaded.config.runs.iter();
    let runs = runs.filter(|(name, _)| !others.is_empty() && there(name));
    let made = runs.flat_map(|(_, run)| Beside::of(&run.kind).made);
    made.collect()
}

/// The programs `run` starts itself by name: its runner's and its `wrap`'s first word.
pub(crate) fn started(run: &Run) -> Vec<String> {
    let mut started = Beside::of(&run.kind).required;
    started.extend(run.wrap.first().cloned());
    started
}

/// What one target's inputs hold beside its declaration.
#[derive(Debug, Default)]
pub(super) struct Beside {
    /// Programs the target starts itself, which must exist. The first word of its `wrap` is not
    /// among them, because the `wrap` starts in another environment than what follows it.
    pub required: Vec<String>,
    /// Programs it may start.
    pub programs: &'static [&'static str],
    pub reads: Vec<Pattern>,
    pub made: Vec<Pattern>,
    /// The files that its commands name and Git does not list, from the checkout's top.
    pub scripts: Vec<PathBuf>,
}

impl Beside {
    /// Counts each of `scripts`, the files that a command names and Git does not list, by path from
    /// the checkout's `top`. One that the target's own build makes stays out.
    pub(super) fn count_scripts(
        &mut self,
        (top, root): (&Path, &Path),
        scripts: &BTreeSet<PathBuf>,
    ) -> Result<(), Unkeyable> {
        for script in scripts {
            if !fastgate_cache::declared::makes(root, &self.made, &top.join(script))? {
                self.scripts.push(script.clone());
            }
        }
        Ok(())
    }

    // A computed program uses a checkout listing without a boundary
    // filter. Keep the positive include routes through excluded trees
    // as reads, including those of boundaries the target depends on.
    pub(super) fn include_routes(&mut self, loaded: &Loaded, target: &str, computed: bool) {
        if computed && !loaded.project.fastignore.is_empty() {
            let routes = includes(&loaded.project, &loaded.compiled, target);
            self.reads.extend(routes.into_iter().map(unplaced));
        }
    }

    /// What the runner of `kind` starts and reads by itself.
    pub(super) fn of(kind: &RunKind) -> Self {
        match kind {
            RunKind::Command { argv, .. } => Self {
                required: argv.first().cloned().into_iter().collect(),
                programs: &COMMAND_PROGRAMS,
                ..Self::default()
            },
            RunKind::PerFile(per_file) => Self {
                required: per_file.argv.first().cloned().into_iter().collect(),
                programs: &COMMAND_PROGRAMS,
                reads: per_file.files.iter().cloned().map(unplaced).collect(),
                ..Self::default()
            },
            RunKind::Rust(_) => Self {
                required: vec!["cargo".to_owned()],
                programs: &RUST_PROGRAMS,
                ..Self::default()
            },
            // Its language names the compilers, with the versions they report, as facts. A
            // program of the checkout's can stand in for Go and report the same version.
            RunKind::Go(_) => Self {
                required: vec!["go".to_owned()],
                ..Self::default()
            },
            RunKind::Suite(_) | RunKind::Parts(_) => Self {
                made: tool_writes(kind).iter().copied().map(written).collect(),
                ..Self::default()
            },
        }
    }
}

/// A glob of [`tool_writes`].
pub(super) fn written(glob: &str) -> Pattern {
    unplaced(glob.to_owned())
}

fn unplaced(glob: String) -> Pattern {
    Pattern {
        glob,
        source: Location::file(""),
    }
}
