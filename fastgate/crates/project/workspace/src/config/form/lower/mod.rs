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
mod values;

use super::facts::Facts;
use super::keys::words::{ResourceUse, Texts};
use super::typed::Form;
use crate::config::de::Sourced;
use crate::config::keys::recipe::BlockDef;
use crate::config::keys::resource::ResourceDef;
use crate::config::tree::Node;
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
}

/// The checks behind each name of a boundary's own lint, format and type check, such as
/// `lint.main` behind `api.lint` when several boundaries share it.
pub(crate) type Names = BTreeMap<String, BTreeSet<String>>;

/// The model of `form`, whose files merged into `merged`. Every fault goes into `faults`, and then
/// the model holds what could be made.
pub(crate) fn lower(
    form: &Form,
    merged: &Node,
    facts: &Facts<'_>,
    faults: &mut Vec<Diagnostic>,
) -> Lowered {
    let top = Sourced {
        value: (),
        source: merged.source.clone(),
        key: String::new(),
    };
    let blocks = recipe::blocks(&form.recipes, faults);
    let mut model = Model {
        form,
        blocks,
        facts,
        out: Out::at(&top),
        uses: BTreeMap::new(),
        waived: BTreeMap::new(),
        names: Names::new(),
        faults: std::mem::take(faults),
    };
    project::lower(&mut model.out, form, merged);
    let lanes: Vec<Lane<'_>> = form
        .boundaries
        .iter()
        .map(|(name, at)| Lane::new(name, at, facts))
        .collect();
    for lane in &lanes {
        lane.lower(&mut model);
        groups::lower(&mut model, lane);
        custom::lower(&mut model, lane);
    }
    checks::lower(&mut model, &lanes);
    model.finish(faults)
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
    faults: Vec<Diagnostic>,
}

impl Model<'_> {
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
        *faults = self.faults;
        Lowered {
            tree: self.out.node,
            recipes: with_wrap(self.blocks, self.form),
            resources: services.defs,
            names: self.names,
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
