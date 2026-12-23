//! What the list cannot say of the selected run: why it failed, how its time compares with the
//! usual one, and the command that does it again.

use super::row::Row;
use super::row::Set;
use crate::cx::Cx;
use crate::fmt;
use crate::model::runs::silent;
use crate::pages::opened::{fault, words};
use crate::pages::ran;
use crate::pages::said::Said;
use crate::pages::which::{self, Which};
use crate::pages::{Copied, Detail, Room};
use crate::say;
use crate::theme::Role;
use crate::widgets::details::timed;
use crate::widgets::{ends, label, under, wrapped};
use fastgate_status::CommandRun;
use ratatui::text::{Line, Span};

/// The column of the names in front of the facts.
pub(super) const NAME: u16 = 13;

/// `old`: as in [`super::row::set`], so the detail says what the list beside it leaves out.
pub(super) fn detail(
    cx: &Cx<'_>,
    row: &Row,
    run: &CommandRun,
    (old, room): (bool, Room),
) -> Detail {
    let t = cx.theme;
    let set = super::row::set(cx, old);
    let beside = super::row::told(cx, row, run, (set, room.width));
    let which = Which {
        run_id: run.short_id.as_deref(),
        project: &run.project,
        worktree: &run.worktree,
        started_ms: Some(run.started_ms),
        by: &run.started_by,
        fastgate: Some(&run.fastgate),
    };
    let facts = which::lines(cx, &which, (room.width, NAME));
    let mut judged = took(cx, row, run, room.width);
    judged.extend(why(cx, run, room.width));
    let lines = which::first(facts, judged, room.rows);
    let again = Copied::run(run, None).block_in(cx, "Run it again", room);
    if room.scrolls() {
        // The bar, its signs and what the run wrote stand below in full. One that was stopped
        // kept none of its parts, so it has only the short form.
        let reused = match silent(run) {
            Some(_) => beside,
            None => super::row::told_reused(cx, run, room.width),
        };
        let mut said = Said::default();
        said.add(lines.into_iter().chain(reused).chain(again));
        said.join(ran::did(cx, run, (room.width, NAME)));
        return Detail::said(result(cx, run), said);
    }
    // The list's bars have their signs here, last, so they give way first.
    let signs = match set {
        Set::Few | Set::Bare => Vec::new(),
        _ if run.parts.read().is_none() => Vec::new(),
        _ => {
            let legend = super::row::legend(cx, room.width.saturating_sub(NAME));
            legend
                .into_iter()
                .enumerate()
                .map(|(at, l)| label(t, if at == 0 { "Bars" } else { "" }, NAME, l.spans))
                .collect()
        }
    };
    let lines = lines.into_iter().chain(beside).chain(again).chain(signs);
    Detail::details(
        result(cx, run),
        lines.take(usize::from(room.rows)).collect(),
    )
}

/// How long it took, failed or not, held against its usual time in the colour of its pace.
fn took(cx: &Cx<'_>, row: &Row, run: &CommandRun, width: u16) -> Vec<Line<'static>> {
    let t = cx.theme;
    let took = fmt::took(run.whole_ms);
    // A stopped run with no usual time has nothing to be held against, and says nothing of it.
    let against =
        match run.result == fastgate_status::outcome::INTERRUPTED && row.usual_ms.is_none() {
            true => None,
            false => Some(say::usual::paced(run, row.usual_ms)),
        };
    let lines = timed(t, &took, against, width - NAME);
    under(t, ("Time", NAME), lines)
}

/// What broke, or after how long it was stopped. Nothing for a run that passed.
fn result(cx: &Cx<'_>, run: &CommandRun) -> Line<'static> {
    let (role, text) = match fault::broke(run) {
        Some(broke) if run.result == fastgate_status::outcome::NOT_RUN => {
            (Role::Warn, format!("! {broke}"))
        }
        Some(broke) => (Role::Bad, format!("✗ {broke}")),
        None if run.result == fastgate_status::outcome::INTERRUPTED => (
            Role::Dim,
            format!("– stopped after {}", fmt::took(run.whole_ms)),
        ),
        _ => return Line::default(),
    };
    Line::from(cx.theme.span(role, text))
}

/// What broke first and where, or what is not known of a run that was stopped too early. Words
/// that do not fit one line go on under it, so none is cut.
fn why(cx: &Cx<'_>, run: &CommandRun, width: u16) -> Vec<Line<'static>> {
    let t = cx.theme;
    let cells = width.saturating_sub(NAME);
    if let Some(silent) = silent(run) {
        let said = words::stopped(run, silent);
        let missing = words::missing(run, silent);
        let text = missing.map_or_else(|| said.clone(), |what| format!("{said}, so {what}"));
        return under(
            t,
            ("Why", NAME),
            wrapped(t, Role::Text, &format!("{text}."), cells),
        );
    }
    let Some(first) = fault::first_failure(run) else {
        return Vec::new();
    };
    let place = first.location.as_deref().map(say::cause::place);
    // What never ran has no line of code that failed.
    let none = match first.status.as_str() {
        fastgate_status::outcome::NOT_RUN => "",
        _ => "no file or line was kept",
    };
    let place = place.unwrap_or(none);
    let cause = say::cause::of(first);
    // Both on one line where they fit, with a space of two between them.
    if fmt::cells(&cause) + fmt::cells(place) + 2 <= usize::from(cells) {
        let cause = label(t, "Why", NAME, vec![Span::raw(cause)]);
        let place = Line::from(Span::styled(place.to_owned(), t.bold()));
        return vec![ends(cause, place, width)];
    }
    let mut lines = under(t, ("Why", NAME), wrapped(t, Role::Text, &cause, cells));
    let place = Span::styled(say::tail(place, usize::from(cells)), t.bold());
    lines.push(label(t, "", NAME, vec![place]));
    lines
}
