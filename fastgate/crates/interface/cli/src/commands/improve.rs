//! `fastgate improve`: the project's warnings and suggestions in one list, followed over time, each
//! with how often it was seen and where it stands, and `fastgate improve set`, which saves where one
//! stands.

mod list;
pub(super) mod live;
mod text;

use super::load_args::{CONFIG_DIR_VAR, CONFIG_VAR, HOME_VAR, config_file_arg};
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use crate::warnings::{self, Choice, Named};
use crate::{runview, selection, version};
use clap::builder::PossibleValuesParser;
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_analytics::insights::{self, track};
use fastgate_status::{Tracked, advice::configured};
use fastgate_store::{Home, ProjectId};
use list::List;
use std::path::Path;
use text::text;

pub(crate) const SPEC: Spec = Spec {
    name: "improve",
    group: Group::Rare,
    project: crate::frame::spec::Project::Required,
    command,
    run,
    docs: &[
        Doc {
            path: "improve",
            examples: &[
                Example {
                    run: "fastgate improve",
                    does: "The open warnings, then what else to change in the project, the most time to win first, each with its id, status, history and command",
                },
                Example {
                    run: "fastgate improve --all",
                    does: "Also what is ignored, with who, when and why, what the newest runs no longer show, and what has no measured gain",
                },
                Example {
                    run: "fastgate improve --config .fastgate/fastgate.yaml",
                    does: "The suggestions of the project a named project file belongs to",
                },
            ],
            failing: &[Example {
                run: "fastgate improve cli-tests",
                does: "Exit 2: improve takes no target, because it lists the whole project",
            }],
            related: &["analyze", "status --machine", "times"],
            schema: Some(include_str!("../../../../../schemas/commands/improve.json")),
            env: None,
            ..Doc::EMPTY
        },
        Doc {
            path: "improve set",
            examples: &[
                Example {
                    run: "fastgate improve set --help",
                    does: "The statuses a person can set, and what fastgate sets by itself",
                },
                Example {
                    run: "fastgate improve set e9e8e150 in-progress",
                    does: "Say that someone is working on the entry with that id",
                },
                Example {
                    run: "fastgate improve set e9e8e150 ignored --reason generated",
                    does: "Hide that entry, and a warning from every run too, until it costs twice as much",
                },
                Example {
                    run: "fastgate improve set FG2046 ignored --reason scripts",
                    does: "Hide every warning with that code in this project",
                },
                Example {
                    run: "fastgate improve set e9e8e150 not-started",
                    does: "Show it again",
                },
            ],
            failing: &[Example {
                run: "fastgate improve set 00000000 fixed",
                does: "Exit 2: no entry of the project has that id",
            }],
            related: &["improve"],
            schema: Some(include_str!(
                "../../../../../schemas/commands/improve-set.json"
            )),
            env: None,
            ..Doc::EMPTY
        },
    ],
    env: &[HOME_VAR, CONFIG_VAR, CONFIG_DIR_VAR],
};

/// How many days of runs say what a suggestion can win.
const DAYS: i64 = 7;

const STATUSES: [&str; 4] = ["not-started", "in-progress", "fixed", "ignored"];

