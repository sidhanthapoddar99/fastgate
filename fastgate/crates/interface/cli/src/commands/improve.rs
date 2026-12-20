//! `fastgate improve`: the project's suggestions followed over time, each with how often it was
//! seen and where it stands, and `fastgate improve set`, which saves where one stands.

use super::load_args::{CONFIG_DIR_VAR, CONFIG_VAR, HOME_VAR, config_file_arg};
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use crate::{runview, selection};
use clap::builder::PossibleValuesParser;
use clap::{Arg, ArgMatches, Command};
use fastgate_analytics::insights::{self, track};
use fastgate_diag::{Diagnostic, codes::cli::USAGE, codes::home::HOME_IO};
use fastgate_status::Tracked;
use std::fmt::Write as _;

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
                    does: "Each suggestion of the project: its id, status, how often a gate saw it, and what to change",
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
            related: &["status --machine", "times"],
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
            schema: Some(include_str!("../../../../../schemas/commands/improve.json")),
            env: None,
            ..Doc::EMPTY
        },
    ],
    env: &[HOME_VAR, CONFIG_VAR, CONFIG_DIR_VAR],
};

const STATUSES: [&str; 4] = ["not-started", "in-progress", "fixed", "dropped"];

fn command() -> Command {
    Command::new("improve")
        .about("Show what to change to make runs faster, with each suggestion's status")
        .long_about(
            "Show the suggestions each gate of this project stores, followed over time: each \
             one's id, its status, how many refreshes saw it, and what to change. fastgate calls \
             a suggestion fixed once ten refreshes in a row miss it, unless a person set it \
             dropped or fixed; one a person called fixed that comes back reads not-addressed. \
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
    let home = fastgate_store::Home::open(&fastgate_store::locate()?)?;
    let set = match m.subcommand() {
        Some(("set", sub)) => Some(set(&home, &project, sub)?),
        _ => None,
    };
    let snapshot = insights::read(home.root(), &project).map_err(|why| {
        Diagnostic::error(
            &HOME_IO,
            format!("the suggestions could not be read: {why}"),
        )
    })?;
    let tracked: Vec<Tracked> = snapshot
        .map(|s| s.tracked.into_iter().map(Tracked::from).collect())
        .unwrap_or_default();
    let mut body = match &set {
        Some(entry) => format!("{} is {} now\n", entry.id, entry.status),
        None => String::new(),
    };
    body.push_str(&text(&tracked));
    Ok(Outcome::new()
        .text(body)
        .field("project", project.as_str())
        .field("tracked", &tracked)
        .field("set", set)
        .diagnostics(loaded.warnings.clone()))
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
    let unknown = || {
        Diagnostic::error(
            &USAGE,
            format!("no suggestion of this project has the id `{id}`"),
        )
        .next("fastgate improve")
    };
    match insights::set_status(home, project, track::Named::Id(id), status) {
        Ok(Some(entry)) => Ok(Tracked::from(entry)),
        Ok(None) => Err(unknown().into()),
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => Err(unknown().into()),
        Err(why) => {
            Err(Diagnostic::error(&HOME_IO, format!("the status could not be saved: {why}")).into())
        }
    }
}

/// One line per suggestion: its id, status, how many refreshes saw it, and what to change.
fn text(tracked: &[Tracked]) -> String {
    if tracked.is_empty() {
        return "no suggestions yet: each `fastgate gate` stores what it finds\n".into();
    }
    let mut body = format!("{:<8}  {:<13}  {:>5}  suggestion\n", "id", "status", "seen");
    for entry in tracked {
        let said = entry
            .last
            .as_ref()
            .map_or(entry.key.as_str(), |s| headline(&s.message));
        let _ = writeln!(
            body,
            "{:<8}  {:<13}  {:>5}  {said}",
            entry.id, entry.status, entry.seen
        );
    }
    body
}

/// The first sentence of a suggestion, which says what to change.
fn headline(message: &str) -> &str {
    message.split_once(". ").map_or(message, |(first, _)| first)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_suggestion_is_one_line_with_its_id_status_and_count() {
        let entry = Tracked {
            key: "FG6918:test:cli-tests:".into(),
            id: "1a2b3c4d".into(),
            first_ms: 1,
            last_seen_ms: Some(2),
            seen: 12,
            missing: 0,
            status: "in-progress".into(),
            set_by: Some("person".into()),
            set_ms: Some(2),
            last: None,
        };
        let said = text(&[entry]);
        assert!(
            said.contains("1a2b3c4d  in-progress       12  FG6918:test:cli-tests:"),
            "{said}"
        );
        assert!(text(&[]).starts_with("no suggestions yet"));
        assert_eq!(headline("Split it. It is long."), "Split it");
    }
}
