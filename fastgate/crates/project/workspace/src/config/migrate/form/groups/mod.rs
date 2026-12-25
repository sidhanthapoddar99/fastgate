//! `test` and `custom` of the boundaries: one leaf for each old target that ran tests or a command.

mod choice;
mod common;
mod custom;
mod elsewhere;
mod reads;
mod suite;
mod top;
mod waits;
mod wide;

use super::draft::Draft;
use super::languages::Languages;
use super::note::NoteKind;
use super::plan::role::{Role, role};
use super::plan::{Member, Plan};
use crate::config::form::yaml::Comment;
use crate::config::form::yaml::{Field, Map, Yaml};
use std::collections::BTreeMap;
pub(super) use top::boundary;
pub(super) use waits::{Served, Waits};

/// One group of tests or command, with the values that may move to a wider place.
pub(super) struct Leaf {
    /// The boundary's place in the plan.
    pub at: usize,
    pub name: String,
    /// The old target.
    pub old: String,
    pub custom: bool,
    /// What always stands in the leaf itself.
    pub map: Map,
    /// `when`, `limit`, `case-limit`, `parallel`, `reuse` and `wrap`: what holds for this leaf,
    /// whether an old file said it or not.
    pub values: BTreeMap<&'static str, Yaml>,
    /// What the language's file may say for all of its groups.
    pub choices: BTreeMap<&'static str, Yaml>,
    pub env: Vec<Field>,
    /// The comment above the old target.
    pub comment: Comment,
}

/// The order of a boundary's keys, as in the samples.
pub(super) const BOUNDARY: [&str; 22] = [
    "description",
    "paths",
    "uses",
    "language",
    "platform",
    "root",
    "recipes",
    "resources",
    "reads",
    "env",
    "wrap",
    "when",
    "limit",
    "case-limit",
    "parallel",
    "reuse",
    "target-dir",
    "lint",
    "format",
    "typecheck",
    "test",
    "custom",
];

/// The order of a group's keys, as in the samples.
const GROUP: [&str; 32] = [
    "description",
    "when",
    "packages",
    "features",
    "programs",
    "files",
    "tool",
    "project",
    "only",
    "except",
    "ignored",
    "recipes",
    "resources",
    "after",
    "reads",
    "looks",
    "writes",
    "request",
    "env",
    "args",
    "flags",
    "container-images",
    "root",
    "wrap",
    "limit",
    "case-limit",
    "parallel",
    "reuse",
    "build-type",
    "target-dir",
    "runtime",
    "bunfig",
];

const CUSTOM: [&str; 22] = [
    "description",
    "type",
    "run",
    "each",
    "report",
    "when",
    "recipes",
    "resources",
    "after",
    "reads",
    "looks",
    "writes",
    "request",
    "env",
    "args",
    "container-images",
    "root",
    "wrap",
    "limit",
    "case-limit",
    "parallel",
    "reuse",
];

/// Writes `test` and `custom` into the boundaries' `pages`, and what most of them share into the
/// wider places. Gives back `checks:` of the project.
pub(super) fn write(
    draft: &mut Draft<'_>,
    plan: &Plan<'_>,
    waits: &Waits,
    pages: &mut [Map],
    languages: &mut Languages,
) -> Map {
    orders(draft, plan);
    let mut leaves = Vec::new();
    for (at, boundary) in plan.boundaries.iter().enumerate() {
        for member in &boundary.members {
            leaves.push(leaf(draft, plan, waits, at, member));
        }
    }
    reads::add(draft, plan, &mut leaves, languages);
    choice::write(draft, plan, &mut leaves, languages);
    let checks = wide::write(draft, plan, &mut leaves, pages, languages);
    for leaf in leaves {
        put(plan, pages, leaf);
    }
    for (boundary, page) in plan.boundaries.iter().zip(pages.iter_mut()) {
        // Without `test`, all tests of the boundary would be one group.
        if boundary.language.is_some() && !boundary.has_tests() {
            page.put("test", Map::default());
        }
    }
    elsewhere::write(draft, plan, pages);
    checks
}

fn leaf(
    draft: &mut Draft<'_>,
    plan: &Plan<'_>,
    waits: &Waits,
    at: usize,
    member: &Member<'_>,
) -> Leaf {
    let boundary = &plan.boundaries[at];
    let mut leaf = Leaf {
        at,
        name: member.name.clone(),
        old: member.old.to_owned(),
        custom: member.custom,
        map: Map::open(),
        values: BTreeMap::new(),
        choices: BTreeMap::new(),
        env: Vec::new(),
        comment: Comment::default(),
    };
    common::write(draft, boundary, member, &mut leaf);
    if member.custom {
        custom::write(draft, member, &mut leaf);
    } else {
        suite::write(draft, boundary, member, &mut leaf);
    }
    waits::write(draft, waits, member, &mut leaf);
    draft.names.insert(
        member.old.to_owned(),
        vec![format!("{}.{}", boundary.name, member.name)],
    );
    leaf
}

/// Names what the old `parts` targets became, before a leaf asks for its order.
fn orders(draft: &mut Draft<'_>, plan: &Plan<'_>) {
    for (name, target) in &draft.old.project.target {
        let source = &target.source;
        match role(&target.value) {
            Role::Parts => {
                let parts = target.value.parts.iter().flat_map(|parts| &parts.value);
                let new = parts.filter_map(|part| waits::place(plan, &part.value));
                let new: Vec<String> = new.collect();
                let text = format!("goes: type `fastgate run {}`", umbrella(plan, &new));
                draft.names.insert(name.clone(), new);
                draft.note(NoteKind::Changed, source, text);
            }
            Role::Nothing => {
                draft.names.insert(name.clone(), Vec::new());
                draft.note(
                    NoteKind::ByHand,
                    source,
                    "fastgate has no place for Unity tests",
                );
            }
            _ => {}
        }
    }
}

/// The words that run all of `names`: a boundary's name where they are all that it has.
fn umbrella(plan: &Plan<'_>, names: &[String]) -> String {
    let whole = plan.boundaries.iter().find(|boundary| {
        let all = boundary
            .members
            .iter()
            .map(|member| format!("{}.{}", boundary.name, member.name));
        boundary.members.len() == names.len() && all.into_iter().all(|name| names.contains(&name))
    });
    whole.map_or_else(|| names.join(" "), |boundary| boundary.name.clone())
}

fn put(plan: &Plan<'_>, pages: &mut [Map], mut leaf: Leaf) {
    let page = &mut pages[leaf.at];
    let boundary = &plan.boundaries[leaf.at];
    let alone = boundary
        .members
        .iter()
        .filter(|member| !member.custom)
        .count()
        == 1;
    if !leaf.custom
        && alone
        && leaf.name == "unit"
        && leaf.map.is_empty()
        && leaf.comment.is_empty()
    {
        return;
    }
    let (key, order): (_, &[&str]) = if leaf.custom {
        ("custom", &CUSTOM)
    } else {
        ("test", &GROUP)
    };
    leaf.map.sort(order);
    if page.get(key).is_none() {
        page.put(key, Map::open());
    }
    if let Some(all) = page.map_mut(key) {
        all.put_with(&leaf.name, leaf.map, leaf.comment);
    }
}
