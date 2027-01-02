//! Land a branch: merge it with the receiving branch, gate the exact result, then move the
//! receiving branch only while nobody else moved it.

mod gate;

use super::load_args::{CONFIG_VARS, given, load_args};
use crate::frame::spec::{Ctx, Doc, Example, Exit, Failure, Group, Outcome, Spec};
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_diag::{Diagnostic, Severity, codes::cli};
use fastgate_merge::{Driver, GateVerdict, Request, Stage, Stop};
use fastgate_queue::launch::Interrupt;
use fastgate_workspace::git::Repo;
use std::io::{self, Write};
use std::path::Path;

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
                does: "Land the branch feature on the default branch once `fastgate run` passes on the merged tree",
            },
            Example {
                run: "fastgate merge feature --into release --config .fastgate/fastgate.yaml --case-limit 30s --limit 30m -- --minor",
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
        related: &["run", "last"],
        exit_codes: &[
            (0, "the branch landed, or a dry run found a clean merge"),
            (
                1,
                "a conflict, a red run, a dirty checkout, a failed version command, or the \
                 receiving branch moved; nothing landed. Or the branch landed but a checkout's \
                 files did not follow (FG3029)",
            ),
            (
                2,
                "the command line, or the branch or checkout it names, is wrong",
            ),
            (
                3,
                "the run could not check in full, git is too old, or the merge cannot land on \
                 Windows yet (FG3032); nothing landed. Or git gave no answer and the branch moved \
                 elsewhere (FG3030)",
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
        .about("Land a branch once a full run passes on its merge with the receiving branch")
        .long_about(
            "Land a branch on the receiving branch. The merge is computed without touching a \
             checkout, then moved into the checkout that holds the branch, where its builds are \
             warm. `merge.version` runs there and its edits are committed. `fastgate run` then checks \
             that exact commit, and the receiving branch moves to it only while nobody \
             else moved it. The branch moves first and is never moved back; then the checkout that \
             holds it, if one does, takes the new files, and when that fails the merge says so and \
             prints the command that finishes it. One merge lands on a repository at a time; a \
             second one waits. Ctrl-C ends a wait for the merge lease or a checkout lock at \
             once. No branch moves during that wait. `merge.after` runs once it \
             landed, in the checkout that holds the receiving branch. `version` and `after` are \
             the project's own commands and run with the user's rights; fastgate itself never \
             pushes.",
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
                .help("The branch that receives it [default: `merge.into`, else origin/HEAD]"),
        )
        .arg(
            Arg::new("dry-run")
                .long("dry-run")
                .action(ArgAction::SetTrue)
                .help("Find the merged tree and stop: no commit, no run, no branch moved"),
        )
        .arg(
            Arg::new("version-args")
                .value_name("ARGS")
                .num_args(1..)
                .last(true)
                .help("Words after `--`, added to the `merge.version` command"),
        )
        .args(load_args())
}

fn run(ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    let loaded = crate::selection::load(m)?;
    let top = Repo::open(&loaded.root)?.top;
    let project = gate::Project::new(&top, &loaded.file, given(m))
        .map_err(|why| Diagnostic::error(&fastgate_diag::codes::git::GIT_FAILED, why))?;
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
        project,
    };
    let ended = fastgate_merge::merge(&request, &mut driver);
    Ok(outcome(ended, &request, driver))
}

/// The first line: whether the branch landed, and where.
fn headline(ended: &fastgate_merge::Ended, request: &Request) -> String {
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
        (Some(Stop::Pending { checkout, .. }), Some(landed)) => text.push_str(&format!(
            "Landed {} on {into}: {landed}; the files of {} did not follow\n",
            request.branch,
            checkout.display()
        )),
        (Some(Stop::Unknown { .. }), _) => text.push_str(&format!(
            "Not known whether {} landed: git gave no answer, and {into} could not be shown to hold either commit\n",
            request.branch
        )),
        (Some(_), _) => text.push_str(&format!("Nothing landed: {into} did not move\n")),
    }
    text
}

