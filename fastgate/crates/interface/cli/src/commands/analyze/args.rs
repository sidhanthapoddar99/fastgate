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
        text("target", "NAME", "Only the runs that ran this check or reused its pass; lists show this check alone".into()),
        text("command", "NAME", "Only the runs of this command; `gate` is one of a fastgate that still had it".into())
            .value_parser(PossibleValuesParser::new(["run", "gate"])),
        text("result", "RESULT", "Only the runs that ended so; not-run could not run or be judged".into())
            .value_parser(PossibleValuesParser::new(RESULTS.map(|(typed, _)| typed))),
        text("starter", "WHO", "Only the runs that this started: agent, person, ci, script, unknown, or an agent's name, such as codex".into()),
        text("fastgate", "VERSION", "Only the runs of this version of fastgate".into()),
        flag("full", "Only the runs that chose no cases").conflicts_with("filtered"),
        flag("filtered", "Only the runs that chose some of the cases, as `--filter` does"),
        top_arg(),
    ]
}

pub(super) fn top_arg() -> Arg {
    Arg::new("top")
        .long("top")
        .value_name("N")
        .help("How many rows a list shows at most")
        .value_parser(value_parser!(u16).range(1..))
        .default_value("10")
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
        let filter = filter(source, m)?;
        let since = text(m, "since").unwrap_or_default();
        let period = Period::of(source, &since, text(m, "until").as_deref())?;
        let within = (period.since_ms, period.until_ms);
        let mut runs = source.runs(None, within)?;
        runs.retain(|run| filter.keeps(run));
        Ok(Self {
            filter,
            period,
            top: top(m),
            runs,
        })
    }
}

/// The filters of the command line, whichever of them the view takes.
pub(super) fn filter(source: &Source, m: &ArgMatches) -> Result<Filter, Failure> {
    let typed = text(m, "result");
    let result = RESULTS
        .iter()
        .find(|(word, _)| Some(*word) == typed.as_deref());
    Ok(Filter {
        project: project(source, m)?,
        worktree: text(m, "in-worktree"),
        target: text(m, "target"),
        command: text(m, "command"),
        result: result.map(|(_, word)| (*word).to_owned()),
        starter: text(m, "starter"),
        fastgate: text(m, "fastgate"),
        filtered: match (is_set(m, "full"), is_set(m, "filtered")) {
            (false, false) => None,
            (_, filtered) => Some(filtered),
        },
    })
}

/// The filters without some that a view has no use for, or takes in its own way.
pub(super) fn filters_but(left_out: &[&str]) -> Vec<Arg> {
    let mut filters = filters();
    filters.retain(|filter| !left_out.contains(&filter.get_id().as_str()));
    filters
}

pub(super) fn top(m: &ArgMatches) -> usize {
    usize::from(m.get_one::<u16>("top").copied().unwrap_or(10))
}

/// What was typed for `name`. `None` also for a filter that the view does not take.
pub(super) fn text(m: &ArgMatches, name: &str) -> Option<String> {
    m.try_get_one::<String>(name).ok().flatten().cloned()
}

fn is_set(m: &ArgMatches, flag: &str) -> bool {
    m.try_get_one::<bool>(flag).ok().flatten() == Some(&true)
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
