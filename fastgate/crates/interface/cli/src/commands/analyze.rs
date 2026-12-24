//! `fastgate analyze`: what the kept runs say. Alone it adds up many runs, and `analyze run` tells
//! everything about one. All of them read this machine's store, or an export from any machine, and work
//! out nothing here: `fastgate-analyze` does, over the records alone.

mod args;
mod change;
mod elsewhere;
mod failures;
mod findings;
mod graph;
mod hours;
mod kept;
pub(super) mod live;
mod machine;
mod many;
mod page;
pub(super) mod period;
mod reuse;
mod source;
mod story;
mod summary;
#[cfg(test)]
mod tests;
mod zip;

use super::load_args::{CONFIG_VAR, HOME_VAR};
use super::named_run;
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use clap::{Arg, ArgMatches, Command};
use fastgate_analytics::commands;
use fastgate_analyze::{MOST, Summary};
use kept::Kept;
use many::Many;
use source::Source;

pub(crate) const SPEC: Spec = Spec {
    name: "analyze",
    group: Group::Results,
    project: crate::frame::spec::Project::Anywhere,
    command,
    run,
    docs: &[
        Doc {
            path: "analyze",
            examples: &[
                Example {
                    run: "fastgate analyze",
                    does: "The last 7 days of this project: core time, time to the verdict, threads used, where the time went, and the targets and runs that took the most",
                },
                Example {
                    run: "fastgate analyze --since 2026-12-01 --until 24h --all-projects --command gate --result failed --starter codex --full --top 5",
                    does: "The failed whole gates that Codex started in any project, from that day until a day ago",
                },
                Example {
                    run: "fastgate analyze --from export.zip --since 92d --project shop --in-worktree main --target t --fastgate 0.7.0 --filtered",
                    does: "The same from another machine's export: the runs of 0.7.0 that chose some cases of one target",
                },
            ],
            failing: &[
                Example {
                    run: "fastgate analyze --since yesterday",
                    does: "Exit 2: yesterday is no time; 24h, a day such as 2026-12-19 or a release such as 0.7.0 is",
                },
                Example {
                    run: "fastgate analyze --from missing.zip",
                    does: "Exit 2: there is no zip of that name",
                },
            ],
            related: &[
                "analyze time",
                "analyze compare",
                "analyze reuse",
                "last",
                "times",
                "export",
            ],
            exit_codes: &[
                (0, "the runs were read; none that fits is not an error"),
                (2, "a wrong filter, or a zip that is no export"),
                (3, "the store could not be read"),
            ],
            schema: Some(include_str!("../../../../../schemas/commands/analyze.json")),
            ..Doc::EMPTY
        },
        Doc {
            path: "analyze run",
            examples: &[
                Example {
                    run: "fastgate analyze run 4f2a9c01d7be",
                    does: "Everything about the run with that ID: where its time went, what set its end, its targets, its usual time, its failures and what came next",
                },
                Example {
                    run: "fastgate analyze run 4f2a9c --from export.zip",
                    does: "The same for a run in another machine's export, named by the first 6 characters of its ID",
                },
            ],
            failing: &[Example {
                run: "fastgate analyze run 000000000000",
                does: "Exit 2: no kept run has that ID",
            }],
            related: &["analyze", "last", "times"],
            exit_codes: &[
                (0, "the run was found, whatever its own result was"),
                (2, "no kept run has that ID, or several do"),
                (3, "the store could not be read"),
            ],
            schema: Some(include_str!(
                "../../../../../schemas/commands/analyze-run.json"
            )),
            env: Some(&[HOME_VAR]),
            ..Doc::EMPTY
        },
        change::compare::DOC,
        change::trend::DOC,
        reuse::DOC,
        graph::DOC,
        hours::DOC,
        machine::DOC,
        failures::DOC,
    ],
    env: &[HOME_VAR, CONFIG_VAR],
};

