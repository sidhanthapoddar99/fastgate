//! Run the project's native checks and test suite in their queue lanes.

mod all_hit;
mod capture;
mod check_hook;
mod git_target;
pub(super) mod limits;
mod plan;
pub(super) mod pregate;
mod report;
mod required;
mod reuse_switch;
mod supervisor;

pub(in crate::commands) use all_hit::Samples;
pub(crate) use git_target::{handoff_args, replay_args};

use super::load_args::load_args;
use crate::frame::spec::{Ctx, Doc, EnvVar, Example, Failure, Group, Outcome, Spec};
use clap::{Arg, ArgAction, ArgGroup, ArgMatches, Command};
use fastgate_queue::{Cap, Class};
use report::Report;
use serde::{Deserialize, Serialize};
use std::ops::Range;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Lane {
    Edit,
    Suite,
    Test,
}

pub(super) struct Admission {
    pub(super) lane: Lane,
    pub(super) cap: Cap,
    pub(super) landing: bool,
}

impl Lane {
    const LADDER: [Self; 2] = [Self::Edit, Self::Suite];

    fn selected(mode: &plan::Mode<'_>) -> &'static [Self] {
        if mode.test_only() {
            &[Self::Test]
        } else {
            &Self::LADDER
        }
    }

    pub(super) fn class(self) -> Class {
        match self {
            Self::Edit => Class::Edit,
            Self::Suite | Self::Test => Class::Suite,
        }
    }

    /// Queued presubmit has a suite-sized grant. A prepared gate uses the idle lane.
    pub(super) fn scheduled_class(self, landing: bool) -> Class {
        if landing && std::env::var_os("FG_LANDING_QUEUE").is_some_and(|mode| mode == "landing") {
            if landing_idle(landing) {
                Class::Speculative
            } else {
                Class::Suite
            }
        } else {
            self.class()
        }
    }

    pub(super) fn target(self) -> &'static str {
        match self {
            Self::Edit => "gate-edit",
            Self::Suite => "gate-suite",
            Self::Test => "gate-test",
        }
    }

    fn rungs(self) -> Range<usize> {
        match self {
            Self::Edit => 0..2,
            Self::Suite => 2..4,
            Self::Test => 2..3,
        }
    }

    fn from_worker(
        worker: &crate::frame::WorkerPlan,
        mode: &plan::Mode<'_>,
    ) -> Result<Self, Failure> {
        if let crate::frame::WorkerPlan::Whole(plan) = worker
            && let [target, _, ..] = plan.as_slice()
            && let Some(lane) = Self::selected(mode)
                .iter()
                .copied()
                .find(|lane| lane.target() == target)
        {
            return Ok(lane);
        }
        Err(supervisor::fault("the gate worker has no valid lane"))
    }
}

fn landing_idle(landing: bool) -> bool {
    landing && std::env::var_os("FG_LANDING_IDLE").is_some_and(|mode| mode == "1")
}

pub const SPEC: Spec = Spec {
    name: "gate",
    group: Group::Lint,
    command,
    run,
    docs: &[Doc {
        path: "gate",
        examples: &[
            Example {
                run: "fastgate gate --changed",
                does: "Check the uncommitted changes using the edit and suite lanes",
            },
            Example {
                run: "fastgate gate --all --no-cache --config fastgate.toml --tier heavy --budget 1m --max-threads 4 --max-memory 8GiB",
                does: "Run all configured default and affected targets without verdict reuse",
            },
            Example {
                run: "fastgate gate --test-target app-tests --tree-cache",
                does: "Run just the named test suite in its own queue lane",
            },
        ],
        failing: &[
            Example {
                run: "fastgate gate --delta no-such-ref",
                does: "Exit 3: the comparison base could not be resolved",
            },
            Example {
                run: "fastgate gate --delta-git no-such-ref",
                does: "Exit 3: the comparison base could not be resolved",
            },
            Example {
                run: "fastgate gate --require-test-target invalid --require-check-hook invalid",
                does: "Exit 2: the runner contracts must be JSON",
            },
            Example {
                run: "fastgate gate --test-all --test-target app-tests",
                does: "Exit 2: choose all test suites or name the suites to run",
            },
            Example {
                run: "fastgate gate --git main --all",
                does: "Exit 3: a branch is answered from stored passes alone, and none is stored",
            },
        ],
        related: &["lint", "typecheck", "run", "check"],
        exit_codes: &[
            (0, "all requested checks passed"),
            (1, "a rung failed and stopped the ladder"),
            (2, "the command line is invalid"),
            (3, "one or more required checks could not run"),
            (130, "the ladder was interrupted"),
        ],
        schema: Some(include_str!("../../../../schemas/commands/gate.json")),
        ..Doc::EMPTY
    }],
    env: GATE_VARS,
};

