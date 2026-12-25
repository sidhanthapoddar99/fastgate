//! The runners that hand a target's whole suite to one test tool: what they share, and what each
//! tool alone reads.

mod cmake;
mod dotnet;
pub(super) mod libtest;
mod pytest;
mod unity;
mod web;

use super::{resolved, strings};
use crate::config::build::paths::Paths;
use crate::config::de::Sourced;
use crate::config::keys::target::{Runner, TargetDef, TestFiles, UnityMode, WebRuntime};
use fastgate_diag::{Diagnostic, codes::config as code};
use std::num::NonZeroU32;
use std::path::PathBuf;

pub use pytest::PytestWorkers;

/// The runners whose language crate cannot run a target yet. The change that gives a crate its
/// runner deletes the runner's line here, and nothing else switches it on.
const NOT_BUILT: &[Runner] = &[Runner::Unity];

/// Whether this version runs a target of `runner`.
pub(crate) fn runner_is_built(runner: Runner) -> bool {
    !NOT_BUILT.contains(&runner)
}

/// Whether fastgate gives the tool of `runner` this argument itself, so a target may not.
pub(crate) fn suite_owns_flag(runner: Runner, arg: &str) -> bool {
    rules(runner).is_some_and(|rules| {
        let mut flags = rules.owned.iter().flat_map(|one| one.flags);
        flags.any(|flag| is_flag(arg, flag))
    })
}

/// The fault of a target whose runner this version cannot run. The load stops on it, because a
/// target that starts no test must never look green.
pub(in crate::config::build) fn not_built(target: &Sourced<TargetDef>) -> Option<Diagnostic> {
    let runner = target.value.runner;
    (!runner_is_built(runner)).then(|| {
        target.child_diagnostic(
            "runner",
            &code::RUNNER_NOT_BUILT,
            format!(
                "runner `{}` is not built yet in this version",
                runner.name()
            ),
        )
    })
}

/// What every test tool's target holds, and what only its own `tool` reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suite {
    pub tool: SuiteTool,
    /// The test folders or files to run, as the tool takes them. Empty for all it finds.
    pub paths: Vec<String>,
    /// Words added to the tool's own command line.
    pub args: Vec<String>,
    /// The program in place of the one fastgate finds. No link in it is followed, because a Python
    /// in a virtual environment is a link whose own place names the environment.
    pub executable: Option<PathBuf>,
    /// Words before the tool's.
    pub launcher: Vec<String>,
    /// Whether its tests may run side by side. The run decides on how many threads.
    pub parallel: bool,
}

impl Suite {
    /// The controller and local workers of a fixed pytest resource batch.
    pub fn pytest_batch_width(&self) -> Option<u32> {
        match self.tool {
            SuiteTool::Pytest { batch, .. } => batch.map(NonZeroU32::get),
            _ => None,
        }
    }

    /// Whether the tool starts as many tests at once as the threads it got when it started. Unity
    /// takes no such number, and a pytest suite that is not split runs one test after another unless
    /// its arguments ask for workers.
    pub fn reads_width(&self) -> bool {
        match self.tool {
            SuiteTool::Pytest {
                split,
                ref database,
                workers,
                ..
            } => split || database.is_some() || workers != PytestWorkers::Fixed(0),
            SuiteTool::Unity { .. } => false,
            _ => true,
        }
    }

    /// The most tests that run at once when the tool's own words limit that, or `None` when they
    /// are as many as the tool gets threads. Arguments that ask pytest for workers win over `split`.
    pub fn own_width(&self) -> Option<u32> {
        match self.tool {
            SuiteTool::Pytest {
                split,
                database: None,
                workers,
                ..
            } => match workers {
                PytestWorkers::Fixed(0) if split => None,
                PytestWorkers::Fixed(count) => Some(count.max(1)),
                PytestWorkers::Told(u32::MAX) | PytestWorkers::Open => None,
                PytestWorkers::Told(most) => Some(most),
            },
            _ => None,
        }
    }

    /// The processes that the suite starts on any number of threads, its controller included, when
    /// its arguments give their number.
    pub fn fixed_processes(&self) -> Option<u32> {
        match self.tool {
            SuiteTool::Pytest {
                database: None,
                workers: PytestWorkers::Fixed(count @ 1..),
                ..
            } => Some(count.saturating_add(1)),
            _ => None,
        }
    }

    /// The workers' servers that a run's database broker starts for pytest.
    pub fn worker_database(&self) -> Option<&WorkerDatabase> {
        match &self.tool {
            SuiteTool::Pytest { database, .. } => database.as_ref(),
            _ => None,
        }
    }

    /// Whether the suite's workers report to a controller process of their own, as those of
    /// pytest-xdist do, even when there is one worker.
    pub fn runs_controller(&self) -> bool {
        let workers = |tool: &SuiteTool| matches!(tool, SuiteTool::Pytest { workers, .. } if *workers != PytestWorkers::Fixed(0));
        self.worker_database().is_some() || workers(&self.tool)
    }

