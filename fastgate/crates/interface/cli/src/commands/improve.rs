//! `fastgate improve`: the project's suggestions followed over time, each with how often it was
//! seen and where it stands, and `fastgate improve set`, which saves where one stands.

mod text;

use super::load_args::{CONFIG_DIR_VAR, CONFIG_VAR, HOME_VAR, config_file_arg};
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use crate::{runview, selection, version};
use clap::builder::PossibleValuesParser;
use clap::{Arg, ArgMatches, Command};
use fastgate_analytics::insights::{self, Wins, track};
use fastgate_analytics::{commands, local_time};
use fastgate_analyze::TargetCosts;
use fastgate_diag::{Diagnostic, codes::cli::USAGE, codes::home::HOME_IO};
use fastgate_status::Tracked;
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
                    does: "Each suggestion of the project, the most time to win first: its id, status, that time, how often a gate saw it, the runs that first and last did, and what to change",
                },
                Example {
                    run: "fastgate improve --config fastgate.toml",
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
            "Show the suggestions each gate of this project stores, followed over time: each \
             one's id, its status, how many refreshes saw it, and what to change. fastgate calls \
             a suggestion fixed once ten refreshes in a row miss it, unless a person set it \
             dropped or fixed; one a person called fixed that comes back reads not-addressed. One \
             reads gone when another version of fastgate than the one that last found it stopped \
             finding it. Each names its first and its last run, by its version of fastgate and \
             the ID that `fastgate analyze run` takes. \
             The suggestions stand in the order of the time they can win: how much earlier the \
             runs of the last 7 days would have ended at most without the target, or what it cost \
             that a target got slower, by the same rules as the findings of `fastgate analyze`. \
             Suggestions about one target share one time, so do not add them up. It reads unknown \
             where the kept runs do not say, as for a single case, and older for a target that \
             got slower before those days. A closed one has no time. \
             The live view's Improve page shows the same list.",
        )
        .arg(config_file_arg())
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
    let set = match m.subcommand() {
        Some(("set", sub)) => {
            let home = fastgate_store::Home::open(&located)?;
            Some(set(&home, &project, sub)?)
        }
        _ => None,
    };
    let period = Period::until_now();
    let rows = rows(&located.path, &project, period)?;
    let mut body = match &set {
        Some(entry) => format!("{} is {} now\n", entry.id, entry.status),
        None => String::new(),
    };
    body.push_str(&text(&rows, version::shown()));
    Ok(Outcome::new()
        .text(body)
        .field("project", project.as_str())
        .field("period", period)
        .field("tracked", &rows)
        .field("set", set)
        .diagnostics(loaded.warnings.clone()))
}

/// One followed suggestion with what it says when the last gate still found it.
#[derive(serde::Serialize)]
struct Row {
    #[serde(flatten)]
    tracked: Tracked,
    message: Option<String>,
    /// How much the runs of the period can win by it at most.
    time_ms: Option<u64>,
    /// Why there is no such time, when there is none.
    no_time: Option<NoTime>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum NoTime {
    /// Nobody has to follow it any more.
    Closed,
    /// Its target got slower before the period, whose runs so do not know the old time.
    Older,
    /// The kept runs do not say.
    Unknown,
}

/// The runs whose time the suggestions are measured on.
#[derive(Clone, Copy, serde::Serialize)]
struct Period {
    since_ms: i64,
    until_ms: i64,
}

impl Period {
    /// The last seven days, as `fastgate analyze` reads them by itself.
    fn until_now() -> Self {
        let now = i64::try_from(fastgate_base::time::now_ms()).unwrap_or(i64::MAX);
        Self {
            since_ms: now.saturating_sub(DAYS * 24 * 60 * 60 * 1000),
            until_ms: now.saturating_add(1),
        }
    }
}

/// The project's followed suggestions from the store, those still open first, and of each the one
/// that can win the most time first. Each has the message of the last gate's suggestion of the same
/// key.
fn rows(
    home: &std::path::Path,
    project: &fastgate_store::ProjectId,
    period: Period,
) -> Result<Vec<Row>, Failure> {
    let Some(reader) = fastgate_analytics::timings::open_reader_at(home)? else {
        return Ok(Vec::new());
    };
    let followed = track::read(&reader, project.as_str())?;
    let snapshot = insights::read(home, project).map_err(|why| {
        let why = format!("the suggestions could not be read: {why}");
        Diagnostic::error(&HOME_IO, why)
    })?;
    let current = snapshot.map(|s| s.suggestions).unwrap_or_default();
    let within = (period.since_ms, period.until_ms);
    let runs = commands::started_in(&reader, Some(project.as_str()), within)?;
    let days = match (runs.first(), runs.last()) {
        (Some(first), Some(last)) => local_time::days(first.started_ms, last.started_ms)?,
        _ => Vec::new(),
    };
    let costs = TargetCosts::of(runs.iter().collect(), &days);
    let mut rows: Vec<Row> = (followed.into_iter())
        .map(|entry| {
            let found = current.iter().find(|s| track::key(s) == entry.key);
            let tracked = Tracked::from(entry);
            let time = match text::closed(&tracked.status) {
                true => Err(NoTime::Closed),
                false => time(&tracked, &costs, period),
            };
            Row {
                time_ms: time.ok(),
                no_time: time.err(),
                message: found.map(|s| s.message.clone()),
                tracked,
            }
        })
        .collect();
    rows.sort_by_key(|row| {
        let closed = text::closed(&row.tracked.status);
        (closed, std::cmp::Reverse(row.time_ms))
    });
    Ok(rows)
}

/// What the suggestion can win, by the rules of the findings of `fastgate analyze`.
fn time(entry: &Tracked, costs: &TargetCosts<'_>, period: Period) -> Result<u64, NoTime> {
    let first_ms = i64::try_from(entry.first_ms).unwrap_or(i64::MAX);
    let key = track::parts(&entry.key).ok_or(NoTime::Unknown)?;
    let time = match insights::wins(key.code, key.subject).ok_or(NoTime::Unknown)? {
        Wins::EarlierEnd => costs.at_the_end(key.kind, key.target),
        Wins::OldTime if first_ms < period.since_ms => return Err(NoTime::Older),
        Wins::OldTime => costs.got_slower(key.kind, key.target, first_ms),
    };
    let time = time.ok_or(NoTime::Unknown)?;
    u64::try_from(time.as_millis()).map_err(|_| NoTime::Unknown)
}

/// Saves the status the command line names, or says why it cannot.
fn set(
    home: &fastgate_store::Home,
    project: &fastgate_store::ProjectId,
    m: &ArgMatches,
) -> Result<Tracked, Failure> {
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
