//! The filters every view of many runs takes, so a word means the same thing in each of them.

use super::period::{FORMS, Period};
use super::source::{Kind, Source};
use crate::commands::load_args::process_options;
use crate::frame::spec::Failure;
use crate::runview;
use clap::builder::PossibleValuesParser;
use clap::{Arg, ArgAction, ArgMatches, value_parser};
use fastgate_analytics::commands::{self, Command};
use fastgate_analytics::outcome;
use fastgate_analyze::Filter;
use fastgate_diag::{Diagnostic, codes::cli::USAGE};
use fastgate_store::is_named;

/// The results as a person types them, each with the store's own word.
const RESULTS: [(&str, &str); 4] = [
    ("passed", outcome::PASSED),
    ("failed", outcome::FAILED),
    ("not-run", outcome::NOT_RUN),
    ("interrupted", outcome::INTERRUPTED),
];

pub(super) fn filters() -> Vec<Arg> {
    let text = |name: &'static str, value: &'static str, help: String| {
        Arg::new(name).long(name).value_name(value).help(help)
    };
    let flag = |name: &'static str, help: &'static str| {
        Arg::new(name)
            .long(name)
            .action(ArgAction::SetTrue)
            .help(help)
    };
    vec![
        text("since", "WHEN", format!("Read the runs from then on: {FORMS}")).default_value("7d"),
        text("until", "WHEN", "Read the runs before then; a day counts whole [default: now, or the end of an export's last run]".into()),
        text("project", "NAME", "Read this project's runs: its ID, or its name without the hash [default: the project of this folder, else every one]".into())
            .conflicts_with("all-projects"),
        flag("all-projects", "Read every project's runs, as --from does by default"),
        // `--worktree` is every command's: it acts as if started there.
        text("in-worktree", "PATH", "Only the runs in this worktree: its path, or the end of it, such as the folder's name".into()),
        text("target", "NAME", "Only the runs that ran this target or reused its pass; lists show this target alone".into()),
        text("command", "NAME", "Only the runs of this command".into())
            .value_parser(PossibleValuesParser::new(["run", "gate"])),
        text("result", "RESULT", "Only the runs that ended so; not-run could not run or be judged".into())
            .value_parser(PossibleValuesParser::new(RESULTS.map(|(typed, _)| typed))),
        text("starter", "WHO", "Only the runs that this started: agent, person, ci, script, unknown, or an agent's name, such as codex".into()),
        text("fastgate", "VERSION", "Only the runs of this version of fastgate".into()),
        flag("full", "Only the runs that chose no cases").conflicts_with("filtered"),
        flag("filtered", "Only the runs that chose some of the cases, as `--filter` does"),
        text("top", "N", "How many rows a list shows at most".into())
            .value_parser(value_parser!(u16).range(1..))
            .default_value("10"),
    ]
}

/// The runs that the filters of the command line keep, and the filters themselves.
pub(super) struct Asked {
    pub(super) filter: Filter,
    pub(super) period: Period,
    pub(super) top: usize,
    pub(super) runs: Vec<Command>,
}

impl Asked {
    pub(super) fn read(source: &Source, m: &ArgMatches) -> Result<Self, Failure> {
        let text = |name: &str| m.get_one::<String>(name).cloned();
        let typed = text("result");
        let result = RESULTS
            .iter()
            .find(|(word, _)| Some(*word) == typed.as_deref());
        let filter = Filter {
            project: project(source, m)?,
            worktree: text("in-worktree"),
            target: text("target"),
            command: text("command"),
            result: result.map(|(_, word)| (*word).to_owned()),
            starter: text("starter"),
            fastgate: text("fastgate"),
            filtered: match (m.get_flag("full"), m.get_flag("filtered")) {
                (false, false) => None,
                (_, filtered) => Some(filtered),
            },
        };
        let since = text("since").unwrap_or_default();
        let period = Period::of(source, &since, text("until").as_deref())?;
        let within = (period.since_ms, period.until_ms);
        let mut runs = source.runs(None, within)?;
        runs.retain(|run| filter.keeps(run));
        Ok(Self {
            filter,
            period,
            top: usize::from(m.get_one::<u16>("top").copied().unwrap_or(10)),
            runs,
        })
    }
}

/// The project to read: the one that is named, or this folder's. `None` for all of them.
fn project(source: &Source, m: &ArgMatches) -> Result<Option<String>, Failure> {
    if m.get_flag("all-projects") {
        return Ok(None);
    }
    let Some(name) = m.get_one::<String>("project") else {
        // An export's projects have names of its own.
        return match source.told.kind {
            Kind::Store => here(),
            Kind::Export => Ok(None),
        };
    };
    let kept = source.ask(commands::projects)?;
    if kept.iter().any(|project| is_named(project, name)) {
        return Ok(Some(name.clone()));
    }
    let fault = Diagnostic::error(&USAGE, format!("no kept run belongs to a project {name}"));
    let known = format!("the projects with kept runs: {}", kept.join(", "));
    Err(fault.note(known).into())
}

/// The project of this folder. `None` outside one.
fn here() -> Result<Option<String>, Failure> {
    let (options, _) = process_options()?;
    if fastgate_workspace::config::find(&options.find).is_err() {
        return Ok(None);
    }
    let loaded = fastgate_workspace::config::load(&options).map_err(Failure)?;
    Ok(Some(runview::project_id(&loaded)?.to_string()))
}
