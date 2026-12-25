//! What can't be right in the blocks, found without running anything.

use super::{Block, Recipes};
use crate::config::build::circle::circle as find;
use crate::config::build::names::check_name;
use crate::config::de::Sourced;
use crate::config::keys::project::ProjectFile;
use crate::config::keys::recipe::BlockDef;
use crate::select::Pattern;
use crate::select::chosen::{Chosen, taken};
use fastgate_diag::{Diagnostic, codes};
use std::collections::BTreeMap;

/// A block is called `<recipe>.<block>`, or as its recipe when that has only one.
pub(super) fn name(name: &str, def: &Sourced<BlockDef>, faults: &mut Vec<Diagnostic>) {
    let (recipe, block) = name
        .split_once('.')
        .map_or((name, None), |(a, b)| (a, Some(b)));
    check_name(recipe, def, "recipe", faults);
    if let Some(block) = block {
        check_name(block, def, "block", faults);
    }
}

/// What one block says of itself.
pub(super) fn shape(def: &Sourced<BlockDef>, block: &Block, faults: &mut Vec<Diagnostic>) {
    if def.value.run.is_empty() {
        let why = "give at least one command";
        faults.push(def.child_diagnostic("run", &codes::config::MISSING_KEY, why));
    }
    let builds = block.language.is_some_and(super::block::has_packages);
    if let Some(first) = def.value.packages.first().filter(|_| !builds) {
        let why =
            "only `language: rust` and `language: go` have packages; name the files in `reads`";
        faults.push(first.diagnostic(&codes::config::BAD_VALUE, why));
    }
    if let Some(wrap) = def.value.wrap.as_ref()
        && let Some(fault) = crate::config::build::values::command_fault(wrap)
    {
        faults.push(fault);
    }
    for (name, at) in &def.value.request {
        if block.env.contains_key(name) || block.args.contains_key(name) {
            let why = format!("`{name}` stands in `request` and has another value too");
            faults.push(at.diagnostic(&codes::config::BAD_VALUE, why));
        }
    }
    for name in &def.value.export {
        let why = match block.request.contains_key(&name.value) {
            true => "is a value of `request`, and the block has ended before a check starts",
            false if block.env.contains_key(&name.value) => continue,
            false => "is not in `env` of the recipe",
        };
        let why = format!("`{}` {why}", name.value);
        faults.push(name.diagnostic(&codes::config::BAD_VALUE, why));
    }
    // Any value shows whether each name has one.
    let given = block
        .request
        .keys()
        .map(|name| (name.clone(), String::new()));
    if let Err(why) = block.filled("", &given.collect()) {
        faults.push(def.diagnostic(&codes::config::BAD_VALUE, why));
    }
}

/// Every name in `depends-on` of a block and in `recipes` of a target stands for a block.
pub(super) fn waits(file: &ProjectFile, faults: &mut Vec<Diagnostic>) {
    let blocks = file
        .recipe
        .values()
        .flat_map(|block| &block.value.depends_on);
    let targets = file
        .target
        .values()
        .flat_map(|target| &target.value.recipes);
    for name in blocks.chain(targets) {
        if !file.recipe.contains_key(&name.value) {
            let known: Vec<&str> = file.recipe.keys().map(String::as_str).collect();
            let known = match known.is_empty() {
                true => "the project has no recipe".to_owned(),
                false => format!("there is: {}", known.join(", ")),
            };
            let why = format!("no recipe or block is called `{}`; {known}", name.value);
            faults.push(name.diagnostic(&codes::run::UNKNOWN_STEP, why));
        }
    }
}

/// Blocks that wait for each other in a circle can never start.
pub(super) fn circle(file: &ProjectFile, faults: &mut Vec<Diagnostic>) {
    let names = file.recipe.keys().map(String::as_str);
    let waits = |name: &str| {
        file.recipe
            .get(name)
            .map_or(&[][..], |at| &at.value.depends_on)
    };
    if let Some((circle, at)) = find(names, waits) {
        let why = format!("these blocks wait for each other: {circle}");
        faults.push(at.diagnostic(&codes::config::BAD_VALUE, why));
    }
}

/// Two blocks that make one file would undo each other. Only what the written names show is found
/// here; two globs that meet in a file show it when that file is made.
pub(super) fn written_twice(
    file: &ProjectFile,
    blocks: &BTreeMap<String, Block>,
    faults: &mut Vec<Diagnostic>,
) {
    let mut unused = Vec::new();
    let sets: Vec<_> = blocks
        .iter()
        .filter_map(|(name, block)| Some((name, Chosen::new(&block.writes, name, &mut unused)?)))
        .collect();
    for (at, (one, first)) in sets.iter().enumerate() {
        for (other, second) in &sets[at + 1..] {
            let meets = |set: &Chosen, block: &str| {
                let writes = placed(&file.recipe[block].value.writes, &blocks[block].writes);
                writes.into_iter().find(|(_, glob)| set.holds(&glob.glob))
            };
            if let Some((at, glob)) = meets(first, other).or_else(|| meets(second, one)) {
                let why = format!(
                    "{one} and {other} both write `{}`; one block makes a file",
                    glob.glob
                );
                faults.push(at.diagnostic(&codes::config::BAD_VALUE, why));
            }
        }
    }
}