fn command() -> Command {
    Command::new("improve")
        .about("Show the open warnings and what to change to make runs faster")
        .long_about(
            "Show the open warnings of this project, which every run and gate shows too, and then \
             what to change to make runs faster, the most time to win first. One target and one \
             cause are one entry: what they cost, from the findings of `fastgate analyze`, and the \
             suggestions that say what can be done about it, each with its id, its status and the \
             command that shows more. The time is the most that one change could have saved over \
             the last 7 days. Splitting a target can save at most the time it ran after all \
             other targets finished. A single long test counts only what splitting it could save. \
             A suggestion that the newest runs do not show any more, and one with no measured gain, \
             is only counted. --all lists them too, and --json holds them always. One that a person \
             marked stays in the list while the runs show it. \
             Each run and gate stores what it measured. fastgate looks for suggestions in that when \
             somebody asks: here, on the Improve page, or at a terminal after a run's verdict. It \
             follows them over time, and calls one fixed once ten runs and gates in a row ended \
             without it, unless a person set it ignored or fixed; \
             one a person called fixed that comes back reads not-addressed. One reads gone when \
             another version of fastgate than the one that last found it stopped finding it. Each \
             names its first and its last run, by its version of fastgate and the ID that \
             `fastgate analyze run` takes. \
             Repeated writes appear separately by test outcome, with a comparison in bytes. Rust test program sizes are shown separately from disk writes. \
             An entry that `set` made `ignored` shows only with --all and in --json, and no run \
             repeats it. The reasons are in `.fastgate/ignored.yaml`, which belongs in Git and is no \
             input of any check, so ignoring a warning costs no pass. What is about this computer \
             only is kept in fastgate's home. One that costs twice as much as when somebody ignored \
             it is open again. \
             The live view's Improve page shows the same list, with the unused build folders.",
        )
        .arg(config_file_arg())
        .arg(
            Arg::new("all")
                .long("all")
                .action(ArgAction::SetTrue)
                .help("List also what is ignored, what the newest runs no longer show and what has no measured gain [default: only how many there are]"),
        )
        .subcommand(
            Command::new("set")
                .about("Save where one warning or suggestion stands, or ignore a kind of warning")
                .arg(
                    Arg::new("id")
                        .value_name("ID|CODE")
                        .required(true)
                        .help("The entry's id, as `fastgate improve` shows it, or an FG code for every warning with that code"),
                )
                .arg(
                    Arg::new("status")
                        .value_name("STATUS")
                        .required(true)
                        .value_parser(PossibleValuesParser::new(STATUSES))
                        .help("Where it stands now"),
                )
                .arg(
                    Arg::new("reason")
                        .long("reason")
                        .value_name("TEXT")
                        .help("Why it is ignored, for whoever reads it later; `ignored` needs it"),
                ),
        )
}

fn run(_: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    let loaded = selection::load(m)?;
    let project = runview::project_id(&loaded)?;
    let located = fastgate_store::locate()?;
    // Before a status is set, because the runs so far say nothing against a new `fixed`. What only
    // reads makes no home.
    if let Some(home) = Home::existing(&located)? {
        insights::refresh(&home, &project, configured(&loaded));
    }
    let set = match m.subcommand() {
        Some(("set", sub)) => {
            let place = (
                &Home::open(&located)?,
                &project,
                Some(loaded.root.as_path()),
            );
            Some(set(place, sub)?)
        }
        _ => None,
    };
    let list = List::of(&located, &project, &loaded.root)?;
    let mut body = set.as_ref().map(now).unwrap_or_default();
    body.push_str(&text(&list, m.get_flag("all"), version::shown()));
    Ok(Outcome::new()
        .text(body)
        .field("project", project.as_str())
        .field("period", list.period)
        .field("warnings", &list.warnings)
        .field("warnings_ignored", list.ignored())
        .field("changes", &list.changes)
        .field("writes", &list.writes)
        .field("rebuilds", &list.rebuilds)
        .field("misses", &list.misses)
        .field("ram", &list.ram)
        .field("tracked", &list.rows)
        .field("set", set)
        .diagnostics(loaded.warnings.clone()))
}

/// Keeps what the recorded runs of the project show now. What goes wrong is for the next look.
pub(crate) fn look(home: &Home, project: &ProjectId) {
    if let Ok((improved, _)) = live::read(Some(project.as_str())) {
        let _ = insights::found(home, project, live::found(&improved).held());
    }
}

/// Saves the status the command line names, or says why it cannot.
fn set(place: (&Home, &ProjectId, Option<&Path>), m: &ArgMatches) -> Result<Tracked, Failure> {
    let id = m.get_one::<String>("id").expect("the id is required");
    let word = m
        .get_one::<String>("status")
        .expect("the status is required");
    let named = match id.starts_with("FG") {
        true => Named::Code(id),
        false => Named::Id(id),
    };
    let choice = Choice {
        status: track::Status::of_word(word).expect("the parser takes only statuses"),
        reason: m.get_one::<String>("reason").map(String::as_str),
    };
    Ok(warnings::set(place, named, choice)?)
}

/// How the entry stands now, and where its reason is when it is ignored.
fn now(entry: &Tracked) -> String {
    let (code, status) = (entry.code(), &entry.status);
    let what = match entry.is_kind() {
        true => format!("every {code} warning"),
        false => entry.id.clone(),
    };
    match entry.is_ignored() {
        true => format!("{what} is ignored now, in {}\n", warnings::kept_in(code)),
        false => format!("{what} is {status} now\n"),
    }
}
