//! Tests that lie or run outside their boundary. An old target could test any file from any folder.
//! In the new form a boundary owns its tests, and its `root` is a folder of the project.

use super::top::code;
use crate::config::form::facts::Facts;
use crate::config::form::yaml::{Comment, Item, Map, Yaml};
use crate::config::migrate::form::draft::Draft;
use crate::config::migrate::form::note::NoteKind;
use crate::config::migrate::form::plan::cover::{Globs, original};
use crate::config::migrate::form::plan::role::by_name;
use crate::config::migrate::form::plan::{Member, Plan, Planned};
use std::collections::BTreeSet;

pub(super) fn write(draft: &mut Draft<'_>, plan: &Plan<'_>, pages: &mut [Map]) {
    let old = draft.old;
    let facts = Facts::new(&old.root);
    for (boundary, page) in plan.boundaries.iter().zip(pages) {
        copies(draft, boundary, page);
        tests(draft, (boundary, &facts), page);
    }
}

/// A recipe may copy the code to another folder, where its tests run. That folder is the `root` of
/// the groups, and the boundary's `root` is where the code lies.
fn copies(draft: &mut Draft<'_>, boundary: &Planned<'_>, page: &mut Map) {
    let found = match page.get("root") {
        Some(Yaml::Text(root)) => original(&draft.old.paths, root).map(|own| (root.clone(), own)),
        Some(Yaml::List(roots)) => {
            let mut roots = roots.clone();
            for root in &mut roots {
                if let Yaml::Text(text) = &mut root.value
                    && let Some(own) = original(&draft.old.paths, text)
                {
                    *text = own;
                }
            }
            page.put("root", Yaml::List(roots));
            None
        }
        _ => None,
    };
    let Some((copy, own)) = found else {
        return;
    };
    page.put("root", own.as_str());
    let member = boundary.members.iter().find(|member| !member.custom);
    let Some(member) = member else {
        return;
    };
    if page.get("test").is_none() {
        page.put("test", Map::open());
    }
    if let Some(groups) = page.map_mut("test") {
        if groups.is_empty() {
            groups.put(&member.name, Map::open());
        }
        for group in &mut groups.fields {
            if let Yaml::Map(group) = &mut group.value
                && group.get("root").is_none()
            {
                group.put("root", copy.as_str());
                group.sort(&super::GROUP);
            }
        }
    }
    let text = format!("the tests run in `{copy}`, which a recipe makes from `{own}`");
    draft.note(NoteKind::Changed, &member.target.source, text);
}

/// A boundary's group takes only files that the boundary owns, so it owns its tests from now on.
/// Another boundary may own the same files.
fn tests(draft: &mut Draft<'_>, (boundary, facts): (&Planned<'_>, &Facts<'_>), page: &mut Map) {
    let Some(Yaml::List(mut own)) = page.get("paths").cloned() else {
        return;
    };
    for member in boundary.members.iter().filter(|member| !member.custom) {
        let group = page
            .map_mut("test")
            .and_then(|groups| groups.map_mut(&member.name));
        let files = match group.and_then(|group| group.get("files").cloned()) {
            Some(Yaml::List(files)) => words(&files),
            _ => Vec::new(),
        };
        let foreign = foreign((draft, facts), member, &files, &words(&own));
        if foreign.is_empty() {
            continue;
        }
        let mut comment = Comment {
            above: vec![format!("Tests of the group `{}`", member.name)],
            beside: None,
        };
        for glob in &foreign {
            own.push(Item {
                value: Yaml::Text(glob.clone()),
                comment: std::mem::take(&mut comment),
            });
        }
        let named: Vec<_> = foreign.iter().map(|glob| format!("`{glob}`")).collect();
        let text = format!(
            "{} stands in `paths` of `{}` too, because a boundary owns the tests of its groups",
            named.join(", "),
            boundary.name
        );
        draft.note(NoteKind::Changed, &member.target.source, text);
    }
    page.put("paths", Yaml::List(own));
}

/// What the group tests beyond the boundary's files: its own globs that reach other files, or the
/// tests that the tool found by itself in the folder where it started.
fn foreign(
    (draft, facts): (&Draft<'_>, &Facts<'_>),
    member: &Member<'_>,
    files: &[String],
    own: &[String],
) -> BTreeSet<String> {
    let def = &member.target.value;
    let start = code(draft.old, def);
    let start = original(&draft.old.paths, &start).unwrap_or(start);
    let chosen = match files {
        [] => Globs::new([start.as_str()]),
        files => Globs::new(files.iter().map(String::as_str)),
    };
    let owned = Globs::new(own.iter().map(String::as_str));
    let paths = draft.old.paths.iter();
    let paths = paths.filter(|path| chosen.holds(path) && !owned.holds(path));
    if files.is_empty() {
        return paths
            .filter(|path| by_name(def.runner) && facts.takes(def.runner, path))
            .cloned()
            .collect();
    }
    let each: Vec<_> = files
        .iter()
        .map(|glob| (glob, Globs::new([glob.as_str()])))
        .collect();
    let by = paths.filter_map(|path| each.iter().find(|(_, one)| one.holds(path)));
    by.map(|(glob, _)| (*glob).clone()).collect()
}

fn words(items: &[Item]) -> Vec<String> {
    let texts = items.iter().filter_map(|item| match &item.value {
        Yaml::Text(text) => Some(text.clone()),
        _ => None,
    });
    texts.collect()
}
