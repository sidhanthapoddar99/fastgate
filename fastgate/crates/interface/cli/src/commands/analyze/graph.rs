//! `fastgate analyze graph`: how the project's run graph compares with the kept passes, and every
//! green of the graph that was red.

use super::args::{Asked, filters_but};
use super::page::{Column, Page, count, known, maybe, moment, percent, time};
use super::source::{self, Source, Told};
use super::summary::{command as typed, id, what_was_read};
use crate::frame::spec::{Doc, Example, Failure, Outcome};
use clap::{ArgMatches, Command};
use fastgate_analytics::commands::{self, Beside};
use fastgate_analyze::{Because, Graph, Read, RedCase, Results, Runs, Time, share as share_of};

pub(super) const DOC: Doc = Doc {
    path: "analyze graph",
    examples: &[
        Example {
            run: "fastgate analyze graph",
            does: "The last 7 days of this project: how its run graph compares with the kept passes, what each answer is worth, and every green of the graph that was red",
        },
        Example {
            run: "fastgate analyze graph --from export.zip --since 92d --until 1h --project shop --in-worktree main --command run --result failed --starter agent --fastgate 0.8.1 --full --top 20",
            does: "The same from another machine's export: the red whole runs that agents made with 0.8.1 in the folder main, with at most 20 reasons",
        },
        Example {
            run: "fastgate analyze graph --all-projects --filtered",
            does: "The same for the runs that chose some of the cases, in every project",
        },
    ],
    failing: &[Example {
        run: "fastgate analyze graph --since yesterday",
        does: "Exit 2: yesterday is no time; 24h, a day such as 2026-12-19 or a release such as 0.7.0 is",
    }],
    related: &["analyze", "analyze reuse", "projects"],
    exit_codes: &[
        (
            0,
            "the runs were read, whatever the graph did or would have done",
        ),
        (2, "a wrong filter, or a zip that is no export"),
        (3, "the store could not be read"),
    ],
    schema: Some(include_str!(
        "../../../../../../schemas/commands/analyze-graph.json"
    )),
    ..Doc::EMPTY
};

pub(super) fn command() -> Command {
    Command::new("graph")
        .about("Show how the run graph compares with the kept passes")
        .long_about(
            "Show how the project's run graph compares with the kept passes, with the time that \
             each answer is worth, and how much of the work was compared at all. Then every target \
             and check that the graph had a green result for and that ended red, by its run, \
             however long that list is. fastgate records this since 0.8.1, for as long as it keeps \
             the run. `fastgate lint`, `typecheck` and `check` on their own keep no run, so they \
             are not in it. It reads the records only and changes nothing.",
        )
        .arg(source::from_arg())
        // Where both say the same, only their number is kept, and not whom it was of.
        .args(filters_but(&["target"]))
}

pub(super) fn run(m: &ArgMatches) -> Result<Outcome, Failure> {
    let source = Source::open(m)?;
    let asked = Asked::read(&source, m)?;
    let period = (asked.period.since_ms, asked.period.until_ms);
    let beside = source.ask(|reader| commands::graphs_beside(reader, period))?;
    let runs: Vec<&commands::Command> = asked.runs.iter().collect();
    let read = Read::of(&runs);
    let graph = fastgate_analyze::graph(&runs, &beside, asked.top);
    Ok(Outcome::new()
        .text(page(&source.told, &asked, &read, &graph))
        .field("source", &source.told)
        .field("period", asked.period)
        .field("filter", &asked.filter)
        .field("read", &read)
        .field("graph", &graph))
}

