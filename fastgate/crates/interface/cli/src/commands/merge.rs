//! Land a branch: merge it with the receiving branch, gate the exact result, then move the
//! receiving branch only while nobody else moved it.

use super::load_args::{CONFIG_VARS, load_args};
use crate::frame::spec::{Ctx, Doc, Example, Exit, Failure, Group, Outcome, Spec};
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_diag::{Diagnostic, Severity, codes::cli};
use fastgate_merge::{Driver, GateVerdict, Request, Stop};
use fastgate_queue::launch::Interrupt;
use fastgate_store::{Area, Home};
use std::io::{self, Write};
use std::path::Path;
use std::process::Stdio;

pub(crate) const SPEC: Spec = Spec {
    name: "merge",
    group: Group::Rare,
    project: crate::frame::spec::Project::Required,
    command,
    run,
    docs: &[Doc {
        path: "merge",
        examples: &[
            Example {
                run: "fastgate merge feature",
                does: "Land the branch feature on the default branch once its merged tree passes the gate",
            },
            Example {
                run: "fastgate merge feature --into release --config fastgate.toml --tier fast --budget 30s -- --minor",
                does: "Land feature on release, and hand `--minor` to the version command",
            },
            Example {
                run: "fastgate merge feature --dry-run",
                does: "Say whether feature merges cleanly, and change nothing",
            },
        ],
        failing: &[Example {
            run: "fastgate merge no-such-branch",
            does: "Exit 2: there is no local branch by that name",
        }],
        related: &["gate", "last"],
        exit_codes: &[
            (0, "the branch landed, or a dry run found a clean merge"),
            (
                1,
                "a conflict, a red gate, a dirty checkout, a failed version command, or the \
                 receiving branch moved; nothing landed",
            ),
            (
                2,
                "the command line, or the branch or checkout it names, is wrong",
            ),
            (
                3,
                "the gate could not run in full, or git is too old; nothing landed",
            ),
            (
                130,
                "interrupted before the receiving branch moved; nothing landed",
            ),
        ],
        schema: Some(include_str!("../../../../../schemas/commands/merge.json")),
        ..Doc::EMPTY
    }],
    env: CONFIG_VARS,
};

fn command() -> Command {
    Command::new("merge")
        .about("Land a branch once its merge with the receiving branch passes the gate")
        .long_about(
            "Land a branch on the receiving branch. The merge is computed without touching a \
             checkout, then fast-forwarded into the checkout that holds the branch, where its \
             builds are warm. `[merge] version` runs there and its edits are committed. \
             `fastgate gate --all` then checks that exact commit, and the receiving branch moves \
             to it only while nobody else moved it. One merge lands on a repository at a time; a \
             second one waits. `[merge] after` runs once it landed.",
        )
        .arg(
            Arg::new("branch")
                .value_name("BRANCH")
                .required(true)
                .help("The local branch to land; a worktree must have it checked out"),
        )
        .arg(
            Arg::new("into")
                .long("into")
                .value_name("BRANCH")
                .help("The branch that receives it [default: `[merge] into`, else origin/HEAD]"),
        )
        .arg(
            Arg::new("dry-run")
                .long("dry-run")
                .action(ArgAction::SetTrue)
                .help("Find the merged tree and stop: no commit, no gate, no branch moved"),
        )
        .arg(
            Arg::new("version-args")
                .value_name("ARGS")
                .num_args(1..)
                .last(true)
                .help("Words after `--`, added to the `[merge] version` command"),
        )
        .args(load_args())
}

fn run(ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    let loaded = crate::selection::load(m)?;
    let project = crate::runview::project_id(&loaded)?;
    let home = Home::open(&fastgate_store::locate()?)?;
    let merge = &loaded.config.merge;
    let request = Request {
        from: loaded.root.clone(),
        branch: m.get_one::<String>("branch").cloned().unwrap_or_default(),
        into: m
            .get_one::<String>("into")
            .cloned()
            .or_else(|| merge.into.clone()),
        version: merge.version.clone(),
        version_args: m
            .get_many::<String>("version-args")
            .map(|words| words.cloned().collect())
            .unwrap_or_default(),
        after: merge.after.clone(),
        lease: home
            .path(Area::Merge)
            .join(format!("{}.lock", project.folder_name())),
        dry_run: m.get_flag("dry-run"),
    };
    let interrupt = Interrupt::catch().map_err(|why| {
        Diagnostic::error(
            &cli::INTERNAL,
            format!("the interrupt could not be caught ({why})"),
        )
    })?;
    let mut driver = Terminal {
        interrupt,
        json: ctx.json,
        said: Vec::new(),
        gate: None,
    };
    let ended = fastgate_merge::merge(&request, &mut driver);
    Ok(outcome(ended, &request, driver))
}

