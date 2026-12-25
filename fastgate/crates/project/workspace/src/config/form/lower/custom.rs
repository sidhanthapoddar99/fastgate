//! `custom`: a command of the project's own as one check of the model.

use super::env::{self, Asked};
use super::groups::{earlier, first, reuse, selection, wrap};
use super::lane::Lane;
use super::out::{Out, place, placed};
use super::values::Values;
use super::{Model, recipe, resource};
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
        if let Some(first) = custom.value.resources.first()
            && custom.value.kind.value != Kind::Test
        {
            let why = "a service is for tests, so only a `custom` with `type: test` gets a service";
            model.fault(first, why);
        } else if !custom.value.resources.is_empty() {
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
    out.set(&["parallel"], first([&custom.parallel, &boundary.parallel]));
    out.set(
        &["wrap"],
        wrap([&custom.wrap, &boundary.wrap], &checks.wrap),
    );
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
    out.list(&["after"], &earlier(lane, &custom.after));
    let given = recipe::exported(&model.blocks, &recipes, &mut model.faults);
    let asked = Asked {
        lane,
        given,
        own: &custom.env,
        args: &custom.args,
        request: &custom.request,
        uses: custom.resources.iter().collect(),
    };
    env::lower(model, &mut out, &asked);
    reuse(model, &mut out, [&custom.reuse, &boundary.reuse]);
    inputs(&mut out, lane, at);
    command(model, &mut out, at);
    out
}

/// Without `reads` nobody knows what the command opens, so no earlier pass counts.
fn inputs(out: &mut Out, lane: &Lane<'_>, at: &Sourced<Custom>) {
    let wide = lane.boundary().reads.iter().flatten();
    out.list(&["looks"], &at.value.looks);
    let Some(own) = &at.value.reads else {
        // With `reuse: false` it runs every time anyway, and `reads` would not end that.
        if !out.has(&["cache-inputs"]) {
            out.word(&["says-reads"], &place(at), false);
        }
        out.word(&["cache-inputs"], &place(at), "never");
        let reads: Vec<_> = wide.chain(&at.value.looks).cloned().collect();
        if !reads.is_empty() {
            out.list(&["reads"], &reads);
        }
        return;
    };
    out.word(&["says-reads"], &place(at), true);
    let reads: Vec<_> = wide.chain(own).chain(&at.value.looks).cloned().collect();
    if !reads.is_empty() {
        out.list(&["reads"], &reads);
    }
}

/// The fault of a word with a name that a service gives.
fn of_a_service(word: &str) -> String {
    format!(
        "`{word}` names what a service gives, and the program gets that as a variable, so let it \
         read the variable, such as in `[sh, -c, 'load \"$URL\"']`"
    )
}

/// The command with its values in the braces.
fn filled(model: &mut Model<'_>, custom: &Custom, values: &Values<'_>) -> Vec<String> {
    let words = custom.run.value.iter().map(|word| values.word(word));
    words.collect::<Result<_, _>>().unwrap_or_else(|why| {
        let served = resource::exported(&model.form.resources, &custom.resources);
        let mut words = custom.run.value.iter();
        let served = words.find(|word| values.waits(word, &served));
        model.fault(&custom.run, served.map_or(why, |word| of_a_service(word)));
        // The words as they stand, so that this is the one fault told.
        custom.run.value.clone()
    })
}

fn command(model: &mut Model<'_>, out: &mut Out, at: &Sourced<Custom>) {
    let custom = &at.value;
    let each = !custom.each.is_empty();
    let report = custom.report.is_some();
    let later: Vec<&str> = [(FILE, each), (JUNIT, report)]
        .into_iter()
        .filter_map(|(name, has)| has.then_some(name))
        .chain(custom.request.keys().map(String::as_str))
        .collect();
    let values = Values {
        args: &custom.args,
        later: &later,
    };
    let words = filled(model, custom, &values);
    let of_file = format!("{{{FILE}}}");
    let named = words.iter().skip(1).any(|word| *word == of_file);
    if each && !named {
        let why = "`each` runs it once for each file, so give it `{file}` as a word of its own";
        model.fault(&custom.run, why);
    }
    let command = placed(&custom.run, words);
    if let Some(first) = custom.each.first().filter(|_| named) {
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