/// A block makes its own inputs only by mistake: it would run after each of its runs.
pub(super) fn sources(file: &ProjectFile, recipes: &Recipes, faults: &mut Vec<Diagnostic>) {
    for (name, block) in &recipes.blocks {
        let mut unused = Vec::new();
        let Some(writes) = Chosen::new(&block.writes, name, &mut unused) else {
            continue;
        };
        let mut reads = placed(
            file.recipe[name].value.reads.as_deref().unwrap_or_default(),
            &block.reads,
        )
        .into_iter();
        if let Some((at, _)) = reads.find(|(_, glob)| writes.holds(&glob.glob)) {
            let why = "the block writes this itself, so it is no input of it";
            faults.push(at.diagnostic(&codes::config::BAD_VALUE, why));
        }
    }
}

/// A recipe and a service that write the same file, or a recipe that reads what a service writes,
/// can never run cleanly because recipes do not wait for services.
pub(super) fn service_overlap(
    file: &ProjectFile,
    blocks: &BTreeMap<String, Block>,
    faults: &mut Vec<Diagnostic>,
) {
    if blocks.is_empty() {
        return;
    }
    let mut unused = Vec::new();
    let block_sets: Vec<_> = blocks
        .iter()
        .map(|(name, block)| {
            let writes = Chosen::new(&block.writes, name, &mut unused);
            let reads = Chosen::new(&block.reads, name, &mut unused);
            (name.as_str(), block, writes, reads)
        })
        .collect();
    for (key, res) in &file.resource {
        if key.contains(' ') {
            continue;
        }
        let Some(service) = &res.value.service else {
            continue;
        };
        if service.writes.is_empty() {
            continue;
        }
        let sw_patterns = super::patterns(&service.writes, &service.name, &mut unused);
        let Some(sw_set) = Chosen::new(&sw_patterns, &service.name, &mut unused) else {
            continue;
        };
        let sw_placed = placed(&service.writes, &sw_patterns);
        for &(block_name, block, ref bw, ref br) in &block_sets {
            check_service_block(
                file,
                (&service.name, &sw_set, &sw_placed),
                (block_name, block, bw.as_ref(), br.as_ref()),
                faults,
            );
        }
    }
}

fn check_service_block(
    file: &ProjectFile,
    (service, sw_set, sw_placed): (&str, &Chosen, &[(&Sourced<String>, &Pattern)]),
    (block_name, block, bw, br): (&str, &Block, Option<&Chosen>, Option<&Chosen>),
    faults: &mut Vec<Diagnostic>,
) {
    let bw_placed = placed(&file.recipe[block_name].value.writes, &block.writes);
    let both_write = sw_placed
        .iter()
        .copied()
        .find(|(_, g)| bw.is_some_and(|set| set.holds(&g.glob)))
        .or_else(|| bw_placed.into_iter().find(|(_, g)| sw_set.holds(&g.glob)));
    if let Some((at, glob)) = both_write {
        let why = format!(
            "recipe `{block_name}` and service `{service}` both write `{}`; a recipe and a service cannot write the same file",
            glob.glob
        );
        faults.push(at.diagnostic(&codes::config::BAD_VALUE, why));
    }
    let br_placed = placed(
        file.recipe[block_name]
            .value
            .reads
            .as_deref()
            .unwrap_or_default(),
        &block.reads,
    );
    let reads_written = br_placed
        .into_iter()
        .find(|(_, g)| sw_set.holds(&g.glob))
        .or_else(|| {
            sw_placed
                .iter()
                .copied()
                .find(|(_, g)| br.is_some_and(|set| set.holds(&g.glob)))
        });
    if let Some((at, glob)) = reads_written {
        let why = format!(
            "recipe `{block_name}` reads `{}`, which service `{service}` writes; recipes do not wait for services",
            glob.glob
        );
        faults.push(at.diagnostic(&codes::config::BAD_VALUE, why));
    }
}

/// Each line of a list that takes files in, with its place in the project's files.
fn placed<'a>(
    lines: &'a [Sourced<String>],
    globs: &'a [Pattern],
) -> Vec<(&'a Sourced<String>, &'a Pattern)> {
    let taken: Vec<_> = taken(globs).collect();
    let is_taken = |(_, glob): &(_, &Pattern)| taken.iter().any(|at| std::ptr::eq(*at, *glob));
    lines.iter().zip(globs).filter(is_taken).collect()
}
