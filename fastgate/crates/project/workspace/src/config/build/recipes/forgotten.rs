//! Who reads a file that a recipe makes, and does not wait for that recipe. It would take the file
//! of an earlier run, however much the recipe's own inputs changed since.

use super::Recipes;
use crate::select::chosen::{Chosen, taken};
use crate::select::{Pattern, Target};
use fastgate_diag::{Diagnostic, codes};
use std::collections::BTreeMap;

/// Only a name in `reads` that lies in the `writes` of a block tells it for sure. A wide glob such
/// as `web/**` may hold such a file by chance.
pub(in crate::config::build) fn forgotten(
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
}
