//! What the selected target did, in one line, and the command that does it again.

use super::fault;
use super::timeline::lane;
use crate::app::opened::{Opened, What};
use crate::cx::Cx;
use crate::fmt;
use crate::model::runs::silent;
use crate::pages::Side;
use crate::say;
use crate::theme::{Phase, Role, Theme};
use crate::widgets::{ends, filled};
use fastgate_status::{CommandFailure, CommandRun, TargetCost};
use ratatui::text::{Line, Span};

/// Times under this are not worth a word.
const WORTH_MS: u64 = 1_000;

/// The facts of the target the time line marks, the most telling first, as many as fit. With
/// `ruled`, a rule that names the target stands above them, apart from the chart; without, the
/// facts line names it. Nothing for a run stopped too early, whose first lines say all that is
/// known of its target.
pub(super) fn lines(
    cx: &Cx<'_>,
    opened: &Opened,
    run: &CommandRun,
    (width, ruled): (u16, bool),
) -> Vec<Line<'static>> {
    let targets = opened.targets();
    let Some(target) = targets
        .get(opened.shown())
        .filter(|_| silent(run).is_none())
    else {
        return Vec::new();
    };
    let t = cx.theme;
    let mut line = Line::from(t.span(Role::Accent, "▌"));
    if !ruled {
        line.push_span(Span::raw(" "));
        line.push_span(Span::styled(target.name.to_owned(), t.bold()));
    }
    let rule = ruled.then(|| rule(t, target.name, width));
    let Some(cost) = target.cost.filter(|cost| started(cost)) else {
        line.push_span(t.span(Role::Dim, " it never started"));
        return rule.into_iter().chain([line]).collect();
    };
    for part in parts(t, cost, width) {
        let room = usize::from(width).saturating_sub(line.width());
        let wide: usize = part.iter().map(Span::width).sum();
        let gap = if line.width() == 1 { " " } else { "   " };
        if wide + gap.len() <= room {
            line.push_span(Span::raw(gap));
            line.extend(part);
        }
    }
    rule.into_iter().chain([line]).collect()
}

/// `── lang-tests ──────`: a rule across the box with the target's name in it.
fn rule(t: &Theme, name: &str, width: u16) -> Line<'static> {
    let name = fmt::fit(name, usize::from(width).saturating_sub(4));
    let rest = usize::from(width).saturating_sub(fmt::cells(&name) + 4);
    Line::from(vec![
        t.span(Role::Dim, "── "),
        Span::styled(name, t.bold()),
        t.span(Role::Dim, format!(" {}", "─".repeat(rest))),
    ])
}

/// Not so for what was still to come when its run ended.
pub(super) fn started(cost: &TargetCost) -> bool {
    cost.status != fastgate_status::outcome::NOT_RUN || cost.wall_ms > 0
}

/// Each fact as its own spans.
fn parts(t: &Theme, cost: &TargetCost, width: u16) -> Vec<Vec<Span<'static>>> {
    let mut said = times(t, cost);
    let cpu = cost.cpu.read();
    let plain = |text: String| vec![Span::raw(text)];
    if let Some(cpu) = cpu.filter(|_| cost.wall_ms > 0) {
        let busy = cpu.cpu_ms as f64 / cost.wall_ms as f64;
        said.push(plain(format!("{} threads busy", fmt::threads(busy))));
    }
    if let Some(idle) = cpu.and_then(|c| c.waiting_ms).filter(|ms| *ms >= WORTH_MS) {
        said.push(vec![t.span(
            Role::Warn,
            format!("used no processor for {}", fmt::took(idle)),
        )]);
    }
    let lock = cost.phases.read().and_then(|p| p.lock_wait_ms);
    if let Some(lock) = lock.filter(|ms| *ms >= WORTH_MS) {
        said.push(vec![t.span(
            Role::Warn,
            format!("waited {} for another build", fmt::took(lock)),
        )]);
    }
    if let Some(wrote) = cost.writes.read().filter(|_| width < 118) {
        said.push(plain(format!("wrote {}", fmt::disk(wrote.bytes))));
    }
    if let Some(peak) = cost.peak_bytes {
        said.push(plain(format!("{} of memory", fmt::gib(peak))));
    }
    said.extend(placed(cost, width).map(|text| vec![t.span(Role::Dim, text)]));
    said
}

/// Where it built, with the recorded reason where there is room. Nothing for a target that built
/// nothing.
fn placed(cost: &TargetCost, width: u16) -> Option<String> {
    cost.phases.read()?.build_ms.filter(|ms| *ms > 0)?;
    let place = match cost.placement.as_deref()? {
        "ram" => "in memory",
        "mixed" => "partly in memory",
        _ => "on disk",
    };
    Some(match cost.placement_reason.as_deref() {
        Some(why) if width >= 150 => format!("built {place}: {why}"),
        _ => format!("built {place}"),
    })
}

/// How long it waited for a build that another target of the run started, when that is long or a
/// quarter of its time.
fn shared_wait(cost: &TargetCost) -> Option<u64> {
    let (phase, ms) = lane::before(cost);
    let long = ms >= WORTH_MS || ms.saturating_mul(4) >= cost.wall_ms;
    (phase == Phase::Waited && long).then_some(ms)
}

