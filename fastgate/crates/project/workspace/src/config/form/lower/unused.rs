//! What the files say and no check of this project uses yet. A mistake there would wait for the
//! first check that uses it, so it is read here and told at once.

use super::checks::{Kind, known_tool};
use super::groups::test_tool;
use super::{Model, resource};
use crate::config::build::duration;
use crate::config::de::{Sourced, closest};
use crate::config::form::keys::boundary::{Boundary, Switch};
use crate::config::form::keys::language::Tool;
use crate::config::form::keys::words::{Language, Text};
use crate::config::form::typed::Form;
use crate::config::keys::recipe::BlockDef;
use std::collections::BTreeMap;

pub(super) fn check(model: &mut Model<'_>) {
    limits(model);
    let before = model.faults.len();
    names(model);
    // A name that nobody has is fault enough.
    if model.faults.len() == before {
        nobody(model);
    }
    tools(model);
}

fn limits(model: &mut Model<'_>) {
    let form = model.form;
    let (checks, languages) = (&form.project.value.checks, &form.languages);
    let mut all: Vec<&Option<Text>> = vec![
        &checks.limit,
        &checks.case_limit,
        &languages.rust.case_limit,
        &languages.python.case_limit,
        &languages.typescript.case_limit,
        &languages.javascript.case_limit,
        &languages.go.case_limit,
        &languages.c.case_limit,
        &languages.csharp.case_limit,
    ];
    for boundary in form.boundaries.values().map(|at| &at.value) {
        all.extend([&boundary.limit, &boundary.case_limit]);
    }
    let bad = all.into_iter().flatten();
    let bad = bad.filter_map(|at| duration::fault(&at.value, &at.source, &at.key));
    model.faults.extend(bad);
}

/// Whether the boundary has groups of tests, or gets one by itself.
fn tests(boundary: &Boundary) -> bool {
    match boundary.test.as_ref().map(|test| &test.value) {
        Some(Switch::Switch(on)) => *on && boundary.language.is_some(),
        Some(Switch::Table(_)) => true,
        None => boundary.language.is_some(),
    }
}

/// Options at the top of a boundary that none of its checks can take.
fn nobody(model: &mut Model<'_>) {
    const TESTS: &str = "is for groups of tests here, and this boundary has none. Write it in the \
                         `custom` that needs it";
    let form = model.form;
    for boundary in form.boundaries.values().map(|at| &at.value) {
        let language = boundary.language.as_ref().map(|at| at.value);
        if let Some(folder) = &boundary.target_dir
            && language != Some(Language::Rust)
        {
            model.fault(folder, "only Rust has a `target-dir`");
        }
        if let Some(root) = &boundary.root
            && language.is_none()
        {
            let why = "`root` says where the code of the boundary's `language` lies, and it has none. \
                       Write `root` in the `custom` that starts there";
            model.fault(root, why);
        }
        if tests(boundary) {
            continue;
        }
        if let Some(first) = boundary.recipes.first() {
            model.fault(first, format!("`recipes` {TESTS}"));
        }
        if let Some(first) = boundary.resources.first() {
            model.fault(first, format!("`resources` {TESTS}"));
        }
    }
}

/// The recipes and services that a boundary names for its tests.
fn names(model: &mut Model<'_>) {
    let form = model.form;
    for boundary in form.boundaries.values().map(|at| &at.value) {
        for at in &boundary.recipes {
            let name = at.value.as_str();
            if form.recipes.contains_key(name) || model.blocks.contains_key(name) {
                continue;
            }
            let why = unknown(form, &model.blocks, name);
            model.fault(at, why);
        }
        for at in &boundary.resources {
            if let Ok((name, _)) = at.value.parts()
                && let Err(why) = resource::behind(&form.resources, name)
            {
                model.fault(at, why);
            }
        }
    }
}

/// What is wrong with a name that no recipe and no block has.
fn unknown(form: &Form, blocks: &BTreeMap<String, Sourced<BlockDef>>, name: &str) -> String {
    if let Some((file, block)) = name.split_once('.')
        && let Some(recipe) = form.recipes.get(file)
        && recipe.value.blocks.is_none()
    {
        return format!("recipe `{file}` has no blocks, so it has no `{block}`; write `{file}`");
    }
    let files = form.recipes.keys().map(String::as_str);
    let known = files.chain(blocks.keys().map(String::as_str));
    let near = closest(name, known).map(|near| format!("; did you mean `{near}`?"));
    let near = near.unwrap_or_default();
    format!("no recipe or block is called `{name}`{near}")
}

fn tools(model: &mut Model<'_>) {
    let languages = &model.form.languages;
    let (python, web) = (&languages.python.tools, &languages.typescript.tools);
    let script = &languages.javascript.tools;
    let rows: [(Language, [&Option<Sourced<Tool>>; 4]); 3] = [
        (
            Language::Python,
            [
                &python.lint,
                &python.format,
                &python.typecheck,
                &python.test,
            ],
        ),
        (
            Language::TypeScript,
            [&web.lint, &web.format, &web.typecheck, &web.test],
        ),
        (
            Language::JavaScript,
            [&script.lint, &script.format, &None, &script.test],
        ),
    ];
    for (language, [lint, format, types, test]) in rows {
        for (kind, tool) in Kind::ALL.into_iter().zip([lint, format, types]) {
            if let Some(tool) = tool {
                known_tool(model, language, kind, tool);
            }
        }
        if let Some(tool) = test {
            test_tool(model, language, tool);
        }
    }
}
