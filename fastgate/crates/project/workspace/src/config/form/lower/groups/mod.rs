//! The groups of tests of a boundary, each as one check of the model.

mod files;
mod left_out;
mod levels;
mod made;
mod options;
mod rust;
mod scope;
mod suites;
mod usual;

pub(super) use left_out::tell;
pub(super) use levels::{first, reuse, wrap};
pub(super) use suites::test_tool;
pub(super) use usual::{Silent, settle};

use super::env;
use super::lane::{Lane, Usual, trimmed};
use super::out::{Out, Place, place, placed};
use super::values::Values;
use super::{Model, recipe, resource};
use crate::config::de::Sourced;
use crate::config::form::keys::boundary::{Group, Switch};
use crate::config::form::keys::words::{Language, Text, When};
use crate::config::keys::target::Runner;
use crate::init::tree::within;
use made::Made;
use scope::Scope;

/// The groups that a boundary names. One that says nothing about its tests comes back.
pub(crate) fn lower<'a>(model: &mut Model<'_>, lane: &'a Lane<'a>) -> Option<Silent<'a>> {
    let boundary = lane.boundary();
    let Some(language) = lane.language else {
        if let Some((_, group)) = boundary.groups().next() {
            model.fault(
                group,
                "a group of tests needs the `language` of the boundary",
            );
        }
        return None;
    };
    match boundary.test.as_ref().map(|test| &test.value) {
        Some(Switch::Switch(false)) => None,
        Some(Switch::Switch(true)) | None => Some(Silent { lane, language }),
        Some(Switch::Table(groups)) => {
            let roots: Vec<_> = lane.roots.iter().collect();
            for (name, group) in groups {
                let asked = Asked {
                    name,
                    group,
                    written: true,
                };
                one(model, lane, language.value, &asked, &roots);
            }
            None
        }
    }
}

/// A group on its way into the model.
struct Asked<'a> {
    name: &'a str,
    group: &'a Sourced<Group>,
    /// Whether the config has the group, or it comes by itself.
    written: bool,
}

/// One group. In a boundary with several projects it is one check for each of them, under one
/// name. A group that nobody wrote is left out where there is no test.
fn one(
    model: &mut Model<'_>,
    lane: &Lane<'_>,
    language: Language,
    &Asked {
        name,
        group,
        written,
    }: &Asked<'_>,
    roots: &[&Text],
) {
    let before = model.faults.len();
    options::check(model, group, language);
    let full = format!("{}.{name}", lane.name);
    let own_root = group.value.root.as_ref().map(trimmed);
    let recipes = Made::of(model, lane, &group.value);
    let scope = Scope::of(model, lane, &group.value);
    let mut made = Vec::new();
    let project = own_root
        .as_ref()
        .and_then(|folder| project_for(model, lane, language, &group.value, folder));
    let single = project.as_ref().map(|root| [root]);
    let roots = single.as_ref().map_or(roots, |one| one.as_slice());
    for &root in roots {
        let mut out = common(model, lane, group);
        let at = At {
            lane,
            group,
            root,
            own_root: own_root.as_ref(),
            made: recipes.holds(&own_root.as_ref().unwrap_or(root).value),
            recipes: &recipes,
            scope: &scope,
        };
        if at.fill(model, language, &mut out, roots.len() == 1) {
            made.push((root, out));
        }
    }
    // A group with a fault of its own needs no second one.
    if made.is_empty() && written && model.faults.len() == before {
        model.fault(group, "the boundary has no test for this group");
    }
    put(model, lane, (&full, group), made);
}

/// A group can choose its working folder without moving the boundary's checks.
fn project_for(
    model: &Model<'_>,
    lane: &Lane<'_>,
    language: Language,
    group: &Group,
    folder: &Text,
) -> Option<Text> {
    match language {
        Language::Go | Language::CSharp => return Some(folder.clone()),
        Language::Rust => {
            if lane.boundary().root.is_none()
                && let Some(project) = rust::project(model, folder)
            {
                return Some(project);
            }
            // A named package can live in any of the boundary's explicit projects.
            if !group.packages.is_empty() {
                return None;
            }
        }
        _ => {}
    }
    project_of(&lane.roots, &folder.value).cloned()
}

/// The project that `folder` is in, the innermost one. A folder that is in none of them belongs to
/// each.
fn project_of<'a>(roots: &'a [Text], folder: &str) -> Option<&'a Text> {
    let around = roots.iter().filter(|root| within(folder, &root.value));
    around.max_by_key(|root| root.value.len())
}

/// Where one check of a group is made.
struct At<'a> {
    lane: &'a Lane<'a>,
    group: &'a Sourced<Group>,
    root: &'a Text,
    /// The folder where the group's tests run, when it has one of its own.
    own_root: Option<&'a Text>,
    /// Whether a recipe makes the folder where they run.
    made: bool,
    /// What the recipes of the group make.
    recipes: &'a Made<'a>,
    /// The files that it may name.
    scope: &'a Scope<'a>,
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
        out.set(&["description"], group.value.description.as_ref());
        out.list(&["after"], &earlier(lane, &group.value.after));
        model.target(full, out);
    }
}

/// The services of the boundary and of the group. Where both name one, by itself or with its whole
/// file, the group's options win.
fn services(model: &mut Model<'_>, lane: &Lane<'_>, group: &Sourced<Group>, target: &str) {
    let own = &group.value.resources;
    let files = &model.form.resources;
    let wide = lane.boundary().resources.iter();
    let wide = wide.flat_map(|at| resource::without(files, at, own));
    let all: Vec<_> = wide.chain(own.iter().cloned()).collect();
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
    let reads: Vec<Text> = reads.chain(&group.reads).cloned().collect();
    out.list(&["reads"], &reads);
    out.list(&["looks"], &group.looks);
    let recipes = boundary.recipes.iter().chain(&group.recipes);
    let recipes: Vec<Text> = recipes
        .flat_map(|name| recipe::named(&model.form.recipes, name))
        .collect();
    out.list(&["recipes"], &recipes);
    let given = recipe::exported(&model.blocks, &recipes, &mut model.faults);
    let asked = env::Asked {
        lane,
        given,
        own: &group.env,
        args: &group.args,
        request: &group.request,
        uses: boundary.resources.iter().chain(&group.resources).collect(),
    };
    env::lower(model, &mut out, &asked);
    reuse(model, &mut out, [&group.reuse, &boundary.reuse]);
    out.list(&["after"], &earlier(lane, &group.after));
    out
}

impl At<'_> {
    fn fill(&self, model: &mut Model<'_>, language: Language, out: &mut Out, single: bool) -> bool {
        match language {
            Language::Rust => rust::fill(model, self, out, single),
            Language::Go => suites::go(model, self, out),
            Language::Python => suites::python(model, self, out),
            Language::TypeScript | Language::JavaScript => suites::web(model, self, language, out),
            Language::C => suites::c(model, self, out),
            Language::CSharp => suites::csharp(model, self, out),
        }
    }

    fn place(&self) -> Place {
        place(self.group)
    }

    /// Whether a recipe of the group makes the file or folder at `path`.
    fn is_made(&self, path: &str) -> bool {
        self.recipes.holds(path)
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
        let later: Vec<&str> = group.request.keys().map(String::as_str).collect();
        let values = Values {
            args: &group.args,
            later: &later,
        };
        let flags = values.words(&group.flags, &mut model.faults);
        out.list(&["args"], &flags);
    }
}
