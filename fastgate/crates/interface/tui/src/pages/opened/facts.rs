//! The key numbers of one run, each with what to hold it against.

use crate::cx::Cx;
use crate::fmt::{self, UNKNOWN};
use crate::model::runs::{
    FRESH, Silent, asked_fresh, cases_of, run_usual, run_written, runs_like, silent,
};
use crate::model::speed::middle;
use crate::model::spent;
use crate::model::sum::{Ratio, Sum};
use crate::pages::{Tile, Told};
use crate::say::{self, fitting};
use crate::theme::Role;
use fastgate_status::outcome;
use fastgate_status::{CaseCounts, CommandRun, TargetCost};
use ratatui::text::{Line, Span};

/// The most memory that one target took, and which. A whole run's own peak is not measured.
pub(crate) fn peak(run: &CommandRun) -> Option<(u64, &str)> {
    let peaks = run.targets.iter();
    peaks
        .filter_map(|t| Some((t.peak_bytes?, t.target.as_str())))
        .max()
}

fn told(value: impl Into<String>, context: impl Into<String>) -> Told {
    (Line::raw(value.into()), Line::raw(context.into()))
}

/// The whole time with the same mark as in the list of runs, and the usual time beside it.
fn whole(cx: &Cx<'_>, run: &CommandRun, cells: usize) -> Told {
    let usual = run_usual(run, cx);
    let mut value = Line::raw(fmt::took(run.whole_ms));
    if say::usual::marked(run, usual) {
        value.push_span(cx.theme.span(Role::Warn, " ▲"));
    }
    // A tile too narrow for the whole sentence has a shorter one, never a cut word.
    let context = match usual {
        None => crate::say::fitting(
            &["no usual time yet", "no usual time", "no usual yet"],
            cells,
        ),
        Some(_) => say::usual::brief(run, usual, cells),
    };
    (value, Line::raw(context))
}

fn tests(cx: &Cx<'_>, run: &CommandRun, cells: usize) -> Told {
    let ran: Vec<_> = run.targets.iter().filter(|t| t.kind == "test").collect();
    let counted: Vec<_> = ran.iter().filter_map(|t| t.cases.as_ref()).collect();
    let sum =
        |of: fn(&CaseCounts) -> u32| -> u64 { counted.iter().map(|c| u64::from(of(c))).sum() };
    let some = counted.iter().any(|c| cases_of(c) > 0);
    match () {
        () if ran.is_empty() && !run.reused.is_empty() => {
            return told("—", "every target was reused");
        }
        () if !some && ran.iter().all(|t| t.status == outcome::NOT_RUN) => {
            return told("—", "no test ran");
        }
        () if counted.is_empty() => return told(UNKNOWN, "they were not counted"),
        () => {}
    }
    let mute = |status: &str| {
        ran.iter()
            .filter(|t| t.status == status && says_no_case(t))
            .count()
    };
    let (broke, idle) = (mute(outcome::FAILED), mute(outcome::NOT_RUN));
    let silent = [outcome::FAILED, outcome::NOT_RUN];
    let missing = ran
        .iter()
        .filter(|t| t.cases.is_none() && !silent.contains(&t.status.as_str()));
    let others = [
        (sum(|c| c.failed), "✗ ", "failed", Role::Bad),
        (
            broke as u64,
            "✗ ",
            targets(broke, ["failed", "target failed", "targets failed"], cells),
            Role::Bad,
        ),
        (sum(|c| c.not_run), "! ", "not run", Role::Warn),
        (
            idle as u64,
            "! ",
            targets(
                idle,
                ["not run", "target not run", "targets not run"],
                cells,
            ),
            Role::Warn,
        ),
        (sum(|c| c.skipped), "", "skipped", Role::Dim),
        (missing.count() as u64, "", "not counted", Role::Dim),
    ];
    let passed = format!("{} passed", fmt::number(sum(|c| c.passed)));
    let mut context = others_in_words(cx, &others);
    if context.is_empty() {
        let why = [
            format!("all of them; {FRESH} reuses no pass"),
            format!("{FRESH} reuses no pass"),
            format!("{FRESH}, no reuse"),
        ];
        let why = why.into_iter().filter(|_| asked_fresh(run));
        let fits = why.into_iter().find(|why| fmt::cells(why) <= cells);
        context.push(Span::raw(fits.unwrap_or_else(|| "all of them".into())));
    }
    // Two targets that hold the same tests ran them twice, and the sum counts them twice.
    let overlap = sum(|c| c.overlap.unwrap_or(0));
    if overlap > 0 {
        context.push(Span::raw(format!(", {} overlap", fmt::number(overlap))));
    }
    (Line::raw(passed), Line::from(context))
}

