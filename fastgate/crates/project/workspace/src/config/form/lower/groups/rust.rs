//! A group of Rust tests: which packages, test programs and tests.

use super::At;
use crate::config::form::keys::boundary::Ignored;
use crate::config::form::keys::words::Text;
use crate::config::form::lower::Model;
use crate::config::form::lower::groups::first;
use crate::config::form::lower::out::{Out, place, placed};
use crate::config::keys::target::Runner;
use crate::init::tree::join;

/// Whether the project in `at.root` has a package for the group, with the group's settings in
/// `out`.
pub(crate) fn fill(model: &mut Model<'_>, at: &At<'_>, out: &mut Out) -> bool {
    let group = &at.group.value;
    let packages = packages(model, at);
    if packages.is_empty() {
        return false;
    }
    let here = at.place();
    out.word(&["runner"], &here, Runner::Rust.name());
    let manifest = join(&at.root.value, "Cargo.toml");
    out.set(&["manifest"], Some(&placed(at.root, manifest)));
    out.list(&["packages"], &packages);
    out.list(&["features"], &group.features);
    at.cwd(out);
    let rust = &model.form.languages.rust;
    let boundary = at.lane.boundary();
    let target_dir = [&group.target_dir, &boundary.target_dir, &rust.target_dir];
    out.set(&["target-dir"], first(target_dir));
    out.set(&["profile"], first([&group.build_type, &rust.build_type]));
    if let Some(ignored) = &group.ignored {
        let word = match ignored.value {
            Ignored::Skip => "default",
            Ignored::Only => "only",
            Ignored::All => "all",
        };
        out.word(&["run-ignored"], &place(ignored), word);
    }
    programs(model, at, out);
    only(model, at, out);
    if let Some(flag) = group.flags.first() {
        model.later(flag, "`flags` for Rust tests");
    }
    true
}

/// The group's own packages, or each one of the boundary.
fn packages(model: &Model<'_>, at: &At<'_>) -> Vec<Text> {
    let own = &at.group.value.packages;
    let found = model.facts.cargo_packages(&at.root.value, &at.lane.globs);
    if own.is_empty() {
        let found = found.into_iter();
        return found.map(|name| placed(&at.place(), name)).collect();
    }
    if at.lane.roots.len() < 2 {
        return own.clone();
    }
    let here = |name: &&Text| found.contains(&name.value);
    own.iter().filter(here).cloned().collect()
}

fn programs(model: &mut Model<'_>, at: &At<'_>, out: &mut Out) {
    let programs = &at.group.value.programs;
    let mut named = Vec::new();
    for program in programs {
        match program.value.as_str() {
            "doc" if programs.len() > 1 => {
                model.later(program, "`doc` beside other programs; make a second group");
            }
            word @ ("lib" | "bins" | "tests" | "doc") => out.word(&[word], &place(program), true),
            _ => named.push(program.clone()),
        }
    }
    out.list(&["test"], &named);
}

/// Modules end with `::`, and everything else is a part of a name.
fn only(model: &mut Model<'_>, at: &At<'_>, out: &mut Out) {
    let group = &at.group.value;
    if let Some(first) = group.except.first() {
        model.later(first, "`except` for Rust tests");
    }
    let is_module = |text: &&Text| text.value.ends_with("::");
    let modules: Vec<Text> = group.only.iter().filter(is_module).cloned().collect();
    let mut parts = group.only.iter().filter(|text| !is_module(text));
    let part = parts.next();
    if let Some(second) = parts.next().or(part.filter(|_| !modules.is_empty())) {
        model.later(second, "more than one part of a name in `only`");
    }
    out.set(&["filter"], part);
    if modules.is_empty() {
        return;
    }
    out.list(&["case-prefixes"], &modules);
    if group.programs.is_empty() {
        for kind in ["lib", "bins", "tests"] {
            out.word(&[kind], &at.place(), true);
        }
    }
}