const GATE_VARS: &[EnvVar] = &{
    let run = super::run::RUN_VARS;
    let mut vars = [EnvVar {
        name: check_hook::MODE_ENV,
        meaning: "the gate comparison mode, set for the repository check hook",
        default: None,
    }; super::run::RUN_VARS.len() + 2];
    let mut index = 0;
    while index < run.len() {
        vars[index] = run[index];
        index += 1;
    }
    vars[index + 1] = EnvVar {
        name: check_hook::BASE_ENV,
        meaning: "the gate comparison commit, set for the repository check hook",
        default: None,
    };
    vars
};

fn command() -> Command {
    Command::new("gate")
        .about("Run lint and typecheck in the edit lane, then test and check in the suite lane")
        .after_help("With --json, the test rung's details.cache lists each selected target's cache decision and reason, including targets made of parts.")
        .arg(toggle(
            "changed",
            "Check uncommitted changes against HEAD [default]",
        ))
        .arg(
            Arg::new("delta")
                .long("delta")
                .value_name("REF")
                .help("Check changes since the merge base of REF and HEAD"),
        )
        .arg(
            Arg::new("delta-git")
                .long("delta-git")
                .value_name("REF")
                .help("Check changes since the merge base of REF and HEAD with reuse off: --delta REF --no-cache"),
        )
        .arg(toggle("all", "Check every default and affected target"))
        .arg(
            Arg::new("git")
                .long("git")
                .value_name("NAME")
                .help("Gate this repository's worktree NAME, by path or as `git worktree list` names it, as if run inside it; a branch or commit (branch:NAME, commit:ID) is answered from stored passes only"),
        )
        .arg(
            Arg::new("test-target")
                .long("test-target")
                .value_name("NAME")
                .action(ArgAction::Append)
                .help("Run these named test targets under the native gate's own lease"),
        )
        .arg(toggle("test-all", "Run every default and affected test target without other rungs"))
        .arg(super::land::presubmit::worker_arg()
            .requires("test-target")
            .conflicts_with("git"))
        .group(ArgGroup::new("selection").args(["changed", "delta", "delta-git", "all", "test-target", "test-all"]))
        .arg(
            toggle("tree-cache", "Use verified question-tree passes for this gate invocation")
                .conflicts_with_all(["no-cache", "delta-git"]),
        )
        .arg(
            toggle(
                "no-cache",
                "Run selected lint, format, typecheck and test units fresh: read and store no verdict",
            )
            .visible_alias("rerun"),
        )
        .args(required::args())
        .args(limits::args())
        .args(load_args())
}

fn toggle(name: &'static str, help: &'static str) -> Arg {
    Arg::new(name)
        .long(name)
        .action(ArgAction::SetTrue)
        .help(help)
}

fn run(ctx: &Ctx<'_>, args: &ArgMatches) -> Result<Outcome, Failure> {
    let presubmit = super::land::presubmit::gate_base(args)?;
    let mode = plan::Mode::from(args);
    let mut report = Report::new(&mode);
    let worker = ctx.run_worker.is_some();
    let result = match git_target::enter(args, worker) {
        Ok(git_target::Place::Here) => supervisor::run(ctx, args, &mode, &mut report),
        Ok(git_target::Place::Stored(unanswered)) => {
            report = report.unanswered(unanswered);
            Ok(Vec::new())
        }
        // A `--git` name that is ambiguous, names nothing, or names a branch for a selection that
        // needs files is the command line's fault, so it keeps its exit 2.
        Err(usage) if !worker && fastgate_diag::exit_code(&usage.0) == 2 => return Err(usage),
        Err(fault) => Err(fault),
    };
    if worker {
        return match result {
            Ok(warnings) => report.worker(warnings),
            Err(fault) => report.refused(fault).worker(Vec::new()),
        };
    }
    if result.is_ok()
        && report.exit() == 0
        && report.rungs[2].status == report::Status::Passed
        && let (Some(base), Some(root)) = (presubmit, report.root.as_deref())
    {
        super::land::presubmit::attest(&base, root)?;
    }
    Ok(match result {
        Ok(warnings) => report.publish(ctx.json, warnings),
        Err(fault) => report.refused(fault).publish(ctx.json, Vec::new()),
    })
}
