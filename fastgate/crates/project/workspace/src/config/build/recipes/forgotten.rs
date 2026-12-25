//! Who reads a file that a recipe makes, and does not wait for that recipe. It would take the file
//! of an earlier run, however much the recipe's own inputs changed since.

use super::Recipes;
use crate::config::keys::project::ProjectFile;
use crate::select::chosen::{Chosen, taken};
use crate::select::{Pattern, Target};
use fastgate_diag::{Diagnostic, codes};
use std::collections::{BTreeMap, BTreeSet};

/// Only a name in `reads` that lies in the `writes` of a block tells it for sure. A wide glob such
/// as `web/**` may hold such a file by chance.
pub(in crate::config::build) fn forgotten(
    file: &ProjectFile,
    recipes: &Recipes,
    targets: &BTreeMap<String, Target>,
    faults: &mut Vec<Diagnostic>,
) {
    let mut unused = Vec::new();
    let sets: Vec<_> = recipes
        .blocks
        .iter()
        .filter_map(|(name, block)| Some((name, Chosen::new(&block.writes, name, &mut unused)?)))
        .collect();
    if sets.is_empty() {
        return;
    }
    let mut told = |who: &str, reads: &[Pattern], waits: &dyn Fn(&str) -> bool, how: &str| {
        let made = taken(reads).find_map(|read| {
            let mut makers = sets.iter().filter(|(maker, _)| !waits(maker));
            Some((read, makers.find(|(_, writes)| writes.holds(&read.glob))?.0))
        });
        if let Some((read, maker)) = made {
            let why = format!(
                "{who} reads `{}`, which the recipe `{maker}` makes; {how} `{maker}`, so that it \
                 never gets an old one",
                read.glob
            );
            faults.push(Diagnostic::error(&codes::config::BAD_VALUE, why).at(read.source.clone()));
        }
    };
    for (name, block) in &recipes.blocks {
        let behind = recipes.closure([name.as_str()]);
        let waits = |maker: &str| behind.contains(maker);
        told(
            name,
            &block.reads,
            &waits,
            "it waits only when its `depends-on` names",
        );
    }
    for (name, target) in targets {
        let behind = recipes.needed([name.as_str()]);
        let waits = |maker: &str| behind.contains(maker);
        told(
            name,
            &target.reads,
            &waits,
            "it waits only when its `recipes` name",
        );
    }
    for name in targets.keys() {
        let behind = recipes.needed([name.as_str()]);
        service_reads(file, name, &behind, &sets, faults);
    }
}

/// A service that reads what a recipe makes, used by a group that does not name that recipe.
fn service_reads(
    file: &ProjectFile,
    target: &str,
    behind: &BTreeSet<&str>,
    sets: &[(&String, Chosen)],
    faults: &mut Vec<Diagnostic>,
) {
    let Some(def) = file.target.get(target) else {
        return;
    };
    let mut reported = BTreeSet::new();
    for asked in def.value.resources.as_deref().unwrap_or_default() {
        let mut seen = BTreeSet::new();
        let mut stack = vec![asked.value.as_str()];
        while let Some(key) = stack.pop() {
            if !seen.insert(key) {
                continue;
            }
            let Some(res) = file.resource.get(key) else {
                continue;
            };
            let Some(service) = &res.value.service else {
                continue;
            };
            stack.extend(service.depends_on.iter().map(|d| d.value.as_str()));
            let found = res.value.inputs.iter().find_map(|input| {
                if input.value.starts_with('!') {
                    return None;
                }
                let maker = sets
                    .iter()
                    .filter(|(maker, _)| !behind.contains(maker.as_str()))
                    .find(|(_, writes)| writes.holds(&input.value))?
                    .0;
                Some((input.value.as_str(), maker.as_str()))
            });
            if let Some((read, maker)) = found
                && reported.insert((service.name.as_str(), maker))
            {
                let why = format!(
                    "`{target}` uses service `{}`, which reads `{read}`, made by recipe `{maker}`; \
                     it waits only when its `recipes` name `{maker}`, so that it never gets an old one",
                    service.name
                );
                faults.push(asked.diagnostic(&codes::config::BAD_VALUE, why));
            }
        }
    }
}
