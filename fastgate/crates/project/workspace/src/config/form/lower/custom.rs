//! `custom`: a command of the project's own as one check of the model.

use super::env::{self, Asked};
use super::groups::{first, reuse, selection, wrap};
use super::lane::Lane;
use super::out::{Out, place, placed};
use super::values::Values;
use super::{Model, recipe};
use crate::config::de::Sourced;
use crate::config::form::keys::boundary::{Custom, Kind};
use crate::config::form::keys::words::Text;
use crate::config::keys::target::Runner;

/// The names that fastgate puts into the command when it starts it.
const FILE: &str = "file";
const JUNIT: &str = "junit";

pub(crate) fn lower(model: &mut Model<'_>, lane: &Lane<'_>) {
    for (name, custom) in &lane.boundary().custom {
        let out = one(model, lane, custom);
        let full = format!("{}.{name}", lane.name);
        if !custom.value.resources.is_empty() {
            let uses = custom.value.resources.clone();
            model.uses.insert(full.clone(), uses);
        }
        model.target(&full, out);
    }
}

pub(crate) const fn rung(kind: Kind) -> &'static str {
    match kind {
        Kind::Lint => "lint",
        Kind::Format => "format",
        Kind::Typecheck => "typecheck",
        Kind::Test => "test",
        Kind::Check => "check",
    }
}

fn one(model: &mut Model<'_>, lane: &Lane<'_>, at: &Sourced<Custom>) -> Out {
    let (boundary, custom) = (lane.boundary(), &at.value);
    let checks = &model.form.project.value.checks;
    let here = place(at);
    let mut out = Out::at(&here);
    out.word(&["boundary"], &here, lane.name);
    out.word(&["runner"], &here, Runner::Command.name());
    out.word(&["rung"], &place(&custom.kind), rung(custom.kind.value));
    let when = first([&custom.when, &boundary.when]);
    let when = when.map(|at| at.value).unwrap_or_default();
    out.word(&["selection"], &here, selection(when));
    out.set(&["description"], custom.description.as_ref());
    out.set(&["cwd"], custom.root.as_ref());
    out.set(
        &["timeout"],
        first([&custom.limit, &boundary.limit, &checks.limit]),
    );
    out.set(&["parallel"], custom.parallel.as_ref());
    out.set(&["wrap"], wrap([&custom.wrap, &boundary.wrap], &checks.wrap));
    let tells = custom.report.is_some() || !custom.each.is_empty();
    let wide = boundary.case_limit.as_ref().filter(|_| tells);
    out.set(&["budget"], custom.case_limit.as_ref().or(wide));
    out.list(&["rewrites"], &custom.writes);
    out.list(&["container-images"], &custom.container_images);
    let recipes = custom.recipes.iter();
    let recipes: Vec<Text> = recipes
        .flat_map(|name| recipe::named(&model.form.recipes, name))
        .collect();
    out.list(&["recipes"], &recipes);
    let given = recipe::exported(&model.blocks, &recipes, &mut model.faults);
    let asked = Asked {
        lane,
        given,
        own: &custom.env,
        args: &custom.args,
        uses: custom.resources.iter().collect(),
    };
    env::lower(model, &mut out, &asked);
    reuse(model, &mut out, [&custom.reuse, &boundary.reuse]);
    inputs(&mut out, lane, at);
    command(model, &mut out, at);
    if let Some(first) = custom.after.first() {
        model.later(first, "the order of checks");
    }
    if let Some(first) = custom.request.values().next() {
        model.later(first, "`request` in `custom`");
    }
    out
}

/// Without `reads` nobody knows what the command opens, so no earlier pass counts.
fn inputs(out: &mut Out, lane: &Lane<'_>, at: &Sourced<Custom>) {
    let Some(own) = &at.value.reads else {
        out.word(&["cache-inputs"], &place(at), "never");
        return;
    };
    let wide = lane.boundary().reads.iter().flatten();
    let reads = wide.chain(own).chain(&at.value.looks);
    out.list(&["reads"], &reads.cloned().collect::<Vec<_>>());
}

fn command(model: &mut Model<'_>, out: &mut Out, at: &Sourced<Custom>) {
    let custom = &at.value;
    let each = !custom.each.is_empty();
    let report = custom.report.is_some();
    let later: Vec<&str> = [(FILE, each), (JUNIT, report)]
        .into_iter()
        .filter_map(|(name, has)| has.then_some(name))
        .collect();
    let values = Values {
        args: &custom.args,
        later: &later,
    };
    let words = custom.run.value.iter().map(|word| values.word(word));
    let words = words.collect::<Result<_, _>>().unwrap_or_else(|why| {
        model.fault(&custom.run, why);
        // The words as they stand, so that this is the one fault told.
        custom.run.value.clone()
    });
    let command = placed(&custom.run, words);
    if let Some(first) = custom.each.first() {
        let globs = custom.each.iter().map(|glob| glob.value.clone());
        let globs: Vec<String> = globs.collect();
        out.set(&["per-file", "files"], Some(&placed(first, globs)));
        out.set(&["per-file", "command"], Some(&command));
    } else {
        out.set(&["command"], Some(&command));
    }
    if let Some(report) = &custom.report {
        out.word(&["junit"], &place(report), true);
    }
}