    /// Extra Bun operands can change the set of files the runner selected.
    pub fn selection_refusal(&self) -> Option<&'static fastgate_diag::Code> {
        use fastgate_diag::codes::run::{BUN_EXTRA_ARGS, PROJECT_DRIVER};
        match self.tool {
            SuiteTool::Bun { files: Some(_), .. } if !self.args.is_empty() => Some(&BUN_EXTRA_ARGS),
            SuiteTool::Bun { .. } | SuiteTool::Vitest { .. } | SuiteTool::Jest
                if self.driver().is_some() =>
            {
                Some(&PROJECT_DRIVER)
            }
            _ => None,
        }
    }

    /// A project driver chooses the program and accepts the runner's own flags.
    pub fn driver(&self) -> Option<&[String]> {
        let (last, program) = self.launcher.split_last()?;
        (last == "{args}").then_some(program)
    }
}

impl SuiteTool {
    pub(in crate::config::build) fn restarts_workers(
        def: &crate::config::keys::target::TargetDef,
    ) -> bool {
        let mut args = def.args.iter().map(|a| a.value.as_str());
        while let Some(word) = args.next() {
            if word == "--" {
                break;
            }
            if word == "-f" || is_flag(word, "--looponfail") {
                return true;
            }
            if is_flag(word, "--max-worker-restart") {
                let value = word.split_once('=').map(|(_, n)| n).or_else(|| args.next());
                if value != Some("0") {
                    return true;
                }
            }
        }
        false
    }

    pub(in crate::config::build) fn sets_worker_count(
        def: &crate::config::keys::target::TargetDef,
    ) -> bool {
        pytest::sets_workers(def)
    }

    /// The workers that a pytest target's own arguments ask for.
    pub(in crate::config::build) fn workers_of_args(
        def: &crate::config::keys::target::TargetDef,
    ) -> PytestWorkers {
        pytest::workers_of_args(def)
    }
}

/// The private worker servers for one controller. Its own database is distinct.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct WorkerDatabase {
    pub name: String,
    pub urls_env: String,
}

/// The tool that runs a suite, with the settings no other tool has.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SuiteTool {
    Pytest {
        /// Whether the test files run in groups, side by side.
        split: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        database: Option<WorkerDatabase>,
        /// What the arguments and pytest's own settings say, so it adds nothing to them.
        #[serde(skip)]
        workers: PytestWorkers,
        /// The controller and its workers, when each has a copy of its own of a resource.
        #[serde(skip_serializing_if = "Option::is_none")]
        batch: Option<NonZeroU32>,
    },
    Vitest {
        runtime: WebRuntime,
    },
    Jest,
    Bun {
        /// Whether each test file gets its own globals.
        isolate: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        files: Option<TestFiles>,
        #[serde(skip_serializing_if = "Option::is_none")]
        bunfig: Option<String>,
    },
    Cmake {
        /// The folder of the top `CMakeLists.txt`, below the project root, or `.`.
        source: String,
        preset: Option<String>,
        build_type: Option<String>,
        /// Words added to the configure call.
        configure: Vec<String>,
        /// Globs of the files that a program reads while the project is configured.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        reads: Vec<String>,
        /// The paths where such a program only looks whether something is there.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        looks: Vec<String>,
        /// Whether the project's worktrees share compiled files through fastgate's store.
        share_compiles: bool,
    },
    Dotnet {
        /// The solution or project, from the folder the target runs in.
        project: Option<String>,
        configuration: Option<String>,
    },
    Unity {
        mode: UnityMode,
    },
}

impl SuiteTool {
    /// Whether a run of the tool compiles the project before it tests it.
    pub fn builds(&self) -> bool {
        match self {
            Self::Pytest { .. } | Self::Vitest { .. } | Self::Jest | Self::Bun { .. } => false,
            Self::Cmake { .. } | Self::Dotnet { .. } | Self::Unity { .. } => true,
        }
    }

    /// Every name [`Self::name`] gives.
    pub const NAMES: [&'static str; 7] = [
        "pytest", "vitest", "jest", "bun", "cmake", "dotnet", "unity",
    ];

    /// The name the config gives the tool's runner.
    pub const fn name(&self) -> &'static str {
        self.runner().name()
    }

    const fn runner(&self) -> Runner {
        match self {
            Self::Pytest { .. } => Runner::Pytest,
            Self::Vitest { .. } => Runner::Vitest,
            Self::Jest => Runner::Jest,
            Self::Bun { .. } => Runner::Bun,
            Self::Cmake { .. } => Runner::Cmake,
            Self::Dotnet { .. } => Runner::Dotnet,
            Self::Unity { .. } => Runner::Unity,
        }
    }

    /// The tool's own words of the config, beside [`Suite::args`] and [`Suite::launcher`].
    pub(super) fn arguments(&self) -> &[String] {
        match self {
            Self::Cmake { configure, .. } => configure,
            _ => &[],
        }
    }
}

