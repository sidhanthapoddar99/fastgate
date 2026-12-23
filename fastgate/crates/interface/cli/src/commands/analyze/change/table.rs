//! `fastgate analyze compare` over many runs, as text.

use super::super::page::{Column, Page, count, maybe, moment};
use super::super::source::Told as Origin;
use super::super::summary::{place, projects_and_gaps};
use super::compare::Told;
use super::{Unit, WAITS, rule, runs, said, short};
use fastgate_analyze::{
    Alone, Change, Comparison, Counts, Filter, Pair, RunKey, Table, Taken, TargetKey,
};

/// What one row of a table is of: its name, and what else tells it from others.
type Named<K> = fn(&K, bool) -> (String, String);

pub(super) fn text(
    origin: &Origin,
    asked: (&Filter, usize),
    (before, after): (&Told, &Told),
    found: &Comparison,
) -> String {
    let mut page = Page::default();
    page.line(format!("Runs of {} against earlier ones", place(origin)));
    side(&mut page, "before", origin, asked, before);
    side(&mut page, "after", origin, asked, after);
    if before.read.runs == 0 || after.read.runs == 0 {
        page.line("");
        page.line("One side has no runs, so nothing can be compared. --before reads further back, and --all-projects reads more.");
        return page.into_text();
    }
    let several = before.read.projects.len().max(after.read.projects.len()) > 1;
    let targets = "Targets that ran whole and green on both sides";
    table(&mut page, targets, several, &found.targets, of_target);
    let commands = "Green commands with the same words and the same work on both sides";
    table(&mut page, commands, several, &found.commands, of_run);
    page.line("");
    page.line(rule());
    page.line(WAITS);
    page.line("Versions of fastgate and periods also differ in the project's own code, so look at the cases beside a difference. --json gives every number here.");
    page.into_text()
}

fn side(page: &mut Page, name: &str, origin: &Origin, asked: (&Filter, usize), side: &Told) {
    let read = &side.read;
    let runs = count(read.runs, "run");
    page.line("");
    page.line(match (&side.fastgate, read.first_ms, read.last_ms) {
        (Some(version), Some(first), Some(last)) => format!(
            "{name}: {runs} of fastgate {version}, from {} to {}",
            moment(first),
            moment(last)
        ),
        (Some(version), ..) => format!("{name}: {runs} of fastgate {version}"),
        (None, ..) => format!(
            "{name}: {runs} from {} to {}",
            moment(side.period.since_ms),
            moment(side.period.until_ms)
        ),
    });
    projects_and_gaps(page, origin, asked, read);
}

fn table<K>(page: &mut Page, title: &str, several: bool, table: &Table<K>, named: Named<K>) {
    page.part(format!("{title}: {}", table.pairs_in_all));
    if table.pairs_in_all > 0 {
        let numbers = [
            ("time", &table.time),
            ("core time", &table.core),
            ("threads used", &table.threads_used),
        ];
        for (name, counts) in numbers {
            page.line(format!("  {name:<12}  {}", verdicts(counts)));
        }
        clear(page, table);
        let rows: Vec<_> = (table.pairs.iter())
            .flat_map(|pair| rows(pair, several, named))
            .collect();
        let title = format!(
            "  {} of {}, the largest clear change first",
            table.pairs.len(),
            table.pairs_in_all
        );
        page.table(title, &COLUMNS, &rows);
    }
    alone(page, several, table, named);
    for (name, taken) in [("before", &table.before), ("after", &table.after)] {
        if let Some(left_out) = left_out(taken) {
            page.line(format!(
                "  not compared of {} {name}: {left_out}",
                taken.runs
            ));
        }
    }
}

fn verdicts(counts: &Counts) -> String {
    let none = counts.no_clear_difference + counts.too_few_runs;
    let few = match counts.too_few_runs {
        0 => String::new(),
        few => format!(" ({few} with too few runs)"),
    };
    let waits = match counts.can_be_waiting {
        0 => String::new(),
        waits => format!("; {waits} of the clear ones can be a wait"),
    };
    format!(
        "{} less, {} more, {none} no clear difference{few}{waits}",
        counts.less, counts.more
    )
}

