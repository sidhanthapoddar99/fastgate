//! The variables of one check: those of the project, of its recipes, of its boundary, of its services
//! and its own, the nearest value of each name.

use super::lane::Lane;
use super::out::{Out, placed};
use super::values::Values;
use super::{Model, resource};
use crate::config::de::Sourced;
use crate::config::form::keys::words::{Args, Env, Request, ResourceUse, Text};
use crate::config::keys::words::expand;
use fastgate_base::env::resource_output_name;
use fastgate_diag::{Diagnostic, codes::config::BAD_VALUE};
use std::collections::BTreeSet;

/// What one check says of its variables.
pub(crate) struct Asked<'a> {
    pub(crate) lane: &'a Lane<'a>,
    /// The variables that its recipes hand on.
    pub(crate) given: Env,
    pub(crate) own: &'a Env,
    pub(crate) args: &'a Args,
    /// What each of its programs gets for its own.
    pub(crate) request: &'a Request,
    /// The services that it uses, its boundary's too.
    pub(crate) uses: Vec<&'a Sourced<ResourceUse>>,
}

pub(crate) fn lower(model: &mut Model<'_>, out: &mut Out, asked: &Asked<'_>) {
    let form = model.form;
    let mut served = resource::exported(&form.resources, asked.uses.iter().copied());
    served.extend(asked.request.keys().map(String::as_str));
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
    let values = Values {
        args: asked.args,
        later: &[],
    };
    // A service is nearer than these. A line that is made from what one gives still holds.
    all.retain(|name, at| {
        let made = !asked.request.contains_key(name) && values.waits(&at.value, &served);
        made || !served.contains(name.as_str())
    });
    all.extend(asked.own.clone());
    let mut faults = unfit(asked);
    let (env, later) = values.env(&all, &served, &mut faults);
    // The checks of a boundary share its variables, and one wrong value is one fault.
    for fault in faults {
        if !model.faults.contains(&fault) {
            model.faults.push(fault);
        }
    }
    if out.has(&["fake-containers"]) {
        disconnect(out, asked, &all, &served);
    }
    out.map(&["env"], &env);
    out.map(&["resource-env"], &later);
    let request = asked.request.iter();
    let request = request.map(|(name, at)| (name.clone(), placed(at, at.value.name().to_owned())));
    out.map(&["request"], &request.collect());
    let variables = &asked.lane.boundary().variables;
    out.list(&["pass-env"], &variables.keep);
    out.list(&["strip-session-env"], &variables.remove);
}

/// Only the check gets these values. They outrank the shell even when the project keeps its
/// variables. An explicit setting at any level, including an export, wins as a unit.
fn disconnect(out: &mut Out, asked: &Asked<'_>, all: &Env, served: &BTreeSet<&str>) {
    const AWAY: &str = "unix:///fastgate-container-images-is-empty";
    let settings = [
        ("DOCKER_HOST", AWAY),
        ("DOCKER_CONTEXT", ""),
        ("CONTAINER_HOST", AWAY),
        ("CONTAINER_CONNECTION", ""),
        ("CONTAINERD_ADDRESS", AWAY),
    ];
    let at = asked.lane.place();
    let mut names = all.keys().map(String::as_str).chain(served.iter().copied());
    let configured = names.find(|name| {
        let name = fastgate_base::env::fold_name(name.to_string());
        settings.iter().any(|(key, _)| *key == name)
    });
    if let Some(name) = configured {
        out.word(&["container-override"], &at, name);
    } else {
        for (key, value) in settings {
            out.word(&["env", key], &at, value);
        }
    }
}

/// A fault for each name in `request` that the check cannot get that way.
fn unfit(asked: &Asked<'_>) -> Vec<Diagnostic> {
    let request = asked.request.iter();
    let faults = request.filter_map(|(name, at)| {
        let why = match resource_output_name(name) {
            false => format!("`{name}` cannot be asked for: the name has another use"),
            true if asked.own.contains_key(name) || asked.args.contains_key(name) => {
                format!("`{name}` stands in `request` and has another value too")
            }
            true => return None,
        };
        Some(at.diagnostic(&BAD_VALUE, why))
    });
    faults.collect()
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
    let groups = boundary.groups();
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
