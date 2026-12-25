//! From the files in `.fastgate/` to the one model that everything else reads.

mod checks;
mod custom;
mod env;
mod groups;
mod lane;
mod out;
mod project;
pub mod recipe;
pub mod resource;
mod unused;
mod values;

use super::facts::Facts;
use super::folders;
use super::keys::words::{ResourceUse, Texts};
use super::typed::Form;
use crate::config::de::Sourced;
use crate::config::keys::recipe::BlockDef;
use crate::config::keys::resource::ResourceDef;
use crate::config::tree::Node;
pub use checks::{Absent, Lack};
pub(crate) use project::kept_names;
use fastgate_diag::{Diagnostic, codes};
use lane::Lane;
use out::{Out, Place};
use std::collections::{BTreeMap, BTreeSet};

/// The model of a project. The blocks and the services have types of their own, so they stand
/// beside the tree.
pub(crate) struct Lowered {
    pub(crate) tree: Node,
    pub(crate) recipes: BTreeMap<String, Sourced<BlockDef>>,
    pub(crate) resources: BTreeMap<String, Sourced<ResourceDef>>,
    pub(crate) names: Names,
    pub(crate) absent: Vec<Absent>,
    /// What a person should know although the config is right.
    pub(crate) warnings: Vec<Diagnostic>,
}

/// The checks behind each name of a boundary's own lint, format and type check, such as
/// `lint.main` behind `api.lint` when several boundaries share it.
pub(crate) type Names = BTreeMap<String, BTreeSet<String>>;

/// The model of `form`, whose files merged into `merged`. Every fault goes into `faults`, and then
/// the model holds what could be made.
pub(crate) fn lower(
    mut form: Form,
    merged: &Node,
    facts: &Facts<'_>,
    faults: &mut Vec<Diagnostic>,
) -> Lowered {
    folders::open(&mut form, facts);
    let mut model = Model::new(&form, merged, facts, faults);
    project::lower(&mut model, merged);
    unused::check(&mut model);
    let lanes = lanes(&form, facts);
    let mut silent = Vec::new();
    for lane in &lanes {
        lane.lower(&mut model);
        silent.extend(groups::lower(&mut model, lane));
        custom::lower(&mut model, lane);
    }
    groups::settle(&mut model, &silent);
    groups::tell(&mut model, &lanes);
    checks::lower(&mut model, &lanes);
    model.finish(faults)
}

/// Every boundary of `form` that says nothing about its tests and has some that no other group
/// runs, with the first such file.
pub(crate) fn untested(
    mut form: Form,
    merged: &Node,
    facts: &Facts<'_>,
) -> BTreeMap<String, String> {
    folders::open(&mut form, facts);
    let mut model = Model::new(&form, merged, facts, &mut Vec::new());
    let lanes = lanes(&form, facts);
    let silent = lanes
        .iter()
        .filter_map(|lane| groups::lower(&mut model, lane));
    let silent: Vec<_> = silent.collect();
    groups::untested(&model, &silent)
}

fn lanes<'a>(form: &'a Form, facts: &Facts<'_>) -> Vec<Lane<'a>> {
    let boundaries = form.boundaries.iter();
    let lanes = boundaries.map(|(name, at)| Lane::new(name, at, facts));
    lanes.collect()
}

/// The model while it is made.
struct Model<'a> {
    form: &'a Form,
    /// Every block of the recipes, by its full name.
    blocks: BTreeMap<String, Sourced<BlockDef>>,
    facts: &'a Facts<'a>,
    out: Out,
    /// The services that each check uses, by the check's name.
    uses: BTreeMap<String, Vec<Sourced<ResourceUse>>>,
    /// The files that lint and type check leave out on purpose, by the kind of check.
    waived: BTreeMap<&'static str, Texts>,
    names: Names,
    /// The checks that a boundary doesn't have although nobody wrote so.
    absent: Vec<Absent>,
    faults: Vec<Diagnostic>,
    warnings: Vec<Diagnostic>,
}

impl<'a> Model<'a> {
    fn new(
        form: &'a Form,
        merged: &Node,
        facts: &'a Facts<'a>,
        faults: &mut Vec<Diagnostic>,
    ) -> Self {
        let top = Sourced {
            value: (),
            source: merged.source.clone(),
            key: String::new(),
        };
        Self {
            form,
            blocks: recipe::blocks(&form.recipes, faults),
            facts,
            out: Out::at(&top),
            uses: BTreeMap::new(),
            waived: BTreeMap::new(),
            names: Names::new(),
            absent: Vec::new(),
            faults: std::mem::take(faults),
            warnings: Vec::new(),
        }
    }

    fn fault<T>(&mut self, at: &Sourced<T>, why: impl std::fmt::Display) {
        let fault = at.diagnostic(&codes::config::BAD_VALUE, why);
        if !self.faults.contains(&fault) {
            self.faults.push(fault);
        }
    }

    /// An option that this version reads and cannot run yet. A check without it would do something
    /// else than the config says, so it is a fault.
    fn later<T>(&mut self, at: &Sourced<T>, what: &str) {
        self.fault(at, format!("{what} is not built yet in this version"));
    }

    /// One check of the model. Two with the same name are a fault.
    fn target(&mut self, name: &str, target: Out) {
        if self.out.has(&["target", name]) {
            let new = Sourced {
                value: (),
                source: target.node.source.clone(),
                key: target.node.original_key.clone().unwrap_or_default(),
            };
            // Someone chose the name of a `custom`, and the other one comes by itself.
            let custom = name.split_once('.').and_then(|(boundary, own)| {
                self.form.boundaries.get(boundary)?.value.custom.get(own)
            });
            let at = custom.map_or(new, out::place);
            self.fault(&at, format!("another check is already called `{name}`"));
            return;
        }
        self.out.node(&["target", name], target.node);
    }

    fn finish(mut self, faults: &mut Vec<Diagnostic>) -> Lowered {
        let checks = &self.form.project.value.checks;
        let around = resource::Around {
            wrap: checks.wrap.as_ref().map_or(&[], |wrap| &wrap.value),
            keep: &checks.variables.keep,
        };
        let services =
            resource::services(&self.form.resources, &self.uses, around, &mut self.faults);
        for (check, names) in &services.of {
            self.out.list(&["target", check, "resources"], names);
        }
        // A service that a boundary names is read once for the boundary and once for each check.
        for fault in self.faults {
            if !faults.contains(&fault) {
                faults.push(fault);
            }
        }
        Lowered {
            tree: self.out.node,
            recipes: with_wrap(self.blocks, self.form),
            resources: services.defs,
            names: self.names,
            absent: self.absent,
            warnings: self.warnings,
        }
    }
}

/// `checks.wrap` stands before the commands of every recipe too, because they need the project's
/// tools as well.
fn with_wrap(
    mut blocks: BTreeMap<String, Sourced<BlockDef>>,
    form: &Form,
) -> BTreeMap<String, Sourced<BlockDef>> {
    for block in blocks.values_mut() {
        let wrap = &form.project.value.checks.wrap;
        block.value.wrap = block.value.wrap.take().or_else(|| wrap.clone());
    }
    blocks
}
