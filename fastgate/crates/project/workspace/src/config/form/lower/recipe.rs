//! From the files in `recipes/` to the blocks of the model.

use crate::config::de::Sourced;
use crate::config::form::keys::recipe::{Block, Recipe};
use crate::config::form::keys::words::{Text, Texts};
use crate::config::keys::recipe::BlockDef;
use fastgate_diag::{Diagnostic, codes};
use std::collections::BTreeMap;

/// Every recipe of the project, by the name of its file.
pub type Files = BTreeMap<String, Sourced<Recipe>>;

/// Every block by its full name: `engine.wasm`, or `types` for a recipe without `blocks`.
pub fn blocks(files: &Files, faults: &mut Vec<Diagnostic>) -> BTreeMap<String, Sourced<BlockDef>> {
    let mut blocks = BTreeMap::new();
    for (name, file) in files {
        misplaced(file, faults);
        let others: Texts = file
            .value
            .recipes
            .iter()
            .flat_map(|at| named(files, at))
            .collect();
        for (own, block) in file.value.parts() {
            let at = own.and_then(|own| file.value.blocks.as_ref()?.get(own));
            let (source, key) = at.map_or((&file.source, &file.key), |at| (&at.source, &at.key));
            let mut after = others.clone();
            after.extend(
                block
                    .depends_on
                    .iter()
                    .map(|at| beside(files, name, at, faults)),
            );
            let def = Sourced {
                value: def(block, after, faults),
                source: source.clone(),
                key: key.clone(),
            };
            blocks.insert(full(name, own), def);
        }
    }
    blocks
}

/// The full names behind one entry of `recipes:`: a whole recipe stands for each of its blocks. A
/// name that no recipe has stays, and the check of the blocks tells it.
pub fn named(files: &Files, at: &Text) -> Texts {
    let one = |value: String| Sourced {
        value,
        source: at.source.clone(),
        key: at.key.clone(),
    };
    let Some(file) = files.get(&at.value) else {
        return vec![at.clone()];
    };
    let parts = file.value.parts();
    parts
        .iter()
        .map(|(own, _)| one(full(&at.value, *own)))
        .collect()
}

fn full(recipe: &str, block: Option<&str>) -> String {
    block.map_or_else(|| recipe.to_owned(), |block| format!("{recipe}.{block}"))
}

/// An entry of `depends-on`, which names a block of the same file.
fn beside(files: &Files, recipe: &str, at: &Text, faults: &mut Vec<Diagnostic>) -> Text {
    let own = files[recipe].value.blocks.as_ref();
    let other = at.value.split('.').next().unwrap_or_default();
    if own.is_none_or(|own| !own.contains_key(&at.value)) && files.contains_key(other) {
        faults.push(at.diagnostic(
            &codes::config::BAD_VALUE,
            format!(
                "`depends-on` names blocks of the same file; name `{}` in `recipes:` at the top",
                at.value
            ),
        ));
    }
    Sourced {
        value: full(recipe, Some(&at.value)),
        source: at.source.clone(),
        key: at.key.clone(),
    }
}

fn misplaced(file: &Sourced<Recipe>, faults: &mut Vec<Diagnostic>) {
    for option in file.value.misplaced() {
        faults.push(file.child_diagnostic(
            option,
            &codes::config::BAD_VALUE,
            format!("write `{option}` in a block, or leave out `blocks`"),
        ));
    }
    if file.value.blocks.as_ref().is_some_and(BTreeMap::is_empty) {
        let why = "`blocks` has no block";
        faults.push(file.child_diagnostic("blocks", &codes::config::BAD_VALUE, why));
    }
}

fn def(block: Block, depends_on: Texts, faults: &mut Vec<Diagnostic>) -> BlockDef {
    let mut run = Vec::new();
    for launch in block.run.iter().flat_map(Sourced::launches) {
        if launch.background {
            faults.push(launch.words.diagnostic(
                &codes::config::BAD_VALUE,
                "a program that stays on is a service; a recipe makes its files and ends",
            ));
        }
        run.push(launch.words);
    }
    BlockDef {
        description: block.description.map(|text| text.value),
        run,
        root: block.root,
        reads: block.reads.unwrap_or_default(),
        writes: block.writes,
        packages: block.packages,
        language: block.language,
        platform: block.platform,
        depends_on,
        args: block.args,
        env: block.env,
        limit: block.limit,
        request: block.request,
        cleanup: block.cleanup.iter().flat_map(Sourced::lines).collect(),
        reuse: block.reuse,
        sandbox: block.sandbox,
        wrap: None,
    }
}

#[cfg(test)]
mod tests;
