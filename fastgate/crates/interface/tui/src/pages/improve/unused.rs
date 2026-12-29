//! A build folder that no run used for a week.

use super::rows::{Suggestion, Wins};
use crate::cx::Cx;
use crate::fmt;
use crate::pages::disk::folders::{Folder, Idle, folders};
use crate::pages::lists::facts::Fact;
use crate::pages::lists::{Goes, More};
use crate::theme::Role;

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
        None => cx.scope.project().is_none(),
    }
}

fn one(cx: &Cx<'_>, f: &Folder, idle: Idle, bytes: u64) -> Suggestion {
    let names = &cx.facts.names;
    let used = match idle.exact {
        true => format!("{} ago", idle.short()),
        false => format!("not in the {} that are kept", idle.kept()),
    };
    let project = f.project.as_deref().map(|id| names.project(id));
    let place = [Fact::maybe("Project", project)];
    let place = place.into_iter().flatten();
    let place = place.chain([Fact::new("Worktree", names.worktree(&f.path))]);
    Suggestion {
        key: format!("improve:unused:{}", f.path),
        title: format!(
            "{}: delete its builds, unused for {}",
            names.worktree(&f.path),
            idle.short()
        ),
        name: format!(
            "Delete the builds in {}, unused for {}",
            names.worktree(&f.path),
            idle.short()
        ),
        project: f.project.clone(),
        about: names.worktree(&f.path),
        wins: Wins::Bytes(bytes),
        sure: None,
        open: true,
        state: None,
        aside: false,
        followed: None,
        ways: Default::default(),
        parts: Vec::new(),
        facts: vec![
            place.collect(),
            vec![
                Fact::new("Frees", format!("{} once", fmt::disk(bytes))),
                Fact::new("Last used", used),
            ],
            vec![
                Fact::new("Careful", CAREFUL).colour(Role::Warn),
                Fact::new("Then", "The next run there builds from the start."),
                Fact::new("Not known", "Builds that somebody made there by hand."),
            ],
        ],
        more: More {
            name: "Folder",
            text: f.path.clone(),
            folder: None,
            note: Some(CAREFUL.into()),
        },
        goes: Goes::Nowhere,
    }
}

const CAREFUL: &str = "Delete only the folders named target in it, not the worktree.";