/// Whether the cases of a target do not tell that it was not green, so the target itself must.
fn says_no_case(target: &TargetCost) -> bool {
    let told = target.cases.as_ref().map_or(0, |c| c.failed + c.not_run);
    told == 0
}

/// The words after a number of targets: short ones, for one and for more, whichever fits.
fn targets(n: usize, [short, one, more]: [&'static str; 3], cells: usize) -> &'static str {
    let long = if n == 1 { one } else { more };
    let whole = format!("✗ {} {long}", fmt::number(n as u64));
    if fmt::cells(&whole) <= cells {
        long
    } else {
        short
    }
}

/// The tests that did not pass, each kind that there is with its count.
fn others_in_words(cx: &Cx<'_>, others: &[(u64, &str, &str, Role)]) -> Vec<Span<'static>> {
    let mut said = Vec::new();
    for (n, sign, word, role) in others.iter().filter(|other| other.0 > 0) {
        if !said.is_empty() {
            said.push(Span::raw(", "));
        }
        let text = format!("{sign}{} {word}", fmt::number(*n));
        said.push(cx.theme.span(*role, text));
    }
    said
}

fn written(cx: &Cx<'_>, run: &CommandRun, cells: usize) -> Told {
    if run.targets.is_empty() {
        return told("—", "no target ran");
    }
    say::sum(cx.theme, &run_written(run), fmt::disk, cells, || {
        let like: Vec<u64> = runs_like(run, cx)
            .into_iter()
            .filter(|like| like.result == outcome::PASSED)
            .map(run_written)
            .filter(Sum::exact)
            .map(|s| s.known)
            .collect();
        let usual = middle(&like).map(|usual| format!("usual {}", fmt::disk(usual)));
        usual.unwrap_or_else(|| "to disk".into())
    })
}

fn busy(cx: &Cx<'_>, run: &CommandRun, _: usize) -> Told {
    let ratio = spent::busy_run(run);
    let mut value = ratio.show(fmt::threads);
    if let (Ok(m), true) = (cx.machine(), ratio != Ratio::Unknown) {
        value.push_str(&format!(" of {}", m.threads));
    }
    let missing = spent::processor(run).filter(Option::is_none);
    match missing.count() {
        _ if run.targets.is_empty() => told("—", "no target ran"),
        0 => told(value, "on average"),
        n => told(value, format!("{n} not measured")),
    }
}

fn memory(_: &Cx<'_>, run: &CommandRun, cells: usize) -> Told {
    let Some((bytes, by)) = peak(run) else {
        return match run.targets.is_empty() {
            true => told("—", "no target ran"),
            false => told(UNKNOWN, "not measured"),
        };
    };
    let peak = fmt::gib(bytes);
    // A target that was stopped may have taken more.
    let cut = |t: &TargetCost| t.status == outcome::INTERRUPTED && t.peak_bytes.is_none();
    let value = match run.grant_bytes {
        _ if run.targets.iter().any(cut) => [format!("at least {peak}"), format!("{peak}+")],
        Some(whole) => [fmt::gib_of(bytes, whole), peak],
        None => [peak.clone(), peak],
    };
    let by = [format!("by one target: {by}"), format!("by {by}")];
    told(fitting(&value, cells), fitting(&by, cells))
}

type Tell = fn(&Cx<'_>, &CommandRun, usize) -> Told;
const FACTS: [(&str, Tell); 5] = [
    ("Whole time", whole),
    ("Tests", tests),
    ("Written", written),
    ("Most memory", memory),
    ("Busy threads", busy),
];

/// The key numbers, each with what to hold it against: four in a narrow window, else five.
pub(super) fn tiles(cx: &Cx<'_>, run: &CommandRun) -> Vec<Tile> {
    let count = if cx.page == crate::cx::Width::Compact {
        4
    } else {
        5
    };
    let room = cx.tile_room(count);
    let facts = FACTS.iter().take(usize::from(count)).enumerate();
    let told = facts.map(|(at, (_, tell))| match silent(run) {
        // A run that was stopped too early tells only its time.
        Some(Silent::BeforeWork) if at > 0 => told("—", "no target ran"),
        Some(_) if at > 0 => told(UNKNOWN, "not recorded"),
        _ => tell(cx, run, room),
    });
    let heads: Vec<(&str, u16)> = FACTS
        .iter()
        .take(usize::from(count))
        .map(|(label, _)| (*label, 0))
        .collect();
    Tile::row(&heads, told)
}
