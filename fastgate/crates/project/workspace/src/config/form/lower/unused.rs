//! What the files say and no check of this project uses yet. A mistake there would wait for the
//! first check that uses it, so it is read here and told at once.

use super::checks::{Kind, known_tool};
use super::groups::test_tool;
use super::{Model, resource};
use crate::config::build::duration;
use crate::config::de::{Sourced, closest};
use crate::config::form::keys::language::Tool;
use crate::config::form::keys::words::{Language, Text};
use crate::config::form::typed::Form;
use crate::config::keys::recipe::BlockDef;
use std::collections::BTreeMap;

pub(super) fn check(model: &mut Model<'_>) {
    limits(model);
    names(model);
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

/// The recipes and services that a boundary names for its tests.
fn names(model: &mut Model<'_>) {
    use crate::config::form::keys::boundary::Switch;
    let form = model.form;
    for boundary in form.boundaries.values().map(|at| &at.value) {
        let has_tests = boundary.language.is_some()
            && match boundary.test.as_ref().map(|t| &t.value) {
                None | Some(Switch::Switch(true)) => true,
                Some(Switch::Switch(false)) => false,
                Some(Switch::Table(groups)) => !groups.is_empty(),
            };
        let mut bad_recipe = false;
        for at in &boundary.recipes {
            let name = at.value.as_str();
            if form.recipes.contains_key(name) || model.blocks.contains_key(name) {
                continue;
            }
            bad_recipe = true;
            let why = unknown(form, &model.blocks, name);
            model.fault(at, why);
        }
        if !has_tests
            && !bad_recipe
            && let Some(first) = boundary.recipes.first()
        {
            let why =
                "`recipes` on a boundary applies to its `test` groups, and this boundary has none";
            model.fault(first, why);
        }
        let mut bad_resource = false;
        for at in &boundary.resources {
            if let Ok((name, _)) = at.value.parts()
                && let Err(why) = resource::behind(&form.resources, name)
            {
                bad_resource = true;
                model.fault(at, why);
            }
        }
        if !has_tests
            && !bad_resource
            && let Some(first) = boundary.resources.first()
        {
            let why = "`resources` on a boundary applies to its `test` groups, and this boundary has none";
            model.fault(first, why);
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
