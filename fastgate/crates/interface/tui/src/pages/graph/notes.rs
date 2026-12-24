//! What stands under the picture in words: the passes of an earlier run, what set the end, and
//! what the run did not record, which is never drawn as if it were known.

use super::Sheet;
use crate::cx::Cx;
use crate::fmt;
use crate::model::graph::{Column, Graph, Last, Node, State, Wait};
use crate::say::list;
use crate::theme::Role;
use crate::widgets::wrapped;
use ratatui::text::{Line, Span};

/// The waits for a build that have a line of their own.
const WAITS: usize = 3;

/// In `rows` lines with the picture. The waits have fewer lines where all of this would take more
/// than a third of them.
pub(super) fn lines(cx: &Cx<'_>, graph: &Graph, (width, rows): (u16, usize)) -> Vec<Line<'static>> {
    let most = graph.waits.len().min(WAITS);
    let fits = (1..=most).rev().find_map(|waits| {
        let lines = with(cx, graph, width, waits);
        (waits == 1 || lines.len() * 3 <= rows).then_some(lines)
    });
    fits.unwrap_or_else(|| with(cx, graph, width, 0))
}

fn with(cx: &Cx<'_>, graph: &Graph, width: u16, waits: usize) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if !graph.outside.is_empty() {
        let (sign, ..) = State::Failed.look();
        let text = format!(
            "{sign} None of these, but it failed: {}",
            list(&graph.outside)
        );
        lines.extend(wrapped(cx.theme, Role::Bad, &text, width));
    }
    if let Some(last) = graph.last {
        lines.extend(wrapped(cx.theme, Role::Text, &ended(graph, last), width));
    }
    for text in waited(graph, waits).into_iter().chain(said(graph)) {
        lines.extend(wrapped(cx.theme, Role::Dim, &text, width));
    }
    lines
}

/// What set the end of the run, and what that needed.
fn ended(graph: &Graph, last: Last) -> String {
    let name = &graph.nodes[last.node].name;
    let sign = super::label::LAST;
    if let Some(chain) = &graph.chain {
        return format!("{sign} {chain} set the end");
    }
    match last.after {
        Some(script) => format!(
            "{sign} {name} ended last, and it started once {} was done",
            graph.nodes[script].name
        ),
        None => format!("{sign} {name} ended last"),
    }
}

/// The `most` longest waits for the build of another target. The last line counts the others.
fn waited(graph: &Graph, most: usize) -> Vec<String> {
    let line = |wait: &Wait| {
        let (target, took, maker) = (&wait.target, fmt::took(wait.ms), &wait.maker);
        format!("{target} waited {took} for the build that {maker} made")
    };
    let lines = graph.waits.iter().take(most).map(line);
    let mut lines: Vec<String> = lines.collect();
    let more = graph.waits.len().saturating_sub(most);
    if let Some(last) = lines.last_mut().filter(|_| more > 0) {
        last.push_str(&format!(", and {} more waited", fmt::number(more as u64)));
    }
    lines
}

fn said(graph: &Graph) -> Vec<String> {
    let targets = || graph.nodes.iter().filter(|n| n.column == Column::Tests);
    let has_scripts = graph.nodes.iter().any(|n| n.column == Column::Scripts);
    let mut said = Vec::new();
    if let Some(ms) = graph.folder_wait_ms {
        let took = fmt::took(ms);
        said.push(format!(
            "It waited {took} for a free build folder before it queued"
        ));
    }
    if graph.goes_on {
        if !has_scripts && targets().all(|n| n.needs.is_none()) {
            said.push("None of its targets says that it needs a script".into());
        }
        return said;
    }
    let unknown = targets().filter(|n| n.needs.is_none());
    let unknown: Vec<String> = unknown.map(|n| n.name.clone()).collect();
    match unknown.len() {
        0 if !has_scripts => said.push("Nothing in it needed a script".into()),
        0 => {}
        n if n == targets().count() => said.push("What its targets needed is not recorded".into()),
        1..=3 => said.push(format!("What {} needed is not recorded", list(&unknown))),
        n => said.push(format!("What {n} of its targets needed is not recorded")),
    }
    let ran = |n: &Node| n.state != State::Reused && n.ms.is_some();
    if !graph.knows_builds && targets().any(ran) {
        said.push("Builds are not recorded one by one: each is in the time of its target".into());
    }
    said
}

/// `= 7 reused: api, web …  z shows each`.
pub(super) fn reused(sheet: &Sheet<'_>, width: usize) -> Line<'static> {
    let t = sheet.cx.theme;
    let (sign, word, role) = State::Reused.look();
    let nodes = &sheet.folded.reused;
    let names: Vec<&str> = (nodes.iter())
        .map(|at| sheet.graph.nodes[*at].name.as_str())
        .collect();
    let count = format!(" {} {word}: ", fmt::number(nodes.len() as u64));
    let key = "  z shows each";
    let room = width.saturating_sub(2 + fmt::cells(&count) + fmt::cells(key));
    Line::from(vec![
        Span::raw(" "),
        t.span(role, sign),
        Span::raw(count),
        t.span(Role::Dim, fmt::fit(&names.join(", "), room)),
        t.span(Role::Dim, key),
    ])
}
