//! The list of runs as the store reads it, in windows: what the page asks for, and whether the
//! window that came answers the list on the screen.

use crate::copy::same_worktree;
use crate::cx::Cx;
use crate::pages::Sort;
use fastgate_status::{RunWindow, RunsAnchor, RunsAsk, RunsBy};
use std::path::Path;

/// How many runs are read on each side of the one a window stands about. A screen of rows is
/// well inside it, so a page or a turn of the wheel never leaves the runs read.
pub(crate) const AROUND: usize = 100;
/// A selected row this close to the edge of the runs read asks for the runs past it.
pub(crate) const NEAR: usize = 30;

/// The page's orders, which the store sorts every run of the list by.
pub(super) const SORTS: &[Sort] = &[
    Sort::down("Started"),
    Sort::down("Whole time"),
    Sort::down("Wrote"),
];
const BY: [RunsBy; 3] = [RunsBy::Started, RunsBy::Whole, RunsBy::Wrote];

/// The list the page shows, about its top: `sort` and `find` as the page's state holds them.
pub(crate) fn ask(cx: &Cx<'_>, sort: usize, find: &str) -> RunsAsk {
    let chosen = sort
        .checked_sub(1)
        .and_then(|at| Some((*BY.get(at)?, SORTS.get(at)?)));
    let (by, largest_first) =
        chosen.map_or((RunsBy::Started, true), |(by, s)| (by, s.largest_first));
    RunsAsk {
        project: cx.scope.project().map(str::to_owned),
        since_ms: cx.facts.time.since(cx.range().window().to),
        by,
        largest_first,
        find: words(cx, find),
        anchor: RunsAnchor::Top,
        around: AROUND,
        narrowed: cx.scope.narrowed,
        without: cx.facts.aside.hidden().cloned().collect(),
    }
}

/// Whether two asks are for the same list, wherever they stand in it.
pub(crate) fn same_list(a: &RunsAsk, b: &RunsAsk) -> bool {
    let top = |ask: &RunsAsk| RunsAsk {
        anchor: RunsAnchor::Top,
        ..ask.clone()
    };
    top(a) == top(b)
}

/// The window the document holds, when it is of the list the view last asked for.
pub(crate) fn current<'a>(cx: &Cx<'a>) -> Option<&'a RunWindow> {
    let window: &RunWindow = cx.doc.runs_window.as_ref()?.read()?;
    let asked = cx.runs_asked?;
    same_list(&window.asked, asked).then_some(window)
}

/// Whether the list on the screen is the one of this project and these words.
pub(super) fn lists(cx: &Cx<'_>, project: Option<&str>, find: &str) -> bool {
    let list =
        |asked: &RunsAsk| asked.project.as_deref() == project && asked.find == words(cx, find);
    cx.runs_asked.is_some_and(list)
}

/// Each word to find, with the worktrees it names by a word the store does not keep: `main` for
/// a project's main checkout, and `here` for the one the view was opened in.
fn words(cx: &Cx<'_>, find: &str) -> Vec<(String, Vec<String>)> {
    let find = find.to_lowercase();
    find.split_whitespace()
        .map(|word| {
            let mut trees: Vec<String> = Vec::new();
            if "main".contains(word) {
                trees.extend(cx.facts.names.mains().map(str::to_owned));
            }
            if "here".contains(word) {
                trees.extend(here(&cx.doc.folder));
            }
            (word.to_owned(), trees)
        })
        .collect()
}

/// Every folder whose runs are those of the worktree `folder` stands in.
fn here(folder: &Path) -> Vec<String> {
    folder
        .ancestors()
        .filter(|tree| same_worktree(tree, folder))
        .map(|tree| tree.to_string_lossy().into_owned())
        .collect()
}
