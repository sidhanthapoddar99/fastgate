//! What a target's key holds beside its declaration: the programs its runner starts, the files a
//! per-file target runs, and the steps it needs.

use super::tools::Answers;
use fastgate_cache::{Unkeyable, declared::Which};
use fastgate_diag::Location;
use fastgate_workspace::{
    config::{Config, Loaded, Run, RunKind, Step, StepPath, SuiteTool},
    select::Pattern,
};
use std::{collections::BTreeMap, ffi::OsString, path::Path, sync::Arc};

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

/// Whether a step that runs before `run` does not say what it reads.
pub(crate) fn unsaid(config: &Config, above: &[String], run: &Run) -> bool {
    let steps = steps(config, above, run);
    steps.iter().any(|(_, step)| step.inputs.is_empty())
}

/// What each step inherits, by step name: the value of each name that the target's own `env` sets
/// and the step's own does not, as the step sees it. The target's own value hides these from the
/// target's environment, so only the step's part of the key holds them.
pub(super) type Inherits = BTreeMap<String, BTreeMap<String, Option<String>>>;

/// The environment each step starts with, by step name, or why it cannot be read.
pub(super) type StepEnvironments = BTreeMap<String, Result<Arc<BTreeMap<String, String>>, String>>;

/// What each of `steps` inherits under the own `env` of `run`, from `environment`, which gives the
/// environment a step starts with. A name the step's launch sets itself stays out, because the step
/// never sees its inherited value. An error says why the environment cannot be read, and then the
/// target has no key.
pub(super) fn inherits<'s>(
    run: &Run,
    steps: &[(&'s str, &'s Step)],
    mut environment: impl FnMut(&'s str, &'s Step) -> Result<Arc<BTreeMap<String, String>>, String>,
) -> Result<Inherits, String> {
    let mut inherits = Inherits::new();
    if run.env.is_empty() {
        return Ok(inherits);
    }
    let fold = |name: &String| fastgate_base::env::fold_name(name.clone());
    for (name, step) in steps {
        let own: Vec<String> = step.env.keys().map(fold).collect();
        let hidden: Vec<String> = run
            .env
            .keys()
            .map(fold)
            .filter(|name| !own.contains(name) && !super::key::step_launch_sets(name))
            .collect();
        if hidden.is_empty() {
            continue;
        }
        let env = environment(name, step)?;
        let seen = hidden.into_iter().map(|name| {
            let value = env.get(&name).cloned();
            (name, value)
        });
        inherits.insert((*name).to_owned(), seen.collect());
    }
    Ok(inherits)
}

/// The programs `run` starts itself by name: its runner's and its `wrap`'s first word.
pub(crate) fn started(run: &Run) -> Vec<String> {
    Beside::started(run).required
}

/// What one target's inputs hold beside its declaration.
#[derive(Debug, Default)]
pub(super) struct Beside {
    /// Programs the target starts itself, which must exist.
    pub required: Vec<String>,
    /// The programs each step starts itself, by its place among the steps. Each is found as the
    /// step finds it: with the target's own programs when the step starts in the target's
    /// environment, else in the step's own.
    pub stepped: Vec<Vec<String>>,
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
        let mut beside = Self::started(run);
        for (name, step) in steps {
            let refuse = |why: &str| Err(Unkeyable::new(format!("the step `{name}` {why}")));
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
            let programs = programs.map(|name| from_root(loaded, name));
            beside.stepped.push(programs.collect());
        }
        Ok(beside)
    }

    /// Adds what the steps of each target that the unit `name` follows read, because an edit there
    /// selects the unit too.
    pub(super) fn follow(&mut self, loaded: &Loaded, name: &str) {
        let config = &loaded.config;
        let followed = loaded.compiled.leads().followed.get(name);
        let parts = followed.into_iter().flatten();
        let parts = parts.flat_map(|followed| config.execution_names(followed));
        let runs = parts.filter_map(|part| config.runs.get(part));
        let steps = runs.flat_map(|run| &run.needs);
        let steps = steps.filter_map(|step| config.steps.get(step));
        let inputs = steps.flat_map(|step| &step.inputs);
        self.reads.extend(inputs.map(placed));
    }

    /// Adds the programs of each step that starts in the target's environment, the steps not
    /// `apart`, to the target's own.
    pub(super) fn join_steps(&mut self, apart: &[super::apart::Apart]) {
        for (index, programs) in self.stepped.iter().enumerate() {
            if !apart.iter().any(|step| step.index == index) {
                self.required.extend(programs.iter().cloned());
            }
        }
    }

    /// Adds the `scripts` that the target's own words name and Git does not list, relative to the
    /// checkout's `top`. One that a step makes stays out, because what the step reads stands for
    /// it, and so do all of them behind a step that does not say what it writes.
    pub(super) fn count_scripts<'s>(
        &mut self,
        (top, root): (&Path, &Path),
        steps: &[(&str, &Step)],
        scripts: impl Iterator<Item = &'s Path>,
    ) -> Result<(), Unkeyable> {
        if steps.iter().any(|(_, step)| step.outputs.is_empty()) {
            return Ok(());
        }
        for script in scripts {
            let script = top.join(script);
            let own = script.strip_prefix(root).ok();
            if let Some(own) = own.and_then(fastgate_base::path::slashes) {
                let read = fastgate_cache::declared::read_of(root, &self.made, &own)?;
                self.reads.extend(read);
            }
        }
        Ok(())
    }

    // A computed program uses a checkout listing without a boundary
    // filter. Keep the positive include routes through excluded trees
    // as reads, including those of boundaries the target depends on.
    pub(super) fn include_routes(&mut self, loaded: &Loaded, target: &str, computed: bool) {
        let project = &loaded.project;
        if !computed || project.fastignore.is_empty() {
            return;
        }
        let lanes = fastgate_workspace::boundary::lanes(project, target);
        let local = lanes
            .iter()
            .flat_map(|name| &project.boundary[name].value.include);
        let routes = project
            .include
            .iter()
            .chain(local)
            .filter(|route| !route.value.starts_with('!'))
            .map(|route| unplaced(route.value.clone()));
        self.reads.extend(routes);
    }

    /// What the runner of `kind` starts and reads by itself.
    /// `run`'s runner, with the program its `wrap` starts first.
    fn started(run: &Run) -> Self {
        let mut beside = Self::runner(&run.kind);
        beside.required.extend(run.wrap.first().cloned());
        beside
    }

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

pub(super) fn placed(path: &StepPath) -> Pattern {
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
    Box::new(move |manager, name| {
        super::tools::manager_choice((manager, name), cwd, |query| {
            answers.ask(query, effective, launched)
        })
    })
}
