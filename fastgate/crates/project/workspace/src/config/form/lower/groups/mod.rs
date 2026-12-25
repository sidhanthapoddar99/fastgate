//! The groups of tests of a boundary, each as one check of the model.

mod files;
mod options;
mod rust;
mod suites;

use super::lane::{Lane, Usual, trimmed};
use super::out::{Out, Place, place, placed};
use super::values::Values;
use super::env::{self, Asked};
use super::{Model, recipe};
use crate::config::de::Sourced;
use crate::config::form::facts::Globs;
use crate::config::form::keys::boundary::Group;
use crate::config::form::keys::words::{Language, ResourceUse, Reuse, Text, When};
use crate::config::keys::target::Runner;
use crate::init::tree::within;
use std::collections::BTreeMap;

/// The group that a boundary has when it names none.
const USUAL: &str = "unit";

pub(crate) fn lower(model: &mut Model<'_>, lane: &Lane<'_>) {
    let boundary = lane.boundary();
    let Some(language) = lane.language else {
        if let Some((_, group)) = boundary.test.iter().flatten().next() {
            model.fault(
                group,
                "a group of tests needs the `language` of the boundary",
            );
        }
        return;
    };
    match &boundary.test {
        None => {
            let group = placed(language, Group::default());
            one(model, lane, language.value, (USUAL, &group, false));
        }
        Some(groups) => {
            for (name, group) in groups {
                one(model, lane, language.value, (name, group, true));
            }
        }
    }
}

/// One group. In a boundary with several projects it is one check for each of them, under one
/// name. A group that nobody wrote is left out where there is no test.
fn one(
    model: &mut Model<'_>,
    lane: &Lane<'_>,
    language: Language,
    (name, group, written): (&str, &Sourced<Group>, bool),
) {
    options::check(model, group, language);
    let full = format!("{}.{name}", lane.name);
    let own_root = group.value.root.as_ref().map(trimmed);
    let copies = copies(model, lane, &group.value);
    let mut made = Vec::new();
    for root in &lane.roots {
        let mut out = common(model, lane, group);
        let at = At {
            lane,
            group,
            root,
            own_root: own_root.as_ref(),
            made: own_root
                .as_ref()
                .is_some_and(|own| is_made(&copies, &own.value)),
            copies: &copies,
            written,
        };
        let there = match language {
            Language::Rust => rust::fill(model, &at, &mut out),
            Language::Go => suites::go(model, &at, &mut out),
            Language::Python => suites::python(model, &at, &mut out),
            Language::TypeScript | Language::JavaScript => {
                suites::web(model, &at, language, &mut out)
            }
            Language::C => suites::c(model, &at, &mut out),
            Language::CSharp => suites::csharp(model, &at, &mut out),
        };
        if there {
            made.push((root, out));
        }
    }
    if made.is_empty() && written {
        model.fault(group, "the boundary has no test for this group");
    }
    put(model, lane, (&full, group), made);
}

/// Where one check of a group is made.
struct At<'a> {
    lane: &'a Lane<'a>,
    group: &'a Sourced<Group>,
    root: &'a Text,
    /// The folder where the group's tests run, when it has one of its own.
    own_root: Option<&'a Text>,
    /// Whether a recipe makes that folder.
    made: bool,
    /// What the recipes of the group make.
    copies: &'a [String],
    /// Whether the config has the group, or it comes by itself.
    written: bool,
}

/// The files and folders that the recipes of a group make, and those that they wait for, each
/// without its wildcards.
fn copies(model: &Model<'_>, lane: &Lane<'_>, group: &Group) -> Vec<String> {
    let named = lane.boundary().recipes.iter().chain(&group.recipes);
    let named = named.flat_map(|name| recipe::named(&model.form.recipes, name));
    let mut open: Vec<String> = named.map(|name| name.value).collect();
    let mut blocks = BTreeMap::new();
    while let Some(name) = open.pop() {
        if let Some((name, block)) = model.blocks.get_key_value(&name)
            && blocks.insert(name, block).is_none()
        {
            let waits = block.value.depends_on.iter();
            open.extend(waits.map(|at| at.value.clone()));
        }
    }
    let writes = blocks.values().flat_map(|block| &block.value.writes);
    let bases = writes.flat_map(|glob| Globs::new(std::iter::once(glob.value.as_str())).bases);
    bases.filter(|base| !base.is_empty()).collect()
}

fn is_made(copies: &[String], path: &str) -> bool {
    copies.iter().any(|copy| within(path, copy))
}

/// One project gives the check itself. Several give a check that runs one for each project.
fn put(
    model: &mut Model<'_>,
    lane: &Lane<'_>,
    (full, group): (&str, &Sourced<Group>),
    made: Vec<(&Text, Out)>,
) {
    let several = made.len() > 1;
    let mut parts = Vec::new();
    for (root, mut out) in made {
        let own = match several {
            true => format!("{full}-{}", super::checks::word_of(&root.value, "main")),
            false => full.to_owned(),
        };
        if several {
            out.word(&["selection"], &place(group), "opt-in");
            parts.push(placed(root, own.clone()));
        }
        services(model, lane, group, &own);
        model.target(&own, out);
    }
    if several {
        let at = place(group);
        let mut out = Out::at(&at);
        out.word(&["boundary"], &at, lane.name);
        out.word(&["runner"], &at, Runner::Parts.name());
        out.list(&["parts"], &parts);
        out.word(&["selection"], &at, selection(when(lane, group)));
        out.list(&["after"], &earlier(lane, &group.value.after));
        model.target(full, out);
    }
}

