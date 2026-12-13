//! The key numbers of one run, each with what to hold it against.

use crate::cx::Cx;
use crate::fmt::{self, UNKNOWN};
use crate::model::runs::{Silent, run_usual, run_written, runs_like, silent};
use crate::model::speed::middle;
use crate::model::sum::{Ratio, Sum, ratio};
use crate::pages::{Side, Told};
use crate::say::{self, fitting};
use crate::theme::Role;
use crate::widgets::filled;
use fastgate_status::{CaseCounts, CommandRun, TargetCost};
use ratatui::text::{Line, Span};

/// The threads that the run kept busy while anything built or tested.
pub(crate) fn threads(run: &CommandRun) -> Ratio {
    let mut busy = Sum::default();
    for t in &run.targets {
        busy.add_all(t.cpu.read().map(|cpu| cpu.cpu_ms), 1);
    }
    let Some(parts) = run.parts.read().filter(|_| !run.targets.is_empty()) else {
        return Ratio::Unknown;
    };
    ratio(&busy, &Sum::exactly(parts.built_ms + parts.tested_ms))
}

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
    let usual = run_usual(run, cx.runs());
    let mut value = Line::raw(run.whole_ms.map_or_else(|| UNKNOWN.into(), fmt::took));
    if say::usual::marked(run, usual) {
        value.push_span(cx.theme.span(Role::Warn, " ▲"));
    }
    (value, Line::raw(say::usual::brief(run, usual, cells)))
}

fn tests(cx: &Cx<'_>, run: &CommandRun, _: usize) -> Told {
    let ran: Vec<_> = run.targets.iter().filter(|t| t.kind == "test").collect();
    let counted: Vec<_> = ran.iter().filter_map(|t| t.cases.as_ref()).collect();
    let sum =
        |of: fn(&CaseCounts) -> u32| -> u64 { counted.iter().map(|c| u64::from(of(c))).sum() };
    let of = |c: &&CaseCounts| c.passed + c.failed + c.skipped + c.not_run;
    let some = counted.iter().map(of).any(|n| n > 0);
    match () {
        () if ran.is_empty() && !run.reused.is_empty() => {
            return told("—", "every target was reused");
        }
        () if !some && ran.iter().all(|t| t.status == "not_run") => {
            return told("—", "no test ran");
        }
        () if counted.is_empty() => return told(UNKNOWN, "they were not counted"),
        () => {}
    }
    let missing = (ran.len() - counted.len()) as u64;
    let others = [
        (sum(|c| c.failed), "✗ ", "failed", Role::Bad),
        (sum(|c| c.not_run), "! ", "not run", Role::Warn),
        (sum(|c| c.skipped), "", "skipped", Role::Dim),
        (missing, "", "not counted", Role::Dim),
    ];
    let passed = format!("{} passed", fmt::number(sum(|c| c.passed)));
    (Line::raw(passed), Line::from(others_in_words(cx, &others)))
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
    if said.is_empty() {
        said.push(Span::raw("all of them"));
    }
    said
}

fn written(cx: &Cx<'_>, run: &CommandRun, cells: usize) -> Told {
    if run.targets.is_empty() {
        return told("—", "no target ran");
    }
    say::sum(cx.theme, &run_written(run), fmt::disk, cells, || {
        let like: Vec<u64> = runs_like(run, cx.runs())
            .into_iter()
            .filter(|like| like.result == "passed")
            .map(run_written)
            .filter(Sum::exact)
            .map(|s| s.known)
            .collect();
        let usual = middle(&like).map(|usual| format!("usual is {}", fmt::disk(usual)));
        usual.unwrap_or_else(|| "to disk".into())
    })
}

fn busy(cx: &Cx<'_>, run: &CommandRun, _: usize) -> Told {
    let ratio = threads(run);
    let mut value = ratio.show(fmt::threads);
    if let (Ok(m), true) = (cx.machine(), ratio != Ratio::Unknown) {
        value.push_str(&format!(" of {}", m.threads));
    }
    let missing = run.targets.iter().filter(|t| t.cpu.read().is_none());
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
    let cut = |t: &TargetCost| t.status == "interrupted" && t.peak_bytes.is_none();
    let value = match run.grant_bytes {
        _ if run.targets.iter().any(cut) => [format!("at least {peak}"), format!("{peak}+")],
        Some(whole) => [fmt::gib_of(bytes, whole), peak],
        None => [peak.clone(), peak],
    };
    let by = [format!("by one target: {by}"), format!("by {by}")];
    told(fitting(&value, cells), fitting(&by, cells))
}

/// How wide each number is, the first ones in a narrow window.
fn widths(width: u16) -> &'static [u16] {
    match width {
        118.. => &[26, 26, 22, 22, 22],
        98.. => &[26, 26, 24, 22],
        _ => &[19, 23, 18, 18],
    }
}

type Tell = fn(&Cx<'_>, &CommandRun, usize) -> Told;
const FACTS: [(&str, Tell); 5] = [
    ("WHOLE TIME", whole),
    ("TESTS", tests),
    ("WRITTEN", written),
    ("MOST MEMORY", memory),
    ("THREADS KEPT BUSY", busy),
];

/// The key numbers side by side, with what to hold them against.
pub(super) fn lines(cx: &Cx<'_>, run: &CommandRun, width: u16) -> [Line<'static>; 3] {
    let t = cx.theme;
    let mut lines = <[Line<'static>; 3]>::default();
    for (at, ((label, tell), width)) in FACTS.iter().zip(widths(width)).enumerate() {
        let (value, context) = match silent(run) {
            // A run that was stopped too early tells only its time.
            Some(Silent::BeforeWork) if at > 0 => told("—", "no target ran"),
            Some(_) if at > 0 => told(UNKNOWN, "not recorded"),
            _ => tell(cx, run, usize::from(width - 2)),
        };
        let dim = t.style(Role::Dim);
        let texts = [(Line::raw(*label), dim), (value, t.bold()), (context, dim)];
        for (line, (text, style)) in lines.iter_mut().zip(texts) {
            let text = filled(text, width - 2, Side::Left);
            line.extend(text.spans.into_iter().map(|span| {
                let own = style.patch(span.style);
                span.style(own)
            }));
            line.push_span(Span::raw("  "));
        }
    }
    lines
}
