//! What a target's key holds beside its declaration: the programs its runner starts, the files a
//! per-file target runs, and the steps it needs.

use super::tools::{Answers, NO_ANSWER};
use crate::language::ToolQuery;
use fastgate_cache::{Unkeyable, declared::Which};
use fastgate_diag::Location;
use fastgate_workspace::{
    config::{Config, Loaded, Run, RunKind, Step, StepPath, SuiteTool},
    select::Pattern,
};
use std::{collections::BTreeMap, ffi::OsString, path::Path};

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

/// The folders that a .NET build writes in each project, or in one place for all of them. Git names
/// the ignored files in one of them when it tracks another file there.
const DOTNET_MADE: [&str; 3] = ["**/[Bb]in", "**/[Oo]bj", "**/artifacts"];

/// Variables that keep a version manager from installing what it is only asked to name.
const ASK_ONLY: [(&str, &str); 3] = [
    ("MISE_AUTO_INSTALL", "0"),
    ("MISE_NOT_FOUND_AUTO_INSTALL", "0"),
    ("RUSTUP_AUTO_INSTALL", "0"),
];

/// The steps a target needs, by name: those of the `parts` target that runs it first, then its
/// own, each once.
pub(super) fn steps<'a>(
    config: &'a Config,
    above: &'a [String],
    run: &'a Run,
) -> Vec<(&'a str, &'a Step)> {
    let mut steps: Vec<(&str, &Step)> = Vec::new();
    for name in above.iter().chain(&run.needs) {
        if let Some(step) = config.steps.get(name)
            && steps.iter().all(|(known, _)| known != name)
        {
            steps.push((name, step));
        }
    }
    steps
}

/// What one target's inputs hold beside its declaration.
#[derive(Debug, Default)]
pub(super) struct Beside {
    /// Programs the target starts itself, which must exist.
    pub required: Vec<String>,
    /// Programs it may start.
    pub programs: &'static [&'static str],
    pub reads: Vec<Pattern>,
    pub made: Vec<Pattern>,
}

impl Beside {
    /// `run`'s, with the `steps` it needs. A key of a target that `declares` its inputs holds only
    /// what is declared, so there a step that does not say what it reads is an error: an edit
    /// could change what it makes unseen.
    pub(super) fn of(
        loaded: &Loaded,
        run: &Run,
        steps: &[(&str, &Step)],
        declares: bool,
    ) -> Result<Self, Unkeyable> {
        let mut beside = Self::runner(&run.kind);
        beside.required.extend(run.wrap.first().cloned());
        for (name, step) in steps {
            let refuse = |why: &str| Err(Unkeyable(format!("the step `{name}` {why}")));
            if step.env.contains_key("PATH") {
                return refuse("sets its own `PATH`");
            }
            if declares && step.inputs.is_empty() {
                return refuse("names no `inputs`");
            }
            let paths = step.inputs.iter().chain(&step.outputs);
            if paths
                .into_iter()
                .any(|path| Path::new(&path.glob).is_absolute())
            {
                return refuse("reads or writes outside the checkout");
            }
            beside.reads.extend(step.inputs.iter().map(placed));
            beside.made.extend(step.outputs.iter().map(placed));
            // A step runs from the project root, whatever folder its target runs in.
            let programs = step.wrap.first().into_iter().chain(step.argv.first());
            beside
                .required
                .extend(programs.map(|name| from_root(loaded, name)));
        }
        Ok(beside)
    }

    /// What the runner of `kind` starts and reads by itself.
    fn runner(kind: &RunKind) -> Self {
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
            RunKind::Suite(suite) if matches!(suite.tool, SuiteTool::Dotnet { .. }) => Self {
                made: DOTNET_MADE.map(|glob| unplaced(glob.to_owned())).into(),
                ..Self::default()
            },
            // Its language names the compilers, with the versions they report, as facts. A
            // program of the checkout's can stand in for Go and report the same version.
            RunKind::Go(_) => Self {
                required: vec!["go".to_owned()],
                ..Self::default()
            },
            RunKind::Suite(_) | RunKind::Parts(_) => Self::default(),
        }
    }
}

fn from_root(loaded: &Loaded, program: &str) -> String {
    let plain = !program.contains(['/', '\\']) || Path::new(program).is_absolute();
    if plain {
        return program.to_owned();
    }
    loaded.root.join(program).to_string_lossy().into_owned()
}

fn placed(path: &StepPath) -> Pattern {
    Pattern {
        glob: path.glob.clone(),
        source: path.source.clone(),
    }
}

fn unplaced(glob: String) -> Pattern {
    Pattern {
        glob,
        source: Location::file(""),
    }
}

/// Asks a version manager which file it starts, from `cwd` and in the target's environment
/// `launched`. `answers` asks each question once for all targets of a run.
pub(super) fn which<'a>(
    answers: &'a Answers,
    cwd: &'a Path,
    (effective, launched): (&'a [(OsString, OsString)], &'a BTreeMap<String, String>),
) -> Box<Which<'a>> {
    let mut env = launched.clone();
    env.extend(ASK_ONLY.map(|(name, value)| (name.to_owned(), value.to_owned())));
    Box::new(move |manager, name| {
        let query = ToolQuery {
            program: manager.to_string_lossy().into_owned(),
            args: vec!["which".into(), name.into()],
            cwd: cwd.to_owned(),
        };
        match answers.ask(&query, effective, &env) {
            Ok(path) => Ok(Some(path)),
            Err(why) if why.ends_with(NO_ANSWER) => Ok(None),
            Err(why) => Err(why),
        }
    })
}
