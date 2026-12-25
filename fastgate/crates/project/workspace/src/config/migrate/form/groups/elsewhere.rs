//! Tests that lie or run outside their boundary. An old target could test any file from any folder.
//! In the new form a boundary owns its tests, and its `root` is a folder of the project.

use crate::config::form::yaml::{Comment, Item, Map, Yaml};
use crate::config::migrate::form::draft::Draft;
use crate::config::migrate::form::note::NoteKind;
use crate::config::migrate::form::plan::cover::{Globs, inside};
use crate::config::migrate::form::plan::{Plan, Planned};
use std::collections::BTreeSet;

pub(super) fn write(draft: &mut Draft<'_>, plan: &Plan<'_>, pages: &mut [Map]) {
    for (boundary, page) in plan.boundaries.iter().zip(pages) {
        copies(draft, boundary, page);
        tests(draft, boundary, page);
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

/// The folder of the project that `copy` is a copy of: no file of the project lies in `copy`, and
/// the end of its name is a folder with files.
fn original(paths: &[String], copy: &str) -> Option<String> {
    let there = |folder: &str| {
        paths
            .iter()
            .any(|path| path != folder && inside(path, folder))
    };
    if there(copy) {
        return None;
    }
    let ends = copy.match_indices('/').map(|(at, _)| &copy[at + 1..]);
    ends.into_iter().find(|end| there(end)).map(str::to_owned)
}

/// A boundary's group takes only files that the boundary owns, so it owns its tests from now on.
/// Another boundary may own the same files.
fn tests(draft: &mut Draft<'_>, boundary: &Planned<'_>, page: &mut Map) {
    let Some(Yaml::Map(groups)) = page.get("test") else {
        return;
    };
    let lists = groups.fields.iter().filter_map(|group| match &group.value {
        Yaml::Map(map) => match map.get("files") {
            Some(Yaml::List(files)) => Some((group.key.clone(), words(files))),
            _ => None,
        },
        _ => None,
    });
    let lists: Vec<_> = lists.collect();
    let Some(Yaml::List(own)) = page.get("paths") else {
        return;
    };
    let mut own = own.clone();
    for (group, files) in lists {
        let chosen = Globs::new(files.iter().map(String::as_str));
        let owned = words(&own);
        let owned = Globs::new(owned.iter().map(String::as_str));
        let mut foreign = BTreeSet::new();
        for path in draft
            .old
            .paths
            .iter()
            .filter(|path| chosen.holds(path) && !owned.holds(path))
        {
            let by = files
                .iter()
                .find(|glob| Globs::new([glob.as_str()]).holds(path));
            foreign.extend(by.cloned());
        }
        if foreign.is_empty() {
            continue;
        }
        let mut comment = Comment {
            above: vec![format!("Tests of the group `{group}`")],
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
        let member = boundary.members.iter().find(|member| member.name == group);
        let source = member.map_or(&boundary.def.source, |member| &member.target.source);
        draft.note(NoteKind::Changed, source, text);
    }
    page.put("paths", Yaml::List(own));
}

fn words(items: &[Item]) -> Vec<String> {
    let texts = items.iter().filter_map(|item| match &item.value {
        Yaml::Text(text) => Some(text.clone()),
        _ => None,
    });
    texts.collect()
}
