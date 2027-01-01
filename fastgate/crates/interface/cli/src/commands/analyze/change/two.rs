//! `fastgate analyze compare <ID> <ID>` as text.

use super::super::page::{Column, Page, maybe, moment, percent};
use super::super::source::Told;
use super::super::story::granted;
use super::super::summary::{id, place};
use super::{Unit, WAITS, rule_of_two, runs};
use fastgate_analyze::{Did, Judged, Numbers, One, TwoRuns, Unlike};
use fastgate_base::format::{bytes, duration};

pub(super) fn text(told: &Told, found: &TwoRuns) -> String {
    let mut page = Page::default();
    page.line(format!("Two runs of {}", place(told)));
    one(&mut page, "before", &found.before);
    one(&mut page, "after", &found.after);
    page.line("");
    page.line(alike(&found.unlike));
    whole(&mut page, found);
    parts(&mut page, found);
    targets(&mut page, found);
    only_in(&mut page, found);
    page.line("");
    page.line(rule_of_two());
    page.line(WAITS);
    page.into_text()
}

fn one(page: &mut Page, name: &str, one: &One) {
    let (about, grant) = (&one.about, &one.grant);
    let run = &about.run;
    page.line("");
    page.line(format!(
        "{name}: run {}, {}, {}, fastgate {}, {}",
        id(run),
        moment(run.started_ms),
        run.result.replace('_', " "),
        about.fastgate,
        run.project
    ));
    page.line(format!("  fastgate {}", run.command()));
    let (threads, when) = granted(grant);
    page.line(format!(
        "  granted {threads} threads{when}, of which {} was used, and {} of memory",
        maybe(one.cost.utilisation, percent),
        maybe(grant.memory_bytes, bytes)
    ));
}

fn alike(unlike: &[Unlike]) -> String {
    if unlike.is_empty() {
        return "They are alike: the same words, checks and reused passes, and both green.".into();
    }
    let why = |unlike: &Unlike| match unlike {
        Unlike::Project => "they belong to two projects",
        Unlike::Words => "they were asked for in other words",
        Unlike::UnknownWords => "the words of one are not kept",
        Unlike::Result => "not both were green, so one can have stopped early",
        Unlike::Work => "they did not run and reuse the same checks",
    };
    let why: Vec<&str> = unlike.iter().map(why).collect();
    format!(
        "They are not alike, so the whole runs say nothing of what got faster: {}.",
        why.join("; ")
    )
}

const COLUMNS: [Column; 7] = [
    Column::Words(""),
    Column::Words("number"),
    Column::Number("before"),
    Column::Number("after"),
    Column::Number("usual spread"),
    Column::Number("runs in it"),
    Column::Words("difference"),
];

fn rows(names: [&str; 2], numbers: &Numbers) -> [Vec<String>; 3] {
    [
        row(names[0], "time", Unit::Time, &numbers.time_ms),
        row(names[1], "core time", Unit::Time, &numbers.core_ms),
        row("", "threads used", Unit::Threads, &numbers.threads_used),
    ]
}

fn row(what: &str, number: &str, unit: Unit, judged: &Judged) -> Vec<String> {
    let say = |value: Option<f64>| maybe(value, |value| unit.say(value));
    let verdict = judged
        .verdict
        .map(|verdict| verdict.said(judged.by, judged.can_be_waiting));
    vec![
        what.to_owned(),
        number.to_owned(),
        say(judged.before),
        say(judged.after),
        unit.spread(&judged.usual),
        runs(&judged.usual),
        verdict.unwrap_or_else(|| "not alike".to_owned()),
    ]
}

fn whole(page: &mut Page, found: &TwoRuns) {
    let rows = rows(["the whole run", ""], &found.run);
    page.table("The whole run, without its wait in line", &COLUMNS, &rows);
}

/// Where the time from command to verdict went, the wait in line included.
fn parts(page: &mut Page, found: &TwoRuns) {
    let ms = |ms: Option<u64>| maybe(ms, duration);
    let mut rows: Vec<Vec<String>> = (found.stages.iter())
        .map(|stage| {
            let name = match stage.stage {
                "ready" => "got ready",
                other => other,
            };
            vec![name.to_owned(), ms(stage.before_ms), ms(stage.after_ms)]
        })
        .collect();
    let [before, after] = [&found.before, &found.after].map(|one| one.about.run.whole_ms);
    let whole = ["from command to verdict".to_owned()].into_iter();
    rows.push(whole.chain([duration(before), duration(after)]).collect());
    let columns = [
        Column::Words("stage"),
        Column::Number("before"),
        Column::Number("after"),
    ];
    page.table("Where the time went", &columns, &rows);
}

fn targets(page: &mut Page, found: &TwoRuns) {
    let rows: Vec<_> = (found.targets.iter())
        .flat_map(|pair| {
            let kind = match pair.kind.as_str() {
                "test" => String::new(),
                kind => format!("  {kind}"),
            };
            rows([&pair.target, &kind], &pair.numbers)
        })
        .collect();
    let title = "The checks that ran in both, the largest difference in time first";
    page.table(title, &COLUMNS, &rows);
}

fn only_in(page: &mut Page, found: &TwoRuns) {
    let word = |did: Did| match did {
        Did::Ran => "ran",
        Did::Reused => "reused a pass",
        Did::Absent => "was not in it",
    };
    let rows: Vec<_> = (found.only_in.iter())
        .map(|only| {
            let [before, after] = [only.before, only.after].map(|did| word(did).to_owned());
            vec![only.target.clone(), before, after]
        })
        .collect();
    let columns = [
        Column::Words("check"),
        Column::Words("before"),
        Column::Words("after"),
    ];
    page.table("The checks that did not do the same", &columns, &rows);
}