fn outcome(ended: fastgate_merge::Ended, request: &Request, driver: Terminal) -> Outcome {
    let report = &ended.report;
    let mut text = String::new();
    let into = report.into.as_deref().unwrap_or("the receiving branch");
    match (&ended.stop, &report.landed) {
        (None, Some(landed)) => {
            text.push_str(&format!("Landed {} on {into}: {landed}\n", request.branch))
        }
        (None, None) => {
            let merges = if report.tree.is_some() {
                "merges cleanly"
            } else {
                "already contains it"
            };
            text.push_str(&format!(
                "Dry run: {} {merges} with {into}; nothing changed\n",
                request.branch
            ));
        }
        (Some(_), _) => text.push_str(&format!("Nothing landed: {into} did not move\n")),
    }
    let stages: Vec<String> = report
        .stages
        .iter()
        .map(|timed| format!("{} {} ms", timed.stage.name(), timed.ms))
        .collect();
    text.push_str(&format!("Stages: {}\n", stages.join(", ")));
    let mut outcome = Outcome::new()
        .text(text)
        .field("merge", report)
        .field("gate", driver.gate)
        .field("progress", driver.said)
        .field(
            "stopped_at",
            ended.stop.as_ref().map(|stop| match stop {
                Stop::Refused { stage, .. } | Stop::Interrupted { stage } => stage.name(),
            }),
        );
    // The branch landed, so a failed after-merge command is a warning: exit 1 says nothing landed.
    if let Some(after) = &report.after {
        let mut warned = *after.clone();
        warned.severity = Severity::Warning;
        outcome = outcome.diagnostic(warned);
    }
    match ended.stop {
        Some(Stop::Refused { why, .. }) => outcome.diagnostic(*why),
        Some(Stop::Interrupted { .. }) => outcome.exit(Exit::Interrupted),
        None => outcome,
    }
}

/// The landing's driver: progress lines on stderr, the gate as a child process. With `--json`,
/// stderr stays empty: the lines and the gate's own document go into the merge's document.
struct Terminal {
    interrupt: Interrupt,
    json: bool,
    said: Vec<String>,
    gate: Option<serde_json::Value>,
}

impl Driver for Terminal {
    fn say(&mut self, line: &str) {
        if self.json {
            self.said.push(line.to_owned());
        } else {
            let _ = writeln!(io::stderr().lock(), "fastgate merge: {line}");
        }
    }

    /// Runs `fastgate gate --all --exact <commit>` in the checkout, as the person would.
    fn gate(&mut self, checkout: &Path, commit: &str) -> GateVerdict {
        self.say(&format!("gating {commit} in {}", checkout.display()));
        let status = match self.run_gate(checkout, commit) {
            Ok(status) => status,
            Err(why) => {
                self.say(&format!("the gate could not start: {why}"));
                return GateVerdict::CouldNotRun;
            }
        };
        match status {
            _ if self.interrupt.requested() => GateVerdict::Interrupted,
            Some(0) => GateVerdict::Passed,
            Some(1) => GateVerdict::Failed,
            Some(130) => GateVerdict::Interrupted,
            _ => GateVerdict::CouldNotRun,
        }
    }

    fn interrupted(&self) -> bool {
        self.interrupt.requested()
    }
}

impl Terminal {
    /// The gate's exit code; with `--json`, its document is kept.
    fn run_gate(&mut self, checkout: &Path, commit: &str) -> io::Result<Option<i32>> {
        let mut gate = std::process::Command::new(std::env::current_exe()?);
        gate.args(["gate", "--all", "--exact", commit])
            .current_dir(checkout)
            .stdin(Stdio::null());
        if !self.json {
            let mut child = fastgate_base::launch::spawn(&mut gate)?;
            return Ok(child.wait()?.code());
        }
        gate.arg("--json").stdout(Stdio::piped());
        let out = fastgate_base::launch::spawn(&mut gate)?.wait_with_output()?;
        self.gate = serde_json::from_slice(&out.stdout).ok();
        Ok(out.status.code())
    }
}