/// What one tool takes from its target, stated once beside the tool.
struct Rules {
    /// The target keys it reads beyond [`SHARED`].
    keys: &'static [&'static str],
    /// The arguments fastgate gives the tool itself, so `args` may not.
    owned: &'static [Owned],
}

/// One argument of a tool in each of its spellings, and why fastgate keeps it.
struct Owned {
    flags: &'static [&'static str],
    why: &'static str,
}

/// The target keys every suite reads.
const SHARED: &[&str] = &[
    "wrap",
    "env",
    "container-images",
    "budget",
    "timeout",
    "parallel",
    "needs",
];

fn rules(runner: Runner) -> Option<&'static Rules> {
    Some(match runner {
        Runner::Pytest => &pytest::RULES,
        Runner::Vitest => &web::VITEST,
        Runner::Jest => &web::JEST,
        Runner::Bun => &web::BUN,
        Runner::Cmake => &cmake::RULES,
        Runner::Dotnet => &dotnet::RULES,
        Runner::Unity => &unity::RULES,
        _ => return None,
    })
}

/// Whether `runner` runs a suite and reads the target key `key`.
pub(super) fn reads(runner: Runner, key: &str) -> bool {
    rules(runner).is_some_and(|rules| SHARED.contains(&key) || rules.keys.contains(&key))
}

/// The suite a target runs, or `None` with its faults. A key its tool does not read was reported
/// already.
pub(super) fn kind(
    target: &Sourced<TargetDef>,
    paths: &Paths<'_>,
    faults: &mut Vec<Diagnostic>,
) -> Option<Suite> {
    let def = &target.value;
    let rules = rules(def.runner)?;
    let tool = match def.runner {
        Runner::Pytest => pytest::tool(def, faults),
        Runner::Vitest => web::vitest(def, faults),
        Runner::Jest => SuiteTool::Jest,
        Runner::Bun => web::bun(def, faults),
        Runner::Cmake => cmake::tool(def, paths, faults)?,
        Runner::Dotnet => dotnet::tool(def, paths, faults)?,
        Runner::Unity => unity::tool(def),
        _ => return None,
    };
    for path in &def.paths {
        word(path, "a test path", faults);
    }
    if let Some(program) = def.launcher.first() {
        word(program, "the launcher's program", faults);
        if let Some(i) = def.launcher.iter().position(|w| w.value == "{args}")
            && (i == 0
                || i + 1 != def.launcher.len()
                || def.executable.is_some()
                || def.cache_inputs == crate::config::keys::target::CacheInputs::Declared)
        {
            faults.push(def.launcher[i].diagnostic(&code::BAD_VALUE,
                "use one final `{args}` after a launcher command, no executable and automatic or never cache inputs"));
        }
    }
    faults.extend(def.args.iter().filter_map(|arg| owned(arg, rules.owned)));
    let executable = def
        .executable
        .as_ref()
        .and_then(|key| resolved(key, paths.written(key), faults));
    Some(Suite {
        tool,
        paths: strings(&def.paths),
        args: strings(&def.args),
        executable,
        launcher: strings(&def.launcher),
        parallel: super::side_by_side(def),
    })
}

/// The value of a key that becomes one word of a command, which `what` names. An empty one, or one
/// the tool would read as an option, is a fault.
fn word(key: &Sourced<String>, what: &str, faults: &mut Vec<Diagnostic>) -> String {
    if key.value.trim().is_empty() || key.value.starts_with('-') {
        faults.push(key.diagnostic(
            &code::BAD_VALUE,
            format!("{what} must not be empty or start with `-`"),
        ));
    }
    key.value.clone()
}

/// The fault of an argument that fastgate gives the tool itself.
fn owned(arg: &Sourced<String>, owned: &[Owned]) -> Option<Diagnostic> {
    let same = |flag: &&str| is_flag(&arg.value, flag);
    let (flag, why) = owned
        .iter()
        .find_map(|one| Some((one.flags.iter().copied().find(same)?, one.why)))?;
    Some(arg.diagnostic(
        &code::BAD_VALUE,
        format!("`{flag}` is fastgate's own argument: {why}"),
    ))
}

/// Whether `arg` gives `flag`, with or without its value. The JavaScript tools read `--max-workers`
/// as `--maxWorkers`, and `--outputFile.junit` as part of `--outputFile`. .NET reads `-m:8` too.
fn is_flag(arg: &str, flag: &str) -> bool {
    let given = arg.split(['=', '.', ':']).next().unwrap_or(arg);
    if !flag.starts_with("--") {
        return given == flag;
    }
    let plain = |text: &str| text.replace('-', "").to_lowercase();
    given.starts_with("--") && plain(given) == plain(flag)
}

#[cfg(test)]
mod tests;
