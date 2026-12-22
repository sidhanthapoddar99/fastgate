//! Where a run's time went: one bar of its five parts, and how long each of them was.

use super::head;
use crate::cx::Cx;
use crate::fmt;
use crate::pages::said::{Said, Tip};
use crate::say;
use crate::theme::{Phase, Role};
use crate::widgets::bar;
use fastgate_status::{CommandParts, CommandRun};
use ratatui::text::{Line, Span};

pub(super) fn lines(cx: &Cx<'_>, run: &CommandRun, width: u16) -> Said {
    let mut said = Said::default();
    let timed = |parts: &&CommandParts| sizes(parts).iter().sum::<u64>() > 0;
    let Some(parts) = run.parts.read().filter(timed) else {
        return said;
    };
    let t = cx.theme;
    let note = format!("{} in all", fmt::took(run.whole_ms));
    said.add(head(cx, "Where the time went".into(), note, width));
    let cells = bar::allot(&sizes(parts), width);
    let mut from = 0;
    let places = Phase::ALL.into_iter().zip(cells).map(|(phase, cells)| {
        let place = from..from + cells;
        from = place.end;
        (place, tip(run, phase, parts))
    });
    let places: Vec<_> = places.filter(|(place, _)| !place.is_empty()).collect();
    said.parts(Line::from(bar::phases(t, parts, width)), places);
    said.add(legend(cx, parts, width));
    said
}

fn sizes(parts: &CommandParts) -> [u64; 5] {
    Phase::ALL.map(|phase| took(parts, phase))
}

fn took(parts: &CommandParts, phase: Phase) -> u64 {
    match phase {
        Phase::Waited => parts.waited_ms,
        Phase::Ready => parts.ready_ms,
        Phase::Built => parts.built_ms,
        Phase::Tested => parts.tested_ms,
        Phase::Finished => parts.finished_ms,
    }
}

/// Each part that took time with its sign and its length, in as many lines as they need.
fn legend(cx: &Cx<'_>, parts: &CommandParts, width: u16) -> Vec<Line<'static>> {
    let t = cx.theme;
    let mut lines = vec![Line::default()];
    for phase in Phase::ALL {
        let ms = took(parts, phase);
        if ms == 0 {
            continue;
        }
        let words = format!(" {} ", phase.words());
        let took = fmt::took(ms);
        let wide = fmt::cells(phase.glyph()) + fmt::cells(&words) + fmt::cells(&took);
        let last = lines.last().map_or(0, Line::width);
        if last > 0 && last + 3 + wide > usize::from(width) {
            lines.push(Line::default());
        }
        let line = lines.last_mut().expect("one line at least");
        if !line.spans.is_empty() {
            line.push_span(Span::raw("   "));
        }
        line.push_span(Span::styled(t.fill(phase), t.phase(phase)));
        line.push_span(t.span(Role::Dim, words));
        line.push_span(Span::raw(took));
    }
    lines
}

/// What the time of a part went into.
pub(crate) fn means(phase: Phase) -> &'static str {
    match phase {
        Phase::Waited => "The run stood in line until the machine had room for it.",
        Phase::Ready => "Before the first target: what changed, and which passes still count.",
        Phase::Built => "Something was building. Tests of another target may have run too.",
        Phase::Tested => "Only tests and checks ran, and nothing was building.",
        Phase::Finished => "After the last target: the report and what is kept of the run.",
    }
}

fn tip(run: &CommandRun, phase: Phase, parts: &CommandParts) -> Tip {
    let ms = took(parts, phase);
    let share = fmt::percent(ms, run.whole_ms);
    let share = share.map_or_else(String::new, |share| format!(", {share} of the run"));
    let held = run.wait_kind.as_deref().and_then(say::wait);
    Tip::new(say::first_up(phase.words()))
        .fact("Took", format!("{}{share}", fmt::took(ms)))
        .maybe(
            "Waited",
            held.filter(|_| phase == Phase::Waited).map(str::to_owned),
        )
        .fact("Means", means(phase))
}

/// The whole run for the mouse over its bar in a list: each part that took time.
pub(crate) fn whole(run: &CommandRun) -> Option<Tip> {
    let parts = run.parts.read()?;
    let mut tip = Tip::new("Where the time went").fact("In all", fmt::took(run.whole_ms));
    for phase in Phase::ALL {
        let ms = took(parts, phase);
        if ms > 0 {
            let share = fmt::percent(ms, run.whole_ms).unwrap_or_default();
            tip = tip.fact(name(phase), format!("{}, {share}", fmt::took(ms)));
        }
    }
    Some(tip)
}

fn name(phase: Phase) -> &'static str {
    match phase {
        Phase::Waited => "Waited",
        Phase::Ready => "Got ready",
        Phase::Built => "Built",
        Phase::Tested => "Tested",
        Phase::Finished => "Finished",
    }
}
