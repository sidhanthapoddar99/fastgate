//! Each target of a run that ended, on its run's own time scale, with the time it took and, where
//! there is room, what it used. The ones whose pass was reused stand under them.

use super::{NOT_KEPT, head, names_width, padded};
use crate::cx::Cx;
use crate::fmt;
use crate::model::runs::outcome;
use crate::model::spent::{Own, before, busy, own, started};
use crate::pages::Side;
use crate::pages::opened::timeline::lane;
use crate::pages::said::{Said, Tip};
use crate::theme::{Activity, Phase, Role};
use crate::widgets::{filled, legend};
use fastgate_status::{CaseCounts, CommandRun, ReusedPass, TargetCost};
use ratatui::text::{Line, Span};

const TOOK: u16 = 7;
/// What each target used, where the bars keep at least `BAR` cells: threads, memory, written.
const USED: [u16; 3] = [7, 9, 8];
const BAR: u16 = 18;

pub(super) fn lines(cx: &Cx<'_>, run: &CommandRun, width: u16) -> Said {
    let mut said = Said::default();
    let (ran, reused) = (run.targets.len(), run.reused.len());
    if ran + reused < 2 {
        return said;
    }
    let note = match (ran, reused) {
        (0, _) => "all reused".to_owned(),
        (_, 0) => "all ran".to_owned(),
        _ => format!("{ran} ran, {reused} reused"),
    };
    let what = match run.targets.iter().all(|t| t.kind == "test") {
        true => "targets",
        false => "targets and checks",
    };
    let title = format!("{} {what}", ran + reused);
    said.add(head(cx, title, note, width));
    let table = Table::of(cx, run, width);
    if ran > 0 {
        said.add([table.heads()]);
    }
    let mut targets: Vec<&TargetCost> = run.targets.iter().collect();
    targets.sort_by_key(|t| (t.start_ms.is_none(), t.start_ms));
    for one in targets {
        said.told(table.row(one), target(one));
    }
    for pass in &run.reused {
        said.told(table.reused(pass), reused_tip(pass));
    }
    // Last, so that it gives way before a target does.
    said.add(table.legend(width));
    said
}

struct Table<'a> {
    cx: &'a Cx<'a>,
    run: &'a CommandRun,
    names: usize,
    bar: u16,
    used: bool,
    /// The memory of each target is its average, not the most that it took.
    average: bool,
}

impl<'a> Table<'a> {
    fn of(cx: &'a Cx<'a>, run: &'a CommandRun, width: u16) -> Self {
        let ran = run.targets.iter().map(|t| t.target.as_str());
        let names = names_width(
            ran.chain(run.reused.iter().map(|t| t.target.as_str())),
            width,
        );
        // The sign with its space, and a space on each side of the bar.
        let taken = u16::try_from(names).unwrap_or(0) + 2 + 2 + TOOK;
        let bar = width.saturating_sub(taken);
        let used: u16 = USED.iter().map(|cells| cells + 1).sum();
        let room = bar.checked_sub(used).filter(|bar| *bar >= BAR);
        Self {
            cx,
            run,
            names,
            bar: room.unwrap_or(bar),
            used: room.is_some(),
            average: run.targets.iter().any(|t| t.average_bytes.is_some()),
        }
    }

    /// The colours of the bars, under them where that leaves no word cut. Nothing when no bar has
    /// one.
    fn legend(&self, width: u16) -> Option<Line<'static>> {
        let ran = self.run.targets.iter();
        let shown: Vec<Activity> = ran
            .flat_map(|cost| lane::shows(cost, self.run.whole_ms, self.bar))
            .collect();
        let entries = legend::line(self.cx.theme, &shown);
        let room = usize::from(width).checked_sub(entries.width())?;
        let mut line = Line::raw(" ".repeat(room.min(self.names + 3)));
        line.extend(entries.spans);
        (!shown.is_empty()).then_some(line)
    }

    fn line(
        &self,
        (sign, name): (Span<'static>, Span<'static>),
        bar: Vec<Span<'static>>,
        numbers: impl IntoIterator<Item = String>,
    ) -> Line<'static> {
        let mut line = Line::from(vec![sign, Span::raw(" "), name, Span::raw(" ")]);
        line.spans
            .extend(filled(Line::from(bar), self.bar, Side::Left).spans);
        let used = USED.into_iter().filter(|_| self.used);
        for (number, cells) in numbers.into_iter().zip([TOOK].into_iter().chain(used)) {
            line.push_span(Span::raw(" "));
            line.spans
                .extend(filled(Line::raw(number), cells, Side::Right).spans);
        }
        line
    }

    fn heads(&self) -> Line<'static> {
        let t = self.cx.theme;
        let dim = |text: String| t.span(Role::Dim, text);
        let names = (Span::raw(" "), dim(padded("", self.names)));
        // Runs before the average was kept have only the most that each target took.
        let memory = if self.average { "Memory" } else { "Most mem" };
        let heads = ["Took", "Threads", memory, "Written"].map(str::to_owned);
        let mut line = self.line(names, vec![dim("When it ran".into())], heads);
        for span in &mut line.spans {
            span.style = t.style(Role::Dim);
        }
        line
    }

    fn row(&self, target: &TargetCost) -> Line<'static> {
        let (sign, _, role) = outcome(&target.status);
        let name = Span::raw(padded(&target.target, self.names));
        let memory = match self.average {
            true => target.average_bytes,
            false => target.peak_bytes,
        };
        let numbers = [
            fmt::took(target.wall_ms),
            busy(target).map_or_else(dash, fmt::threads),
            memory.map_or_else(dash, fmt::gib),
            written(target).map_or_else(dash, fmt::disk),
        ];
        let bar = lane::of(self.cx.theme, target, self.run.whole_ms, self.bar);
        self.line((self.cx.theme.span(role, sign), name), bar, numbers)
    }

    fn reused(&self, pass: &ReusedPass) -> Line<'static> {
        let t = self.cx.theme;
        let says = match pass.saved_ms {
            Some(ms) => format!("reused, saved {}", fmt::took(ms)),
            None => "reused".to_owned(),
        };
        let name = t.span(Role::Dim, padded(&pass.target, self.names));
        let sign = t.span(Role::Ok, "✓");
        Line::from(vec![
            sign,
            Span::raw(" "),
            name,
            Span::raw(" "),
            t.span(Role::Dim, says),
        ])
    }
}