fn command() -> Command {
    Command::new("analyze")
        .about("Show where the time of the kept runs went, or everything about one run")
        .long_about(
            "Add up the kept runs, of this machine or of an export from another one: the \
             processor time their targets used (core time), the time from each command to its \
             verdict, and how much of the granted threads was used. Then where the time went, how \
             the runs ended, what they waited for, and the targets and runs that took the most. \
             `fastgate analyze run <ID>` tells everything about one run, `fastgate analyze \
             compare` whether something got faster, `fastgate analyze trend <TARGET>` since \
             when, and `fastgate analyze reuse` why targets ran again. `fastgate analyze time` \
             splits the time by day, target, worktree or starter, `machine` tells whether the \
             machine held the runs back, `failures` what went red, and `graph` how often the \
             run graph would have answered as the kept passes did. It reads the records \
             only, never a log, and changes nothing. A number that \
             nobody measured reads unknown, never 0, and a sum says how many of its parts are \
             unknown; with less than half of them recorded it reads unknown too. The store keeps \
             the newest days with runs, 90 unless `[retention] history-days` in the global config \
             says another number.",
        )
        .args_conflicts_with_subcommands(true)
        .arg(source::from_arg())
        .args(args::filters())
        .subcommand(
            Command::new("run")
                .about("Tell everything about one run: why it took that long, or why it failed")
                .arg(
                    Arg::new("id")
                        .value_name("ID")
                        .required(true)
                        .help("The run's ID, or the first 6 characters or more; `fastgate last` and a run's details in the live view show it"),
                )
                .arg(source::from_arg()),
        )
        .subcommand(change::compare::command())
        .subcommand(change::trend::command())
        .subcommand(reuse::command())
        .subcommand(graph::command())
        .subcommand(hours::command())
        .subcommand(machine::command())
        .subcommand(failures::command())
        .subcommands(elsewhere::commands())
}

fn run(_: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    answered(m)
}

fn answered(m: &ArgMatches) -> Result<Outcome, Failure> {
    match m.subcommand() {
        Some(("run", sub)) => one(sub),
        Some(("compare", sub)) => change::compare::run(sub),
        Some(("trend", sub)) => change::trend::run(sub),
        Some(("reuse", sub)) => reuse::run(sub),
        Some(("graph", sub)) => graph::run(sub),
        Some(("time", sub)) => hours::run(sub),
        Some(("machine", sub)) => machine::run(sub),
        Some(("failures", sub)) => failures::run(sub),
        Some((word, _)) => Err(elsewhere::named(word)),
        None => many(m),
    }
}

fn many(m: &ArgMatches) -> Result<Outcome, Failure> {
    let (many, findings) = summed(m, MOST)?;
    let text = summary::text(&many, &findings);
    Ok(many.outcome("summary", text).field("findings", &findings))
}

/// The sums over many runs, and at most `most` things that are worth doing about their time.
fn summed(m: &ArgMatches, most: usize) -> Result<(Many<Summary>, findings::Told), Failure> {
    let many = Many::of(m, |runs, asked| {
        fastgate_analyze::summary(runs, &asked.filter, asked.top)
    })?;
    let findings = findings::Told::of(&many.source, &many.asked, &many.read, (m, most))?;
    Ok((many, findings))
}

/// The kept run that `id` names, of any project.
fn named(source: &Source, id: &str) -> Result<commands::Command, Failure> {
    let found = source.ask(|reader| named_run::one(reader, None, id))?;
    Ok(found.ok_or_else(|| named_run::none(id))?)
}

fn one(m: &ArgMatches) -> Result<Outcome, Failure> {
    let id = m.get_one::<String>("id").expect("the ID is required");
    let source = Source::open(m)?;
    let named = named(&source, id)?;
    // The run comes from the same read as those it is compared with.
    let history = source.runs(Some(&named.project), (i64::MIN, i64::MAX))?;
    let run = history.iter().find(|run| run.id == named.id);
    let run = run.ok_or_else(|| named_run::none(id))?;
    let beside = match fastgate_analyze::held_up_in(run) {
        Some(period) => source.runs(None, period)?,
        None => Vec::new(),
    };
    let story = fastgate_analyze::story(run, &history, &beside);
    let kept = Kept::of(&source, run)?;
    Ok(Outcome::new()
        .text(story::text(&source.told, &story, &kept))
        .field("source", &source.told)
        .field("run", &story)
        .field("kept", &kept))
}
