//! `fastgate times`: the slowest test cases from the home's store, with how their time changed.

use super::load_args::{CONFIG_VARS, load_args};
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use crate::runview;
use crate::selection;
use clap::{Arg, ArgMatches, Command};
use fastgate_analytics::timings::CaseStats;

pub(crate) const SPEC: Spec = Spec {
    name: "times",
    group: Group::Results,
    project: crate::frame::spec::Project::Required,
    command,
    run,
    docs: &[Doc {
        path: "times",
        examples: &[
            Example {
                run: "fastgate times",
                does: "The 20 slowest cases of the project, by their newest time",
            },
            Example {
                run: "fastgate times api.unit --slowest 5 --config .fastgate/fastgate.yaml --case-limit 30s --limit 30m",
                does: "The 5 slowest cases of one check, from a named project file",
            },
        ],
        failing: &[Example {
            run: "fastgate times no-such-check",
            does: "Exit 2: no check has that name",
        }],
        related: &["run", "plan"],
        exit_codes: &[
            (0, "the history was read; an empty history is not an error"),
            (2, "a config error or an unknown check"),
            (3, "the store could not be read"),
        ],
        schema: Some(include_str!("../../../../../schemas/commands/times.json")),
        env: None,
    }],
    env: CONFIG_VARS,
};

fn command() -> Command {
    Command::new("times")
        .about("Show the slowest test cases and how their time changed")
        .long_about(
            "Show the slowest test cases from the times `fastgate run` keeps in the home's \
             store: each case's newest time, the one before it, the median and the 95th percentile \
             over its kept runs. The store keeps the last 50 runs of each check.",
        )
        .arg(
            Arg::new("target")
                .value_name("CHECK")
                .help("Show only the cases of this check [default: every check]"),
        )
        .arg(
            Arg::new("slowest")
                .long("slowest")
                .value_name("N")
                .value_parser(clap::value_parser!(usize))
                .default_value("20")
                .help("How many cases to show"),
        )
        .args(load_args())
}

fn run(_ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    let loaded = selection::load(m)?;
    let target = match m.get_one::<String>("target") {
        Some(t) => Some(
            runview::named(&loaded, std::slice::from_ref(t))?
                .targets
                .remove(0),
        ),
        None => None,
    };
    let n = m.get_one::<usize>("slowest").copied().unwrap_or(20);
    let (project, reader) = runview::history(&loaded)?;
    let cases: Vec<CaseStats> = match reader {
        None => Vec::new(),
        Some(r) => {
            fastgate_analytics::timings::case_stats(&r, project.as_str(), target.as_deref())?
        }
    };
    let shown: Vec<&CaseStats> = cases.iter().take(n).collect();
    let body = text(&shown);
    Ok(Outcome::new()
        .text(body)
        .field("project", project.as_str())
        .field("target", target)
        .field("cases", &shown)
        .diagnostics(loaded.warnings.clone())
        .next("fastgate run"))
}

/// One line per case: its last time, median and 95th percentile, the change since the run before,
/// how many runs it has, and its last status.
fn text(shown: &[&CaseStats]) -> String {
    if shown.is_empty() {
        return "no timings yet: `fastgate run` keeps each case's time\n".into();
    }
    let mut body = String::new();
    for c in shown {
        let change = c
            .stats
            .previous_ms
            .map(|p| format!("{:+.0}%", (c.stats.last_ms - p) / p.max(0.001) * 100.0))
            .unwrap_or_else(|| "new".into());
        body.push_str(&format!(
            "{:>9.3}s  p50 {:.3}s  p95 {:.3}s  {:>5}  {} runs  {:<8} {}  {}\n",
            c.stats.last_ms / 1000.0,
            c.stats.p50_ms / 1000.0,
            c.stats.p95_ms / 1000.0,
            change,
            c.stats.runs,
            c.last_status,
            c.target,
            if c.whole {
                "(the whole command)"
            } else {
                &c.case_id
            },
        ));
    }
    body
}
