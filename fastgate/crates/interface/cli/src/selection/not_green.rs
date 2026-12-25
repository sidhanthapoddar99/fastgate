//! The Rust targets that were not green in some of their packages. These run again beside those that
//! a change reaches, so one old failure does not start all the rest.

use super::older;
use super::unseen::Seen;
use fastgate_lang_rust::cargo::{Scopes, with_not_green};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::select::{self, Plan, Reason, Rung};
use std::collections::{BTreeMap, BTreeSet};

/// Whether `reason` asks `target` for packages that `seen` names.
pub(crate) fn names_packages(seen: &Seen, (target, reason): &(String, Reason)) -> bool {
    seen.packages.contains_key(target) && older::since([reason]).is_some()
}

/// `plan` with the targets that `reasons` ask for, each for the packages that `seen` names. A target
/// that the plan already runs whole stays whole.
pub(crate) fn with_packages(
    loaded: &Loaded,
    plan: Plan,
    (seen, reasons): (&Seen, Vec<(String, Reason)>),
    run: (Rung, Option<&[String]>),
    scopes: &mut Scopes,
) -> Plan {
    if reasons.is_empty() {
        return plan;
    }
    let leaves = |plan: &Plan| -> BTreeSet<String> {
        let names = plan.run_names();
        let leaves = names.flat_map(|name| loaded.config.execution_names(name));
        leaves.map(str::to_owned).collect()
    };
    let (before, led) = (leaves(&plan), plan.led.clone());
    let mut plan = select::with_unseen(&loaded.compiled, plan, run, reasons, &BTreeSet::new());
    // The packages say what of the target is asked, so it is not asked for all.
    plan.led = led;
    let after = leaves(&plan);
    let packages = seen.packages.iter().filter(|(name, _)| {
        after.contains(*name) && (!before.contains(*name) || scopes.contains_key(*name))
    });
    let packages: BTreeMap<_, _> = packages
        .map(|(name, packages)| (name.as_str(), packages))
        .collect();
    with_not_green(loaded, &packages, scopes);
    plan
}