fn outcome(ended: fastgate_merge::Ended, request: &Request, driver: Terminal) -> Outcome {
    let report = &ended.report;
    let mut text = headline(&ended, request);
    let stages: Vec<String> = report
        .stages
        .iter()
        .map(|timed| format!("{} {} ms", timed.stage.name(), timed.ms))
        .collect();
    text.push_str(&format!("Stages: {}\n", stages.join(", ")));
    text.push_str(&after_printed(report.after_output.as_deref()));
    let local = local_changes(driver.gate.as_ref());
    let mut outcome = Outcome::new()
        .text(text)
        .field("merge", report)
        .field("run", driver.gate)
        .field("progress", driver.said)
        .field(
            "stopped_at",
            ended.stop.as_ref().map(|stop| match stop {
                Stop::Refused { stage, .. } | Stop::Interrupted { stage } => stage.name(),
                Stop::Pending { .. } | Stop::Unknown { .. } => Stage::Land.name(),
            }),
        );
    for warned in local {
        outcome = outcome.diagnostic(warned);
    }
    // The branch landed, so a failed after-merge command is a warning: exit 1 says nothing landed.
    if let Some(after) = &report.after {
        let mut warned = *after.clone();
        warned.severity = Severity::Warning;
        outcome = outcome.diagnostic(warned);
    }
    match ended.stop {
        Some(Stop::Refused { why, .. } | Stop::Pending { why, .. } | Stop::Unknown { why }) => {
            outcome.diagnostic(*why)
        }
        Some(Stop::Interrupted { .. }) => outcome.exit(Exit::Interrupted),
        None => outcome,
    }
}

/// What a successful `[merge] after` command printed, last, so a next step it names is what a
/// person reads at the end. Nothing when it printed nothing.
fn after_printed(printed: Option<&str>) -> String {
    let Some(printed) = printed.map(str::trim_end).filter(|p| !p.trim().is_empty()) else {
        return String::new();
    };
    format!("The after-merge command printed:\n{printed}\n")
}

/// The gate's warnings that a local file changed what it ran, repeated in the merge's own report
/// so they stay on record with what landed.
fn local_changes(gate: Option<&serde_json::Value>) -> Vec<fastgate_diag::Diagnostic> {
    let code = &fastgate_diag::codes::config::LOCAL_CHANGES_GATE;
    let listed = gate.and_then(|doc| doc["diagnostics"].as_array());
    listed
        .into_iter()
        .flatten()
        .filter(|d| d["code"] == code.id)
        .filter_map(|d| d["cause"].as_str())
        .map(|message| fastgate_diag::Diagnostic::warning(code, message))
        .collect()
}

/// The landing's driver: progress lines on stderr, the gate as a child process. With `--json`,
/// stderr stays empty: the lines and the gate's own document go into the merge's document.
struct Terminal {
    interrupt: Interrupt,
    json: bool,
    said: Vec<String>,
    gate: Option<serde_json::Value>,
    project: gate::Project,
}

impl Driver for Terminal {
    fn say(&mut self, line: &str) {
        if self.json {
            self.said.push(line.to_owned());
        } else {
            let _ = writeln!(io::stderr().lock(), "fastgate merge: {line}");
        }
    }

    /// Runs `fastgate run --exact <commit>` on the same project in the checkout. Its
    /// report shows once it ends; with `--json` it goes into the merge's document.
    fn gate(&mut self, checkout: &Path, commit: &str) -> GateVerdict {
        self.say(&format!("checking {commit} in {}", checkout.display()));
        let interrupt = &self.interrupt;
        let gated = match gate::run(&self.project, checkout, commit, || interrupt.requested()) {
            Ok(gated) => gated,
            Err(why) => {
                self.say(&format!("the run could not start: {why}"));
                return GateVerdict::CouldNotRun;
            }
        };
        if let Some(kinds) = gated.document.as_ref().map(gate::each_kind) {
            self.say(&format!("run: {kinds}"));
        }
        let lines = [
            gate::no_tool,
            gate::packages,
            gate::day_old,
            gate::not_asked,
            gate::newer_fastgate,
        ];
        let lines = lines.map(|line| gated.document.as_ref().and_then(line));
        for line in lines.into_iter().flatten() {
            self.say(&format!("run: {line}"));
        }
        if gated.verdict != GateVerdict::Passed {
            self.say(&format!(
                "the run's log: `fastgate last --failed` in {}",
                checkout.display()
            ));
        }
        if let Some(doubt) = &gated.doubt {
            self.say(&format!("the run's pass does not count: {doubt}"));
        }
        self.gate = gated.document;
        gated.verdict
    }

    fn interrupted(&self) -> bool {
        self.interrupt.requested()
    }
}

#[cfg(test)]
mod tests {
    use super::after_printed;

    #[test]
    fn the_text_ends_with_what_the_after_command_printed() {
        assert_eq!(
            after_printed(Some("next: open the release PR\n\n")),
            "The after-merge command printed:\nnext: open the release PR\n"
        );
        for nothing in [None, Some(""), Some(" \n")] {
            assert_eq!(after_printed(nothing), "", "{nothing:?}");
        }
    }
}
