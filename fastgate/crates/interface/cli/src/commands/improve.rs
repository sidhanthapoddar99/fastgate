//! `fastgate improve`: the project's suggestions, worked out from its newest runs and followed over
//! time, each with how often it was seen and where it stands, and `fastgate improve set`, which
//! saves where one stands.

mod list;
pub(super) mod live;
mod text;

use super::load_args::{CONFIG_DIR_VAR, CONFIG_VAR, HOME_VAR, config_file_arg};
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use crate::{runview, selection, version};
use clap::builder::PossibleValuesParser;
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_analytics::insights::{self, track};
use fastgate_diag::{Diagnostic, codes::cli::USAGE};
use fastgate_status::{Tracked, advice::configured};
use fastgate_store::{Home, ProjectId};
use list::List;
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
                    does: "What to change in the project, the most time to win first, with each suggestion's id, status, history and command",
                },
                Example {
                    run: "fastgate improve --all",
                    does: "Also the suggestions that the newest runs no longer show, and those with no measured gain",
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
                    does: "Say that someone is working on the suggestion with that id",
                },
            ],
            failing: &[Example {
                run: "fastgate improve set 00000000 fixed",
                does: "Exit 2: no suggestion of the project has that id",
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

const STATUSES: [&str; 4] = ["not-started", "in-progress", "fixed", "dropped"];

fn command() -> Command {
    Command::new("improve")
        .about("Show what to change to make runs faster, with each suggestion's status")
        .long_about(
            "Show what to change in this project, the most time to win first. One target and one \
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
             without it, unless a person set it dropped or fixed; \
             one a person called fixed that comes back reads not-addressed. One reads gone when \
             another version of fastgate than the one that last found it stopped finding it. Each \
             names its first and its last run, by its version of fastgate and the ID that \
             `fastgate analyze run` takes. \
             Repeated writes appear separately by test outcome, with a comparison in bytes. Rust test program sizes are shown separately from disk writes. \
             It also says when Rust builds write much and use no RAM. \
             The live view's Improve page shows the same list, with the unused build folders.",
        )
        .arg(config_file_arg())
        .arg(
            Arg::new("all")
                .long("all")
                .action(ArgAction::SetTrue)
                .help("List also what the newest runs no longer show and what has no measured gain [default: only how many there are]"),
        )
        .subcommand(
            Command::new("set")
                .about("Save where one suggestion stands")
                .arg(
                    Arg::new("id")
                        .value_name("ID")
                        .required(true)
                        .help("The suggestion's id, as `fastgate improve` shows it"),
                )
                .arg(
                    Arg::new("status")
                        .value_name("STATUS")
                        .required(true)
                        .value_parser(PossibleValuesParser::new(STATUSES))
                        .help("Where it stands now"),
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
        Some(("set", sub)) => Some(set(&Home::open(&located)?, &project, sub)?),
        _ => None,
    };
    let list = List::of(&located.path, &project)?;
    let mut body = match &set {
        Some(entry) => format!("{} is {} now\n", entry.id, entry.status),
        None => String::new(),
    };
    body.push_str(&text(&list, m.get_flag("all"), version::shown()));
    Ok(Outcome::new()
        .text(body)
        .field("project", project.as_str())
        .field("period", list.period)
        .field("changes", &list.changes)
        .field("writes", &list.writes)
        .field("rebuilds", &list.rebuilds)
        .field("misses", &list.misses)
        .field("ram", &list.ram)
        .field("tracked", &list.rows)
        .field("set", set)
        .diagnostics(loaded.warnings.clone()))
}

/// Saves the status the command line names, or says why it cannot.
fn set(home: &Home, project: &ProjectId, m: &ArgMatches) -> Result<Tracked, Failure> {
    let id = m.get_one::<String>("id").expect("the id is required");
    let word = m
        .get_one::<String>("status")
        .expect("the status is required");
    let status = track::Status::of_word(word).expect("the parser takes only statuses");
    let Some(entry) = insights::set_status(
        home,
        project,
        track::Named::Id(id),
        status,
        version::shown(),
    )?
    else {
        let why = format!("no suggestion of this project has the id `{id}`");
        return Err(Diagnostic::error(&USAGE, why)
            .next("fastgate improve")
            .into());
    };
    Ok(Tracked::from(entry))
}