/// What the clear changes come to.
fn clear<K>(page: &mut Page, table: &Table<K>) {
    let come_to = |ms: f64, name: &str| {
        let word = if ms < 0.0 { "less" } else { "more" };
        (ms != 0.0).then(|| format!("{} {word} {name}", Unit::Time.say(ms.abs())))
    };
    let both = [
        come_to(table.clear_time_ms, "time"),
        come_to(table.clear_core_ms, "core time"),
    ];
    let both: Vec<String> = both.into_iter().flatten().collect();
    if !both.is_empty() {
        page.line(format!(
            "  over the runs after, the clear changes come to {}",
            both.join(" and ")
        ));
    }
}

const COLUMNS: [Column; 9] = [
    Column::Words(""),
    Column::Words("number"),
    Column::Number("runs"),
    Column::Number("before"),
    Column::Number("usual spread"),
    Column::Number("runs"),
    Column::Number("after"),
    Column::Number("usual spread"),
    Column::Words("difference"),
];

/// One pair as three rows, one for each number, with what it is at their left.
fn rows<K>(pair: &Pair<K>, several: bool, named: Named<K>) -> [Vec<String>; 3] {
    let (name, more) = named(&pair.what, several);
    let cases = match (pair.before.cases, pair.after.cases) {
        (None, None) => String::new(),
        (before, after) => {
            let say = |cases: Option<u64>| maybe(cases, |n| n.to_string());
            match before == after {
                true => format!("  cases: {}", say(before)),
                false => format!("  cases: {}, then {}", say(before), say(after)),
            }
        }
    };
    let changes = &pair.changes;
    [
        row(short(&name), "time", Unit::Time, &changes.time_ms),
        row(
            format!("  {more}"),
            "core time",
            Unit::Time,
            &changes.core_ms,
        ),
        row(cases, "threads used", Unit::Threads, &changes.threads_used),
    ]
}

fn row(what: String, number: &str, unit: Unit, change: &Change) -> Vec<String> {
    let (before, after) = (&change.before, &change.after);
    vec![
        what,
        number.to_owned(),
        runs(before),
        unit.middle(before),
        unit.spread(before),
        runs(after),
        unit.middle(after),
        unit.spread(after),
        said(change.verdict, change.by, change.can_be_waiting),
    ]
}

fn of_target(key: &TargetKey, several: bool) -> (String, String) {
    let kind = match key.kind.as_str() {
        "test" => String::new(),
        kind => format!(", {kind}"),
    };
    let more = format!("in fastgate {}{kind}", key.command);
    (key.target.clone(), in_project(more, several, &key.project))
}

fn of_run(key: &RunKey, several: bool) -> (String, String) {
    let words = std::iter::once(&key.command).chain(&key.args);
    let words: Vec<&str> = words.map(String::as_str).collect();
    let more = format!("ran {}, reused {}", key.ran.len(), key.reused.len());
    (words.join(" "), in_project(more, several, &key.project))
}

fn in_project(more: String, several: bool, project: &str) -> String {
    match several {
        true => format!("{more}, {project}"),
        false => more,
    }
}

/// What one side alone has.
fn alone<K>(page: &mut Page, several: bool, table: &Table<K>, named: Named<K>) {
    let row = |alone: &Alone<K>| {
        let (name, more) = named(&alone.what, several);
        vec![
            name,
            more,
            alone.before.to_string(),
            alone.after.to_string(),
        ]
    };
    let rows: Vec<_> = table.alone.iter().map(row).collect();
    let columns = [
        Column::Words(""),
        Column::Words(""),
        Column::Number("runs before"),
        Column::Number("runs after"),
    ];
    let title = format!(
        "  Without a partner on the other side, {} of {}",
        table.alone.len(),
        table.alone_in_all
    );
    page.table(title, &columns, &rows);
}

fn left_out(taken: &Taken) -> Option<String> {
    let parts = [
        (taken.not_green, "not green"),
        (taken.narrowed, "with some of the cases only"),
        (taken.unknown_words, "whose words are not kept"),
        (taken.alone, "without a partner"),
    ];
    let parts: Vec<String> = (parts.iter())
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| format!("{n} {what}"))
        .collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}