fn page(told: &Told, asked: &Asked, read: &Read, graph: &Graph) -> String {
    let mut page = Page::default();
    what_was_read(&mut page, told, asked, read);
    page.line("");
    if graph.runs == 0 {
        page.line("None of them says how the run graph compared with the kept passes, as no run of a fastgate before 0.8.1 does. --since reads further back, and --all-projects reads more.");
        return page.into_text();
    }
    page.line(format!(
        "{} {} how the run graph compared with the kept passes. The run graph decides by default; `run-graph: beside` in ~/.fastgate/fastgate.yaml puts the kept passes back.",
        count(graph.runs, "run"),
        if graph.runs == 1 { "says" } else { "say" }
    ));
    if graph.unstated > 0 {
        page.line(format!(
            "Not counted here: {} without an answer, as every run of a fastgate before 0.8.1 is.",
            count(graph.unstated, "run")
        ));
    }
    results(&mut page, &graph.results);
    kinds(&mut page, graph);
    worth(&mut page, graph);
    reasons(&mut page, graph);
    red(&mut page, graph.started.compared.times, &graph.red);
    page.line("");
    page.line("The time of what a pass answered is what it took when it last ran. Nobody measures the core time of a check, and a pass does not keep one. A check that found only a warning counts as red, as it does for the passes. `fastgate why <TARGET> --run <ID>` tells how one answer came about, while the run's report is kept.");
    page.into_text()
}

fn results(page: &mut Page, results: &Results) {
    let columns = [
        Column::Words("answer"),
        Column::Number("times"),
        Column::Number("time"),
        Column::Number("core time"),
    ];
    let row = |(result, of): (&str, &Runs)| {
        vec![
            said(result).to_owned(),
            of.times.to_string(),
            time(&of.time),
            time(&of.core),
        ]
    };
    let rows: Vec<_> = by_word(results).into_iter().map(row).collect();
    page.table("How the two answers stand to each other", &columns, &rows);
}