fn dash() -> String {
    "—".to_owned()
}

fn written(target: &TargetCost) -> Option<u64> {
    target.writes.read().map(|w| w.bytes)
}

/// All that is known of a target that failed or was given up before it began.
pub(crate) fn never_started(name: &str) -> Tip {
    let (sign, word, _) = outcome(fastgate_status::outcome::NOT_RUN);
    Tip::new(format!("{sign} {name} {word}")).fact("Took", "nothing: it never started")
}

/// All that is kept of one target.
pub(crate) fn target(target: &TargetCost) -> Tip {
    if !started(target) {
        return never_started(&target.target);
    }
    let (sign, word, _) = outcome(&target.status);
    let kept = |says: Option<String>| says.unwrap_or_else(|| NOT_KEPT.to_owned());
    let threads = busy(target).map(|n| format!("{} busy on average", fmt::threads(n)));
    let idle = target.cpu.read().and_then(|cpu| cpu.waiting_ms);
    let idle = idle.map(|ms| format!("{} in which none of its processes ran", fmt::took(ms)));
    let started = target.start_ms;
    let tip = Tip::new(format!("{sign} {} {word}", target.target))
        .fact("Took", fmt::took(target.wall_ms))
        .maybe(
            "Started",
            started.map(|ms| format!("{} into the run", fmt::took(ms))),
        );
    times(tip, target)
        .maybe("Tests", target.cases.as_ref().map(cases))
        .fact("Threads", kept(threads))
        .maybe("Idle", idle)
        .fact("Memory", memory(target))
        .fact("Written", kept(written(target).map(fmt::disk)))
}

/// What its time went into, or why nobody can say.
fn times(tip: Tip, target: &TargetCost) -> Tip {
    let phases = target.phases.read();
    let took = |ms: Option<u64>| ms.filter(|ms| *ms > 0).map(fmt::took);
    let (before, waited) = before(target);
    let waited = took(Some(waited)).map(|ms| match before {
        Phase::Waited => format!("{ms} for a build it shares"),
        _ => format!("{ms} to get ready"),
    });
    let built = took(phases.and_then(|p| p.build_ms));
    let built = built.map(|ms| format!("{ms}{}", placed(target)));
    let lock = took(phases.and_then(|p| p.lock_wait_ms));
    let lock = lock.map(|ms| format!("{ms} of the build waited for another build"));
    let tip = tip
        .maybe("Waited", waited)
        .maybe("Built", built)
        .maybe("Held up", lock)
        .maybe("Tested", took(phases.and_then(|p| p.test_ms)));
    match own(target) {
        Own::Unknown => {
            let why = target.phases.why().unwrap_or_default();
            tip.fact("Its parts", format!("{}: {why}", fmt::UNKNOWN))
        }
        Own::Tested if target.kind != "test" => tip.fact("Counts as", "testing, as every check"),
        Own::Tested => tip.fact("Counts as", "testing, because it names no part of its time"),
        Own::Timed { .. } => tip,
    }
}

/// Where the build went and the recorded reason, as ` on disk: no RAM budget is set`.
fn placed(target: &TargetCost) -> String {
    let place = match target.placement.as_deref() {
        None => return String::new(),
        Some("ram") => "in memory",
        Some("mixed") => "partly in memory",
        Some(_) => "on disk",
    };
    match target.placement_reason.as_deref() {
        Some(why) => format!(" {place}: {why}"),
        None => format!(" {place}"),
    }
}

fn cases(cases: &CaseCounts) -> String {
    let kinds = [
        (cases.passed, "passed"),
        (cases.failed, "failed"),
        (cases.skipped, "skipped"),
        (cases.not_run, "not run"),
        (cases.overlap.unwrap_or(0), "overlap"),
    ];
    let said = kinds.iter().filter(|(n, _)| *n > 0);
    let said: Vec<String> = said
        .map(|(n, word)| format!("{} {word}", fmt::number((*n).into())))
        .collect();
    match said.is_empty() {
        true => "none".to_owned(),
        false => said.join(", "),
    }
}

fn memory(target: &TargetCost) -> String {
    let average = target
        .average_bytes
        .map(|n| format!("{} on average", fmt::gib(n)));
    let most = target
        .peak_bytes
        .map(|n| format!("{} at most", fmt::gib(n)));
    let said: Vec<String> = [average, most].into_iter().flatten().collect();
    match said.is_empty() {
        true => NOT_KEPT.to_owned(),
        false => said.join(", "),
    }
}

fn reused_tip(pass: &ReusedPass) -> Tip {
    let saved = pass
        .saved_ms
        .map(|ms| format!("{}, what that run took", fmt::took(ms)));
    Tip::new(format!("✓ {} reused", pass.target))
        .fact("Why", "Nothing it reads has changed since it last passed.")
        .maybe("Saved", saved)
}
