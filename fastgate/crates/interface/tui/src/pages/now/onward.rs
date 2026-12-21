//! What Enter does on a row: it opens a run that ended. A run that goes on leads to the earlier
//! ones like it, and never to a page with no row.

use super::Row;
use crate::app::listing::listed;
use crate::cx::Cx;
use crate::model::totals::Scope;
use crate::pages::{Enter, Page, runs};
use fastgate_status::CommandRun;

pub(super) fn enter(cx: &Cx<'_>, row: Row<'_>) -> Enter {
    match row {
        Row::Run(r) => earlier(cx, &r.project, &r.target),
        Row::Wait(w) => earlier(cx, &w.project, &w.target),
        Row::Ended(r) => Enter::Run(r.id.clone()),
        Row::Unread(_) => Enter::Nothing,
    }
}

/// The runs of this target, else all runs of its project, else nothing.
fn earlier(cx: &Cx<'_>, project: &str, label: &str) -> Enter {
    let scope = Scope {
        project: Some(project.to_owned()),
        range: cx.scope.range,
        look: cx.scope.look,
        narrowed: cx.scope.narrowed,
    };
    // The page itself says which rows it would have, so the two cannot disagree.
    let (there, _) = runs::model(&Cx {
        scope: &scope,
        ..*cx
    });
    let rows = |find: &str| listed(&there.items, None, find).len();
    if rows("") == 0 {
        return Enter::Nothing;
    }
    // A step, such as `web · prepare`, has the runs of its target.
    let target = label.split(" · ").next().unwrap_or(label);
    let ran = |r: &CommandRun| r.project == project && has(r, target);
    let found = cx.commands().is_ok_and(|c| c.runs.iter().any(ran));
    if found && rows(target) > 0 {
        return Enter::Go {
            page: Page::Runs,
            project: Some(project.to_owned()),
            find: target.to_owned(),
            row: None,
        };
    }
    // `several targets` and `3 targets` are no name of a target.
    let why = (!target.contains(' ')).then(|| {
        let project = cx.facts.names.project(project);
        format!("No finished run of {target} is listed. These are the other runs of {project}.")
    });
    Enter::Runs {
        project: project.to_owned(),
        why,
    }
}

/// Whether the target, or the command of this name, was part of the run.
fn has(r: &CommandRun, target: &str) -> bool {
    r.command == target
        || r.targets.iter().any(|t| t.target == target)
        || r.reused.iter().any(|t| t.target == target)
}