/// The services of the boundary and of the group. Where both name one, the group's options win.
fn services(model: &mut Model<'_>, lane: &Lane<'_>, group: &Sourced<Group>, target: &str) {
    let own = &group.value.resources;
    let name = |at: &Sourced<ResourceUse>| at.value.parts().ok().map(|(name, _)| name.to_owned());
    let wide = lane.boundary().resources.iter();
    let wide =
        wide.filter(|at| name(at).is_none_or(|n| own.iter().all(|o| name(o) != Some(n.clone()))));
    let all: Vec<_> = wide.chain(own).cloned().collect();
    if !all.is_empty() {
        model.uses.insert(target.to_owned(), all);
    }
}

/// The full names of the checks in `after`. One without a dot is a check of the own boundary.
pub(super) fn earlier(lane: &Lane<'_>, after: &[Text]) -> Vec<Text> {
    let full = after.iter().map(|at| match at.value.contains('.') {
        true => at.clone(),
        false => placed(at, format!("{}.{}", lane.name, at.value)),
    });
    full.collect()
}

fn when(lane: &Lane<'_>, group: &Sourced<Group>) -> When {
    let when = group.value.when.as_ref().or(lane.boundary().when.as_ref());
    when.map(|at| at.value).unwrap_or_default()
}

pub(super) fn selection(when: When) -> &'static str {
    match when {
        When::Always => "default",
        When::Change => "affected",
        When::Asked => "opt-in",
    }
}

/// What a group has in every language.
fn common(model: &mut Model<'_>, lane: &Lane<'_>, at: &Sourced<Group>) -> Out {
    let (boundary, group) = (lane.boundary(), &at.value);
    let checks = &model.form.project.value.checks;
    let here = place(at);
    let mut out = Out::at(&here);
    out.word(&["boundary"], &here, lane.name);
    out.word(&["selection"], &here, selection(when(lane, at)));
    out.set(&["description"], group.description.as_ref());
    out.set(
        &["timeout"],
        first([&group.limit, &boundary.limit, &checks.limit]),
    );
    let language = lane
        .language
        .map(|at| Usual::of(&model.form.languages, at.value));
    let usual = language.and_then(|usual| usual.case_limit);
    out.set(
        &["budget"],
        first([&group.case_limit, &boundary.case_limit, &usual]),
    );
    out.set(&["parallel"], first([&group.parallel, &boundary.parallel]));
    out.set(&["wrap"], wrap([&group.wrap, &boundary.wrap], &checks.wrap));
    out.list(&["rewrites"], &group.writes);
    out.list(&["container-images"], &group.container_images);
    let reads = boundary.reads.iter().flatten();
    let reads: Vec<Text> = reads
        .chain(&group.reads)
        .chain(&group.looks)
        .cloned()
        .collect();
    out.list(&["reads"], &reads);
    let recipes = boundary.recipes.iter().chain(&group.recipes);
    let recipes: Vec<Text> = recipes
        .flat_map(|name| recipe::named(&model.form.recipes, name))
        .collect();
    out.list(&["recipes"], &recipes);
    let given = recipe::exported(&model.blocks, &recipes, &mut model.faults);
    let asked = Asked {
        lane,
        given,
        own: &group.env,
        args: &group.args,
        uses: boundary.resources.iter().chain(&group.resources).collect(),
    };
    env::lower(model, &mut out, &asked);
    reuse(model, &mut out, [&group.reuse, &boundary.reuse]);
    out.list(&["after"], &earlier(lane, &group.after));
    if let Some(first) = group.request.values().next() {
        model.later(first, "`request` in a group of tests");
    }
    out
}

pub(super) fn first<T, const N: usize>(values: [&Option<Sourced<T>>; N]) -> Option<&Sourced<T>> {
    values.into_iter().find_map(Option::as_ref)
}

/// The words before a program. An empty list below `checks` stands for none: the project's stay out.
pub(super) fn wrap<'a>(
    near: [&'a Option<Sourced<Vec<String>>>; 2],
    project: &'a Option<Sourced<Vec<String>>>,
) -> Option<&'a Sourced<Vec<String>>> {
    match first(near) {
        Some(near) => Some(near).filter(|near| !near.value.is_empty()),
        None => project.as_ref(),
    }
}

/// `false` is a check that always runs. `whole` for one check alone has no place in the model yet.
pub(super) fn reuse(model: &mut Model<'_>, out: &mut Out, levels: [&Option<Sourced<Reuse>>; 2]) {
    let Some(reuse) = first(levels) else {
        return;
    };
    let usual = model.form.project.value.checks.reuse.as_ref();
    match reuse.value {
        Reuse::Nothing => out.word(&["cache-inputs"], &place(reuse), "never"),
        other if usual.map(|at| at.value).unwrap_or_default() == other => {}
        _ => model.later(reuse, "`reuse` with another value than the project's"),
    }
}

impl At<'_> {
    fn place(&self) -> Place {
        place(self.group)
    }

    /// Whether a recipe of the group makes the file or folder at `path`.
    fn is_made(&self, path: &str) -> bool {
        is_made(self.copies, path)
    }

    /// The folder where the tests start.
    fn folder(&self) -> &Text {
        self.own_root.unwrap_or(self.root)
    }

    fn cwd(&self, out: &mut Out) {
        let cwd = self.folder();
        if !cwd.value.is_empty() {
            out.set(&["cwd"], Some(cwd));
        }
    }

    /// The words for the test program.
    fn flags(&self, model: &mut Model<'_>, out: &mut Out) {
        let group = &self.group.value;
        let values = Values {
            args: &group.args,
            later: &[],
        };
        let flags = values.words(&group.flags, &mut model.faults);
        out.list(&["args"], &flags);
    }
}
