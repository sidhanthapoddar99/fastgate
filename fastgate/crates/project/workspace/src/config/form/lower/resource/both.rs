//! A service that the top of a boundary and one of its groups both name.

use super::{Files, behind, placed};
use crate::config::de::Sourced;
use crate::config::form::keys::words::ResourceUse;
use std::collections::{BTreeMap, BTreeSet};

/// The entry `wide` without the services that one of `own` names: as it is when it names none of
/// them, and else an entry for each that is left. One that names nothing is told elsewhere.
pub(in crate::config::form::lower) fn without(
    files: &Files,
    wide: &Sourced<ResourceUse>,
    own: &[Sourced<ResourceUse>],
) -> Vec<Sourced<ResourceUse>> {
    let named = |at: &Sourced<ResourceUse>| behind(files, at.value.parts().ok()?.0).ok();
    let own: BTreeSet<String> = own.iter().filter_map(named).flatten().collect();
    let services = named(wide).unwrap_or_default();
    if !services.iter().any(|service| own.contains(service)) {
        return vec![wide.clone()];
    }
    let left = services.iter().filter(|service| !own.contains(*service));
    let options = wide.value.parts().ok().and_then(|(_, options)| options);
    let one = |service: &String| match options {
        None => ResourceUse::Word(service.clone()),
        Some(options) => {
            let mut options = options.clone();
            let args = &mut options.value.args;
            // One that only another service of the file has says nothing to this one.
            args.retain(|arg, _| {
                has_arg(files, service, arg) || !services.iter().any(|at| has_arg(files, at, arg))
            });
            ResourceUse::Table(BTreeMap::from([(service.clone(), options)]))
        }
    };
    left.map(|service| placed(wide, one(service))).collect()
}

/// Whether the service with this full name has the `arg`, of its own or from the top of its file.
fn has_arg(files: &Files, service: &str, arg: &str) -> bool {
    let found = service.split_once('.');
    let found = found.and_then(|(file, own)| Some((&files.get(file)?.value, own)));
    found.is_some_and(|(file, own)| {
        file.args.contains_key(arg)
            || file
                .services
                .get(own)
                .is_some_and(|service| service.value.args.contains_key(arg))
    })
}
