//! What a group waits for: recipes and services. The parts of an old `parts` target ran side by
//! side, so none waits for another.

use super::Leaf;
use crate::config::de::Sourced;
use crate::config::form::yaml::{Comment, Field, Map, Yaml};
use crate::config::keys::target::Runner;
use crate::config::migrate::form::draft::Draft;
use crate::config::migrate::form::note::NoteKind;
use crate::config::migrate::form::plan::{Member, Plan};
use std::collections::BTreeMap;

/// How the tests of an old database table or resource use its service.
#[derive(Debug, Clone, Default)]
pub(in crate::config::migrate::form) struct Served {
    /// `database.postgres`.
    pub service: String,
    /// The variables of the tests, from what the service exports.
    pub env: Vec<(String, String)>,
    /// Fewer tests at once than the service allows.
    pub at_once: Option<u32>,
    /// The service has a `refresh`.
    pub fresh: bool,
}

/// The new places of steps, database tables and resources, by their old names.
#[derive(Debug, Default)]
pub(in crate::config::migrate::form) struct Waits {
    /// A recipe or one of its blocks.
    pub steps: BTreeMap<String, String>,
    /// Each recipe with the number of its blocks.
    pub blocks: BTreeMap<String, usize>,
    pub databases: BTreeMap<String, Served>,
    pub resources: BTreeMap<String, Served>,
}

/// The new name of an old target: `boundary.group`.
pub(super) fn place(plan: &Plan<'_>, target: &str) -> Option<String> {
    plan.boundaries.iter().find_map(|boundary| {
        let member = boundary
            .members
            .iter()
            .find(|member| member.old == target)?;
        Some(format!("{}.{}", boundary.name, member.name))
    })
}

pub(super) fn write(draft: &mut Draft<'_>, waits: &Waits, member: &Member<'_>, leaf: &mut Leaf) {
    let recipes = recipes(draft, waits, member);
    draft.put(
        &mut leaf.map,
        "recipes",
        recipes,
        &["target", member.old, "needs"],
    );
    resources(draft, waits, member, leaf);
}

/// The recipes of the steps that the target needed, and those of its `parts` parent.
fn recipes(draft: &mut Draft<'_>, waits: &Waits, member: &Member<'_>) -> Vec<String> {
    let old = draft.old;
    let parents = parents(draft, member.old);
    let wide = parents
        .iter()
        .flat_map(|parent| &old.project.target[*parent].value.needs);
    let needs = member.target.value.needs.iter().chain(wide);
    waits.recipes(draft, needs)
}

impl Waits {
    /// The recipes that took the place of these steps.
    pub(in crate::config::migrate::form) fn recipes<'a>(
        &self,
        draft: &mut Draft<'_>,
        steps: impl Iterator<Item = &'a Sourced<String>>,
    ) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for step in steps {
            match self.steps.get(&step.value) {
                Some(new) if names.contains(new) => {}
                Some(new) => names.push(new.clone()),
                None => {
                    let text = "no `[step]` has this name; write it in `recipes`";
                    draft.note(NoteKind::ByHand, &step.source, text);
                }
            }
        }
        whole(&names, &self.blocks)
    }
}

/// `engine` in place of all of its blocks.
fn whole(names: &[String], blocks: &BTreeMap<String, usize>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let file = |name: &str| name.split('.').next().unwrap_or(name).to_owned();
    for name in names {
        let recipe = file(name);
        let used = names.iter().filter(|other| file(other) == recipe).count();
        let all = blocks.get(&recipe) == Some(&used);
        let name = if all { recipe } else { name.clone() };
        if !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

fn resources(draft: &mut Draft<'_>, waits: &Waits, member: &Member<'_>, leaf: &mut Leaf) {
    let def = &member.target.value;
    let database = def
        .database
        .iter()
        .filter_map(|name| waits.databases.get(&name.value));
    let named = def.resources.iter().flatten();
    let named = named.filter_map(|name| waits.resources.get(&name.value));
    // A Rust test and a file of `each` are a program each, so each one can have its own copy.
    let each = def.runner == Runner::Rust || def.per_file.is_some();
    let mut list: Vec<Yaml> = Vec::new();
    for served in database.chain(named) {
        list.push(entry(served, each));
        for (name, value) in &served.env {
            leaf.env.retain(|field| field.key != *name);
            leaf.env.push(Field {
                key: name.clone(),
                value: value.as_str().into(),
                comment: Comment::default(),
            });
        }
    }
    let key = if def.database.is_some() {
        "database"
    } else {
        "resources"
    };
    draft.put(
        &mut leaf.map,
        "resources",
        list,
        &["target", member.old, key],
    );
}

/// One entry of `resources`: the name, with options where they are needed.
fn entry(served: &Served, each: bool) -> Yaml {
    let mut options = Map::default();
    if served.fresh {
        let word: Yaml = if each {
            "each-test".into()
        } else {
            true.into()
        };
        options.put("refresh", word);
    }
    if let Some(most) = served.at_once.filter(|_| each) {
        options.put("at-once", most);
    }
    if options.is_empty() {
        return served.service.as_str().into();
    }
    let mut entry = Map::default();
    entry.put(&served.service, options);
    entry.into()
}

/// The `parts` targets that hold this one.
fn parents<'a>(draft: &Draft<'a>, target: &str) -> Vec<&'a String> {
    let holds = draft.old.project.target.iter().filter(|(_, def)| {
        let mut parts = def.value.parts.iter().flat_map(|parts| &parts.value);
        parts.any(|part| part.value == target)
    });
    holds.map(|(name, _)| name).collect()
}