/// How long it built and tested, each with its sign.
fn times(t: &Theme, cost: &TargetCost) -> Vec<Vec<Span<'static>>> {
    let part = |phase: Phase, word: &str, ms: u64| {
        vec![
            Span::styled(t.fill(phase), t.phase(phase)),
            Span::raw(format!(" {word} {}", fmt::took(ms))),
        ]
    };
    if cost.status == fastgate_status::outcome::INTERRUPTED && cost.phases.read().is_none() {
        let text = format!("ran {}, then was stopped", fmt::took(cost.wall_ms));
        return vec![vec![Span::raw(text)]];
    }
    if cost.kind != "test" {
        return vec![part(Phase::Tested, "checked", cost.wall_ms)];
    }
    if !lane::timed(cost) {
        let text = format!(
            "took {}, its build and test times are unknown",
            fmt::took(cost.wall_ms)
        );
        return vec![vec![Span::raw(text)]];
    }
    let phases = cost.phases.read();
    let built = phases.and_then(|p| p.build_ms);
    let tested = phases.and_then(|p| p.test_ms);
    [
        shared_wait(cost).map(|ms| part(Phase::Waited, "waited for the shared build", ms)),
        built.map(|ms| part(Phase::Built, "built", ms)),
        tested.map(|ms| part(Phase::Tested, "tested", ms)),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The command that `c` copies now: the failure in view again, else the whole run.
pub(super) fn again(cx: &Cx<'_>, opened: &Opened, width: u16) -> Vec<Line<'static>> {
    let copied = opened.rerun();
    let crate::pages::Copied::Text { text, folder, .. } = &copied else {
        return vec![copied.line(cx, ("Run it again", AGAIN), width)];
    };
    let t = cx.theme;
    let gone = if folder.is_none() {
        "worktree gone, "
    } else {
        ""
    };
    let hint = format!("{gone}{}", crate::widgets::COPIES);
    // The whole key where the line has room for it, a shorter one where only that fits.
    for hint in [hint.clone(), format!("{gone}c copies")] {
        if usize::from(AGAIN) + fmt::cells(text) + 2 + fmt::cells(&hint) <= usize::from(width) {
            let left = crate::widgets::label(
                t,
                "Run it again",
                AGAIN,
                vec![Span::styled(text.clone(), t.bold())],
            );
            return vec![ends(left, Line::from(t.span(Role::Dim, hint)), width)];
        }
    }
    // Too long for its line: the command wraps at its words under its name, because a cut
    // command is one that nobody can read, and the key stands after its end.
    let mut lines = crate::widgets::told(t, "Run it again", text, width, AGAIN);
    for line in &mut lines {
        for span in line.spans.iter_mut().skip(2) {
            span.style = t.bold().patch(span.style);
        }
    }
    match lines.last_mut() {
        Some(last) if last.width() + 2 + fmt::cells(&hint) <= usize::from(width) => {
            last.push_span(Span::raw("  "));
            last.push_span(t.span(Role::Dim, hint));
        }
        _ => lines.push(crate::widgets::label(
            t,
            "",
            AGAIN,
            vec![t.span(Role::Dim, hint)],
        )),
    }
    lines
}

/// The cells of the name of the line that does it again.
const AGAIN: u16 = 14;

/// The failures of the selected target when there is more to say than the first one, which stands
/// at the top: how many there are, for the box's edge, and at most `most` of them, with the one
/// in view among them.
pub(super) fn causes(
    cx: &Cx<'_>,
    opened: &Opened,
    width: u16,
    most: usize,
) -> (Line<'static>, Vec<Line<'static>>) {
    let t = cx.theme;
    let failures = opened.failures();
    let told = |one: &CommandFailure| match &opened.what {
        What::Run(run) => fault::first_failure(run) == Some(one),
        What::Cause(_) => true,
    };
    if failures.len() < 2 && failures.iter().all(|one| told(one)) {
        return (Line::default(), Vec::new());
    }
    let at = opened.failure.unwrap_or(0).min(failures.len() - 1);
    let more_below = |top: usize| failures.len().saturating_sub(top + most);
    let mut room = most;
    let mut top = (at + 1).saturating_sub(room);
    if more_below(top) > 0 {
        // The last line says how many more there are.
        room -= 1;
        top = (at + 1).saturating_sub(room);
    }
    let name = opened
        .targets()
        .get(opened.target)
        .map_or("", |t| t.name)
        .to_owned();
    let count = fmt::count(failures.len() as u64, "cause", "causes");
    let note = Line::from(t.span(Role::Dim, format!("{count} of failure in {name}")));
    let shown = failures.iter().enumerate().skip(top).take(room);
    let mut lines: Vec<Line<'static>> = shown
        .map(|(n, failure)| cause(t, failure, n == at, width))
        .collect();
    let more = failures.len().saturating_sub(top + room);
    if more > 0 {
        let text = format!("  … {more} more below, f goes on");
        lines.push(Line::from(t.span(Role::Dim, text)));
    }
    (note, lines)
}

/// What went wrong, where, and in how many tests.
fn cause(t: &Theme, failure: &CommandFailure, here: bool, width: u16) -> Line<'static> {
    let mark = match here {
        true => t.span(Role::Accent, "▸ "),
        false => Span::raw("  "),
    };
    let place = failure.location.as_deref().map(say::cause::place);
    let tests = match &failure.case_id {
        Some(_) => fmt::count(1 + u64::from(failure.same_cause), "test", "tests"),
        None => String::new(),
    };
    // The end of a path says which file it is, so the cause is what gives way.
    let (sign, none) = match failure.status.as_str() {
        fastgate_status::outcome::NOT_RUN => (t.span(Role::Warn, "! "), ""),
        _ => (t.span(Role::Bad, "✗ "), "no place kept"),
    };
    let place = say::tail(place.unwrap_or(none), usize::from(width / 2));
    let left = Line::from(vec![mark, sign, Span::raw(say::cause::of(failure))]);
    let mut right = Line::from(t.span(Role::Dim, place));
    right.extend(filled(Line::raw(tests), 10, Side::Right).spans);
    ends(left, right, width)
}
