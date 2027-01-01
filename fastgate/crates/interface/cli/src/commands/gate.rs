//! Run the project's native checks and test suite under one machine grant.

mod capture;
mod exact;
mod git_target;
mod ground;
pub(super) mod limits;
mod plan;
mod report;
pub(super) mod retirement;
mod shown;
mod supervisor;

pub(crate) use git_target::{
    display_handoff_args, display_term, handoff_args, pinned_rust, replay_args, rust_handoff_args,
    started_by, starter_handoff_args,
};

use super::load_args::{load_args, set_arg};
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use clap::{Arg, ArgAction, ArgGroup, ArgMatches, Command};
use fastgate_schedule::Cap;
use report::Report;
pub(super) use report::{Step, passing_status};

pub(super) const TARGET: &str = "gate";

#[derive(Clone, Copy)]
pub(super) struct Admission {
    pub(super) cap: Cap,
    pub(super) test_only: bool,
    /// What it asks for because it runs in the place of a gate that was stopped with less.
    pub(super) raise: Option<super::run::Raise>,
}

pub(crate) const SPEC: Spec = Spec {
    name: "gate",
    group: Group::Lint,
    project: crate::frame::spec::Project::After(|args| git_target::enter(args, false)),
    command,
    run,
    docs: &[Doc {
        path: "gate",
        examples: &[
            Example {
                run: "fastgate gate --changed",
                does: "Check the uncommitted changes",
            },
            Example {
                run: "fastgate gate --all --cache --config .fastgate/fastgate.yaml --case-limit 1m --limit 30m --set checks.fail-fast=false --max-threads 4 --max-memory 8GiB",
                does: "Check the whole project within these limits. What did not change answers from its last pass",
            },
            Example {
                run: "fastgate gate --test-target api.unit --no-cache --no-fail-fast",
                does: "Run only the tests of `api.unit`, all of them fresh, and show every failure",
            },
        ],
        failing: &[
            Example {
                run: "fastgate gate --delta no-such-ref",
                does: "Exit 3: the comparison base could not be resolved",
            },
            Example {
                run: "fastgate gate --test-all --test-target api.unit",
                does: "Exit 2: take all tests, or name the checks to run",
            },
            Example {
                run: "fastgate gate --git main --all",
                does: "Exit 2: a branch has no checked-out files",
            },
            Example {
                run: "fastgate gate --all --exact 3f0c9e1d2b7a4c58e6f1a09b8d7c6e5f4a3b2c1d",
                does: "Exit 3: the checkout is not exactly that commit, or holds uncommitted files",
            },
        ],
        related: &["lint", "typecheck", "run", "check", "inspect"],
        exit_codes: &[
            (0, "all requested checks passed"),
            (
                1,
                "a check failed, a package has a vulnerability that `vulnerabilities.fail-on` \
                 calls red, or `fastgate inspect` failed",
            ),
            (
                2,
                "the command line is invalid, or the config does not load",
            ),
            (
                3,
                "a required check, package lookup or inspection could not finish",
            ),
            (130, "the gate was interrupted"),
        ],
        schema: Some(include_str!("../../../../../schemas/commands/gate.json")),
        ..Doc::EMPTY
    }],
    env: super::run::RUN_VARS,
};

fn command() -> Command {
    Command::new("gate")
        .about("Run lint, typecheck, test and check under one machine grant")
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
        .arg(toggle("all", "Check the whole project, also what has `when: change`. Only `when: asked` stays out"))
        .arg(toggle(
            "cache",
            "Reuse the last pass of each unchanged check, unless the config says `reuse: false` [default]",
        ))
        .arg(
            toggle(
                "no-cache",
                "Run every check fresh, also an unchanged one, which otherwise answers from its last pass, and use no answer from mypy's cache. It saves no pass, so the next gate answers only from passes saved before",
            )
            .conflicts_with("cache"),
        )
        .arg(super::run::fail_fast::arg(
            "Go on after a failure: every check of every step runs to its end, also the tests after a red lint or type check. The gate still exits 1",
        ))
        .arg(
            Arg::new("git")
                .long("git")
                .value_name("NAME")
                .help("Gate this repository's worktree NAME, by path or as `git worktree list` names it, as if run inside it; branches and commits need a checkout"),
        )
        .arg(
            Arg::new(exact::ARG)
                .long(exact::ARG)
                .value_name("COMMIT")
                .help("Check that the checkout is exactly this full commit ID, with no uncommitted or untracked file, before the first check and after the last"),
        )
        .arg(
            Arg::new("test-target")
                .long("test-target")
                .value_name("NAME")
                .action(ArgAction::Append)
                .help("Run only the tests of the check NAME, such as `api.unit`, in the gate's own place in the queue; repeat it for several"),
        )
        .arg(toggle("test-all", "Run all tests but those with `when: asked`, and no lint, type check or other command"))
        .group(ArgGroup::new("selection").args(["changed", "delta", "all", "test-target", "test-all"]))
        .args(limits::args())
        .args(load_args())
        .arg(set_arg())
}

fn toggle(name: &'static str, help: &'static str) -> Arg {
    Arg::new(name)
        .long(name)
        .action(ArgAction::SetTrue)
        .help(help)
}

fn run(ctx: &Ctx<'_>, args: &ArgMatches) -> Result<Outcome, Failure> {
    let mode = plan::Mode::from(args);
    let mut report = Report::new(&mode);
    report.goes_on = super::run::fail_fast::off(args);
    let worker = ctx.run_worker.is_some();
    // The starter entered the checkout before looking up its project. A worker
    // verifies the inherited location before running the admitted gate.
    let result = if worker {
        git_target::enter(args, true)
    } else {
        Ok(())
    }
    .and_then(|()| supervisor::run(ctx, args, &mode, &mut report));
    if worker {
        return match result {
            Ok(warnings) => report.worker(warnings),
            Err(fault) => report.refused(fault).worker(Vec::new()),
        };
    }
    let ran = report.shown.take().map(shown::Shown::end);
    let (mut report, warnings) = match result {
        Ok(warnings) => (report, warnings),
        Err(fault) => (report.refused(fault), Vec::new()),
    };
    report.name_running(&ran.unwrap_or_default());
    let leaves = report.leaves(ctx.admission.evidence());
    Ok(report.publish(ctx.json, warnings, leaves))
}

/// Apply the same empty-selection verdict in either worker.
fn run_selected_tests(
    loaded: &fastgate_workspace::config::Loaded,
    picked: &crate::runview::Picked,
    run: impl FnOnce() -> Result<Outcome, Failure>,
) -> Result<Outcome, Failure> {
    use crate::runview::{EmptyPlan, empty_tests};
    match empty_tests(picked, loaded) {
        Some(EmptyPlan::NoTests) => Ok(Outcome::new()
            .field("outcome", "no-work")
            .field("no_work", "no_tests")),
        Some(empty @ (EmptyPlan::IgnoredChanges | EmptyPlan::NothingChanged)) => {
            let nothing_changed = empty == EmptyPlan::NothingChanged;
            Ok(Outcome::new()
                .field("outcome", "no-work")
                .field("nothing_changed", nothing_changed))
        }
        Some(EmptyPlan::NoTargets) => Err(supervisor::fault(
            "the changes selected no test that can run",
        )),
        None => run(),
    }
}
