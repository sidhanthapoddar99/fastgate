//! `project` of a type check: the project files that the old config named, when fastgate would look
//! at others by itself.

use crate::config::form::facts::Facts;
use crate::config::form::yaml::Map;
use crate::config::migrate::form::draft::Draft;
use crate::config::migrate::form::groups::roots;
use crate::config::migrate::form::plan::units::{Unit, project};
use crate::config::migrate::form::plan::{Plan, Planned};
use std::collections::BTreeSet;

pub(super) fn put(
    map: &mut Map,
    draft: &Draft<'_>,
    plan: &Plan<'_>,
    (boundary, units): (&Planned<'_>, &[&Unit<'_>]),
) {
    let facts = Facts::new(&draft.old.root);
    let named = units
        .iter()
        .filter_map(|unit| project(&unit.target.value, &facts));
    let named: Vec<String> = named.collect::<BTreeSet<_>>().into_iter().collect();
    let roots = roots(draft.old, plan, boundary);
    let found: Vec<String> = roots
        .iter()
        .filter_map(|root| facts.tsconfig(root))
        .collect();
    let all = |files: &[String]| BTreeSet::from_iter(facts.projects(files));
    if all(&named) == all(&found) {
        return;
    }
    match named.as_slice() {
        [] => {}
        [file] => map.put("project", file.as_str()),
        files => map.put("project", files.to_vec()),
    }
}
