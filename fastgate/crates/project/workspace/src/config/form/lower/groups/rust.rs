//! A group of Rust tests: which packages, test programs and tests.

use super::At;
use crate::config::RustBuild;
use crate::config::form::keys::boundary::Ignored;
use crate::config::form::keys::words::Text;
use crate::config::form::lower::Model;
use crate::config::form::lower::groups::first;
use crate::config::form::lower::out::{Out, place, placed};
use crate::config::keys::target::Runner;
use crate::init::tree::{join, resolve, upward};

/// Cargo looks in the working folder and then its parents. A working folder
/// outside the code can still use the boundary's project.
pub(super) fn project(model: &Model<'_>, folder: &Text) -> Option<Text> {
    let here = resolve("", &folder.value)?;
    let root = upward(&here).find(|at| model.facts.is_file(&join(at, "Cargo.toml")))?;
    Some(placed(folder, model.facts.cargo_workspace(root)))
}

/// Whether the project in `at.root` has a package for the group, with the group's settings in
/// `out`.
pub(super) fn fill(model: &mut Model<'_>, at: &At<'_>, out: &mut Out, single: bool) -> bool {
    let group = &at.group.value;
    let packages = packages(model, at, single);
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
    only(at, out);
    at.flags(model, out);
    if let Some(readers) = &group.data_readers {
        out.lists(&["data-readers"], &readers.value);
    }
    true
}

/// The group's own packages, or each one of the boundary.
fn packages(model: &Model<'_>, at: &At<'_>, single: bool) -> Vec<Text> {
    let own = &at.group.value.packages;
    if single && !own.is_empty() {
        return own.clone();
    }
    if own.is_empty() {
        let found = model.facts.cargo_packages(&at.root.value, &at.lane.globs);
        return found
            .into_iter()
            .map(|name| placed(&at.place(), name))
            .collect();
    }
    let found = model.facts.cargo_manifests(&at.root.value, &at.lane.globs);
    let here = |spec: &&Text| {
        let (name, version) = RustBuild::package_spec(&spec.value);
        found.iter().any(|(member, file)| {
            name == member
                && version.is_none_or(|v| {
                    model.facts.cargo_version(&at.root.value, file).as_deref() == Some(v)
                })
        })
    };
    own.iter().filter(here).cloned().collect()
}

fn programs(model: &mut Model<'_>, at: &At<'_>, out: &mut Out) {
    let programs = &at.group.value.programs;
    let mut named = Vec::new();
    for program in programs {
        match program.value.as_str() {
            "doc" if programs.len() > 1 => {
                model.later(program, "`doc` in one group with other programs");
            }
            word @ ("lib" | "bins" | "tests" | "doc") => out.word(&[word], &place(program), true),
            _ => named.push(program.clone()),
        }
    }
    out.list(&["test"], &named);
}

/// Modules end with `::`, and everything else is a part of a name.
fn only(at: &At<'_>, out: &mut Out) {
    let group = &at.group.value;
    let is_module = |text: &Text| text.value.ends_with("::");
    let (modules, parts): (Vec<Text>, Vec<Text>) = group.only.iter().cloned().partition(is_module);
    out.list(&["only"], &parts);
    out.list(&["except"], &group.except);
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
