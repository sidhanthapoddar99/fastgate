//! The variables of one check: those of the project, of its recipes, of its boundary and its own,
//! the nearest value of each name.

use super::lane::Lane;
use super::out::Out;
use super::values::Values;
use super::{Model, resource};
use crate::config::de::Sourced;
use crate::config::form::keys::words::{Args, Env, ResourceUse, Text};
use crate::config::keys::words::expand;
use std::collections::BTreeSet;

/// What one check says of its variables.
pub(crate) struct Asked<'a> {
    pub(crate) lane: &'a Lane<'a>,
    /// The variables that its recipes hand on.
    pub(crate) given: Env,
    pub(crate) own: &'a Env,
    pub(crate) args: &'a Args,
    /// The services that it uses, its boundary's too.
    pub(crate) uses: Vec<&'a Sourced<ResourceUse>>,
}

pub(crate) fn lower(model: &mut Model<'_>, out: &mut Out, asked: &Asked<'_>) {
    let form = model.form;
    let served = resource::exported(&form.resources, asked.uses.iter().copied());
    let boundary = asked.lane.boundary();
    let mut wide = [
        Level {
            env: form.project.value.checks.env.clone(),
            gives: every_service(form),
        },
        Level {
            env: boundary.env.clone(),
            gives: resource::exported(&form.resources, uses_of(asked.lane)),
        },
    ];
    let has = |name: &str| {
        served.contains(name)
            || asked.args.contains_key(name)
            || asked.own.contains_key(name)
            || asked.given.contains_key(name)
    };
    for level in &mut wide {
        without_absent(level, has);
    }
    let [project, boundary] = wide;
    let mut all = project.env;
    all.extend(asked.given.clone());
    all.extend(boundary.env);
    all.extend(asked.own.clone());
    let values = Values {
        args: asked.args,
        later: &[],
    };
    let mut faults = Vec::new();
    let (env, later) = values.env(&all, &served, &mut faults);
    // The checks of a boundary share its variables, and one wrong value is one fault.
    for fault in faults {
        if !model.faults.contains(&fault) {
            model.faults.push(fault);
        }
    }
    out.map(&["env"], &env);
    out.map(&["resource-env"], &later);
}

/// Variables that stand above a check, and the names that the services give anywhere below there.
struct Level<'a> {
    env: Env,
    gives: BTreeSet<&'a str>,
}

/// Leaves out each line that names a variable of a service which this check does not use.
fn without_absent(level: &mut Level<'_>, has: impl Fn(&str) -> bool) {
    let gives = &level.gives;
    let absent = |name: &String| !has(name) && gives.contains(name.as_str());
    level.env.retain(|_, at| !names(at).iter().any(absent));
}

/// The names in the braces of a value.
fn names(at: &Text) -> Vec<String> {
    let mut names = Vec::new();
    // A value that can't be read is told where it is put in.
    let _ = expand(&at.value, |name| {
        names.push(name.to_owned());
        Ok(String::new())
    });
    names
}

/// Every service that some check of the boundary uses.
fn uses_of<'a>(lane: &Lane<'a>) -> impl Iterator<Item = &'a Sourced<ResourceUse>> {
    let boundary = lane.boundary();
    let groups = boundary.test.iter().flatten();
    let groups = groups.flat_map(|(_, group)| &group.value.resources);
    let customs = boundary.custom.values();
    let customs = customs.flat_map(|custom| &custom.value.resources);
    boundary.resources.iter().chain(groups).chain(customs)
}

/// The names that any service of the project gives.
fn every_service(form: &crate::config::form::typed::Form) -> BTreeSet<&str> {
    let files = form.resources.values();
    let services = files.flat_map(|file| file.value.services.values());
    let names = services.flat_map(|service| &service.value.export);
    names.map(|name| name.value.as_str()).collect()
}
