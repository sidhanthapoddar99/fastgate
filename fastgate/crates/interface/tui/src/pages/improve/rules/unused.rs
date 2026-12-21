//! A build folder that no run used for a week.

use super::{Evidence, Saved, Suggestion, Unit};
use crate::cx::Cx;
use crate::fmt;
use crate::pages::disk::folders::{Folder, Idle, folders};

/// A smaller folder is not worth a thought.
const WORTH: u64 = 1_000_000_000;

pub(super) fn all(cx: &Cx<'_>) -> Vec<Suggestion> {
    let Ok(all) = folders(cx) else {
        return Vec::new();
    };
    all.iter()
        .filter(|f| shown(cx, f))
        .filter_map(|f| Some(one(cx, f, f.idle?, f.bytes.filter(|b| *b >= WORTH)?)))
        .collect()
}

/// Whether the filter lets this folder through.
fn shown(cx: &Cx<'_>, f: &Folder) -> bool {
    match &f.project {
        Some(project) => cx.shows(project),
        None => cx.scope.project.is_none(),
    }
}

fn one(cx: &Cx<'_>, f: &Folder, idle: Idle, bytes: u64) -> Suggestion {
    let names = &cx.facts.names;
    let tree = names.worktree(&f.path);
    let project = f.project.as_deref().map(|id| names.project(id));
    let place = project
        .as_ref()
        .map_or_else(|| tree.clone(), |project| format!("{project}, {tree}"));
    let unit = Unit {
        project: f.project.clone().unwrap_or_default(),
        kind: "folder".into(),
        target: f.path.clone(),
    };
    let since = match idle.exact {
        true => format!("last used {} ago", idle.short()),
        false => format!("not used in the {} that are kept", idle.kept()),
    };
    let mut made = Suggestion {
        saves: Saved {
            once: Some(bytes),
            ..Saved::default()
        },
        evidence: Evidence::Strong,
        why: format!(
            "It holds {}, {since}. No run is there now, and none waits for it.",
            fmt::disk(bytes)
        ),
        folder: Some(f.path.clone()),
        careful: Some((
            "Delete only the folders named target in it, not the worktree.",
            "The next run there builds from the start. fastgate does not see builds by hand.",
        )),
        ..Suggestion::new(
            "unused",
            &unit,
            place,
            format!("Delete builds unused for {}", idle.short()),
        )
    };
    made.unit = None;
    made.project = project;
    made.test = tree;
    made.seen = Some(match idle.exact {
        true => format!("unused {}", idle.short()),
        false => format!("unused in {}", idle.kept()),
    });
    made
}