fn by_word(results: &Results) -> [(&'static str, &Runs); 5] {
    [
        (Beside::BOTH_REUSE, &results.both_reuse),
        (Beside::BOTH_RUN, &results.both_run),
        (Beside::ONLY_PASSES_REUSE, &results.only_passes_reuse),
        (Beside::ONLY_GRAPH_REUSES, &results.only_graph_reuses),
        (Beside::NOT_COMPARED, &results.not_compared),
    ]
}

fn said(result: &str) -> &str {
    match result {
        Beside::BOTH_REUSE => "both reuse",
        Beside::BOTH_RUN => "both run it",
        Beside::ONLY_PASSES_REUSE => "only the passes reuse",
        Beside::ONLY_GRAPH_REUSES => "only the graph reuses",
        Beside::NOT_COMPARED => "not compared",
        other => other,
    }
}

fn kinds(page: &mut Page, graph: &Graph) {
    let columns = [
        Column::Words("kind"),
        Column::Number(said(Beside::BOTH_REUSE)),
        Column::Number(said(Beside::BOTH_RUN)),
        Column::Number(said(Beside::ONLY_PASSES_REUSE)),
        Column::Number(said(Beside::ONLY_GRAPH_REUSES)),
        Column::Number(said(Beside::NOT_COMPARED)),
    ];
    let rows: Vec<_> = (graph.kinds.iter())
        .map(|of| {
            let times = by_word(&of.results).map(|(_, runs)| runs.times.to_string());
            [vec![of.kind.clone()], times.to_vec()].concat()
        })
        .collect();
    if rows.len() > 1 {
        page.table("The same by kind, in times", &columns, &rows);
    }
}

/// What was compared of the work that started, and what the graph alone had a green result for.
fn worth(page: &mut Page, graph: &Graph) {
    let started = &graph.started.all;
    let part = |of: &Time, whole: &Time| {
        let share = of.mostly().zip(whole.mostly());
        maybe(share.and_then(|(of, whole)| share_of(of, whole)), percent)
    };
    page.part("What that is worth");
    page.line(format!(
        "  {} started and took {}, core time {}",
        work(started.times),
        time(&started.time),
        time(&started.core)
    ));
    let compared = &graph.started.compared;
    page.line(format!(
        "  compared: {} of them, {} of the time",
        compared.times,
        part(&compared.time, &started.time)
    ));
    let avoided = &graph.avoided;
    page.line(format!(
        "  of those that ran, the graph alone had a green result for {} that did not end red: {}, core time {}, {} of the core time",
        avoided.times,
        time(&avoided.time),
        time(&avoided.core),
        part(&avoided.core, &started.core)
    ));
    let ended = graph.ended.iter();
    let ended: Vec<String> = ended
        .map(|of| format!("{} {}", of.ran.times, how_it_ended(&of.ended)))
        .collect();
    if !ended.is_empty() {
        page.line(format!(
            "  of the work that the graph had a green result for and that ran: {}",
            ended.join(", ")
        ));
    }
}

fn work(n: usize) -> String {
    match n {
        1 => "1 target or check".to_owned(),
        more => format!("{more} targets and checks"),
    }
}

fn how_it_ended(ended: &str) -> &str {
    match ended {
        Beside::SAME => "found the same",
        Beside::OTHER_CASES => "found other cases or files",
        Beside::RED => "ended red, perhaps over changed files",
        Beside::WRONG_GREEN => "ended red over the same files",
        _ => "ended without saying what they found",
    }
}

fn reasons(page: &mut Page, graph: &Graph) {
    let columns = [
        Column::Words("answer"),
        Column::Number("times"),
        Column::Number("time"),
        Column::Words("most often"),
        Column::Words("why"),
    ];
    let row = |of: &Because| {
        let names = of.names.iter();
        let names: Vec<_> = names.map(|n| format!("{} ({})", n.name, n.times)).collect();
        vec![
            said(&of.result).to_owned(),
            of.ran.times.to_string(),
            known(&of.ran.time),
            names.join(", "),
            maybe(of.why.clone(), |why| why),
        ]
    };
    let rows: Vec<_> = graph.reasons.iter().map(row).collect();
    let title = "Why they did not say the same, or were not compared";
    page.table(title, &columns, &rows);
    match graph.reasons_in_all - graph.reasons.len() {
        0 => {}
        more => page.line(format!("  and {}", count(more, "more reason"))),
    }
}

/// The whole list, with whole sentences: one line that is cut could hide the very case. An empty one
/// says on how much `compared` work it rests, because without any it proves nothing.
fn red(page: &mut Page, compared: usize, red: &[RedCase]) {
    if red.is_empty() {
        page.part(match compared {
            0 => "Nothing that started was compared, so nobody can say whether a green of the graph would have been wrong.".to_owned(),
            some => format!(
                "Of the {} that started and were compared, none ended red over a green result of the graph.",
                work(some)
            ),
        });
        return;
    }
    page.part(format!(
        "{} ended red though the graph had a green result for it",
        work(red.len())
    ));
    for case in red {
        let part = case.part.iter().map(|part| format!(" ({part})"));
        page.line(format!(
            "  {} {}  {} {}{}: {}",
            id(&case.run),
            moment(case.run.started_ms),
            case.kind,
            case.target,
            part.collect::<String>(),
            what(case)
        ));
        let origin = case.origin_short_id.as_ref().or(case.origin.as_ref());
        page.line(format!(
            "    the green of run {}, in {}: {}",
            maybe(origin, String::clone),
            case.run.project,
            typed(&case.run)
        ));
        if let Some(why) = &case.why {
            page.line(format!("    the passes saw: {why}"));
        }
    }
}

fn what(case: &RedCase) -> String {
    let red = match case.wrong_green {
        true => "WRONG GREEN, red over the same files",
        false => "red, and nobody can say that its files stood still",
    };
    let warnings = match case.only_warnings {
        true => ", with warnings alone",
        false => "",
    };
    let sampled = match case.only_graph {
        true => "",
        false => ", and a kept pass stood for it too",
    };
    format!("{red}{warnings}{sampled}")
}
